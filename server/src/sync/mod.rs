pub mod block_index;

pub use block_index::{BlockData, BlockIndex};

use std::time::Duration;

use anyhow::Context;
use bitcoin::Txid;
use chrono::{DateTime, Local};
use futures::future::join_all;
use tokio::sync::{mpsc, oneshot, watch};

use log::{error, info};

use bitcoin_ext::rpc::{BitcoinRpcClient, RpcApi};
use bitcoin_ext::BlockRef;

use crate::database::Db;
use crate::system::RuntimeManager;

/// A snapshot of the mempool at a given time.
#[derive(Debug, Clone)]
pub struct RawMempool {
	pub observed_at: DateTime<Local>,
	pub txids: Vec<Txid>,
}

/// A listener for blockchain events from the [`SyncManager`].
///
/// Implementers receive notifications about new blocks, chain reorganizations,
/// and mempool updates. All listener methods are called concurrently across
/// registered listeners.
///
/// # Error Handling
///
/// - [`on_block_added`](Self::on_block_added) and [`on_reorg`](Self::on_reorg):
///   Errors halt the sync loop, but it will retry on the next polling interval.
///   Implementers should error carefully.
/// - [`on_mempool_update`](Self::on_mempool_update): Errors are logged
///   and do not halt the sync loop.
///
/// # Idempotency
///
/// Due to restarts or temporary errors, the same block may be provided multiple
/// times via `on_block_added`. Implementations must handle this gracefully.
#[async_trait]
pub trait ChainEventListener: Send + Sync {
	/// Called when a new block has been added to the chain.
	///
	/// The block is guaranteed to be on the best chain at the time of the call.
	/// Blocks are always provided in exact height order.
	///
	/// **Note:** The same block may be delivered multiple times due to restarts
	/// or temporary errors. Implementations should be idempotent.
	async fn on_block_added(&self, block: &BlockData) -> anyhow::Result<()>;

	/// Called when a chain reorganization is detected.
	///
	/// The `block_ref` parameter is the last common ancestor between the old
	/// and new chains (the fork point). After this call, `block_ref` becomes
	/// the new tip, and subsequent `on_block_added` calls will provide the
	/// blocks on the new chain.
	///
	/// Reorgs can be of arbitrary depth. Implementations should roll back any
	/// state that depended on blocks after the fork point.
	async fn on_reorg(&self, block_ref: BlockRef) -> anyhow::Result<()>;

	/// Called when the mempool has been polled.
	///
	/// Contains a complete snapshot of all transaction IDs currently in the
	/// mempool (not a diff). This is called periodically and always immediately
	/// after a new block is added.
	async fn on_mempool_update(&self, mempool: &RawMempool) -> anyhow::Result<()>;
}

/// Commands that can be sent to the sync process.
enum SyncCommand {
	/// Request a block sync. Returns when sync is complete.
	SyncBlocks {
		response_tx: oneshot::Sender<anyhow::Result<()>>,
	},
	/// Request a mempool sync. Returns when sync is complete.
	SyncMempool {
		response_tx: oneshot::Sender<anyhow::Result<()>>,
	},
}

struct Process {
	block_index: BlockIndex,
	bitcoind: BitcoinRpcClient,
	command_rx: mpsc::Receiver<SyncCommand>,
	block_poll_interval: Duration,
	mempool_poll_interval: Duration,
}

impl Process {
	/// Runs the sync process loop.
	///
	/// This loop is responsible for keeping the server in sync with the blockchain:
	/// - Polls for new blocks at the configured block poll interval
	/// - Polls the mempool at the configured mempool poll interval
	/// - Additionally polls the mempool immediately after a new block is found
	/// - Handles sync commands from the SyncManager
	async fn run(mut self, rtmgr: RuntimeManager) -> anyhow::Result<()> {
		let _worker = rtmgr.spawn_critical("SyncManager");

		let mut block_interval = tokio::time::interval(self.block_poll_interval);
		block_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

		let mut mempool_interval = tokio::time::interval(self.mempool_poll_interval);
		mempool_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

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
				// Periodic mempool poll to catch new unconfirmed transactions
				_ = mempool_interval.tick() => {
					if let Err(e) = self.poll_mempool().await {
						error!("Error polling mempool: {}", e);
						// Back off to avoid overwhelming a struggling downstream system
						tokio::time::sleep(Duration::from_secs(10)).await;
					}
				},
				Some(cmd) = self.command_rx.recv() => {
					self.handle_command(cmd).await;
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

	async fn handle_command(&mut self, cmd: SyncCommand) {
		match cmd {
			SyncCommand::SyncBlocks { response_tx } => {
				let result = self.block_index.sync().await.map(|_| ());
				// Ignore send error - receiver may have dropped
				let _ = response_tx.send(result);
			},
			SyncCommand::SyncMempool { response_tx } => {
				let result = self.poll_mempool().await;
				// Ignore send error - receiver may have dropped
				let _ = response_tx.send(result);
			},
		}
	}

	async fn poll_mempool(&self) -> anyhow::Result<()> {
		let txids = self.bitcoind.get_raw_mempool()?;
		let mempool = RawMempool {
			observed_at: chrono::Local::now(),
			txids,
		};

		let results = join_all(self.block_index.listeners.iter().map(|listener| {
			listener.on_mempool_update(&mempool)
		})).await;

		for result in results {
			if let Err(e) = result {
				anyhow::bail!("Listener failed to process mempool update: {}", e);
			}
		}

		Ok(())
	}
}

pub struct SyncManager {
	command_tx: mpsc::Sender<SyncCommand>,
	tip_receiver: watch::Receiver<BlockRef>,
}

impl SyncManager {
	pub async fn start(
		rtmgr: RuntimeManager,
		bitcoind: BitcoinRpcClient,
		db: Db,
		listeners: Vec<Box<dyn ChainEventListener>>,
		birthday: BlockRef,
		block_poll_interval: Duration,
		mempool_poll_interval: Duration,
	) -> anyhow::Result<Self> {
		// Create the block index
		let block_index = BlockIndex::new(bitcoind.clone(), db, listeners, birthday).await
			.context("Failed to create BlockIndex")?;
		let tip_receiver = block_index.tip_receiver.clone();

		// Create the command channel
		let (command_tx, command_rx) = mpsc::channel(16);

		// Create the process and start running it in a separate task
		let process = Process { block_index, bitcoind, command_rx, block_poll_interval, mempool_poll_interval };
		tokio::spawn(process.run(rtmgr));

		Ok(SyncManager {
			command_tx,
			tip_receiver,
		})
	}

	/// Sync blocks from bitcoind. Returns when sync is complete.
	///
	/// Sends a sync request to the process and waits for completion.
	pub async fn sync_blocks(&self) -> anyhow::Result<()> {
		let (response_tx, response_rx) = oneshot::channel();
		self.command_tx.send(SyncCommand::SyncBlocks { response_tx }).await
			.map_err(|_| anyhow::anyhow!("SyncManager process has terminated"))?;
		response_rx.await
			.map_err(|_| anyhow::anyhow!("SyncManager process dropped the response channel"))?
	}

	/// Poll mempool and notify listeners. Returns when complete.
	///
	/// Sends a sync request to the process and waits for completion.
	pub async fn sync_mempool(&self) -> anyhow::Result<()> {
		let (response_tx, response_rx) = oneshot::channel();
		self.command_tx.send(SyncCommand::SyncMempool { response_tx }).await
			.map_err(|_| anyhow::anyhow!("SyncManager process has terminated"))?;
		response_rx.await
			.map_err(|_| anyhow::anyhow!("SyncManager process dropped the response channel"))?
	}

	/// Fetches the current tip
	pub fn tip(&self) -> BlockRef {
		self.tip_receiver.borrow().clone()
	}
}
