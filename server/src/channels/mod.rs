//! The channels subsystem: an embedded Lightning node making captaind the
//! counterparty of channels whose funding outputs live, unbroadcast,
//! inside VTXO exit chains.
//!
//! The node itself (assembly, event driver, designated channel type) is
//! the `bark-channels` crate; this module is
//! the captaind-native glue behind its collaborator seams: postgres-backed
//! persistence, the capture broadcaster, the chain feed, and the subsystem
//! lifecycle. The durable open state machine walks opening →
//! awaiting_upgrade → cosigned → registered → terminal off the node's
//! events, the upgrade cosign and the registration; the chain feed
//! withholds every funding confirmation until the release reconciler
//! feeds a registered channel's at its backing's real anchor; the
//! parent-exit watch answers unrolls through the generic watchman and
//! records resolutions the release is linearized against; foreclosed
//! channels turn terminal and are logically closed. The subsystem starts
//! DORMANT and activates only after full chain synchronization.

mod admission;
mod broadcaster;
mod config;
mod db_executor;
mod event;
mod node;
mod persist;
pub(crate) mod registration;
mod release;
mod watch;

pub use config::Config;
pub use db_executor::DbExecutor;
pub use persist::{ManagerStore, MonitorPersister};

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{bail, Context};
use bitcoin::block::Header as BlockHeader;
use bitcoin::{Block, Network, Transaction, Txid};
use bitcoind_async_client::Client as BitcoindClient;
use bitcoind_async_client::traits::Reader;

use lightning::chain::Confirm;

use bark_channels::node::Handles;
use bitcoin_ext::{BlockHeight, BlockRef, DEEPLY_CONFIRMED};

use crate::config::Postgres as PostgresConfig;
use crate::database::Db;
use crate::fee_estimator::FeeEstimator;
use crate::sync::{BlockData, ChainEventListener, RawMempool};
use crate::system::RuntimeManager;


/// How long a pre-cosign open may sit before it is reaped: its LDK side
/// closed, and its row removed once that close lands.
const PENDING_OPEN_MAX_AGE_SECS: i64 = 3600;

pub struct ChannelsSubsystem {
	config: Config,
	db: Db,
	handles: Handles,
	rtmgr: RuntimeManager,
	bitcoind: BitcoindClient,
	/// The peer listener's actually-bound address (the configured one may
	/// have port 0).
	bound_listen_address: SocketAddr,
	/// The best block this subsystem has announced to the node, if any:
	/// announcements must only ever move forward outside a reorg —
	/// re-delivered (cursor-overlap) blocks confirm transactions but never
	/// regress the view.
	announced_tip: Mutex<Option<BlockRef>>,
	/// Funding transactions the chain feed must NOT confirm to the node:
	/// every COSIGNED channel's bridge, until its registration feeds the
	/// confirmation — an unfiltered feed would walk a
	/// cosigned-but-unregistered channel to operational on a real bridge
	/// confirmation. Only admission may insert (and boot, from `cosigned`
	/// rows, before any replay): the bridge txid is authenticated there by
	/// the server's own reconstruction, whereas the funding txid a peer
	/// declares at `ChannelPending` is untrusted and filtering it would
	/// let a peer blind the node to arbitrary transactions.
	withheld_funding: Arc<Mutex<HashSet<Txid>>>,
	/// Bumped by every reorg: a release pass snapshots it and aborts if it
	/// moved — the reconciler and the reorg path are serialized on this
	/// generation, so a feed can never ride a header the reorg just
	/// invalidated.
	chain_generation: AtomicU64,
	/// Wakes the release reconciler: new blocks, fresh registrations, and
	/// boot all nudge; the pass itself re-derives its whole work list.
	release_nudge: tokio::sync::Notify,
	/// Serializes every chain-view mutation of the node: block delivery,
	/// the reorg withdrawal/backward-announce sequence, and the release
	/// feed's validate-and-feed critical section. `Confirm`'s ordering
	/// contract is over the WHOLE sequence of calls, so no two of these
	/// may interleave; the generation counter below is only the cheap
	/// abort signal for a queued release pass.
	chain_lock: tokio::sync::Mutex<()>,
	/// The unresolved parent-exit watches, in scanning shape (chains
	/// derived from the input VTXOs' own bytes). Synced from the rows per
	/// block; cleared on reorg.
	watch_cache: Mutex<std::collections::HashMap<ark::VtxoId, watch::WatchEntry>>,
	/// Every live channel VTXO's outpoint, mapped to (channel id, the
	/// bridge txid — its one sanctioned spender). A confirmed foreign
	/// spend forecloses the funding: the Ark-terminal transition.
	foreclosure_cache: Mutex<std::collections::HashMap<bitcoin::OutPoint, (String, Txid)>>,
	/// The bound-but-not-accepting peer socket, held between the dormant
	/// start and [`Self::activate`].
	pending_listener: Mutex<Option<tokio::net::TcpListener>>,
	/// A monotonic epoch bumped on EVERY chain-view change this subsystem
	/// applies — the end of both `on_block_added` and `on_reorg`, under
	/// `chain_lock`. A plain height would be blind to an equal-height
	/// reorg (branch A at H replaced by branch B at H); the epoch is a
	/// true change token. Admission and registration capture it before
	/// their chain screens and require it unchanged under `chain_lock` at
	/// commit, proving no scan (block OR reorg) intervened before their
	/// watch-row insert.
	scan_epoch: AtomicU64,
}

impl ChannelsSubsystem {
	/// Boots the node (fresh or restored), catches it up to the current
	/// chain, and starts its background event driver — but returns
	/// DORMANT: the peer socket is bound, not accepting, and no
	/// reconciler runs. The driver only replays server-local LDK events;
	/// nothing externally visible happens until [`Self::activate`], which
	/// the server calls after the sync manager has driven every chain
	/// listener (this one included) to the tip. The returned subsystem
	/// must be registered as a [`ChainEventListener`] before that drive.
	#[allow(clippy::too_many_arguments)] // a constructor taking exactly its collaborators
	pub async fn start(
		config: Config, rtmgr: RuntimeManager, db: Db, postgres_config: &PostgresConfig,
		fee_estimator: Arc<FeeEstimator>, network: Network, deep_tip: BlockRef,
		bitcoind: BitcoindClient, master_xpriv: &bitcoin::bip32::Xpriv,
		max_vtxo_exit_depth: u16,
	) -> anyhow::Result<Arc<Self>> {
		// The config-decrease guard: a depth bound below what any LIVE
		// channel's eventual downgrade needs strands it — no refresh
		// exists for a channel VTXO to buy depth back. Refuse to start;
		// the operator closes the channel first or restores the bound.
		anyhow::ensure!(
			max_vtxo_exit_depth >= 2,
			"channels require max_vtxo_exit_depth >= 2 (configured {})", max_vtxo_exit_depth,
		);
		{
			let rows = db.read(async |t| t.load_channel_states().await).await
				.context("loading channel rows for the depth guard")?;
			for row in rows {
				if !matches!(row.open_state.as_str(), "cosigned" | "registered") {
					continue;
				}
				let backing = row.backing_vtxo.as_deref()
					.context("live channel row without backing")?
					.parse::<ark::VtxoId>()
					.context("stored backing vtxo id")?;
				let vtxo = db.read(async |t| t.get_user_vtxo_by_id(backing).await).await
					.context("loading a live channel's backing vtxo")?;
				let needed = vtxo.vtxo.exit_depth()
					.checked_add(admission::SPLIT_HEADROOM)
					.context("depth arithmetic")?;
				anyhow::ensure!(
					needed <= max_vtxo_exit_depth,
					"max_vtxo_exit_depth {} strands live channel {} (backing depth {} needs \
					 {} through its closing downgrade): close the channel first or restore \
					 the bound",
					max_vtxo_exit_depth, row.channel_id, vtxo.vtxo.exit_depth(), needed,
				);
			}
		}

		let executor = DbExecutor::new(postgres_config)
			.context("building the channels persistence executor")?;
		let (handles, _broadcaster, logger) = node::load_or_build(
			&db, executor, rtmgr.clone(), fee_estimator, network, deep_tip, master_xpriv,
		).await.context("booting the channel node")?;

		// Bind the peer listener up front: a bind failure is a boot
		// failure, not a delayed runtime surprise. ACCEPTING does not
		// start here — it waits for [`Self::activate`], after the server
		// has driven every listener to the tip.
		let listener = tokio::net::TcpListener::bind(config.listen_address).await
			.with_context(|| {
				format!("binding the channels peer listener on {}", config.listen_address)
			})?;
		let bound_listen_address = listener.local_addr()
			.context("reading the bound channels listener address")?;

		// Every cosigned-or-later channel's bridge stays invisible to the
		// BLOCK feed forever: the release feeds the one sanctioned
		// confirmation directly, and a later real confirmation of the same
		// bridge in some other block must not re-confirm it (the ordering
		// LDK forbids). The set must exist before ANY block reaches the
		// node, so it is seeded from the rows first — and only from
		// cosigned/registered rows, whose funding txid the admission
		// authenticated (a pre-cosign row's txid is peer-declared).
		let withheld_funding = {
			let rows = db.read(async |t| t.load_channel_states().await).await
				.context("loading channel rows for the funding-confirmation filter")?;
			rows.iter()
				.filter(|row| {
					// Every authenticated post-cosign bridge, terminal
					// included: a crash before the terminal reconciliation
					// plus a replacement chain carrying the real bridge
					// must not re-confirm a synthetically confirmed
					// transaction under another header.
					matches!(row.open_state.as_str(), "cosigned" | "registered" | "terminal")
				})
				.filter_map(|row| row.funding_txid.as_deref())
				.map(|txid| txid.parse::<Txid>()
					.context("stored funding txid is not a txid"))
				.collect::<anyhow::Result<HashSet<Txid>>>()?
		};

		let subsystem = Arc::new(ChannelsSubsystem {
			config,
			db: db.clone(),
			handles,
			rtmgr: rtmgr.clone(),
			bitcoind: bitcoind.clone(),
			bound_listen_address,
			announced_tip: Mutex::new(None),
			withheld_funding: Arc::new(Mutex::new(withheld_funding)),
			chain_generation: AtomicU64::new(0),
			release_nudge: tokio::sync::Notify::new(),
			chain_lock: tokio::sync::Mutex::new(()),
			pending_listener: Mutex::new(None),
			scan_epoch: AtomicU64::new(0),
			watch_cache: Mutex::new(std::collections::HashMap::new()),
			foreclosure_cache: Mutex::new(std::collections::HashMap::new()),
		});

		// Catch the node up to the current chain: live sync only delivers
		// blocks the server's shared cursor has not processed, which says
		// nothing about what THIS node has seen — enabling the subsystem
		// on an established database, or restarting at an idle tip, would
		// otherwise leave it behind forever.
		let tip = bitcoind.get_block_count().await
			.context("fetching the chain tip for catch-up")? as BlockHeight;

		// FIRST withdraw every confirmation whose recorded block is no
		// longer canonical (reorged away while the node was down) —
		// including one above a since-shortened tip. Withdrawal must
		// precede replay: re-confirming a transaction in its new canonical
		// block while the old confirmation still stands is the one
		// ordering LDK forbids.
		async fn confirmation_stale(
			bitcoind: &BitcoindClient, tip: BlockHeight, conf_height: u32,
			recorded: bitcoin::BlockHash,
		) -> anyhow::Result<bool> {
			if conf_height as BlockHeight > tip {
				return Ok(true);
			}
			let canonical = bitcoind.get_block_hash(conf_height as u64).await
				.context("checking a recorded confirmation against the chain")?;
			Ok(canonical != recorded)
		}
		for (txid, conf_height, block_hash) in
			subsystem.handles.channel_manager.get_relevant_txids()
		{
			if let Some(recorded) = block_hash
				&& confirmation_stale(&bitcoind, tip, conf_height, recorded).await?
			{
				tracing::info!(
					"channels: {} confirmed in reorged-away block {}; unconfirming (manager)",
					txid, recorded,
				);
				subsystem.handles.channel_manager.transaction_unconfirmed(&txid);
			}
		}
		for (txid, conf_height, block_hash) in
			subsystem.handles.chain_monitor.get_relevant_txids()
		{
			if let Some(recorded) = block_hash
				&& confirmation_stale(&bitcoind, tip, conf_height, recorded).await?
			{
				tracing::info!(
					"channels: {} confirmed in reorged-away block {}; unconfirming (monitors)",
					txid, recorded,
				);
				subsystem.handles.chain_monitor.transaction_unconfirmed(&txid);
			}
		}

		// Replay the canonical chain, confirmations ONLY (announcing every
		// replayed height would regress whichever component was already
		// ahead — the manager and each monitor persist their views
		// independently). The window opens DEEPLY_CONFIRMED below the
		// node's own saved view (clamped to the current tip): reorg depth
		// is measured from the OLD tip, so an offline reorg within the
		// server's finality assumption forks no deeper than that, and a
		// withdrawn confirmation re-included anywhere on the replacement
		// branch is re-fed here. Anchoring the horizon to the CURRENT tip
		// instead would silently skip re-confirmations below the saved
		// view after a long downtime.
		let start_height = catch_up_start(subsystem.lowest_node_view(), tip);
		tracing::info!(
			"channels: catching up the node's chain view over heights {}..={}",
			start_height + 1, tip,
		);
		for height in (start_height + 1)..=tip {
			if height % 1000 == 0 {
				tracing::info!("channels: catch-up at height {} of {}", height, tip);
			}
			let hash = bitcoind.get_block_hash(height as u64).await
				.with_context(|| format!("fetching catch-up block hash at {}", height))?;
			let block = bitcoind.get_block(&hash).await
				.with_context(|| format!("fetching catch-up block at {}", height))?;
			subsystem.confirm_block_transactions(&block, height);
		}

		// One best-block announcement, at the tip.
		let tip_hash = bitcoind.get_block_hash(tip as u64).await
			.context("fetching the tip hash for catch-up")?;
		let tip_block = bitcoind.get_block(&tip_hash).await
			.context("fetching the tip block for catch-up")?;
		subsystem.announce_best_block(&tip_block.header, tip);
		tracing::info!(
			"channel node {} caught up to the chain at height {}",
			subsystem.handles.node_id, tip,
		);

		// The driver is the node's whole background life; it ends on
		// shutdown (Ok) or on a persistence failure, which is fatal for
		// the subsystem — a node that cannot persist must not keep
		// signing, so it takes the server down with it.
		let driver = bark_channels::driver::run(
			Arc::new(ManagerStore::new(db.clone())) as bark_channels::driver::ManagerStore,
			event::make_event_handler(subsystem.handles.channel_manager.clone(), db.clone()),
			subsystem.handles.channel_manager.clone(),
			subsystem.handles.chain_monitor.clone(),
			subsystem.handles.peer_manager.clone(),
			logger,
			rtmgr.shutdown_token(),
		);
		{
			let rtmgr = rtmgr.clone();
			tokio::spawn(async move {
				let _worker = rtmgr.spawn_critical("ChannelsDriver");
				match driver.await {
					Ok(()) => tracing::info!("channel node driver stopped (shutdown)"),
					Err(e) => {
						tracing::error!("channel node driver failed: {:#}; shutting down", e);
						rtmgr.shutdown();
					},
				}
			});
		}

		// The subsystem is DORMANT from here: the node follows the chain
		// and the driver replays server-local events, but nothing
		// externally visible runs — no peer acceptance, no release, no
		// latch clear — until [`Self::activate`], which the server calls
		// only after the sync manager has driven EVERY listener (this one
		// included) to the actual chain tip. Whatever happened while the
		// daemon was down is judged before anything can operate.
		*subsystem.pending_listener.lock().unwrap() = Some(listener);

		tracing::info!("channel node {} dormant, awaiting chain synchronization",
			subsystem.handles.node_id);
		Ok(subsystem)
	}

	/// Brings the subsystem LIVE — called by the server only once the
	/// sync manager has driven every chain listener to the actual tip, so
	/// every watch fact and foreclosure from the downtime is already
	/// judged. Order matters and each step is fail-closed:
	///
	/// 1. terminal channels are logically closed in LDK and VERIFIED gone
	///    from the manager — a peer must never reconnect to a channel
	///    whose row is terminal;
	/// 2. the release latches clear (boot re-feeds registered channels,
	///    idempotently);
	/// 3. the reconcilers start;
	/// 4. peer acceptance starts, and the startup event is emitted.
	pub async fn activate(self: &Arc<Self>) -> anyhow::Result<()> {
		use bitcoin::hashes::hex::DisplayHex;
		for attempt in 0.. {
			// The close and its verification run UNDER `chain_lock`, so no
			// block delivery mutates the manager between them — the close
			// is against a stable, fully-synced view (the barrier the
			// server awaited delivered the whole backlog). A channel that
			// turns terminal AFTER activation is the ordinary reactive
			// case the reconciler (spawned below) owns.
			let closed_all = {
				let _chain = self.chain_lock.lock().await;
				self.reconcile_terminal_channels().await
					.context("closing terminal channels at activation")?;
				let terminal = self.db.read(async |t| t.terminal_channels().await).await?;
				let live: std::collections::HashSet<String> = self.handles.channel_manager
					.list_channels()
					.into_iter()
					.map(|details| details.channel_id.0.as_hex().to_string())
					.collect();
				!terminal.iter().any(|row| live.contains(&row.channel_id))
			};
			if closed_all {
				break;
			}
			anyhow::ensure!(
				attempt < 5,
				"terminal channels did not leave the manager; refusing to activate",
			);
			tokio::time::sleep(std::time::Duration::from_millis(200)).await;
		}

		let cleared = self.db
			.write(async |t| t.clear_channel_confirmation_feed_marks().await)
			.await
			.context("clearing the release latches")?;
		if cleared > 0 {
			tracing::info!(
				"channels: re-feeding {} registered channel(s) after reload", cleared,
			);
		}

		{
			let subsystem = self.clone();
			let rtmgr = self.rtmgr.clone();
			tokio::spawn(async move {
				let _worker = rtmgr.spawn("ChannelsReleaseReconciler");
				loop {
					tokio::select! {
						_ = subsystem.release_nudge.notified() => {},
						_ = rtmgr.shutdown_signal() => break,
					}
					if let Err(e) = subsystem.reconcile_confirmation_feed().await {
						tracing::error!("channels: release reconcile failed: {:#}", e);
					}
					if let Err(e) = subsystem.reconcile_terminal_channels().await {
						tracing::error!("channels: terminal reconcile failed: {:#}", e);
					}
				}
			});
		}
		self.nudge_release();

		let listener = self.pending_listener.lock().unwrap().take()
			.context("activate called twice")?;
		self.spawn_peer_listener(listener);
		slog!(ChannelsSubsystemStarted,
			node_id: self.handles.node_id,
			listen_address: self.bound_listen_address,
		);
		Ok(())
	}

	/// The node's public identity.
	pub fn node_id(&self) -> bitcoin::secp256k1::PublicKey {
		self.handles.node_id
	}

	pub(crate) fn config(&self) -> &Config {
		&self.config
	}

	/// Where the peer listener actually accepts (resolves a configured
	/// port 0).
	pub fn bound_listen_address(&self) -> SocketAddr {
		self.bound_listen_address
	}

	/// The lowest best-block height any of the node's chain-following
	/// components has recorded — where catch-up must resume from. A fresh
	/// node reports its birth block; a restored one, wherever its manager
	/// and monitors stopped.
	fn lowest_node_view(&self) -> BlockHeight {
		let mut lowest = self.handles.channel_manager.current_best_block().height;
		for channel_id in self.handles.chain_monitor.list_monitors() {
			if let Ok(monitor) = self.handles.chain_monitor.get_monitor(channel_id) {
				lowest = lowest.min(monitor.current_best_block().height);
			}
		}
		lowest as BlockHeight
	}

	/// Confirms a block's transactions on both chain-following components.
	/// Valid for historical blocks (a confirmation at or below the current
	/// best is the supported historical-confirmation shape) and idempotent
	/// for re-fed ones.
	fn confirm_block_transactions(&self, block: &Block, height: BlockHeight) {
		let header = block.header;
		// LDK txdata positions are the transactions' indices within the
		// block (the coinbase is index 0 and is present in txdata); a
		// subset with original positions is valid, which is what makes
		// withholding work.
		let withheld = self.withheld_funding.lock().unwrap();
		let txdata: Vec<(usize, &Transaction)> = if withheld.is_empty() {
			block.txdata.iter().enumerate().collect()
		} else {
			block.txdata.iter().enumerate()
				.filter(|(_, tx)| !withheld.contains(&tx.compute_txid()))
				.collect()
		};
		drop(withheld);
		self.handles.channel_manager.transactions_confirmed(&header, &txdata, height);
		self.handles.chain_monitor.transactions_confirmed(&header, &txdata, height);
	}

	/// Wakes the release reconciler; cheap and coalescing.
	pub(crate) fn nudge_release(&self) {
		self.release_nudge.notify_one();
	}

	/// The current scan epoch (see [`Self::scan_epoch`]).
	pub(crate) fn scan_epoch(&self) -> u64 {
		self.scan_epoch.load(Ordering::SeqCst)
	}

	/// Serializes a caller's critical section against block delivery: a
	/// watch-row insert taken under this lock, having captured
	/// [`Self::scan_epoch`] before its chain screens and re-checked it
	/// unchanged under the lock, is guaranteed no scan (block or reorg)
	/// intervened between the screens and the insert.
	pub(crate) async fn lock_chain(&self) -> tokio::sync::MutexGuard<'_, ()> {
		self.chain_lock.lock().await
	}

	/// Adds a funding transaction to the withheld set (idempotent). Only
	/// admission calls this — with the bridge txid its own reconstruction
	/// authenticated, right where the cosign binds it — and only
	/// registration ever feeds the confirmation.
	pub(crate) fn withhold_funding_confirmations(&self, txid: Txid) {
		self.withheld_funding.lock().unwrap().insert(txid);
	}

	/// Announces a new best block to both components and records it. Only
	/// the reorg path may move the announcement backward.
	fn announce_best_block(&self, header: &BlockHeader, height: BlockHeight) {
		self.handles.channel_manager.best_block_updated(header, height);
		self.handles.chain_monitor.best_block_updated(header, height);
		*self.announced_tip.lock().unwrap() =
			Some(BlockRef { height, hash: header.block_hash() });
	}

	fn spawn_peer_listener(self: &Arc<Self>, listener: tokio::net::TcpListener) {
		let subsystem = self.clone();
		let rtmgr = self.rtmgr.clone();
		tokio::spawn(async move {
			let _worker = rtmgr.spawn("ChannelsPeerListener");
			loop {
				tokio::select! {
					accepted = listener.accept() => match accepted {
						Ok((stream, peer)) => {
							tracing::debug!("channels: inbound peer connection from {}", peer);
							let pm = subsystem.handles.peer_manager.clone();
							match stream.into_std() {
								Ok(stream) => {
									tokio::spawn(lightning_net_tokio::setup_inbound(pm, stream));
								},
								Err(e) => tracing::warn!(
									"channels: peer socket setup failed: {}", e,
								),
							}
						},
						Err(e) => {
							tracing::warn!("channels: accept failed: {}", e);
							// Persistent accept errors (fd exhaustion,
							// listener trouble) must not hot-spin.
							tokio::time::sleep(std::time::Duration::from_millis(250)).await;
						},
					},
					_ = rtmgr.shutdown_signal() => break,
				}
			}
		});
	}
}

/// Where catch-up replay starts: `DEEPLY_CONFIRMED` below the node's own
/// saved view, clamped to the current tip. Reorg depth is measured from
/// the OLD tip, so for any fork the finality assumption permits
/// (`F >= saved_view - DEEPLY_CONFIRMED`) replay begins no later than
/// `F + 1` and re-feeds every replacement-branch re-confirmation.
/// Anchoring to the CURRENT tip instead would silently skip
/// re-confirmations below the saved view after a long downtime.
fn catch_up_start(lowest_node_view: BlockHeight, tip: BlockHeight) -> BlockHeight {
	lowest_node_view.min(tip).saturating_sub(DEEPLY_CONFIRMED)
}

#[cfg(test)]
mod test {
	use super::*;

	#[test]
	fn catch_up_window_anchors_to_the_saved_view() {
		// Long downtime across an offline reorg: saved view 1000, fork at
		// 949, chain regrown to 1200. The window must open below the fork
		// (at 900) so a confirmation re-included at 950 is replayed —
		// anchoring to the current tip (min with 1200 - 100 = 1100) would
		// start at 1000 and skip it.
		assert_eq!(catch_up_start(1000, 1200), 900);

		// Short downtime: the window is the usual 100 blocks below the
		// node's view.
		assert_eq!(catch_up_start(1190, 1200), 1090);

		// A tip SHORTENED below the saved view clamps first, then backs
		// off the horizon.
		assert_eq!(catch_up_start(1000, 800), 700);

		// Near genesis: saturates to zero, no underflow.
		assert_eq!(catch_up_start(5, 5), 0);

		// Fresh node: its view IS the deep tip, giving a ~2x horizon
		// replay — cheap, and uniform with the restored case.
		assert_eq!(catch_up_start(1100, 1200), 1000);
	}
}

#[async_trait::async_trait]
impl ChainEventListener for Arc<ChannelsSubsystem> {
	async fn on_block_added(&self, block: &BlockData) -> anyhow::Result<()> {
		let _chain = self.chain_lock.lock().await;
		let height = block.block_ref.height;
		self.confirm_block_transactions(&block.block, height);

		// Once per block is a fine cadence for the hour-scale pending-open
		// timeout.
		event::reap_stale_opens(
			&self.handles.channel_manager, &self.db, PENDING_OPEN_MAX_AGE_SECS,
		).await;
		// A new block can confirm a pending anchor or clear a deferred
		// feed; the pass is cheap when the work list is empty.
		self.nudge_release();
		// The parent-exit watch pass: bookkeeping only (the response is
		// the watchman's); errors propagate so the block is re-delivered.
		self.process_parent_watches(block).await?;
		// Live sync can re-deliver blocks the catch-up already fed (the
		// shared cursor trails this node's view): confirmations above are
		// idempotent, but the best block must never move backward outside
		// a reorg.
		let advances = self.announced_tip.lock().unwrap()
			.map(|tip| height > tip.height)
			.unwrap_or(true);
		if advances {
			self.announce_best_block(&block.block.header, height);
		}
		// Every fact from this block is now applied; bump the scan epoch
		// LAST, under the still-held chain lock, so a reader that takes
		// the lock sees the new epoch only once the whole scan committed.
		self.scan_epoch.fetch_add(1, Ordering::SeqCst);
		Ok(())
	}

	async fn on_mempool_update(&self, _mempool: &RawMempool) -> anyhow::Result<()> {
		// The node's chain view is block-driven only.
		Ok(())
	}

	async fn on_reorg(&self, block_ref: BlockRef) -> anyhow::Result<()> {
		// Invalidate any queued release pass FIRST — even one waiting on
		// the chain lock re-checks the generation once it holds it — then
		// take the lock so the withdrawal/backward-announce sequence can
		// never interleave with a feed or a block delivery.
		self.chain_generation.fetch_add(1, Ordering::SeqCst);
		let _chain = self.chain_lock.lock().await;
		let fork_height = block_ref.height;

		// Resolve and VERIFY the fork anchor from the canonical chain
		// BEFORE mutating anything: a partially rolled-back node is worse
		// than a stopped one. A mismatch means the chain moved again while
		// this ran — transient; error out un-mutated and let the sync
		// manager re-deliver.
		let canonical = self.bitcoind.get_block_hash(fork_height as u64).await
			.context("fetching the reorg fork hash")?;
		if canonical != block_ref.hash {
			tracing::warn!(
				"channels: reorg fork at height {} no longer canonical ({} vs {}); retrying",
				fork_height, block_ref.hash, canonical,
			);
			bail!("reorg fork moved while handling it");
		}
		let header = self.bitcoind.get_block(&canonical).await
			.context("fetching the reorg fork block")?
			.header;

		// Withdraw confirmations recorded above the fork — each component
		// judged by its OWN recorded heights; the sync manager replays the
		// new chain's blocks through on_block_added next.
		for (txid, conf_height, _) in self.handles.channel_manager.get_relevant_txids() {
			if conf_height > fork_height {
				tracing::info!(
					"channels: reorg past height {} unconfirms {} (manager)", fork_height, txid,
				);
				self.handles.channel_manager.transaction_unconfirmed(&txid);
			}
		}
		for (txid, conf_height, _) in self.handles.chain_monitor.get_relevant_txids() {
			if conf_height > fork_height {
				tracing::info!(
					"channels: reorg past height {} unconfirms {} (monitors)", fork_height, txid,
				);
				self.handles.chain_monitor.transaction_unconfirmed(&txid);
			}
		}

		// The one sanctioned backward move of the announced view.
		self.announce_best_block(&header, fork_height);

		// Watch resolutions whose evidence block just vanished are live
		// duties again.
		self.reopen_parent_watches_above(fork_height as i32).await?;

		// A reorg is a chain-view change: bump the epoch so an in-flight
		// admission/registration that screened the old branch aborts.
		self.scan_epoch.fetch_add(1, Ordering::SeqCst);
		Ok(())
	}
}
