//! The wallet's embedded Lightning channel node.
//!
//! Ark channels run a real BOLT channel whose funding output is virtual
//! until someone exits: the node here is the client side of that channel,
//! assembled from the deployment-agnostic `bark-channels` crate with the
//! wallet's own seams — sqlite persistence ([`persist`]), a durable
//! broadcast queue instead of a network relay ([`broadcaster`]), and a
//! cached fee estimate refreshed on the daemon's sync cadence ([`fees`]).
//!
//! The node here is deliberately passive infrastructure: it persists and
//! reloads correctly, its driver runs under the daemon, and every event
//! with durability consequences is captured before it is acknowledged.
//! Opening a channel (and exiting one) build on top of it.

mod broadcaster;
mod fees;
pub mod persist;

pub use persist::{ChannelCloseEventRecord, ChannelNodeStore};

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context};
use bitcoin::consensus::encode::serialize as serialize_tx;
use bitcoin::hashes::hex::DisplayHex;
use bitcoin::secp256k1::rand;
use bitcoin::{FeeRate, Network};
use log::{debug, error, info, trace, warn};
use tokio_util::sync::CancellationToken;

use lightning::chain::BestBlock;
use lightning::events::bump_transaction::BumpTransactionEvent;
use lightning::events::{Event, ReplayEvent};
use lightning::ln::channelmanager::ChainParameters;
use lightning::sign::KeysManager;
use lightning::util::logger::{Logger, Record};

use bark_channels::node::{ChannelManager, Handles, NodeLogger, Seams};
use bitcoin_ext::BlockRef;

use crate::WalletSeed;

use self::broadcaster::QueueBroadcaster;
use self::fees::CachedFeeEstimator;
use self::persist::{
	encode_anchor_descriptor, encode_pending_htlcs, spendable_output_outpoint,
	NodeManagerStore, NodeMonitorPersist,
};

/// Forwards LDK's log records into the wallet's `log` facade.
struct LdkLogger;

impl Logger for LdkLogger {
	fn log(&self, record: Record) {
		use lightning::util::logger::Level;
		let module = record.module_path;
		let line = record.line;
		let args = record.args;
		match record.level {
			Level::Gossip | Level::Trace => {
				log::trace!(target: "ldk", "[{}:{}] {}", module, line, args)
			},
			Level::Debug => log::debug!(target: "ldk", "[{}:{}] {}", module, line, args),
			Level::Info => log::info!(target: "ldk", "[{}:{}] {}", module, line, args),
			Level::Warn => log::warn!(target: "ldk", "[{}:{}] {}", module, line, args),
			Level::Error => log::error!(target: "ldk", "[{}:{}] {}", module, line, args),
		}
	}
}

/// A `FundingGenerationReady` payload parked for its open action.
///
/// Ack-before-durable is deliberate here (the design note's event
/// ownership): a pre-funding channel is a remnant on re-entry — losing
/// this stash to a crash costs one establishment attempt, never money.
#[derive(Debug, Clone)]
pub(crate) struct PendingFunding {
	pub temporary_channel_id: lightning::ln::types::ChannelId,
	pub counterparty_node_id: bitcoin::secp256k1::PublicKey,
	pub value: bitcoin::Amount,
	pub output_script: bitcoin::ScriptBuf,
}

/// In-memory establishment state shared between the event handler (which
/// writes it) and the open action (which consumes it), keyed by
/// `user_channel_id`. Only the pre-funding half lives here —
/// `ChannelPending`'s payload is captured durably (the redeem script
/// exists only in that event).
#[derive(Default)]
struct EstablishmentStash {
	pending_funding: parking_lot::Mutex<HashMap<u128, PendingFunding>>,
	/// Opens whose `create_channel` happened in THIS process, mapped to
	/// the temporary channel id that call returned. A pre-funding channel
	/// found without its funding event and without this marker can only
	/// be a remnant from a previous run — its event is gone for good and
	/// the channel is closed rather than waited on. The id binds funding
	/// events to the attempt that created them: a late event from a
	/// closed earlier attempt must never fund a fresh channel.
	created_this_run:
		parking_lot::Mutex<HashMap<u128, lightning::ln::types::ChannelId>>,
}

/// The assembled channel node, living on the wallet for its lifetime.
///
/// Construction ([`ChannelNode::load_or_build`]) is passive: nothing runs
/// until the daemon starts [`ChannelNode::run_driver`], and the node stays
/// quiet with no channels and no peer connection.
pub struct ChannelNode {
	handles: Handles,
	store: Arc<dyn ChannelNodeStore>,
	fee_estimator: Arc<CachedFeeEstimator>,
	logger: NodeLogger,
	stash: Arc<EstablishmentStash>,
	/// True only while [`ChannelNode::run_driver`] is actually running —
	/// set on entry, cleared on return. An uncancelled stop token does
	/// NOT prove the driver runs (a freshly loaded node, or manual-sync
	/// mode where the daemon never spawns it, leaves it dormant), and a
	/// dormant driver persists no monitor events — so channel-exit
	/// progress must gate on THIS, not just the token.
	driver_running: Arc<std::sync::atomic::AtomicBool>,
	/// Cancelled to stop the driver — by daemon shutdown, or by a failed
	/// monitor/descriptor/close persist (the node fails closed rather
	/// than running over state that is not durably backed).
	stop: CancellationToken,
}

impl ChannelNode {
	/// Loads the node from persisted state, or builds a fresh one if this
	/// wallet never ran the subsystem before.
	///
	/// Reload is fail-fast (an undecodable blob panics inside
	/// `bark_channels::node::reload` — a fresh manager would silently drop
	/// the justice monitors) and the returned node is dormant either way.
	/// `tip` anchors a fresh build's chain view; a reload keeps the view
	/// its persisted state carries until [`ChannelNode::advance_chain_view`]
	/// re-establishes it — the caller MUST do that before the driver runs.
	/// A best-block advance is the complete catch-up for an open channel:
	/// its funding is virtual (the bridge never confirms on-chain outside
	/// an exit), so no on-chain transaction relevant to a monitor exists;
	/// the exit machinery performs the full on-chain reconcile when that
	/// stops being true.
	pub fn load_or_build(
		store: Arc<dyn ChannelNodeStore>, seed: &WalletSeed, network: Network, tip: BlockRef,
	) -> anyhow::Result<ChannelNode> {
		let stop = CancellationToken::new();
		let fee_estimator = Arc::new(CachedFeeEstimator::new(0));
		let logger: NodeLogger = Arc::new(LdkLogger);
		let seams = Seams {
			broadcaster: Arc::new(QueueBroadcaster::new(store.clone(), stop.clone())),
			fee_estimator: fee_estimator.clone(),
			logger: logger.clone(),
			persist: Arc::new(NodeMonitorPersist::new(store.clone(), stop.clone())),
		};

		// Same seed every boot; a FRESH starting time per instance, per
		// KeysManager's uniqueness contract — existing channels re-derive
		// their signers from their persisted channel_keys_id, independent
		// of this instance's time.
		let node_seed = seed.to_channel_node_seed();
		let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("post-epoch");
		let keys_manager =
			Arc::new(KeysManager::new(&node_seed, now.as_secs(), now.subsec_nanos(), false));

		let mut ephemeral_bytes = [0u8; 32];
		rand::Rng::fill(&mut rand::thread_rng(), &mut ephemeral_bytes[..]);

		// The client is always the channel funder, so the acceptor-side
		// minimum-depth knob never applies to it; 1 keeps the shared
		// config's invariant assertion satisfied.
		let user_config = bark_channels::config::base_user_config(1);

		let manager = store.load_channel_manager().context("loading channel manager")?;
		let monitors = store.load_channel_monitors().context("loading channel monitors")?;

		let handles = match manager {
			Some(manager_bytes) => {
				info!(
					"restoring channel node: {} monitors, manager blob of {} bytes",
					monitors.len(), manager_bytes.len(),
				);
				bark_channels::node::reload(
					seams,
					keys_manager,
					user_config,
					network,
					&manager_bytes,
					monitors.into_iter().map(|(_, bytes)| bytes),
					now.as_secs() as u32,
					&ephemeral_bytes,
				)
			},
			None => {
				if !monitors.is_empty() {
					// Monitors are written strictly before the manager ever
					// includes their channels; monitors WITHOUT any manager
					// blob means the manager's persistence was lost, and
					// running a fresh manager would drop the justice state
					// those monitors carry.
					bail!(
						"{} channel monitors persisted but no channel manager: refusing \
						to run a fresh node over existing justice state",
						monitors.len(),
					);
				}
				info!("building fresh channel node at {:?}", tip);
				bark_channels::node::build(
					seams,
					keys_manager,
					user_config,
					ChainParameters {
						network,
						best_block: BestBlock::new(tip.hash, tip.height),
					},
					now.as_secs() as u32,
					&ephemeral_bytes,
				)
			},
		};

		Ok(ChannelNode {
			handles, store, fee_estimator, logger, stop,
			stash: Arc::new(EstablishmentStash::default()),
			driver_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
		})
	}

	/// The wallet-side store the node persists through.
	pub(crate) fn store(&self) -> &Arc<dyn ChannelNodeStore> {
		&self.store
	}

	/// Whether the node currently has a BOLT transport to `peer`.
	pub(crate) fn is_peer_connected(&self, peer: &bitcoin::secp256k1::PublicKey) -> bool {
		self.handles.peer_manager.peer_by_node_id(peer).is_some()
	}

	/// Ensures a BOLT transport to `peer` exists, dialing `addresses`
	/// (each `host:port`) in order until one connects and completes the
	/// noise handshake. Idempotent when already connected.
	///
	/// A dial that does not complete — timeout or the node stopping — is
	/// actively torn down rather than abandoned: a half-established
	/// outbound socket left running can finish its handshake later and
	/// pin this node's identity at the counterparty while belonging to
	/// nothing.
	pub(crate) async fn ensure_peer_connected(
		&self, peer: bitcoin::secp256k1::PublicKey, addresses: &[String],
	) -> anyhow::Result<()> {
		if self.is_peer_connected(&peer) {
			return Ok(());
		}
		anyhow::ensure!(!self.stop.is_cancelled(), "the channel node is stopping");
		anyhow::ensure!(!addresses.is_empty(), "no channel addresses to dial");
		for address in addresses {
			let resolved = match tokio::net::lookup_host(address).await {
				Ok(resolved) => resolved,
				Err(e) => {
					warn!("resolving channel address {} failed: {}", address, e);
					continue;
				},
			};
			for socket_addr in resolved {
				let connected = lightning_net_tokio::connect_outbound(
					self.handles.peer_manager.clone(), peer, socket_addr,
				).await;
				if connected.is_none() {
					debug!("dialing {} at {} failed", peer, socket_addr);
					continue;
				}
				// The TCP connect succeeded; wait (bounded) for the noise
				// handshake to register the peer, giving up early when the
				// node is stopping.
				let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
				while tokio::time::Instant::now() < deadline && !self.stop.is_cancelled() {
					if self.is_peer_connected(&peer) {
						return Ok(());
					}
					tokio::time::sleep(Duration::from_millis(50)).await;
				}
				// No-op if the handshake never registered; kills the
				// connection if it registered between the last check and
				// now.
				self.handles.peer_manager.disconnect_by_node_id(peer);
				debug!("handshake with {} at {} abandoned", peer, socket_addr);
				if self.stop.is_cancelled() {
					anyhow::bail!("the channel node is stopping");
				}
			}
		}
		anyhow::bail!("could not establish a peer connection to {}", peer);
	}

	/// Severs every peer transport. The final sweep on the way down —
	/// the async background processor does not tear down transports, and
	/// a transport that outlives its node keeps answering pings, holding
	/// the counterparty's duplicate-connection guard against the node's
	/// next start.
	pub(crate) fn disconnect_peers(&self) {
		self.handles.peer_manager.disconnect_all_peers();
	}

	/// Starts a channel open toward `peer` for `amount`, keyed by the
	/// caller's `user_channel_id`. The negotiated funding script arrives
	/// via [`Self::pending_funding`].
	pub(crate) fn create_channel(
		&self, peer: bitcoin::secp256k1::PublicKey, amount: bitcoin::Amount,
		user_channel_id: u128,
	) -> anyhow::Result<()> {
		let temporary_channel_id = self.handles.channel_manager
			.create_channel(peer, amount.to_sat(), 0, user_channel_id, None, None)
			.map_err(|e| anyhow::anyhow!("create_channel failed: {:?}", e))?;
		// A superseded entry (a fresh attempt after a closed remnant)
		// deliberately overwrites: only the LATEST attempt's funding
		// event may be accepted.
		self.stash.created_this_run.lock().insert(user_channel_id, temporary_channel_id);
		Ok(())
	}

	/// The temporary channel id `create_channel` returned for the open in
	/// THIS process — `None` after a restart, where a pre-funding channel
	/// is a remnant whose funding event is gone for good.
	pub(crate) fn created_this_run(
		&self, user_channel_id: u128,
	) -> Option<lightning::ln::types::ChannelId> {
		self.stash.created_this_run.lock().get(&user_channel_id).copied()
	}

	/// The parked `FundingGenerationReady` payload for an open, if its
	/// event has arrived. A PEEK, never a take: consuming on observation
	/// would make re-driving the same establishment step diverge (first
	/// drive advances, a re-drive finds nothing and parks). The entry is
	/// discarded explicitly once the open no longer needs it.
	pub(crate) fn pending_funding(&self, user_channel_id: u128) -> Option<PendingFunding> {
		self.stash.pending_funding.lock().get(&user_channel_id).cloned()
	}

	/// Discards an open's parked funding payload — once the funding was
	/// handed to LDK (the payload is spent) or the event belongs to a
	/// superseded attempt. Idempotent.
	pub(crate) fn discard_pending_funding(&self, user_channel_id: u128) {
		self.stash.pending_funding.lock().remove(&user_channel_id);
	}

	/// The reloaded manager's view of an open, by the stable join key.
	pub(crate) fn channel_by_user_id(
		&self, user_channel_id: u128,
	) -> Option<lightning::ln::channel_state::ChannelDetails> {
		self.handles.channel_manager.list_channels().into_iter()
			.find(|c| c.user_channel_id == user_channel_id)
	}

	/// Feeds LDK the manually built funding transaction's outpoint; the
	/// establishment then proceeds to `ChannelPending`.
	pub(crate) fn funding_transaction_generated(
		&self, temporary_channel_id: lightning::ln::types::ChannelId,
		peer: bitcoin::secp256k1::PublicKey, funding_txid: bitcoin::Txid,
	) -> anyhow::Result<()> {
		self.handles.channel_manager
			.unsafe_manual_funding_transaction_generated(
				temporary_channel_id,
				peer,
				lightning::chain::transaction::OutPoint { txid: funding_txid, index: 0 },
			)
			.map_err(|e| anyhow::anyhow!("manual funding failed: {:?}", e))?;
		Ok(())
	}

	/// Abandons an establishment remnant (a channel that never reached
	/// its funding, found on re-entry): force-close is a local no-op
	/// on-chain for an unfunded channel.
	pub(crate) fn close_remnant(
		&self, channel_id: &lightning::ln::types::ChannelId,
		peer: &bitcoin::secp256k1::PublicKey, reason: &str,
	) {
		let _ = self.handles.channel_manager.force_close_broadcasting_latest_txn(
			channel_id, peer, reason.to_owned(),
		);
	}

	/// Snapshots every monitor's announced maturities into the durable
	/// expectation ledger. MUST run before any monitor best-block advance:
	/// the local monitor only matures an output — dropping its balance and
	/// enqueuing the `SpendableOutputs` event whose descriptor a later
	/// drain persists — when we feed it the crossing block, so a
	/// pre-advance snapshot observes every maturity at least once while its
	/// balance is still reported. Failing to persist a maturity is fatal:
	/// the exit would later mistake an unrecorded, matured-but-undrained
	/// output for an empty claim view and finalize before sweeping it, so
	/// the caller fails closed.
	fn snapshot_expected_maturities(&self) -> anyhow::Result<()> {
		use lightning::chain::channelmonitor::Balance;
		for channel_id in self.handles.chain_monitor.list_monitors() {
			let monitor = match self.handles.chain_monitor.get_monitor(channel_id) {
				Ok(monitor) => monitor,
				Err(()) => continue,
			};
			let chan_hex = channel_id.0.as_hex().to_string();
			for balance in monitor.get_claimable_balances() {
				if let Balance::ClaimableAwaitingConfirmations { amount_satoshis, .. } = balance {
					self.store().record_expected_maturity(&chan_hex, amount_satoshis)
						.context("recording an announced maturity")?;
				}
			}
		}
		Ok(())
	}

	/// Re-establishes the node's chain view at the current tip. Called
	/// after load (before the driver runs) and safe any time: a fresh
	/// build is already at the tip and the call no-ops.
	pub(crate) fn advance_chain_view(
		&self, tip_header: &bitcoin::block::Header, tip_height: u32,
	) -> anyhow::Result<()> {
		use lightning::chain::Confirm;
		self.snapshot_expected_maturities()?;
		self.handles.channel_manager.best_block_updated(tip_header, tip_height);
		self.handles.chain_monitor.best_block_updated(tip_header, tip_height);
		Ok(())
	}

	/// Whether a channel monitor exists for `channel_id` and watches the
	/// planned bridge funding output.
	pub(crate) fn monitor_watches(
		&self, channel_id: &lightning::ln::types::ChannelId, funding_txid: bitcoin::Txid,
	) -> bool {
		match self.handles.chain_monitor.get_monitor(*channel_id) {
			Ok(monitor) => {
				let txo = monitor.get_funding_txo();
				txo.txid == funding_txid && txo.index == 0
			},
			Err(()) => false,
		}
	}

	/// Feeds the node the signed bridge as a confirmation at its real
	/// anchor position, then advances the chain view to the tip. The
	/// synthetic `tx_index` is the persisted allocation; the headers are
	/// real chain headers — never backdated, never synthesized.
	pub(crate) fn feed_bridge_confirmation(
		&self, anchor_header: &bitcoin::block::Header, anchor_height: u32, tx_index: u32,
		signed_bridge: &bitcoin::Transaction, tip_header: &bitcoin::block::Header,
		tip_height: u32,
	) -> anyhow::Result<()> {
		use lightning::chain::Confirm;
		let txdata = [(tx_index as usize, signed_bridge)];
		self.handles.channel_manager
			.transactions_confirmed(anchor_header, &txdata, anchor_height);
		self.handles.chain_monitor
			.transactions_confirmed(anchor_header, &txdata, anchor_height);
		self.snapshot_expected_maturities()?;
		self.handles.channel_manager.best_block_updated(tip_header, tip_height);
		self.handles.chain_monitor.best_block_updated(tip_header, tip_height);
		Ok(())
	}

	/// The node's identity on the BOLT peer network.
	pub fn node_id(&self) -> bitcoin::secp256k1::PublicKey {
		self.handles.node_id
	}

	/// The token that stops the driver; cancelled internally when a
	/// monitor or descriptor/close persist fails (the node fails closed).
	pub fn stop_token(&self) -> CancellationToken {
		self.stop.clone()
	}

	/// Whether the node is healthy enough for a channel exit to progress:
	/// its driver is actually RUNNING (not merely constructed — a dormant
	/// node in manual-sync mode, or one whose driver crashed, persists no
	/// monitor events) AND it has not stopped itself over a failed
	/// persist. The exit's terminal accounting reads the
	/// descriptors/close events the driver durably captures, so a
	/// not-running or stopped node makes the exit fail closed (retryable)
	/// until a live driver is back.
	pub(crate) fn is_healthy(&self) -> bool {
		self.driver_running.load(std::sync::atomic::Ordering::SeqCst)
			&& !self.stop.is_cancelled()
	}

	/// Refreshes the cached fee estimate LDK reads; called from the
	/// daemon's sync tick with the chain source's regular-tier rate.
	pub fn update_fee_rate(&self, rate: FeeRate) {
		self.fee_estimator.update(rate.to_sat_per_kwu().try_into().unwrap_or(u32::MAX));
	}


	/// Runs the node's background driver (event processing, timer ticks,
	/// manager persistence) until [`Self::stop_token`] is cancelled.
	///
	/// Returns when the driver drains after cancellation. A driver that
	/// ends any other way — a manager-persistence error, any internal
	/// failure — cancels the token itself: the node's durable state can
	/// no longer be trusted to match its memory, so it must not be run
	/// again (the daemon's entry guard enforces that).
	pub async fn run_driver(&self) {
		use std::sync::atomic::Ordering;
		let handler = make_event_handler(
			self.store.clone(),
			self.handles.channel_manager.clone(),
			self.stop.clone(),
			self.stash.clone(),
		);
		let manager_store: bark_channels::driver::ManagerStore =
			Arc::new(NodeManagerStore::new(self.store.clone()));
		// Mark the driver live for the whole run: `is_healthy` — which
		// gates channel-exit progress — requires this, so an exit never
		// advances against a dormant node whose events nothing drains.
		self.driver_running.store(true, Ordering::SeqCst);
		let res = bark_channels::driver::run(
			manager_store,
			handler,
			self.handles.channel_manager.clone(),
			self.handles.chain_monitor.clone(),
			self.handles.peer_manager.clone(),
			self.logger.clone(),
			self.stop.clone(),
		).await;
		self.driver_running.store(false, Ordering::SeqCst);
		match res {
			Ok(()) => info!("channel node driver stopped"),
			Err(e) => {
				error!("channel node driver failed: {}; stopping the node", e);
				self.stop.cancel();
			},
		}
		// The async background processor does NOT tear down transports on
		// termination — that is the caller's job. Leaving them up would
		// hold the counterparty's duplicate-connection guard against the
		// next start of this same node.
		self.handles.peer_manager.disconnect_all_peers();
	}
}

/// The client's LDK event handler.
///
/// Durability-vs-acknowledgement rule per event (LDK does not redeliver an
/// acknowledged event): anything the node cannot reconstruct from its own
/// reloaded state is persisted BEFORE the handler returns `Ok`, and a
/// failed write replays the event instead — `ReplayEvent` re-delivers with
/// the whole queue blocked behind it, so replay is reserved for transient
/// local storage failures, never for peer-controlled input.
fn make_event_handler(
	store: Arc<dyn ChannelNodeStore>, channel_manager: Arc<ChannelManager>,
	stop: CancellationToken, stash: Arc<EstablishmentStash>,
) -> impl Fn(Event) -> Pin<Box<dyn Future<Output = Result<(), ReplayEvent>> + Send>>
	+ Send + Sync + use<>
{
	move |event| {
		let store = store.clone();
		let channel_manager = channel_manager.clone();
		let stop = stop.clone();
		let stash = stash.clone();
		Box::pin(async move {
			handle_event(&*store, &channel_manager, &stop, &stash, event).await
		})
	}
}

async fn handle_event(
	store: &dyn ChannelNodeStore, channel_manager: &ChannelManager, stop: &CancellationToken,
	stash: &EstablishmentStash, event: Event,
) -> Result<(), ReplayEvent> {
	match event {
		Event::OpenChannelRequest { temporary_channel_id, counterparty_node_id, .. } => {
			// The client only ever funds channels toward its server; an
			// inbound open has no place in the protocol and is refused
			// unconditionally.
			warn!(
				"refusing inbound channel open {} from {}: this node accepts no \
				inbound channels",
				temporary_channel_id, counterparty_node_id,
			);
			let _ = channel_manager.force_close_broadcasting_latest_txn(
				&temporary_channel_id,
				&counterparty_node_id,
				"inbound channels are not accepted".to_owned(),
			);
			Ok(())
		},

		Event::FundingGenerationReady {
			temporary_channel_id, counterparty_node_id, channel_value_satoshis,
			output_script, user_channel_id,
		} => {
			// Parked for the open action's polling; ack-before-durable is
			// safe (a pre-funding channel is a remnant on re-entry). The
			// temporary id binds the payload to the attempt that created
			// it — a late event from a closed attempt is discarded by the
			// consumer, never fed to a fresh channel.
			stash.pending_funding.lock().insert(user_channel_id, PendingFunding {
				temporary_channel_id,
				counterparty_node_id,
				value: bitcoin::Amount::from_sat(channel_value_satoshis),
				output_script,
			});
			Ok(())
		},

		Event::ChannelPending {
			channel_id, user_channel_id, funding_txo, funding_redeem_script, ..
		} => {
			// Captured durably BEFORE the ack: the funding redeem script
			// exists only in this event, and the open must adopt the
			// channel across a crash landing between this event and the
			// action's next checkpoint. A failed write replays (local
			// storage failure, never peer-controlled input).
			let establishment = crate::channels::persist::ChannelEstablishment {
				user_channel_id,
				channel_id: channel_id.0.as_hex().to_string(),
				funding_txid: funding_txo.txid,
				funding_vout: funding_txo.vout,
				funding_redeem_script: funding_redeem_script.map(|s| s.to_bytes()),
			};
			match store.upsert_channel_establishment(&establishment) {
				Ok(()) => Ok(()),
				Err(e) => {
					error!(
						"persisting establishment of channel {} failed: {:#}; replaying",
						establishment.channel_id, e,
					);
					Err(ReplayEvent())
				},
			}
		},

		Event::FundingTxBroadcastSafe { channel_id, counterparty_node_id, .. } => {
			// Deliberate no-op: the "funding tx" is the bridge, which is
			// unsigned at this moment and never LDK's to broadcast — the
			// open flow signs and registers it on the Ark layer, and only
			// an exit ever puts it on-chain.
			debug!(
				"channel {} with {}: funding broadcast-safe (no-op; the bridge is \
				not LDK's to broadcast)",
				channel_id, counterparty_node_id,
			);
			Ok(())
		},

		Event::SpendableOutputs { outputs, channel_id } => {
			// Persist-before-ack: the driver runs no LDK OutputSweeper and
			// this event never returns; the exit machinery sweeps from the
			// persisted rows.
			let channel_id = channel_id.map(|id| id.0.as_hex().to_string());
			for descriptor in outputs {
				let outpoint = spendable_output_outpoint(&descriptor);
				let bytes = lightning::util::ser::Writeable::encode(&descriptor);
				if let Err(e) = store.upsert_spendable_output(
					outpoint, &bytes, channel_id.as_deref(),
				) {
					error!(
						"persisting spendable output {} failed: {:#}; stopping the node",
						outpoint, e,
					);
					// Fail closed: LDK drops this output from the monitor's
					// claimable balances the moment it emits the event, so a
					// persistently-lost descriptor would let an exit reach
					// terminal without it. Stopping the node fails the exit
					// closed (its progress is health-gated) until recovery.
					stop.cancel();
					return Err(ReplayEvent());
				}
				info!("captured spendable channel output {}", outpoint);
			}
			Ok(())
		},

		Event::BumpTransaction(BumpTransactionEvent::ChannelClose {
			channel_id, counterparty_node_id, claim_id,
			package_target_feerate_sat_per_1000_weight, commitment_tx,
			commitment_tx_fee_satoshis, anchor_descriptor, pending_htlcs,
		}) => {
			// The capture's identities must be internally consistent
			// BEFORE anything durable happens: the commitment txid is
			// computed from the bytes (not trusted), and when a channel
			// record exists its counterparty must match the event's — a
			// mismatch is structural corruption, so the node fails closed
			// with the event unconsumed rather than persisting a lie.
			{
				let chan_hex = channel_id.0.as_hex().to_string();
				match store.get_channel_record(&chan_hex) {
					Ok(Some(record))
						if record.counterparty_node_id
							!= counterparty_node_id.to_string() =>
					{
						error!(
							"channel {}: close event names counterparty {} but the \
							record says {}; stopping the node",
							chan_hex, counterparty_node_id, record.counterparty_node_id,
						);
						stop.cancel();
						return Err(ReplayEvent());
					},
					Ok(_) => {},
					Err(e) => {
						error!(
							"loading channel record {} failed: {:#}; replaying",
							chan_hex, e,
						);
						return Err(ReplayEvent());
					},
				}
			}
			// The complete payload is captured durably before ack; the
			// exit machinery owns fee attachment and broadcast from there.
			// LDK may re-emit for the same claim with fresher fee figures:
			// the upsert is idempotent on the claim id, latest wins.
			let record = ChannelCloseEventRecord {
				claim_id: claim_id.0.as_hex().to_string(),
				channel_id: channel_id.0.as_hex().to_string(),
				counterparty_node_id: counterparty_node_id.to_string(),
				commitment_txid: commitment_tx.compute_txid(),
				commitment_tx: serialize_tx(&commitment_tx),
				package_target_feerate_sat_per_kwu: package_target_feerate_sat_per_1000_weight,
				commitment_fee_sat: commitment_tx_fee_satoshis,
				anchor_descriptor: encode_anchor_descriptor(&anchor_descriptor),
				pending_htlcs: encode_pending_htlcs(&pending_htlcs),
			};
			match store.upsert_channel_close_event(&record) {
				Ok(()) => {
					info!(
						"captured channel-close claim {} for channel {} (commitment {})",
						record.claim_id, record.channel_id, record.commitment_txid,
					);
					Ok(())
				},
				Err(e) => {
					error!(
						"persisting channel-close claim {} failed: {:#}; stopping the node",
						record.claim_id, e,
					);
					// Fail closed: the exit obtains its commitment from this
					// capture, so a persistently-lost one must not pass silently.
					stop.cancel();
					Err(ReplayEvent())
				},
			}
		},

		Event::BumpTransaction(other) => {
			// This deployment has no supported HTLC-resolution path (no
			// HTLC can exist — payments are refused on both sides), so an
			// HTLC-resolution bump should be impossible — but if one
			// arrives anyway it carries claim material this code cannot
			// persist, and acknowledging it would drop that material
			// forever. Fail closed: stop the node with the event unconsumed
			// (replay re-delivers it to a build that can handle it).
			error!(
				"unexpected bump-transaction event with no HTLCs live: {:?}; \
				stopping the node",
				other,
			);
			stop.cancel();
			Err(ReplayEvent())
		},

		Event::ChannelClosed { channel_id, counterparty_node_id, reason, .. } => {
			// A durable signal, never terminality: the close observation is
			// an idempotent first-wins upsert on the channel record. A
			// close for a channel with no record (an open refused or a
			// reaped remnant) is acknowledged as a no-op — there is nothing
			// to mark. A failed WRITE for a channel that has a record
			// replays: losing the observation would leave recovery blind to
			// the closure.
			info!(
				"channel {} with {:?} closed: {}",
				channel_id, counterparty_node_id, reason,
			);
			let chan_hex = channel_id.0.as_hex().to_string();
			// A close also retires the channel's establishment capture —
			// an adopt of a closed channel would only burn an attempt on
			// the server's refusal. Best-effort: a survivor is rejected by
			// the adopt path's live-manager binding anyway.
			if let Err(e) = store.delete_channel_establishment_by_channel_id(&chan_hex) {
				warn!(
					"clearing establishment capture of closed channel {} failed: {:#}",
					chan_hex, e,
				);
			}
			match store.get_channel_record(&chan_hex) {
				Ok(None) => Ok(()),
				Ok(Some(_)) => {
					match store.observe_channel_close(&chan_hex, &reason.to_string()) {
						Ok(()) => Ok(()),
						Err(e) => {
							error!(
								"recording close of channel {} failed: {:#}; replaying",
								chan_hex, e,
							);
							Err(ReplayEvent())
						},
					}
				},
				Err(e) => {
					error!(
						"loading channel record {} failed: {:#}; replaying", chan_hex, e,
					);
					Err(ReplayEvent())
				},
			}
		},

		Event::PaymentClaimable { payment_hash, .. } => {
			// Never claim: payments are not enabled, and holding a preimage
			// under deadline is exactly the race the client must not enter
			// unprepared.
			warn!("failing back inbound HTLC {} (payments not enabled)", payment_hash);
			channel_manager.fail_htlc_backwards(&payment_hash);
			Ok(())
		},

		other => {
			debug!("channel node event (no action): {:?}", other);
			Ok(())
		},
	}
}

/// The exit machine's driver over the embedded node — the implementation
/// of the exit crate's LDK-free seam. Durability lives in the exit state,
/// the channel record, and the node's durable queues; this type only
/// moves data between them and the live node.
pub(crate) struct NodeExitDriver {
	node: Arc<ChannelNode>,
	chain: Arc<crate::chain::ChainSource>,
	onchain: Option<Arc<tokio::sync::RwLock<dyn crate::onchain::OnchainWalletTrait>>>,
}

impl NodeExitDriver {
	/// The sweep destination: a fresh address from the on-chain wallet.
	async fn sweep_destination(&self) -> anyhow::Result<bitcoin::ScriptBuf> {
		let onchain = self.onchain.as_ref()
			.context("sweeping a channel exit requires an on-chain wallet")?;
		let address = onchain.write().await.address().await
			.context("deriving a sweep destination")?;
		Ok(address.script_pubkey())
	}
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl crate::exit::ChannelExitDriver for NodeExitDriver {
	async fn feed_confirmation(
		&self, _channel_id: &str, tx: &bitcoin::Transaction, header: bitcoin::block::Header,
		height: bitcoin_ext::BlockHeight, tx_index: u32,
	) -> anyhow::Result<()> {
		use lightning::chain::Confirm;
		let txdata = [(tx_index as usize, tx)];
		self.node.handles.channel_manager.transactions_confirmed(&header, &txdata, height);
		self.node.handles.chain_monitor.transactions_confirmed(&header, &txdata, height);
		Ok(())
	}

	async fn feed_unconfirmation(
		&self, _channel_id: &str, txid: bitcoin::Txid,
	) -> anyhow::Result<()> {
		use lightning::chain::Confirm;
		self.node.handles.channel_manager.transaction_unconfirmed(&txid);
		self.node.handles.chain_monitor.transaction_unconfirmed(&txid);
		Ok(())
	}

	async fn obtain_commitment(
		&self, channel_id: &str, _funding_txid: bitcoin::Txid,
	) -> anyhow::Result<Option<crate::exit::ObtainedCommitment>> {
		// The durable close-event capture is the commitment source: its
		// bytes came off the live monitor at emission time, never a
		// pre-close snapshot. (A counterparty commitment cannot currently
		// reach the chain — the server's broadcaster captures and never
		// relays — so `Theirs` stays structurally supported but
		// unobtainable here until a counterparty can actually broadcast.)
		let captures = self.node.store().channel_close_events(channel_id)
			.context("loading close-event captures")?;
		if let Some(capture) = captures.last() {
			let tx: bitcoin::Transaction =
				bitcoin::consensus::encode::deserialize(&capture.commitment_tx)
					.context("undecodable captured commitment")?;
			return Ok(Some(crate::exit::ObtainedCommitment::Ours(tx)));
		}

		// No capture yet: force-close (idempotent — LDK errors on an
		// already-closed channel, which we ignore) and wait for the
		// handler's durable capture.
		let record = self.node.store().get_channel_record(channel_id)?
			.context("no channel record for the exiting channel")?;
		let counterparty: bitcoin::secp256k1::PublicKey =
			record.counterparty_node_id.parse()
				.context("corrupt counterparty in the channel record")?;
		let ldk_channel_id = {
			let decoded = <Vec<u8> as bitcoin::hashes::hex::FromHex>::from_hex(channel_id)
				.ok().filter(|b| b.len() == 32)
				.context("corrupt channel id")?;
			let mut bytes = [0u8; 32];
			bytes.copy_from_slice(&decoded);
			lightning::ln::types::ChannelId(bytes)
		};
		match self.node.handles.channel_manager.force_close_broadcasting_latest_txn(
			&ldk_channel_id, &counterparty, "unilateral exit".to_owned(),
		) {
			Ok(()) => info!("channel {}: force-close initiated for the exit", channel_id),
			// The only benign refusal: LDK no longer knows the channel —
			// it already closed, and the monitor regenerates the bump
			// event (and with it the capture) after any restart, so
			// pending is eventually consistent.
			Err(lightning::util::errors::APIError::ChannelUnavailable { err }) => debug!(
				"channel {}: force-close says unavailable ({}); its close event \
				capture is pending",
				channel_id, err,
			),
			Err(e) => error!(
				"channel {}: force-close failed unexpectedly: {:?}; retrying next tick",
				channel_id, e,
			),
		}
		Ok(None)
	}

	async fn pump(
		&self, channel_id: &str, tip: bitcoin_ext::BlockHeight,
	) -> anyhow::Result<Vec<crate::exit::ChannelBroadcast>> {
		use lightning::chain::Confirm;

		// Keep the node's chain view current — sweep timers (CSV
		// maturities) only fire as the best block advances. Snapshot the
		// monitor's announced maturities into the durable expectation
		// ledger FIRST: the advance may mature an output, dropping its
		// balance and enqueuing a descriptor the terminal check cannot yet
		// see, so the ledger must capture it while it is still reported.
		let tip_ref = self.chain.tip_ref().await.context("chain tip")?;
		// Advance only when the tip has genuinely moved past the node's
		// current best block (and is not racing ahead of the exit's synced
		// view). The monitor matures outputs only on a real advance, so
		// snapshotting balances and re-feeding the header on every pump — the
		// daemon drives far more often than blocks are mined — is wasted work
		// that contends with the driver for the monitor lock.
		let current_best = self.node.handles.channel_manager.current_best_block().height;
		if tip_ref.height > current_best && tip_ref.height <= tip + 1 {
			let tip_header = self.chain.block(tip_ref.hash).await
				.context("fetching the tip block")?
				.context("tip block unknown to the chain source")?
				.header;
			self.node.snapshot_expected_maturities()?;
			self.node.handles.channel_manager.best_block_updated(&tip_header, tip_ref.height);
			self.node.handles.chain_monitor.best_block_updated(&tip_header, tip_ref.height);
		}
		// The monitor's events (SpendableOutputs, close bumps) are drained
		// and persisted solely by the node's background driver — the single
		// reliable owner. A synchronous drain here would silently no-op
		// under LDK's per-monitor `is_processing_pending_events` guard when
		// the driver holds it, so it is not attempted. The exit's terminal
		// accounting instead requires a persisted descriptor for every
		// maturity the ledger recorded (so an output that matured but whose
		// descriptor the driver has not yet persisted still blocks
		// terminal) and fails closed if the driver stopped over a persist
		// failure.

		// The current fee estimate governs both new sweeps and revisiting
		// abandoned ones (rates fell enough to retry).
		let feerate = self.node.fee_estimator.current_sat_per_kw();
		self.node.store().revisit_abandoned_spendable_outputs(channel_id, feerate)
			.context("revisiting abandoned outputs")?;

		// The channel's matured outputs: exactly ONE sweep attempt per
		// output, built through LDK's own spender (correct nSequence and
		// witness, fee paid from the swept value itself — no anchor, no
		// CPFP), persisted and returned verbatim on every later pump so
		// the exit re-broadcasts the SAME txid rather than a competing
		// one. An output that cannot cover its own claim fee is abandoned
		// (kept for audit, un-abandoned when rates fall); an immature CSV
		// just retries next tick. Sweeps are NOT the LDK broadcast queue's
		// business — that queue is LDK-originated transactions (the
		// force-closed commitment, latent justice), which the exit
		// obtains from the durable close capture, not the queue.
		let mut sweeps = Vec::new();
		for row in self.node.store().channel_spendable_outputs(channel_id)? {
			if row.abandoned {
				continue;
			}
			let descriptor = {
				use lightning::util::ser::Readable;
				let mut cursor = std::io::Cursor::new(row.descriptor.as_slice());
				match lightning::sign::SpendableOutputDescriptor::read(&mut cursor) {
					Ok(descriptor) => descriptor,
					Err(e) => {
						error!("undecodable spendable output {}: {:?}", row.outpoint, e);
						continue;
					},
				}
			};
			// The sweep's kind is the descriptor's own shape: our
			// commitment's delayed output, or our balance on a counterparty
			// commitment.
			let sweep_kind = match &descriptor {
				lightning::sign::SpendableOutputDescriptor::DelayedPaymentOutput(_) =>
					crate::exit::ChannelSweepKind::ToLocal,
				lightning::sign::SpendableOutputDescriptor::StaticPaymentOutput(_)
				| lightning::sign::SpendableOutputDescriptor::StaticOutput { .. } =>
					crate::exit::ChannelSweepKind::StaticPayment,
			};
			if let (Some(txid), Some(tx_bytes)) = (row.sweep_txid, &row.sweep_tx) {
				// The active attempt, returned verbatim.
				match bitcoin::consensus::encode::deserialize::<bitcoin::Transaction>(tx_bytes) {
					Ok(tx) => sweeps.push(crate::exit::ChannelBroadcast {
						txid, tx, sweep_kind,
					}),
					Err(e) => error!("undecodable stored sweep attempt {}: {}", txid, e),
				}
				continue;
			}
			// The uneconomical floor: a claim spends ~150 vB; an output
			// below its own claim fee cannot pay for itself standalone.
			let descriptor_value = match &descriptor {
				lightning::sign::SpendableOutputDescriptor::StaticOutput { output, .. } =>
					output.value,
				lightning::sign::SpendableOutputDescriptor::DelayedPaymentOutput(d) =>
					d.output.value,
				lightning::sign::SpendableOutputDescriptor::StaticPaymentOutput(d) =>
					d.output.value,
			};
			let claim_fee_sat = (feerate as u64) * 150 * 4 / 1000;
			if descriptor_value.to_sat() <= claim_fee_sat {
				info!(
					"channel {}: output {} ({}) cannot cover its claim fee at {} sat/kW; \
					abandoning until rates fall",
					channel_id, row.outpoint, descriptor_value, feerate,
				);
				self.node.store().mark_spendable_output_abandoned(row.outpoint, feerate)
					.context("abandoning an uneconomical output")?;
				continue;
			}
			use lightning::sign::OutputSpender;
			let destination = self.sweep_destination().await?;
			let sweep = self.node.handles.keys_manager.spend_spendable_outputs(
				&[&descriptor],
				Vec::new(),
				destination,
				feerate,
				None,
				&crate::SECP,
			);
			match sweep {
				Ok(tx) => {
					let txid = tx.compute_txid();
					let bytes = bitcoin::consensus::encode::serialize(&tx);
					// Persisted as the active attempt so a crash re-uses
					// the SAME transaction rather than deriving a
					// competing one at a fresh destination.
					//
					// The attempt is fixed at this feerate and rebroadcast
					// verbatim — there is no RBF/rebuild path, an accepted
					// residual: a `to_local` sweep spends the user's own
					// delayed output, which has no competing spender once
					// its CSV matures, so a stale-but-nonzero fee only
					// makes it confirm slowly, never lose funds.
					self.node.store().set_spendable_output_attempt(row.outpoint, txid, &bytes)
						.context("persisting the sweep attempt")?;
					debug!("channel {}: built sweep {} of {}", channel_id, txid, row.outpoint);
					sweeps.push(crate::exit::ChannelBroadcast {
						txid, tx, sweep_kind,
					});
				},
				Err(()) => {
					// Not yet mature at this height; retried next tick.
					trace!("channel {}: output {} not sweepable yet", channel_id, row.outpoint);
				},
			}
		}

		Ok(sweeps)
	}

	async fn healthy(&self) -> bool {
		self.node.is_healthy()
	}

	async fn reset_sweep_attempts(&self, channel_id: &str) -> anyhow::Result<()> {
		self.node.store().reset_spendable_output_attempts(channel_id)
	}

	async fn expected_maturity_count(&self, channel_id: &str) -> anyhow::Result<u64> {
		self.node.store().count_expected_maturities(channel_id)
	}

	async fn pending_claims(
		&self, channel_id: &str,
	) -> anyhow::Result<Vec<crate::exit::ChannelPendingClaim>> {
		use lightning::chain::channelmonitor::Balance;
		let ldk_channel_id = {
			let decoded = <Vec<u8> as bitcoin::hashes::hex::FromHex>::from_hex(channel_id)
				.ok().filter(|b| b.len() == 32)
				.context("corrupt channel id")?;
			let mut bytes = [0u8; 32];
			bytes.copy_from_slice(&decoded);
			lightning::ln::types::ChannelId(bytes)
		};
		// The union: the live monitor's view (opaque, no outpoint, but
		// self-clearing once its claim confirms) plus EVERY persisted
		// descriptor for the channel, each carrying its outpoint. The
		// monitor knows of a maturing output before any descriptor exists;
		// the descriptor outlives the monitor balance. Abandoned
		// descriptors are INCLUDED — "abandoned" suppresses sweep attempts
		// (see pump), never terminal accounting. Swept-ness is not read
		// here: the exit state subtracts descriptor outpoints its confirmed
		// sweeps spend, so the terminal decision rests only on durable
		// state, never a mutable swept flag.
		let mut claims = Vec::new();
		if let Ok(monitor) = self.node.handles.chain_monitor.get_monitor(ldk_channel_id) {
			claims.extend(monitor.get_claimable_balances().into_iter().map(|balance| {
				let claimable_height = match &balance {
					Balance::ClaimableAwaitingConfirmations {
						confirmation_height, ..
					} => Some(*confirmation_height),
					_ => None,
				};
				crate::exit::ChannelPendingClaim {
					amount: bitcoin::Amount::from_sat(balance.claimable_amount_satoshis()),
					claimable_height,
					outpoint: None,
				}
			}));
		}
		for row in self.node.store().channel_spendable_outputs(channel_id)? {
			claims.push(crate::exit::ChannelPendingClaim {
				amount: bitcoin::Amount::ZERO,
				claimable_height: None,
				outpoint: Some(row.outpoint),
			});
		}
		Ok(claims)
	}
}

/// A conservative per-transaction size allowance for exit CPFP children
/// (a P2A spend with a couple of wallet inputs and change).
const EXIT_CPFP_CHILD_VBYTES: u64 = 300;

impl crate::Wallet {
	/// The channel node, or an error naming the missing configuration.
	pub(crate) fn channel_node(&self) -> anyhow::Result<&Arc<ChannelNode>> {
		self.inner.channels.as_ref()
			.context("the channel node is not enabled on this wallet (no channel store)")
	}

	/// Opens an Ark channel of `amount` toward the server, upgrading
	/// exactly one spendable `pubkey` VTXO that covers it (refresh or
	/// consolidate first when none does). Returns once the open is
	/// created and driven to its first park; the daemon (or
	/// [`Self::sync_pending_channel_opens`]) drives it to readiness.
	pub async fn open_channel(
		&self, amount: bitcoin::Amount,
	) -> anyhow::Result<crate::actions::WalletActionId> {
		use crate::actions::channel_open::{channel_open_action_id, ChannelOpen, Progress};

		let node = self.channel_node()?;
		let (_srv, ark_info) = self.require_server().await?;

		// Discovery: every advertised piece must be present (PV-8's
		// client half) — a missing address list means the server cannot
		// be dialed, and a missing claim slack would force a local
		// default the admission may disagree with.
		anyhow::ensure!(ark_info.supports_channels, "the server does not support channels");
		let server_node_id = ark_info.channel_node_id
			.context("the server advertises no channel node id")?;
		anyhow::ensure!(
			!ark_info.channel_addresses.is_empty(),
			"the server advertises no channel addresses",
		);
		let claim_slack = ark_info.channel_claim_slack
			.context("the server advertises no channel claim slack")?;

		// Exactly one input covering the amount: the smallest spendable
		// `pubkey` VTXO that does.
		let input = self.spendable_vtxos().await?
			.into_iter()
			.filter(|v| matches!(v.vtxo.policy(), ark::VtxoPolicy::Pubkey(..)))
			.filter(|v| v.vtxo.amount() >= amount)
			.min_by_key(|v| v.vtxo.amount())
			.context(
				"no single spendable VTXO covers the channel amount; refresh or \
				consolidate first",
			)?;
		let input = self.get_full_vtxo(input.vtxo.id()).await?;

		// Open-time checks, mirrored from admission so an honest client
		// never burns a refusal.
		anyhow::ensure!(
			input.exit_delta() == ark_info.vtxo_exit_delta,
			"the input's exit delta {} drifted from the server's {}; refresh first",
			input.exit_delta(), ark_info.vtxo_exit_delta,
		);
		let change_amount = input.amount() - amount;
		anyhow::ensure!(
			change_amount == bitcoin::Amount::ZERO || change_amount >= bitcoin_ext::P2TR_DUST,
			"the channel amount leaves dust change {} from input {}; pick another amount",
			change_amount, input.amount(),
		);
		let use_checkpoint = change_amount != bitcoin::Amount::ZERO;
		let depth_cost: u16 = if use_checkpoint { 2 } else { 1 };
		let max_depth = ark_info.max_vtxo_exit_depth;
		anyhow::ensure!(
			input.exit_depth() + depth_cost <= max_depth.saturating_sub(2),
			"the input's exit depth {} leaves no headroom for the upgrade (+{}) and a \
			later close (+2) under the server's maximum {}; refresh first",
			input.exit_depth(), depth_cost, max_depth,
		);
		let tip = self.inner.chain.tip().await?;
		let runway_floor = max_depth as u32 + input.exit_delta() as u32 + claim_slack as u32;
		anyhow::ensure!(
			input.expiry_height() > tip + runway_floor,
			"the input expires at {} which leaves less than the required {} blocks of \
			runway past tip {}; refresh first",
			input.expiry_height(), runway_floor, tip,
		);
		self.check_channel_exit_reserve(max_depth).await?;

		// The deterministic plan.
		let user_channel_id: u128 = rand::random();
		let change_key_index = if use_checkpoint {
			let (change_keypair, change_key_index) = self.peek_next_keypair().await
				.context("deriving the change key")?;
			self.inner.db.store_vtxo_key(change_key_index, change_keypair.public_key()).await
				.context("storing the change key")?;
			Some(change_key_index)
		} else {
			None
		};
		let action = ChannelOpen {
			id: channel_open_action_id(user_channel_id),
			user_channel_id,
			input_vtxo_id: input.id(),
			amount,
			change_key_index,
			use_checkpoint,
			server_node_id,
			pinned_max_vtxo_exit_depth: max_depth,
			pinned_claim_slack: claim_slack,
			progress: Progress::Establishing,
		};

		// Lock + initial checkpoint atomically: no window where either
		// half is visible without the other.
		node.store().create_channel_open_action(input.id(), &action.clone().into())
			.context("creating the channel open")?;
		let id = action.id();
		self.drive_action(action, crate::actions::DriveMode::UntilParkOrDone).await?;
		Ok(id)
	}

	/// The on-chain reserve check for the unilateral exit's CPFP work.
	///
	/// Necessary, not sufficient: nothing earmarks the balance afterward;
	/// the exit's own stall-and-resume loop is the backstop. `0`
	/// configured disables the check.
	pub(crate) async fn check_channel_exit_reserve(
		&self, max_exit_depth: u16,
	) -> anyhow::Result<()> {
		let required = match self.config().channel_open_exit_reserve_sat {
			Some(sat) => bitcoin::Amount::from_sat(sat),
			None => {
				// Conservative estimate: one CPFP child per exit level,
				// plus the bridge and the commitment, doubled as a
				// sweep-family headroom multiplier.
				let fee_rate = self.inner.chain.fee_rates().await.regular;
				let vbytes = EXIT_CPFP_CHILD_VBYTES * (max_exit_depth as u64 + 2) * 2;
				fee_rate.fee_vb(vbytes).context("reserve estimate overflow")?
			},
		};
		if required == bitcoin::Amount::ZERO {
			return Ok(());
		}
		let onchain = self.inner.onchain.as_ref().context(
			"a channel open requires an on-chain wallet to fund the unilateral \
			exit's fee bumps (or channel_open_exit_reserve_sat = 0 to override)",
		)?;
		let balance = onchain.read().await.balance().await;
		anyhow::ensure!(
			balance >= required,
			"the on-chain balance {} is below the {} reserve the unilateral exit's \
			fee bumps need (channel_open_exit_reserve_sat overrides)",
			balance, required,
		);
		Ok(())
	}

	/// Returns every in-progress channel open checkpoint.
	pub async fn channel_opens_in_progress(
		&self,
	) -> anyhow::Result<Vec<crate::actions::channel_open::ChannelOpen>> {
		Ok(self.inner.db.get_all_wallet_action_checkpoints().await?
			.into_iter()
			.filter_map(|cp| cp.into_channel_open())
			.collect())
	}

	/// Every persisted channel record.
	pub fn channel_records(&self) -> anyhow::Result<Vec<persist::ChannelRecord>> {
		self.channel_node()?.store().list_channel_records()
	}

	/// Whether the channel is usable at the BOLT layer right now (both
	/// sides exchanged `channel_ready` and the peer is connected).
	pub fn channel_is_usable(&self, channel_id_hex: &str) -> anyhow::Result<bool> {
		let node = self.channel_node()?;
		let record = node.store().get_channel_record(channel_id_hex)?
			.context("no such channel")?;
		// Usability is gated by the wallet's own record, not LDK's view
		// alone: LDK completes the channel_ready exchange asynchronously
		// the moment the sanctioned confirmation feed lands, but the
		// channel is released for use only once the open flow observes
		// that readiness and flips the record. Until then the wallet
		// treats the channel as not yet usable, however far LDK got.
		if record.state != persist::ChannelRecordState::Ready {
			return Ok(false);
		}
		Ok(node.channel_by_user_id(record.user_channel_id)
			.map(|details| details.is_usable)
			.unwrap_or(false))
	}

	/// Drives every in-progress channel open forward by one step or to
	/// its next park; the daemon's sync task re-drives opens with no new
	/// loop.
	pub async fn sync_pending_channel_opens(&self) -> anyhow::Result<()> {
		let pending = self.channel_opens_in_progress().await?;
		if pending.is_empty() {
			return Ok(());
		}
		info!("Syncing {} pending channel opens", pending.len());
		for open in pending {
			let id = open.id();
			if let Err(e) = self
				.drive_action(open, crate::actions::DriveMode::UntilParkOrDone)
				.await
			{
				warn!("Failed to sync channel open {}: {:#}", id, e);
			}
		}
		Ok(())
	}

	/// Feeds the node the record's signed bridge as a confirmation at
	/// the backing VTXO's real chain-anchor height (allocating the
	/// synthetic position first, persisted before the node ever sees
	/// it), then advances the node to the tip. Level-triggered and
	/// idempotent: same-position re-feeds are safe, so callers re-run
	/// this until the manager reports readiness.
	pub(crate) async fn feed_channel_confirmation(
		&self, record: &persist::ChannelRecord,
	) -> anyhow::Result<()> {
		use ark::ProtocolEncoding;
		let node = self.channel_node()?;
		let chan_hex = &record.channel_id;

		let backing = <ark::Vtxo<ark::vtxo::Full>>::deserialize(&record.backing_vtxo)
			.context("undecodable backing VTXO in the record")?;
		let anchor_txid = backing.chain_anchor().txid;
		let anchor = self.inner.chain.tx_status(anchor_txid).await
			.context("chain-anchor status")?;
		let anchor_block = match anchor {
			bitcoin_ext::TxStatus::Confirmed(block_ref) => block_ref,
			status => anyhow::bail!(
				"the backing VTXO's chain anchor {} is not confirmed ({:?})",
				anchor_txid, status,
			),
		};

		// The synthetic position: deterministic from the bridge txid into
		// the [floor, 2^24) band, persisted before the node sees it,
		// linear probing on collision.
		let (height, tx_index) = match record.scid {
			Some(scid) => scid,
			None => {
				use bitcoin::hashes::Hash;
				let txid_bytes: [u8; 4] =
					record.funding_txid.to_byte_array()[0..4].try_into().unwrap();
				let band = crate::actions::channel_open::SCID_TX_INDEX_BOUND
					- crate::actions::channel_open::SCID_TX_INDEX_FLOOR;
				let mut candidate = crate::actions::channel_open::SCID_TX_INDEX_FLOOR
					+ (u32::from_be_bytes(txid_bytes) % band);
				loop {
					if node.store()
						.allocate_channel_scid(chan_hex, anchor_block.height, candidate)
						.context("allocating the synthetic position")?
					{
						break (anchor_block.height, candidate);
					}
					candidate = crate::actions::channel_open::SCID_TX_INDEX_FLOOR
						+ ((candidate - crate::actions::channel_open::SCID_TX_INDEX_FLOOR + 1)
							% band);
				}
			},
		};

		let mut bridge: bitcoin::Transaction =
			bitcoin::consensus::encode::deserialize(&record.bridge_tx)
				.context("undecodable bridge in the record")?;
		bridge.input[0].witness.push(&record.bridge_signature);

		let anchor_header = self.inner.chain.block(anchor_block.hash).await
			.context("fetching the anchor block")?
			.context("anchor block unknown to the chain source")?
			.header;
		let tip = self.inner.chain.tip_ref().await.context("chain tip")?;
		let tip_header = self.inner.chain.block(tip.hash).await
			.context("fetching the tip block")?
			.context("tip block unknown to the chain source")?
			.header;
		node.feed_bridge_confirmation(
			&anchor_header, height, tx_index, &bridge, &tip_header, tip.height,
		).context("feeding the bridge confirmation")?;
		node.store().mark_channel_confirmation_fed(chan_hex)
			.context("marking the confirmation fed")?;
		info!(
			"channel {}: fed the bridge at {}:{} (anchor height {})",
			chan_hex, height, tx_index, anchor_block.height,
		);
		Ok(())
	}

	/// Re-feeds any registered/ready channel whose reloaded manager view
	/// lacks the virtual confirmation — the recovery for a crash landing
	/// after the record advanced but before the driver persisted the
	/// manager (including after the open action is already gone).
	pub(crate) async fn reconcile_channel_feeds(&self) -> anyhow::Result<()> {
		let Some(node) = self.inner.channels.as_ref() else {
			return Ok(());
		};
		for record in node.store().list_channel_records()? {
			match record.state {
				persist::ChannelRecordState::Registered
					| persist::ChannelRecordState::Ready => {},
				_ => continue,
			}
			match node.channel_by_user_id(record.user_channel_id) {
				Some(details) if details.is_channel_ready => {},
				Some(_) => {
					if let Err(e) = self.feed_channel_confirmation(&record).await {
						warn!(
							"re-feeding channel {} failed: {:#}", record.channel_id, e,
						);
					}
				},
				None => {
					// A registered channel the manager does not know is a
					// serious inconsistency; the exit machinery owns any
					// recovery beyond visibility.
					error!(
						"channel {} is {} but the node does not know it",
						record.channel_id, record.state.as_str(),
					);
				},
			}
		}
		Ok(())
	}

	/// The recovery half of the exit's terminal bookkeeping: a crash
	/// landing after `ChannelClaimed` persisted but before the record and
	/// movement flipped leaves an `exiting` record whose exit entry is
	/// terminal — and terminal entries never reload into live tracking,
	/// so nothing would ever finish them. Level-triggered from the
	/// records instead: re-run every tick until both flip.
	pub(crate) async fn reconcile_channel_exits(&self) -> anyhow::Result<()> {
		let Some(node) = self.inner.channels.as_ref() else {
			return Ok(());
		};
		for record in node.store().list_channel_records()? {
			// Both halves are level-triggered: an `exiting` record with a
			// terminal entry still needs closing, and a `closed` record
			// may still carry a pending movement (a crash between the two
			// flips in either reconcile).
			if record.state != persist::ChannelRecordState::Exiting
				&& record.state != persist::ChannelRecordState::Closed
			{
				continue;
			}
			let Some(entry) =
				self.inner.db.get_exit_vtxo_entry(&record.backing_vtxo_id).await?
			else {
				continue;
			};
			let crate::exit::ExitState::ChannelClaimed(state) = &entry.state else {
				continue;
			};
			info!(
				"channel {}: its exit is terminal but the record is still exiting; 				closing it",
				record.channel_id,
			);
			if record.state == persist::ChannelRecordState::Exiting {
				node.store().set_channel_record_state(
					&record.channel_id,
					&[persist::ChannelRecordState::Exiting],
					persist::ChannelRecordState::Closed,
				)?;
			}
			if let Some(movement_id) = entry.movement_id {
				let movement = self.inner.db.get_movement_by_id(movement_id).await?;
				if movement.status == crate::movement::MovementStatus::Pending {
					let update = crate::movement::update::MovementUpdate::new()
						.effective_balance(
							bitcoin::SignedAmount::from_sat(state.claimed_sat as i64),
						);
					self.inner.movements.finish_movement_with_update(
						movement_id,
						crate::movement::MovementStatus::Successful,
						update,
					).await?;
				}
			}
		}
		Ok(())
	}

	/// The deadline trigger: any `ready` channel whose remaining lifetime
	/// reaches the exit-possibility floor (pinned at open: max exit depth
	/// + exit delta + claim slack) plus the wallet's expiry lead starts
	/// its unilateral exit — waiting longer risks consuming the
	/// bridge-confirmation budget and losing the whole VTXO. Until the
	/// cooperative close exists this is the only rung; it becomes the
	/// fall-through once one does.
	pub async fn maintain_channel_deadlines(&self) -> anyhow::Result<()> {
		let Some(node) = self.inner.channels.as_ref() else {
			return Ok(());
		};
		let records = node.store().list_channel_records()?;
		if records.is_empty() {
			return Ok(());
		}
		let tip = self.inner.chain.tip().await?;
		let lead = self.config().vtxo_refresh_expiry_threshold;
		for record in records {
			if record.state != persist::ChannelRecordState::Ready {
				continue;
			}
			let floor = record.pinned_max_vtxo_exit_depth as u32
				+ record.pinned_exit_delta as u32
				+ record.pinned_claim_slack as u32;
			if record.expiry_height.saturating_sub(tip) <= floor + lead {
				warn!(
					"channel {} expires at {} (tip {}, floor {} + lead {}); starting 					its unilateral exit",
					record.channel_id, record.expiry_height, tip, floor, lead,
				);
				if let Err(e) = self.start_channel_exit(&record.channel_id).await {
					warn!(
						"deadline exit of channel {} failed (retried next tick): {:#}",
						record.channel_id, e,
					);
				}
			}
		}
		Ok(())
	}

	/// Starts the unilateral exit of a channel: the whole off-chain scope
	/// unrolls on-chain — genesis chain, then (after the exit delta) the
	/// bridge, then a commitment and its sweeps. The record must be
	/// `ready`; the initiation is atomic (record flip + exit entry +
	/// movement) and a retry reuses the existing exit.
	///
	/// The exit-fee check warns rather than refuses — an exit must never
	/// be blocked on a warning; an underfunded exit stalls and resumes
	/// when funds appear.
	pub async fn start_channel_exit(&self, channel_id: &str) -> anyhow::Result<()> {
		use ark::ProtocolEncoding;
		let node = self.channel_node()?;
		let record = node.store().get_channel_record(channel_id)?
			.context("no such channel")?;

		if let Err(e) = self.check_channel_exit_reserve(record.pinned_max_vtxo_exit_depth).await {
			warn!(
				"starting the exit of channel {} with an underfunded fee reserve 				(it will stall until funds appear): {:#}",
				channel_id, e,
			);
		}

		// The payload is the record, reshaped for the exit machine; the
		// pinned delta must match the bridge bytes it gates.
		let bridge: bitcoin::Transaction =
			bitcoin::consensus::encode::deserialize(&record.bridge_tx)
				.context("undecodable bridge in the channel record")?;
		anyhow::ensure!(
			bridge.input[0].sequence
				== bitcoin::Sequence::from_height(record.pinned_exit_delta),
			"the record's pinned exit delta {} does not match the bridge input sequence {}",
			record.pinned_exit_delta, bridge.input[0].sequence,
		);
		let backing = <ark::Vtxo<ark::vtxo::Full>>::deserialize(&record.backing_vtxo)
			.context("undecodable backing VTXO in the channel record")?;
		let payload = crate::exit::ChannelExitPayload {
			channel_id: record.channel_id.clone(),
			pinned_exit_delta: record.pinned_exit_delta,
			bridge_tx: record.bridge_tx.clone(),
			bridge_signature: record.bridge_signature.clone(),
			signed_chain: vec![record.backing_vtxo.clone()],
			vtxo: record.backing_vtxo.clone(),
			cooperative_close: None,
		};

		let tip = self.inner.chain.tip().await?;
		let entry = crate::persist::models::StoredExit {
			vtxo_id: backing.id(),
			state: crate::exit::ExitState::new_start(tip),
			history: vec![],
			movement_id: None,
			channel_data: Some(payload),
		};

		// The compound initiation and the adoption into live tracking both
		// run under the exit write lock, so a concurrent generic
		// cancellation cannot act on the exit between its creation and its
		// adoption (the start/cancel TOCTOU).
		let store = node.store().clone();
		let channel_id_owned = channel_id.to_owned();
		let backing_id = backing.id();
		let db = self.inner.db.clone();
		self.inner.exit.start_channel_exit(backing_id, async move {
			let (movement_id, created) =
				store.initiate_channel_exit(&channel_id_owned, &entry)?;
			info!(
				"channel {}: exit {} (movement {})",
				channel_id_owned,
				if created { "initiated" } else { "resumed" },
				movement_id,
			);
			// On resume the entry may already carry a later state — reload
			// it rather than the fresh Start the initiation was handed.
			db.get_exit_vtxo_entry(&backing_id).await?
				.context("the initiated exit entry is missing")
		}).await?;
		Ok(())
	}

	/// Cancels a channel exit while nothing channel-committing has been
	/// broadcast: the exit entry is removed, its movement canceled, and
	/// the record restored to `ready` — the channel is simply open again.
	/// Refused from the bridge broadcast onward (no un-broadcast exists).
	pub async fn cancel_channel_exit(&self, channel_id: &str) -> anyhow::Result<()> {
		let node = self.channel_node()?;
		let record = node.store().get_channel_record(channel_id)?
			.context("no such channel")?;
		let vtxo_id = record.backing_vtxo_id;

		// Under the exit lock: the state re-check excludes concurrent
		// progress ticks, the compound SQL inverse (entry + movement +
		// record in one transaction) runs first, and the exit then leaves
		// live tracking and the transaction manager.
		let store = node.store().clone();
		let channel_id_owned = channel_id.to_owned();
		self.inner.exit.cancel_channel_exit(vtxo_id, move || {
			store.cancel_channel_exit(&channel_id_owned, vtxo_id)
		}).await?;
		info!("channel {}: exit canceled; the channel is open again", channel_id);
		Ok(())
	}

	/// The exit machine's driver over the embedded node; errors when the
	/// node is not enabled (a channel exit cannot progress without it —
	/// it resumes when the node is back).
	pub(crate) fn channel_exit_driver(
		&self,
	) -> anyhow::Result<Arc<dyn crate::exit::ChannelExitDriver>> {
		let node = self.channel_node()?;
		// Fail closed on an unhealthy node: its background driver is the
		// sole durable capturer of the descriptors and close events the
		// exit's terminal accounting depends on, so a stopped node (a
		// failed persist cancelled its token) must not let the exit
		// progress. This is retryable — the exit resumes when a fresh
		// node instance comes back healthy.
		anyhow::ensure!(
			node.is_healthy(),
			"the channel node has stopped (a persist failed); the exit cannot \
			progress safely until it recovers",
		);
		Ok(Arc::new(NodeExitDriver {
			node: node.clone(),
			chain: self.inner.chain.clone(),
			onchain: self.inner.onchain.clone(),
		}))
	}

	/// Keeps the BOLT transport to the server's channel node alive while
	/// anything needs it: a pending open or an existing channel record.
	pub(crate) async fn maintain_channel_peer(&self) -> anyhow::Result<()> {
		let Some(node) = self.inner.channels.as_ref() else {
			return Ok(());
		};
		let needs_peer = !self.channel_opens_in_progress().await?.is_empty()
			|| !node.store().list_channel_records()?.is_empty();
		if !needs_peer {
			return Ok(());
		}
		let (_srv, ark_info) = self.require_server().await?;
		let Some(server_node_id) = ark_info.channel_node_id else {
			return Ok(());
		};
		if node.is_peer_connected(&server_node_id) {
			return Ok(());
		}
		node.ensure_peer_connected(server_node_id, &ark_info.channel_addresses).await
	}
}

#[cfg(all(test, feature = "sqlite"))]
mod test {
	use super::*;

	use bitcoin::hashes::Hash;
	use bitcoin::BlockHash;

	use crate::persist::sqlite::SqliteClient;

	fn new_store() -> (tempfile::TempDir, Arc<dyn ChannelNodeStore>) {
		let dir = tempfile::tempdir().unwrap();
		let client = SqliteClient::open(dir.path().join("db.sqlite")).unwrap();
		(dir, Arc::new(client))
	}

	fn tip(height: u32) -> BlockRef {
		BlockRef { height, hash: BlockHash::all_zeros() }
	}

	fn seed() -> WalletSeed {
		WalletSeed::new_from_seed(Network::Regtest, &[7; 64])
	}

	#[test]
	fn fresh_build_then_reload_preserves_identity_and_chain_view() {
		let (_dir, store) = new_store();

		let node = ChannelNode::load_or_build(store.clone(), &seed(), Network::Regtest, tip(100))
			.unwrap();
		let node_id = node.node_id();
		assert_eq!(node.handles.channel_manager.current_best_block().height, 100);

		// The driver persists the manager on its cadence; snapshot the
		// dormant node the same way.
		let manager = bark_channels::node::serialize_channel_manager(&node.handles.channel_manager);
		store.upsert_channel_manager(&manager).unwrap();
		drop(node);

		// Reload: same identity (same seed, FRESH KeysManager start time),
		// and the chain view comes from the persisted state — the tip
		// argument is ignored.
		let reloaded =
			ChannelNode::load_or_build(store.clone(), &seed(), Network::Regtest, tip(999))
				.unwrap();
		assert_eq!(reloaded.node_id(), node_id);
		assert_eq!(reloaded.handles.channel_manager.current_best_block().height, 100);

		// A different wallet seed is a different node.
		let other_seed = WalletSeed::new_from_seed(Network::Regtest, &[8; 64]);
		let (_dir2, other_store) = new_store();
		let other =
			ChannelNode::load_or_build(other_store, &other_seed, Network::Regtest, tip(100))
				.unwrap();
		assert_ne!(other.node_id(), node_id);
	}

	#[test]
	#[should_panic(expected = "deserialize ChannelMonitor")]
	fn reload_with_undecodable_monitor_is_fail_fast() {
		let (_dir, store) = new_store();
		let node = ChannelNode::load_or_build(store.clone(), &seed(), Network::Regtest, tip(100))
			.unwrap();
		let manager =
			bark_channels::node::serialize_channel_manager(&node.handles.channel_manager);
		store.upsert_channel_manager(&manager).unwrap();
		store.upsert_channel_monitor("mon", &[1]).unwrap();
		drop(node);

		// Monitors now reload (the caller re-establishes the chain view
		// via advance_chain_view before the driver runs); an undecodable
		// blob still panics rather than running without justice state.
		let _ = ChannelNode::load_or_build(store, &seed(), Network::Regtest, tip(100));
	}

	#[test]
	fn monitors_without_manager_refused() {
		let (_dir, store) = new_store();
		// A monitor blob with no manager means the manager's persistence
		// was lost; running a fresh manager over existing justice state
		// must be refused. (The blob's decodability is irrelevant — the
		// guard fires before deserialization.)
		store.upsert_channel_monitor("mon", &[1, 2, 3]).unwrap();
		let res = ChannelNode::load_or_build(store, &seed(), Network::Regtest, tip(100));
		assert!(res.err().unwrap().to_string().contains("refusing"));
	}
}
