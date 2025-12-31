use anyhow::{bail, Context};

use tokio::sync::watch;

use futures::future::join_all;
use log::{trace, debug, info, warn};

use bitcoin_ext::rpc::{BitcoinRpcClient, BitcoinRpcExt, RpcApi};
use bitcoin_ext::{BlockHeight, BlockDelta, BlockRef};

use crate::database::Db;
use crate::telemetry;

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct BlockData {
	pub block_ref: BlockRef,
	pub block: bitcoin::Block,
}

/// These events are emitted by the [BlockIndex] when it
/// detects a new block or a re-org.
#[derive(Debug, Clone, Eq, PartialEq)]
pub enum BlockEvent {
	/// A new block has been added to the index.
	NewBlock(BlockData),
	/// A re-org has occurred. All blocks above this height
	/// have been orged out. The block at [BlockHeight] is the new tip.
	Reorg(BlockHeight),
}

#[async_trait]
pub trait BlockEventListener: Send + Sync {
	async fn on_block_added(&self, block: &BlockData) -> anyhow::Result<()>;

	async fn on_reorg(&self, block_ref: BlockRef) -> anyhow::Result<()>;
}

pub struct BlockIndex {
	pub(super) tip_sender: watch::Sender<BlockRef>,
	pub(super) tip_receiver: watch::Receiver<BlockRef>,
	bitcoind: BitcoinRpcClient,
	db: Db,
	listeners: Vec<Box<dyn BlockEventListener>>,
}

impl BlockIndex {
	/// Initializes a new block index.
	///
	/// The `birthday` parameter specifies the starting block for fresh databases.
	/// If the database already contains blocks, this parameter is ignored and
	/// the existing tip is used instead.
	///
	/// # Warning
	///
	/// A reorg that goes below the birthday height is unrecoverable. The server
	/// stores no blocks below the birthday, so it cannot find a common ancestor
	/// with the Bitcoin chain. Choose a birthday that is sufficiently deep
	/// (e.g., 100+ confirmations) to make this scenario unlikely.
	pub async fn new(
		bitcoind: BitcoinRpcClient,
		db: Db,
		listeners: Vec<Box<dyn BlockEventListener>>,
		birthday: BlockRef,
	) -> anyhow::Result<Self> {
		let tip = match db.get_tip().await.context("Failed to get tip from database")? {
			Some(tip) => tip,
			None => {
				db.store_block(&birthday).await.context("Failed to store tip in database")?;
				birthday
			}
		};

		let (tip_sender, tip_receiver) = watch::channel(tip);
		Ok(Self { tip_sender, tip_receiver, bitcoind, db, listeners })
	}

	/// Get the current tip for the block index
	pub fn tip(&self) -> BlockRef {
		// Cloning a BlockRef is very cheap
		// Otherwise we have to return a reference to some
		// guard which keeps the lock
		self.tip_receiver.borrow().clone()
	}

	fn update_tip(&self, tip: BlockRef) {
		// This returns an error if there is no receiver
		// listening. It is perfectly safe to ignore this
		// error. The watch will be updated
		let _ = self.tip_sender.send(tip);
		telemetry::set_block_height(tip.height);
		slog!(TipUpdated, height: tip.height, hash: tip.hash);
	}

	/// Syncs the block index with the blockchain.
	///
	/// Queries bitcoind for the current tip and updates the local index accordingly.
	/// Handles both new blocks and chain reorganizations.
	///
	/// Returns `true` if the tip was updated, `false` if already in sync.
	pub async fn sync(&mut self) -> anyhow::Result<bool> {
		let bitcoind_tip = self.bitcoind.tip().context("Failed to get bitcoind tip")?;
		if self.tip() == bitcoind_tip {
			return Ok(false);
		}

		debug!("Discovered new tip with height={} and hash={}", bitcoind_tip.height, bitcoind_tip.hash);

		// Try and find the common ancestor
		let common = self.common_ancestor().await?;

		// Log if a reorg occurred
		let reorg_depth = self.tip().height - common.height;
		if reorg_depth > 6 {
			warn!("Reorg detected with depth {}", reorg_depth);
		} else if reorg_depth > 0 {
			info!("Reorg detected with depth {}", reorg_depth);
		}

		if reorg_depth > 0 {
			self.org_out_blocks_above(common).await?;
		}


		// Add new blocks to the index
		for height in common.height+1..=bitcoind_tip.height {
			debug!("Adding block {} to the index", height);
			let hash = self.bitcoind.get_block_hash(height as u64)?;
			let block = self.bitcoind.get_block(&hash)?;


			if block.header.prev_blockhash != self.tip().hash {
				bail!("Block {} has unexpected previous block hash. Expected: {}, Got: {}",
					height,
					self.tip().hash,
					block.header.prev_blockhash
				);
			}

			let block_data = BlockData {
				block_ref: BlockRef { height, hash: block.block_hash()},
				block,
			};


			self.add_block(block_data).await?;
		}

		Ok(true)
	}

	pub async fn resync_height(&mut self, from_height: BlockHeight) -> anyhow::Result<()> {
		info!("Resync from height = {}", from_height);
		match self.db.get_block_by_height(from_height).await? {
			Some(block) => self.org_out_blocks_above(block).await?,
			None => {
				if from_height > self.tip().height {
					warn!("Height {} is in the future. Will perform normal sync", from_height);

				} else {
					warn!("No block at height {} ", from_height);
				}
			}
		}
		self.sync().await?;
		Ok(())
	}

	pub async fn resync_latest_blocks(&mut self, blocks: BlockDelta) -> anyhow::Result<()> {
		let height = self.tip().height.saturating_sub(blocks as BlockHeight);
		info!("Resync of latest {} blocks", blocks);
		self.resync_height(height).await?;
		Ok(())
	}

	/// Handles a chain reorganization by rolling back to the given block.
	///
	/// The `block` parameter is the fork point (last common ancestor) and will
	/// become the new tip after this operation.
	///
	/// # Ordering
	///
	/// Listeners are notified *before* the database is updated. This ensures we
	/// don't commit to the new tip until all listeners have successfully processed
	/// the reorg. If any listener fails, the database remains unchanged and the
	/// same reorg will be retried on the next sync cycle.
	///
	/// # Idempotency
	///
	/// Listeners must handle being called multiple times for the same reorg due to
	/// retries. Orphaned blocks are not provided directly - listeners can look them
	/// up by height if needed before the database is updated.
	async fn org_out_blocks_above(&self, block: BlockRef) -> anyhow::Result<()> {
		let results = join_all(self.listeners.iter().map(|listener| {
			listener.on_reorg(block)
		})).await;


		// Raise the error if one of the ChainListeners failed
		for result in results {
			if result.is_err() {
				bail!("Failed to process reorg: {:#?}", result)
			}
		}

		self.db.remove_blocks_above(block.height).await?;
		self.update_tip(block);
		Ok(())
	}

	/// Adds a new block to the index and notifies listeners.
	///
	/// Callers must ensure blocks are added sequentially in height order with
	/// valid `prev_blockhash` links. This is enforced by [`Self::sync`].
	///
	/// # Ordering
	///
	/// Listeners are notified *before* the block is stored in the database.
	/// This ensures we don't commit to the new tip until all listeners have
	/// successfully processed the block. If any listener fails, the database
	/// remains unchanged and the same block will be retried on the next sync.
	///
	/// Listeners that need to persist data should use their own database
	/// transactions.
	///
	/// # Idempotency
	///
	/// Listeners must handle receiving the same block multiple times due to
	/// retries (listener failure or `store_block` failure).
	async fn add_block(&self, block: BlockData) -> anyhow::Result<()> {
		let results = join_all(self.listeners.iter().map(|listener| {
			listener.on_block_added(&block)
		})).await;

		// Raise the error if one of the ChainListeners failed
		for result in results {
			if result.is_err() {
				bail!("Failed to process new block: {:#?}", result)
			}
		}

		self.db.store_block(&block.block_ref).await?;
		self.update_tip(block.block_ref);
		Ok(())
	}


	/// Finds a common ancestor in the bitcoind chain and the local chain
	async fn common_ancestor(&self) -> anyhow::Result<BlockRef> {
		trace!("Looking for common ancestor");

		let bitcoind_tip = self.bitcoind.tip().context("Failed to get bitcoind tip")?;
		let local_height = self.tip().height;

		// Take the local and bitcoind a this height and see if they match
		let mut height = std::cmp::min(bitcoind_tip.height, local_height);
		let mut bitcoind_block = self.bitcoind.get_block_by_height(height).context("Failed to get bitcoind block by height")?;
		let mut local_block = self.db.get_block_by_height(height).await
			.context("Failed to get local block by height")?
			.context("No local block at height")?;

		// Keep walking down the chain until we find a match
		while bitcoind_block != local_block {
			trace!("Checking if height {} is a common ancestor", height);
			height -= 1;
			bitcoind_block = self.bitcoind.get_block_by_height(height)
				.context("Failed to get bitcoind block by height")?;
			local_block = self.db.get_block_by_height(height).await
				.context("Failed to get local block by height")?
				.context("No local block at height")?;
		}

		Ok(bitcoind_block)
	}
}
