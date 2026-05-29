pub mod block_index;

pub use block_index::BlockIndex;

use std::time::Duration;

use anyhow::Context;
use bitcoin::{Block, Txid};
use chrono::{DateTime, Local};
use futures::future::join_all;
use tokio::sync::watch;

use tracing::{error, info};

use bitcoind_async_client::Client as BitcoindClient;
use bitcoind_async_client::traits::Reader;
use bitcoin_ext::BlockRef;

use crate::database::{BlockTable, Db, Tx};
use crate::system::RuntimeManager;

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct BlockData {
	pub block_ref: BlockRef,
	pub block: Block,
}

/// A snapshot of the mempool at a given time.
#[derive(Debug, Clone)]
pub struct RawMempool {
	pub observed_at: DateTime<Local>,
	pub txids: Vec<Txid>,
}

/// A listener for blockchain events from the [`SyncManager`].
///
/// Implementers receive notifications about new blocks, chain reorganizations,
/// and mempool updates.
///
/// # Block delivery is a three-phase commit
///
/// For each new block, `BlockIndex::add_block` runs the listeners through three
/// phases:
///
/// 1. [`on_block_added`](Self::on_block_added): in-memory mutation. Called
///    concurrently across listeners. Errors abort the block.
/// 2. [`persist_block`](Self::persist_block): persist whatever was staged in
///    phase 1. Called sequentially within the same database transaction as
///    `block_table`'s advance. Either the listener's persisted state and
///    `block_table` advance together, or neither does — they can't drift.
/// 3. [`on_block_committed`](Self::on_block_committed): post-commit cleanup
///    (e.g. clear staged state). Called sequentially after the tx commits;
///    only runs on successful commit.
///
/// Listeners that don't need atomic persistence with `block_table` can leave
/// the default no-op implementations of `persist_block`/`on_block_committed`
/// and do all their work in `on_block_added`.
///
/// # Error handling
///
/// - Errors in phase 1 or 2 halt the sync loop; it retries on the next
///   polling interval.
/// - [`on_mempool_update`](Self::on_mempool_update): errors are logged
///   and do not halt the sync loop.
///
/// # Idempotency
///
/// Due to restarts or temporary errors, the same block may be provided multiple
/// times to phase 1 and phase 2. Implementations must handle this gracefully.
#[async_trait]
pub trait ChainEventListener: Send + Sync {
	/// Phase 1: in-memory mutation for a new block.
	///
	/// The block is guaranteed to be on the best chain at the time of the call.
	/// Blocks are always provided in exact height order.
	///
	/// Listeners that need their persisted state to advance atomically with
	/// the SyncManager's `block_table` should stage their changes here and
	/// write them to the database in [`persist_block`](Self::persist_block).
	///
	/// **Note:** The same block may be delivered multiple times due to restarts
	/// or temporary errors. Implementations must be idempotent.
	async fn on_block_added(&self, block: &BlockData) -> anyhow::Result<()>;

	/// Phase 2: persist staged changes from `on_block_added` via the given
	/// transaction. Runs in the same database transaction that advances
	/// `block_table`, so the listener's persisted state and `block_table`
	/// can never drift.
	///
	/// Default implementation is a no-op: suitable for listeners whose
	/// `on_block_added` already does its own persistence in a separate
	/// transaction (e.g. listeners that don't share a height-aligned
	/// invariant with `block_table`).
	async fn persist_block(&self, _block: &BlockData, _tx: &Tx<'_>) -> anyhow::Result<()> {
		Ok(())
	}

	/// Phase 3: called after the phase-2 transaction commits successfully.
	/// Use this to clear any in-memory staging that was written in phase 2.
	///
	/// Only runs on successful commit; if the phase-2 tx rolls back, the
	/// staged state is preserved so it can be retried on the next delivery.
	async fn on_block_committed(&self, _block: &BlockData) {}

	/// Phase 1 (reorg): in-memory rollback to the fork point.
	///
	/// The `block_ref` parameter is the last common ancestor between the old
	/// and new chains. After this call, `block_ref` becomes the new tip, and
	/// subsequent `on_block_added` calls will provide the blocks on the new
	/// chain.
	///
	/// Reorgs can be of arbitrary depth. Listeners that persist height-aligned
	/// state should stage the rollback here and write it in
	/// [`persist_reorg`](Self::persist_reorg) so that their persisted state
	/// rolls back atomically with the SyncManager's `block_table`.
	async fn on_reorg(&self, block_ref: BlockRef) -> anyhow::Result<()>;

	/// Phase 2 (reorg): persist the rollback via the given transaction. Runs
	/// in the same database transaction that prunes `block_table` above the
	/// fork point, so the listener's persisted state and `block_table` can
	/// never drift across a reorg.
	///
	/// Default implementation is a no-op.
	async fn persist_reorg(&self, _block_ref: BlockRef, _tx: &Tx<'_>) -> anyhow::Result<()> {
		Ok(())
	}

	/// Phase 3 (reorg): called after the phase-2 transaction commits
	/// successfully. Use this to clear any in-memory staging written in
	/// phase 2.
	///
	/// Only runs on successful commit; on rollback the staged state is
	/// preserved for retry.
	async fn on_reorg_committed(&self, _block_ref: BlockRef) {}

	/// Called when the mempool has been polled.
	///
	/// Contains a complete snapshot of all transaction IDs currently in the
	/// mempool (not a diff). This is called periodically and always immediately
	/// after a new block is added.
	async fn on_mempool_update(&self, mempool: &RawMempool) -> anyhow::Result<()>;
}

struct Process {
	block_index: BlockIndex,
	bitcoind: BitcoindClient,
	block_poll_interval: Duration,
}

impl Process {
	/// Runs the sync process loop.
	///
	/// This loop is responsible for keeping the server in sync with the blockchain:
	/// - Polls for new blocks every second and updates the block index
	/// - Polls the mempool immediately after a new blocks are found
	async fn run(mut self, rtmgr: RuntimeManager) -> anyhow::Result<()> {
		let _worker = rtmgr.spawn_critical("SyncManager");

		let mut block_interval = tokio::time::interval(self.block_poll_interval);
		block_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

		loop {
			tokio::select!{
				_ = block_interval.tick() => {
					match self.block_index.sync().await {
						// New block found: poll mempool to update tx statuses
						Ok(true) => {
							if let Err(e) = self.poll_mempool().await {
								error!("Error polling mempool: {}", e);
								// Back off to avoid overwhelming a struggling downstream system
								tokio::time::sleep(Duration::from_secs(10)).await;
							}
						},
						// Already in sync, nothing to do
						Ok(false) => {},
						Err(e) => {
							error!("Error syncing block index: {}", e);
							// Back off to avoid overwhelming a struggling downstream system
							tokio::time::sleep(Duration::from_secs(10)).await;
						}
					}
				},
				_ = rtmgr.shutdown_signal() => {
					info!("Shutdown signal received. Exiting SyncManager loop...");
					break;
				}
			}
		}

		info!("SyncManager loop terminated gracefully.");
		Ok(())
	}

	async fn poll_mempool(&mut self) -> anyhow::Result<()> {
		// We don't want false evictions.
		// You should only do this if you are sure that
		// all blocks are fully synced.
		self.block_index.sync().await?;

		let txids = self.bitcoind.get_raw_mempool().await?.0;
		let mempool = RawMempool {
			observed_at: chrono::Local::now(),
			txids,
		};

		let results = join_all(self.block_index.listeners.iter().map(|listener| {
			listener.on_mempool_update(&mempool)
		})).await;

		for result in results {
			if let Err(e) = result {
				bail!("Listener failed to process mempool update: {}", e);
			}
		}

		Ok(())
	}
}

pub struct SyncManager {
	chain_tip_rx: watch::Receiver<BlockRef>,
	sync_height_rx: watch::Receiver<BlockRef>,
}

impl SyncManager {
	pub async fn start<'a>(
		rtmgr: RuntimeManager,
		bitcoind: BitcoindClient,
		db: Db,
		listeners: Vec<Box<dyn ChainEventListener>>,
		birthday: BlockRef,
		block_poll_interval: Duration,
		block_table: BlockTable,
	) -> anyhow::Result<Self> {
		// Create the block index
		let block_index = BlockIndex::new(bitcoind.clone(), db, listeners, birthday, block_table).await
			.context("failed to create BlockIndex")?;
		let chain_tip_rx = block_index.chain_tip_watcher();
		let sync_height_rx = block_index.sync_height_watcher();


		// Create the process and start running it in a separate task
		let process = Process { block_index, bitcoind, block_poll_interval };
		tokio::spawn(process.run(rtmgr));

		Ok(SyncManager {
			chain_tip_rx,
			sync_height_rx,
		})
	}

	/// Fetches the current tip
	pub fn chain_tip(&self) -> BlockRef {
		self.chain_tip_rx.borrow().clone()
	}

	/// Fetches the current sync-height
	pub fn sync_height(&self) -> BlockRef {
		self.sync_height_rx.borrow().clone()
	}

	/// Get a watcher for the sync height.
	///
	/// The returned receiver can be used to track the sync height over time.
	pub fn sync_height_watcher(&self) -> watch::Receiver<BlockRef> {
		self.sync_height_rx.clone()
	}
}
