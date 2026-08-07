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

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context};
use bitcoin::consensus::encode::serialize as serialize_tx;
use bitcoin::hashes::hex::DisplayHex;
use bitcoin::secp256k1::rand;
use bitcoin::{FeeRate, Network};
use log::{debug, error, info, warn};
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
	/// Cancelled to stop the driver — by daemon shutdown, or by a failed
	/// monitor persist (the node fails closed rather than signing over
	/// state that is not durably backed).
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
	/// its persisted state carries. A reload with live monitors is refused
	/// outright until the chain catch-up that must precede event
	/// processing exists (it arrives with the exit machinery).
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
				if !monitors.is_empty() {
					// The reload contract requires the caller to re-establish
					// the node's chain view before events run — a monitor
					// reloaded behind the chain misses a mined (possibly
					// revoked) commitment. That catch-up is the exit watch's
					// machinery, which does not exist yet; until it does, no
					// open flow exists either, so live monitors here can only
					// mean state from a future version. Refuse rather than
					// run blind.
					bail!(
						"{} channel monitors present but chain catch-up for restored \
						channels is not wired yet: refusing to run the node blind",
						monitors.len(),
					);
				}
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

		Ok(ChannelNode { handles, store, fee_estimator, logger, stop })
	}

	/// The node's identity on the BOLT peer network.
	pub fn node_id(&self) -> bitcoin::secp256k1::PublicKey {
		self.handles.node_id
	}

	/// The token that stops the driver; cancelled internally when a
	/// monitor persist fails (the node fails closed).
	pub fn stop_token(&self) -> CancellationToken {
		self.stop.clone()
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
		let handler = make_event_handler(
			self.store.clone(),
			self.handles.channel_manager.clone(),
			self.stop.clone(),
		);
		let manager_store: bark_channels::driver::ManagerStore =
			Arc::new(NodeManagerStore::new(self.store.clone()));
		let res = bark_channels::driver::run(
			manager_store,
			handler,
			self.handles.channel_manager.clone(),
			self.handles.chain_monitor.clone(),
			self.handles.peer_manager.clone(),
			self.logger.clone(),
			self.stop.clone(),
		).await;
		match res {
			Ok(()) => info!("channel node driver stopped"),
			Err(e) => {
				error!("channel node driver failed: {}; stopping the node", e);
				self.stop.cancel();
			},
		}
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
	stop: CancellationToken,
) -> impl Fn(Event) -> Pin<Box<dyn Future<Output = Result<(), ReplayEvent>> + Send>>
	+ Send + Sync + use<>
{
	move |event| {
		let store = store.clone();
		let channel_manager = channel_manager.clone();
		let stop = stop.clone();
		Box::pin(async move { handle_event(&*store, &channel_manager, &stop, event).await })
	}
}

async fn handle_event(
	store: &dyn ChannelNodeStore, channel_manager: &ChannelManager, stop: &CancellationToken,
	event: Event,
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
						"persisting spendable output {} failed: {:#}; replaying",
						outpoint, e,
					);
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
						"persisting channel-close claim {} failed: {:#}; replaying",
						record.claim_id, e,
					);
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
			// A durable signal, never terminality: the channel record (and
			// with it the close-observation upsert) arrives with the open
			// flow; until then closure is only informational.
			info!(
				"channel {} with {:?} closed: {}",
				channel_id, counterparty_node_id, reason,
			);
			Ok(())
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
	fn reload_with_monitors_refused_until_catchup_exists() {
		let (_dir, store) = new_store();
		let node = ChannelNode::load_or_build(store.clone(), &seed(), Network::Regtest, tip(100))
			.unwrap();
		let manager =
			bark_channels::node::serialize_channel_manager(&node.handles.channel_manager);
		store.upsert_channel_manager(&manager).unwrap();
		store.upsert_channel_monitor("mon", &[1]).unwrap();
		drop(node);

		// A reloaded monitor needs its chain view re-established before
		// events run; until the machinery for that exists, refuse.
		let res = ChannelNode::load_or_build(store, &seed(), Network::Regtest, tip(100));
		assert!(res.err().unwrap().to_string().contains("catch-up"));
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
