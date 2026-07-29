//! Shared two-node LDK harness for the release-contract integration tests.
//!
//! This pins the exact API surface of the crates.io `lightning` 0.2.4 /
//! `lightning-net-tokio` 0.2.0 release that the virtual-funding harness
//! these tests pin depends on: a channel whose funding transaction is never
//! broadcast, application-fed confirmations, a capture-only broadcaster, and
//! external-input fee bumping.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io::Cursor;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bitcoin::block::{Header as BlockHeader, Version as BlockVersion};
use bitcoin::hash_types::{BlockHash, TxMerkleNode};
use bitcoin::hashes::Hash;
use bitcoin::secp256k1::ecdsa::Signature;
use bitcoin::secp256k1::{Message, PublicKey, Secp256k1, SecretKey};
use bitcoin::sighash::{EcdsaSighashType, SighashCache};
use bitcoin::{
	Amount, CompactTarget, Network, OutPoint as BitcoinOutPoint, Psbt, ScriptBuf, Sequence,
	Transaction, TxIn, TxOut, Txid, WPubkeyHash, WScriptHash, Witness,
};

use lightning::chain::chainmonitor::{ChainMonitor, Persist};
use lightning::chain::chaininterface::{BroadcasterInterface, ConfirmationTarget, FeeEstimator};
use lightning::chain::channelmonitor::{ChannelMonitor, ChannelMonitorUpdate};
use lightning::chain::transaction::OutPoint as LdkOutPoint;
use lightning::chain::{BestBlock, ChannelMonitorUpdateStatus, Confirm, Filter, Watch};
use lightning::events::bump_transaction::{BumpTransactionEventHandler, Utxo, Wallet, WalletSource};
use lightning::events::{Event, ReplayEvent};
use lightning::ln::chan_utils::shared_anchor_script_pubkey;
use lightning::ln::channelmanager::{
	ChainParameters, ChannelManager, ChannelManagerReadArgs, PaymentId, RecipientOnionFields, Retry,
};
use lightning::ln::peer_handler::{IgnoringMessageHandler, MessageHandler, PeerManager};
use lightning::ln::types::ChannelId;
use lightning::onion_message::messenger::DefaultMessageRouter;
use lightning::routing::gossip::NetworkGraph;
use lightning::routing::router::{DefaultRouter, PaymentParameters, RouteParameters};
use lightning::routing::scoring::FixedPenaltyScorer;
use lightning::sign::{InMemorySigner, KeysManager, NodeSigner, Recipient};
use lightning::types::features::ChannelTypeFeatures;
use lightning::util::config::UserConfig;
use lightning::util::logger::{Logger, Record};
use lightning::util::persist::MonitorName;
use lightning::util::ser::{ReadableArgs, Writeable};

use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// A fixed "current time" used to seed every node. Not tied to the synthetic
/// chain's block times; LDK only uses it to seed a couple of monotonic
/// counters at startup.
pub const CURRENT_TIMESTAMP: u32 = 1_700_000_000;

// ---------------------------------------------------------------------------
// Type aliases. LDK's node types are generic over every collaborator; naming
// concrete aliases once here keeps the rest of the harness (and the tests)
// readable.
// ---------------------------------------------------------------------------

/// The signer type produced by [`KeysManager`], and thus the `ChannelSigner`
/// every generic channel-monitor-shaped type below is instantiated with.
pub type MySigner = InMemorySigner;

/// We never use a chain-filtering source (we feed every confirmation
/// ourselves), so the `Filter` slot is a never-constructed trait object.
pub type NoFilter = Arc<dyn Filter + Send + Sync>;

/// This harness's concrete `ChainMonitor`: no chain-filtering source, our
/// capture-only broadcaster/fee estimator/logger, in-memory persistence, and
/// `KeysManager` for both entropy and peer-storage encryption.
pub type MyChainMonitor = ChainMonitor<
	MySigner,
	NoFilter,
	Arc<CaptureBroadcaster>,
	Arc<TestFeeEstimator>,
	Arc<TestLogger>,
	Arc<InMemoryPersist>,
	Arc<KeysManager>,
>;

/// A scorer with a single fixed per-hop penalty; there is no real network
/// graph to score competing paths against in this harness.
pub type MyScorer = Arc<Mutex<FixedPenaltyScorer>>;

/// This harness's concrete pathfinding `Router`, over the (always-empty,
/// since we never run gossip) shared [`NetworkGraph`].
pub type MyRouter = DefaultRouter<
	Arc<NetworkGraph<Arc<TestLogger>>>,
	Arc<TestLogger>,
	Arc<KeysManager>,
	MyScorer,
	(),
	FixedPenaltyScorer,
>;

/// This harness's concrete blinded-path/onion-message router.
pub type MyMessageRouter =
	DefaultMessageRouter<Arc<NetworkGraph<Arc<TestLogger>>>, Arc<TestLogger>, Arc<KeysManager>>;

/// This harness's concrete `ChannelManager`: one `KeysManager` filling the
/// entropy/node-signer/signer-provider roles, wired to [`MyChainMonitor`],
/// [`MyRouter`], and [`MyMessageRouter`].
pub type MyChannelManager = ChannelManager<
	Arc<MyChainMonitor>,
	Arc<CaptureBroadcaster>,
	Arc<KeysManager>,
	Arc<KeysManager>,
	Arc<KeysManager>,
	Arc<TestFeeEstimator>,
	Arc<MyRouter>,
	Arc<MyMessageRouter>,
	Arc<TestLogger>,
>;

/// This harness's concrete `PeerManager`, fixed to `lightning-net-tokio`'s
/// `SocketDescriptor` and [`MyChannelManager`] as the only real message
/// handler -- routing/onion/custom/send-only messages are all ignored.
pub type MyPeerManager = PeerManager<
	lightning_net_tokio::SocketDescriptor,
	Arc<MyChannelManager>,
	Arc<IgnoringMessageHandler>,
	Arc<IgnoringMessageHandler>,
	Arc<TestLogger>,
	Arc<IgnoringMessageHandler>,
	Arc<KeysManager>,
	Arc<IgnoringMessageHandler>,
>;

/// This harness's concrete CPFP/HTLC fee-bumping event handler, backed by a
/// [`Wallet`] wrapping [`TestWalletSource`].
pub type MyBumpTransactionEventHandler = BumpTransactionEventHandler<
	Arc<CaptureBroadcaster>,
	Arc<Wallet<Arc<TestWalletSource>, Arc<TestLogger>>>,
	Arc<KeysManager>,
	Arc<TestLogger>,
>;

// ---------------------------------------------------------------------------
// TestLogger
// ---------------------------------------------------------------------------

pub struct TestLogger {
	name: String,
}

impl TestLogger {
	pub fn new(name: &str) -> Self {
		Self { name: name.to_string() }
	}
}

impl Logger for TestLogger {
	fn log(&self, record: Record) {
		eprintln!(
			"{:<6} [{}] [{}:{}] {}",
			self.name,
			record.level,
			record.module_path,
			record.line,
			record.args
		);
	}
}

// ---------------------------------------------------------------------------
// TestFeeEstimator
// ---------------------------------------------------------------------------

/// Static per-[`ConfirmationTarget`] feerates. All are kept >= 253 sat/kW
/// (the standard relay-fee floor) and the anchor-related targets are given
/// sane, generous values so that fee-bumping in the force-close test has
/// comfortable headroom against the fabricated wallet UTXOs.
pub struct TestFeeEstimator;

impl FeeEstimator for TestFeeEstimator {
	fn get_est_sat_per_1000_weight(&self, confirmation_target: ConfirmationTarget) -> u32 {
		match confirmation_target {
			ConfirmationTarget::MaximumFeeEstimate => 25_000,
			ConfirmationTarget::UrgentOnChainSweep => 5_000,
			ConfirmationTarget::MinAllowedAnchorChannelRemoteFee => 253,
			ConfirmationTarget::MinAllowedNonAnchorChannelRemoteFee => 253,
			ConfirmationTarget::AnchorChannelFee => 253,
			ConfirmationTarget::NonAnchorChannelFee => 253,
			ConfirmationTarget::ChannelCloseMinimum => 253,
			ConfirmationTarget::OutputSpendingFee => 3_000,
		}
	}
}

// ---------------------------------------------------------------------------
// CaptureBroadcaster
// ---------------------------------------------------------------------------

/// Records every `broadcast_transactions` call as one `Vec<Transaction>`
/// "package", each stamped with a sequence number drawn from a counter
/// shared with this node's event pump (see [`Node::last_channel_closed_seq`]) --
/// that shared numbering is what lets a test compare "did the broadcast
/// happen before the event was observed" on a single timeline. Nothing is
/// ever relayed anywhere.
pub struct CaptureBroadcaster {
	packages: Mutex<Vec<(u64, Vec<Transaction>)>>,
	sequencer: Arc<AtomicU64>,
}

impl CaptureBroadcaster {
	pub fn new(sequencer: Arc<AtomicU64>) -> Self {
		Self { packages: Mutex::new(Vec::new()), sequencer }
	}

	/// All captured packages, in broadcast order.
	pub fn packages(&self) -> Vec<Vec<Transaction>> {
		self.packages.lock().unwrap().iter().map(|(_, pkg)| pkg.clone()).collect()
	}

	/// All captured packages paired with the sequence number stamped at
	/// broadcast time, in broadcast order.
	pub fn packages_with_seq(&self) -> Vec<(u64, Vec<Transaction>)> {
		self.packages.lock().unwrap().clone()
	}

	/// Every captured transaction, flattened across packages, in broadcast
	/// order. General-purpose harness accessor, not currently exercised by
	/// any single test (each test's transactions of interest are few enough
	/// to name directly via [`Self::packages`]/[`Self::find_spender_of`]).
	#[allow(dead_code)]
	pub fn all_txs(&self) -> Vec<Transaction> {
		self.packages.lock().unwrap().iter().flat_map(|(_, pkg)| pkg.clone()).collect()
	}

	pub fn num_packages(&self) -> usize {
		self.packages.lock().unwrap().len()
	}

	pub fn is_empty(&self) -> bool {
		self.packages.lock().unwrap().is_empty()
	}

	/// The first captured transaction that spends `outpoint`, if any.
	pub fn find_spender_of(&self, outpoint: BitcoinOutPoint) -> Option<Transaction> {
		self.all_txs()
			.into_iter()
			.find(|tx| tx.input.iter().any(|txin| txin.previous_output == outpoint))
	}
}

impl BroadcasterInterface for CaptureBroadcaster {
	fn broadcast_transactions(&self, txs: &[&Transaction]) {
		let package: Vec<Transaction> = txs.iter().map(|tx| (*tx).clone()).collect();
		// The sequence number must represent COMPLETED capture: allocate it
		// while already holding `packages`'s lock, and only AFTER the
		// package is in the vector: the event pump's `stamp_and_send`
		// draws from this same shared counter WITHOUT taking this lock,
		// so the number must not be drawable until the insertion it
		// describes has completed -- a lower broadcast sequence then
		// proves completed capture, not merely an incremented counter.
		// The lock is held across the placeholder push and the patch, so
		// no reader ever observes the placeholder value.
		let mut packages = self.packages.lock().unwrap();
		let idx = packages.len();
		packages.push((u64::MAX, package));
		let seq = self.sequencer.fetch_add(1, Ordering::SeqCst);
		packages[idx].0 = seq;
	}
}

// ---------------------------------------------------------------------------
// InMemoryPersist
// ---------------------------------------------------------------------------

/// Stores serialized `ChannelMonitor`s in a `Mutex<HashMap>`, always
/// completing synchronously.
#[derive(Default)]
pub struct InMemoryPersist {
	monitors: Mutex<HashMap<MonitorName, Vec<u8>>>,
}

impl InMemoryPersist {
	pub fn new() -> Self {
		Self { monitors: Mutex::new(HashMap::new()) }
	}

	/// General-purpose harness accessor for ad hoc debugging; no current
	/// test needs a monitor count on its own (they check the reloaded
	/// state's effects instead).
	#[allow(dead_code)]
	pub fn len(&self) -> usize {
		self.monitors.lock().unwrap().len()
	}

	/// Every persisted monitor's serialized bytes, keyed by its
	/// [`MonitorName`] -- used to reload a node from persisted state (see
	/// [`Node::restart_from_persisted`]).
	pub fn all_serialized(&self) -> Vec<(MonitorName, Vec<u8>)> {
		self.monitors.lock().unwrap().iter().map(|(name, bytes)| (*name, bytes.clone())).collect()
	}
}

impl Persist<MySigner> for InMemoryPersist {
	fn persist_new_channel(
		&self, monitor_name: MonitorName, monitor: &ChannelMonitor<MySigner>,
	) -> ChannelMonitorUpdateStatus {
		self.monitors.lock().unwrap().insert(monitor_name, monitor.encode());
		ChannelMonitorUpdateStatus::Completed
	}

	fn update_persisted_channel(
		&self, monitor_name: MonitorName, _monitor_update: Option<&ChannelMonitorUpdate>,
		monitor: &ChannelMonitor<MySigner>,
	) -> ChannelMonitorUpdateStatus {
		self.monitors.lock().unwrap().insert(monitor_name, monitor.encode());
		ChannelMonitorUpdateStatus::Completed
	}

	fn archive_persisted_channel(&self, monitor_name: MonitorName) {
		self.monitors.lock().unwrap().remove(&monitor_name);
	}
}

// ---------------------------------------------------------------------------
// TestWalletSource / fee-bumping wallet
// ---------------------------------------------------------------------------

/// A fabricated single-key P2WPKH wallet used as external fee-bumping input
/// for the [`BumpTransactionEventHandler`]. Holds a small set of "confirmed"
/// UTXOs (fabricated out of thin air -- their outpoints are never actually
/// on our synthetic chain, which is fine: the bump handler never checks
/// that, it only needs an outpoint, a value, and a script it can sign for).
pub struct TestWalletSource {
	secp: Secp256k1<bitcoin::secp256k1::All>,
	seckey: SecretKey,
	pubkey: PublicKey,
	utxos: Mutex<Vec<Utxo>>,
}

impl TestWalletSource {
	pub fn new(seed_byte: u8, utxo_values_sat: &[u64]) -> Self {
		let secp = Secp256k1::new();
		let seckey = SecretKey::from_slice(&[seed_byte; 32]).expect("valid fixed seckey");
		let pubkey = PublicKey::from_secret_key(&secp, &seckey);
		let wpubkey_hash = Self::wpubkey_hash_of(&pubkey);

		let utxos = utxo_values_sat
			.iter()
			.enumerate()
			.map(|(i, value_sat)| {
				let outpoint = fake_outpoint(0xE0 + i as u8);
				Utxo::new_v0_p2wpkh(outpoint, Amount::from_sat(*value_sat), &wpubkey_hash)
			})
			.collect();

		Self { secp, seckey, pubkey, utxos: Mutex::new(utxos) }
	}

	fn wpubkey_hash_of(pubkey: &PublicKey) -> WPubkeyHash {
		bitcoin::PublicKey::new(*pubkey).wpubkey_hash().expect("compressed key has a wpkh")
	}

	fn our_script(&self) -> ScriptBuf {
		ScriptBuf::new_p2wpkh(&Self::wpubkey_hash_of(&self.pubkey))
	}

	/// A snapshot of this wallet's fabricated UTXO set. Lets a test recognize
	/// which inputs of a bump-produced transaction are wallet-contributed
	/// (as opposed to the channel's own anchor/HTLC input) and look up their
	/// values for a from-first-principles fee computation.
	pub fn utxos(&self) -> Vec<Utxo> {
		self.utxos.lock().unwrap().clone()
	}

	/// The full previous output (value AND script_pubkey) of a known wallet
	/// UTXO at `outpoint`, if any -- everything
	/// [`assert_p2wpkh_witness_valid`] needs to verify a spend of it.
	pub fn utxo_prevout(&self, outpoint: BitcoinOutPoint) -> Option<TxOut> {
		self.utxos().into_iter().find(|u| u.outpoint == outpoint).map(|u| u.output)
	}
}

impl WalletSource for TestWalletSource {
	fn list_confirmed_utxos<'a>(
		&'a self,
	) -> Pin<Box<dyn Future<Output = Result<Vec<Utxo>, ()>> + Send + 'a>> {
		let utxos = self.utxos.lock().unwrap().clone();
		Box::pin(async move { Ok(utxos) })
	}

	fn get_change_script<'a>(&'a self) -> Pin<Box<dyn Future<Output = Result<ScriptBuf, ()>> + Send + 'a>> {
		let script = self.our_script();
		Box::pin(async move { Ok(script) })
	}

	fn sign_psbt<'a>(
		&'a self, psbt: Psbt,
	) -> Pin<Box<dyn Future<Output = Result<Transaction, ()>> + Send + 'a>> {
		Box::pin(async move {
			let mut tx = psbt.unsigned_tx.clone();
			let our_script = self.our_script();
			for i in 0..tx.input.len() {
				let is_ours = matches!(
					&psbt.inputs[i].witness_utxo,
					Some(utxo) if utxo.script_pubkey == our_script
				);
				if !is_ours {
					// Not one of our wallet's inputs (e.g. the channel's own
					// anchor or HTLC input) -- leave it exactly as the
					// caller built it.
					continue;
				}
				let value = psbt.inputs[i].witness_utxo.as_ref().unwrap().value;
				let sighash = SighashCache::new(&tx)
					.p2wpkh_signature_hash(i, &our_script, value, EcdsaSighashType::All)
					.expect("well-formed p2wpkh input");
				let msg = Message::from_digest(sighash.to_byte_array());
				let sig: Signature = self.secp.sign_ecdsa(&msg, &self.seckey);
				let mut sig_bytes = sig.serialize_der().to_vec();
				sig_bytes.push(EcdsaSighashType::All as u8);
				tx.input[i].witness = Witness::from_slice(&[sig_bytes, self.pubkey.serialize().to_vec()]);
			}
			Ok(tx)
		})
	}
}

/// Builds a fixed, deterministic, clearly-non-coinbase outpoint. `seed` just
/// varies the txid so distinct fake inputs/UTXOs don't collide.
pub fn fake_outpoint(seed: u8) -> BitcoinOutPoint {
	let hash = bitcoin::hashes::sha256d::Hash::hash(&[b"bark-channels-fake-outpoint", &[seed][..]].concat());
	BitcoinOutPoint { txid: Txid::from_raw_hash(hash), vout: 0 }
}

// ---------------------------------------------------------------------------
// Node assembly
// ---------------------------------------------------------------------------

pub struct Node {
	pub name: &'static str,
	pub node_id: PublicKey,
	pub channel_manager: Arc<MyChannelManager>,
	pub chain_monitor: Arc<MyChainMonitor>,
	pub peer_manager: Arc<MyPeerManager>,
	pub keys_manager: Arc<KeysManager>,
	pub broadcaster: Arc<CaptureBroadcaster>,
	pub persister: Arc<InMemoryPersist>,
	pub logger: Arc<TestLogger>,
	/// Kept alive here (the router holds its own clone) and exposed for
	/// tests that might want to inspect it directly; no current test reads
	/// it, since this harness never runs gossip and always pays over a
	/// known first-hop channel rather than pathfinding through the graph.
	#[allow(dead_code)]
	pub network_graph: Arc<NetworkGraph<Arc<TestLogger>>>,
	pub events: mpsc::UnboundedReceiver<Event>,
	/// The sequence number stamped on the most recently observed
	/// `Event::ChannelClosed` for this node (shared numbering with
	/// [`CaptureBroadcaster`]'s packages -- see
	/// [`CaptureBroadcaster::packages_with_seq`]), or `None` if no such
	/// event has fired yet. Lets a test pin that a broadcast happened
	/// before the event that reported it.
	pub last_channel_closed_seq: Arc<Mutex<Option<u64>>>,
	// The counter backing both `broadcaster`'s per-package sequence numbers
	// and `last_channel_closed_seq`, kept alive here so `start_pump` (after
	// `stop_pump`) can hand the SAME counter to a freshly spawned pump.
	sequencer: Arc<AtomicU64>,
	// The sending half feeding `events`; retained so `start_pump` can spawn
	// a fresh pump that still delivers into the same receiver the caller
	// already holds.
	event_tx: mpsc::UnboundedSender<Event>,
	// Reload plumbing: `KeysManager` derivation depends on BOTH the seed and
	// the starting time, so both must be recorded to rebuild an equivalent
	// signer across a simulated restart (see `restart_from_persisted`'s doc
	// for exactly which of the two changes on reload and why).
	seed_byte: u8,
	starting_time_secs: u64,
	starting_time_nanos: u32,
	user_config: UserConfig,
	// `None` when no pump is running (initially only immediately after
	// `restart_from_persisted`, before the caller calls `start_pump`).
	pump_handle: Mutex<Option<JoinHandle<()>>>,
	// The `lightning-net-tokio` task driving this node's current side of the
	// TCP connection (a `setup_inbound` task if this node is acting as the
	// listener, `setup_outbound` if dialing) -- an `Arc` so [`reconnect`]
	// can populate it from inside a separately-spawned accept-loop task.
	// `None` before the first [`reconnect`] and again after its handle has
	// been awaited (see [`Self::quiesce`]).
	socket_task_handle: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl Node {
	/// Convenience: find a [`lightning::ln::channel_state::ChannelDetails`]'s
	/// `short_channel_id` for a given channel, if assigned.
	pub fn short_channel_id(&self, channel_id: ChannelId) -> Option<u64> {
		self.channel_manager
			.list_channels()
			.into_iter()
			.find(|c| c.channel_id == channel_id)
			.and_then(|c| c.short_channel_id)
	}

	/// Starts (or, after [`Self::stop_pump`], restarts) this node's
	/// background event/message pump and fires the one-time startup
	/// `timer_tick_occurred`. Panics if a pump is already running.
	///
	/// [`Self::restart_from_persisted`] deliberately does NOT call this --
	/// see its own doc -- so a reloaded node stays inert until the caller
	/// has re-fed whatever chain state it needs.
	pub fn start_pump(&self) {
		let mut guard = self.pump_handle.lock().unwrap();
		assert!(guard.is_none(), "start_pump called while a pump was already running");
		let handle = spawn_event_pump(
			self.channel_manager.clone(),
			self.chain_monitor.clone(),
			self.peer_manager.clone(),
			self.event_tx.clone(),
			self.sequencer.clone(),
			self.last_channel_closed_seq.clone(),
		);
		*guard = Some(handle);
		self.channel_manager.timer_tick_occurred();
	}

	/// Stops this node's background pump and waits for it to actually
	/// finish -- aborting a tokio task only requests cancellation, the task
	/// may still be mid-poll until the runtime schedules the drop. Idempotent:
	/// stopping an already-stopped node is a no-op.
	pub async fn stop_pump(&self) {
		let handle = self.pump_handle.lock().unwrap().take();
		if let Some(handle) = handle {
			handle.abort();
			let _ = handle.await;
		}
	}

	/// Fully quiesces this node's background activity: stops and awaits the
	/// pump, disconnects its peer connections (synchronous on this node's
	/// own side -- `PeerManager::disconnect_all_peers` clears its own
	/// bookkeeping immediately, which we assert), and awaits this node's
	/// own retained `lightning-net-tokio` socket-task handle (see
	/// [`reconnect`]). Used before intentionally provoking a panic (see
	/// `test_same_position_collision_is_fatal` and
	/// `test_funder_panics_on_empty_witness_funding_confirmation`) so
	/// nothing else -- including `lightning-net-tokio`'s own internal
	/// event-processing task, which independently calls
	/// `PeerManager::process_events` as bytes arrive, entirely outside our
	/// own pump loop -- can also stumble into the `ChannelManager` lock the
	/// panic is about to poison. [`Self::restart_from_persisted`] uses this
	/// for its own side of the same teardown.
	pub async fn quiesce(&self) {
		self.stop_pump().await;
		self.peer_manager.disconnect_all_peers();
		assert!(
			self.peer_manager.list_peers().is_empty(),
			"disconnect_all_peers should synchronously clear this node's own peer list"
		);
		let handle = self.socket_task_handle.lock().unwrap().take();
		if let Some(handle) = handle {
			let _ = handle.await;
		}
	}

	/// Simulates a full process restart: quiesces this node completely,
	/// confirms `peer` (the surviving counterparty) has also wound down its
	/// side of the SAME connection, and only THEN -- fully quiesced on both
	/// sides, snapshot-after-quiesce being the point -- serializes the
	/// current `ChannelManager` and every persisted `ChannelMonitor`
	/// (reusing the bytes `InMemoryPersist` already holds). Rebuilds
	/// everything from those bytes with a fresh `ChainMonitor`/
	/// `InMemoryPersist`/broadcaster/logger -- and a `KeysManager`
	/// reconstructed from the SAME seed but a NEW, deterministic starting
	/// time (`original_secs + 1`, nanos preserved).
	///
	/// Per `sign::KeysManager::new`'s contract, `starting_time` must be
	/// unique per instance of a given seed: it seeds derivation of
	/// ephemeral and future per-channel key material, so reusing it across
	/// two live instances of the same seed risks that future material
	/// colliding. It does NOT gate access to already-open channels' keys:
	/// `generate_channel_keys_id` bakes the *generating* instance's
	/// `starting_time_secs`/`starting_time_nanos` directly into the
	/// returned `channel_keys_id` bytes, and `derive_channel_keys` re-derives
	/// a channel's signer from that persisted id combined only with the
	/// master seed (itself a function of `seed` alone, independent of
	/// `starting_time`) -- never from whatever `starting_time` the CURRENT
	/// `KeysManager` instance happens to hold. So a channel's signing keys
	/// are independent of the REPLACEMENT instance's starting time
	/// specifically, not of starting time in any absolute sense: reusing
	/// the seed with a bumped starting time reconstructs the same node
	/// identity and the same existing channels' keys, while still
	/// satisfying "never reuse (seed, starting_time)" for whatever new key
	/// material this restarted instance generates going forward.
	///
	/// The returned node is deliberately DORMANT: no pump is running and no
	/// `timer_tick_occurred` has fired. The caller must re-feed whatever
	/// chain state the reload needs (see [`SyntheticChain::refeed_to`] and
	/// [`SyntheticChain::feed_historical`]), then call [`Self::start_pump`],
	/// then re-establish the TCP connection (see [`reconnect`]) -- in that
	/// order.
	pub async fn restart_from_persisted(self, peer: &Node) -> Node {
		// 1. Quiesce THIS node completely: stop+await its pump first, then
		// disconnect and await its own socket task.
		self.quiesce().await;

		// 2. Confirm the SURVIVING peer has also wound down: its processing
		// of the TCP teardown is asynchronous, driven by its own pump /
		// `lightning-net-tokio` wakers noticing the socket close, not by
		// anything we do here -- so poll rather than assert outright.
		wait_until(|| peer.peer_manager.list_peers().is_empty(), Duration::from_secs(10)).await;
		let peer_socket_handle = peer.socket_task_handle.lock().unwrap().take();
		if let Some(handle) = peer_socket_handle {
			let _ = handle.await;
		}

		// 3. Only now, fully quiesced on both sides, snapshot everything
		// persisted, and everything needed to reconstruct an equivalent
		// `KeysManager` identity.
		let channel_manager_bytes = self.channel_manager.encode();
		let monitor_bytes = self.persister.all_serialized();
		assert!(
			!monitor_bytes.is_empty(),
			"restart_from_persisted called with no persisted ChannelMonitors"
		);
		let name = self.name;
		let seed_byte = self.seed_byte;
		let starting_time_secs = self.starting_time_secs + 1;
		let starting_time_nanos = self.starting_time_nanos;
		let user_config = self.user_config.clone();
		let sequencer = self.sequencer.clone();
		drop(self);

		// 4. Fresh collaborators -- a real restart gets a fresh process, a
		// fresh broadcaster/logger/fee estimator, and a fresh (empty until
		// we deserialize into it) persister and chain monitor. Only the
		// `KeysManager` inputs matter for reconstructing the same identity.
		let logger = Arc::new(TestLogger::new(name));
		let keys_manager = Arc::new(KeysManager::new(
			&[seed_byte; 32],
			starting_time_secs,
			starting_time_nanos,
			false,
		));
		let broadcaster = Arc::new(CaptureBroadcaster::new(sequencer.clone()));
		let fee_estimator = Arc::new(TestFeeEstimator);
		let persister = Arc::new(InMemoryPersist::new());
		let network_graph = Arc::new(NetworkGraph::new(Network::Regtest, logger.clone()));
		let scorer: MyScorer = Arc::new(Mutex::new(FixedPenaltyScorer::with_penalty(0)));
		let router = Arc::new(DefaultRouter::new(
			network_graph.clone(),
			logger.clone(),
			keys_manager.clone(),
			scorer,
			(),
		));
		let message_router =
			Arc::new(DefaultMessageRouter::new(network_graph.clone(), keys_manager.clone()));

		let chain_monitor: Arc<MyChainMonitor> = Arc::new(ChainMonitor::new(
			None,
			broadcaster.clone(),
			logger.clone(),
			fee_estimator.clone(),
			persister.clone(),
			keys_manager.clone(),
			keys_manager.get_peer_storage_key(),
		));

		// 5. Deserialize every monitor first, since `ChannelManagerReadArgs`
		// needs `&ChannelMonitor` references into them.
		let mut monitors: Vec<ChannelMonitor<MySigner>> = Vec::with_capacity(monitor_bytes.len());
		for (_name, bytes) in &monitor_bytes {
			let (_block_hash, monitor): (BlockHash, ChannelMonitor<MySigner>) =
				ReadableArgs::read(
					&mut Cursor::new(bytes.as_slice()),
					(keys_manager.as_ref(), keys_manager.as_ref()),
				)
				.expect("deserialize ChannelMonitor");
			monitors.push(monitor);
		}

		// 6. Deserialize the ChannelManager, wired to the fresh
		// collaborators above. Per `ChannelManagerReadArgs`'s own doc, this
		// does NOT register the monitors with `chain_monitor` -- that's on
		// us, immediately below.
		let (_block_hash, channel_manager): (BlockHash, Arc<MyChannelManager>) = {
			let monitor_refs: Vec<&ChannelMonitor<MySigner>> = monitors.iter().collect();
			let read_args = ChannelManagerReadArgs::new(
				keys_manager.clone(),
				keys_manager.clone(),
				keys_manager.clone(),
				fee_estimator.clone(),
				chain_monitor.clone(),
				broadcaster.clone(),
				router.clone(),
				message_router.clone(),
				logger.clone(),
				user_config.clone(),
				monitor_refs,
			);
			ReadableArgs::read(&mut Cursor::new(channel_manager_bytes.as_slice()), read_args)
				.expect("deserialize ChannelManager")
		};

		for monitor in monitors {
			let channel_id = monitor.channel_id();
			chain_monitor.watch_channel(channel_id, monitor).expect("watch_channel on reload");
		}

		let node_id = keys_manager.get_node_id(Recipient::Node).expect("node id");

		// Fixed, deterministic values stand in for a CSPRNG and a strictly
		// increasing wall-clock counter here -- fine for a reproducible
		// test harness, never acceptable in production (see the matching
		// note on `PeerManager::new` in `build_node`).
		let msg_handler = MessageHandler {
			chan_handler: channel_manager.clone(),
			route_handler: Arc::new(IgnoringMessageHandler {}),
			onion_message_handler: Arc::new(IgnoringMessageHandler {}),
			custom_message_handler: Arc::new(IgnoringMessageHandler {}),
			send_only_message_handler: Arc::new(IgnoringMessageHandler {}),
		};
		let ephemeral_bytes = [seed_byte; 32];
		let peer_manager: Arc<MyPeerManager> = Arc::new(PeerManager::new(
			msg_handler,
			CURRENT_TIMESTAMP,
			&ephemeral_bytes,
			logger.clone(),
			keys_manager.clone(),
		));

		let (event_tx, events) = mpsc::unbounded_channel();

		// Deliberately dormant: no `start_pump()`, no `timer_tick_occurred()`
		// -- see this method's doc comment for the sequencing the caller
		// must follow from here.
		Node {
			name,
			node_id,
			channel_manager,
			chain_monitor,
			peer_manager,
			keys_manager,
			broadcaster,
			persister,
			logger,
			network_graph,
			events,
			last_channel_closed_seq: Arc::new(Mutex::new(None)),
			sequencer,
			event_tx,
			seed_byte,
			starting_time_secs,
			starting_time_nanos,
			user_config,
			pump_handle: Mutex::new(None),
			socket_task_handle: Arc::new(Mutex::new(None)),
		}
	}
}

fn build_node(
	name: &'static str, seed_byte: u8, starting_time_secs: u64, starting_time_nanos: u32,
	best_block: BestBlock, user_config: UserConfig,
) -> Node {
	let logger = Arc::new(TestLogger::new(name));
	let keys_manager =
		Arc::new(KeysManager::new(&[seed_byte; 32], starting_time_secs, starting_time_nanos, false));
	let sequencer = Arc::new(AtomicU64::new(0));
	let broadcaster = Arc::new(CaptureBroadcaster::new(sequencer.clone()));
	let fee_estimator = Arc::new(TestFeeEstimator);
	let persister = Arc::new(InMemoryPersist::new());
	let network_graph = Arc::new(NetworkGraph::new(Network::Regtest, logger.clone()));
	let scorer: MyScorer = Arc::new(Mutex::new(FixedPenaltyScorer::with_penalty(0)));
	let router = Arc::new(DefaultRouter::new(
		network_graph.clone(),
		logger.clone(),
		keys_manager.clone(),
		scorer,
		(),
	));
	let message_router =
		Arc::new(DefaultMessageRouter::new(network_graph.clone(), keys_manager.clone()));

	let chain_monitor: Arc<MyChainMonitor> = Arc::new(ChainMonitor::new(
		None,
		broadcaster.clone(),
		logger.clone(),
		fee_estimator.clone(),
		persister.clone(),
		keys_manager.clone(),
		keys_manager.get_peer_storage_key(),
	));

	let channel_manager = Arc::new(ChannelManager::new(
		fee_estimator.clone(),
		chain_monitor.clone(),
		broadcaster.clone(),
		router.clone(),
		message_router.clone(),
		logger.clone(),
		keys_manager.clone(),
		keys_manager.clone(),
		keys_manager.clone(),
		user_config.clone(),
		ChainParameters { network: Network::Regtest, best_block },
		CURRENT_TIMESTAMP,
	));

	let node_id = keys_manager.get_node_id(Recipient::Node).expect("node id");

	// `ephemeral_bytes` seeds `PeerManager`'s noise-handshake ephemeral key
	// generation and `CURRENT_TIMESTAMP` seeds a couple of monotonic
	// counters; fixed, deterministic values for both are exactly what a
	// reproducible test harness wants, but neither is a substitute for a
	// real CSPRNG and a strictly-increasing wall-clock reading in
	// production.
	let msg_handler = MessageHandler {
		chan_handler: channel_manager.clone(),
		route_handler: Arc::new(IgnoringMessageHandler {}),
		onion_message_handler: Arc::new(IgnoringMessageHandler {}),
		custom_message_handler: Arc::new(IgnoringMessageHandler {}),
		send_only_message_handler: Arc::new(IgnoringMessageHandler {}),
	};
	let ephemeral_bytes = [seed_byte; 32];
	let peer_manager: Arc<MyPeerManager> = Arc::new(PeerManager::new(
		msg_handler,
		CURRENT_TIMESTAMP,
		&ephemeral_bytes,
		logger.clone(),
		keys_manager.clone(),
	));

	let (event_tx, events) = mpsc::unbounded_channel();

	let node = Node {
		name,
		node_id,
		channel_manager,
		chain_monitor,
		peer_manager,
		keys_manager,
		broadcaster,
		persister,
		logger,
		network_graph,
		events,
		last_channel_closed_seq: Arc::new(Mutex::new(None)),
		sequencer,
		event_tx,
		seed_byte,
		starting_time_secs,
		starting_time_nanos,
		user_config,
		pump_handle: Mutex::new(None),
		socket_task_handle: Arc::new(Mutex::new(None)),
	};
	node.start_pump();
	node
}

/// Stamps `event` with the next value from `sequencer` (shared with the
/// owning node's [`CaptureBroadcaster`]), records it as this node's most
/// recent `ChannelClosed` sequence number if it is one, then delivers it to
/// the test-facing channel. Centralizing this keeps both
/// `process_pending_events_async` call sites in [`spawn_event_pump`] (one
/// per event source: `ChannelManager`, `ChainMonitor`) identical.
fn stamp_and_send(
	sequencer: &Arc<AtomicU64>, last_channel_closed_seq: &Arc<Mutex<Option<u64>>>,
	tx: &mpsc::UnboundedSender<Event>, event: Event,
) {
	let seq = sequencer.fetch_add(1, Ordering::SeqCst);
	if matches!(event, Event::ChannelClosed { .. }) {
		*last_channel_closed_seq.lock().unwrap() = Some(seq);
	}
	let _ = tx.send(event);
}

fn spawn_event_pump(
	channel_manager: Arc<MyChannelManager>, chain_monitor: Arc<MyChainMonitor>,
	peer_manager: Arc<MyPeerManager>, tx: mpsc::UnboundedSender<Event>, sequencer: Arc<AtomicU64>,
	last_channel_closed_seq: Arc<Mutex<Option<u64>>>,
) -> tokio::task::JoinHandle<()> {
	tokio::spawn(async move {
		loop {
			// GOTCHA: not mentioned by the reference pumping sketch --
			// without this, a committed inbound HTLC just sits as a
			// "pending update_add_htlc" forever and never turns into an
			// `Event::PaymentClaimable`. `lightning-background-processor`
			// calls this in its own main loop; a hand-rolled pump must too.
			channel_manager.process_pending_htlc_forwards();

			let tx_cm = tx.clone();
			let seq_cm = sequencer.clone();
			let last_closed_cm = last_channel_closed_seq.clone();
			channel_manager
				.process_pending_events_async(move |event: Event| {
					stamp_and_send(&seq_cm, &last_closed_cm, &tx_cm, event);
					std::future::ready(Ok::<(), ReplayEvent>(()))
				})
				.await;

			let tx_mon = tx.clone();
			let seq_mon = sequencer.clone();
			let last_closed_mon = last_channel_closed_seq.clone();
			chain_monitor
				.process_pending_events_async(move |event: Event| {
					stamp_and_send(&seq_mon, &last_closed_mon, &tx_mon, event);
					std::future::ready(Ok::<(), ReplayEvent>(()))
				})
				.await;

			// Broadcasts triggered by inbound peer messages (e.g. the
			// closing tx, once `closing_signed` fee negotiation lands)
			// happen synchronously inside this call, on the pump's own
			// loop iteration -- strictly before any event describing their
			// effect can be dequeued (that can only happen on the NEXT
			// iteration's `process_pending_events_async` calls above).
			// This is what makes each broadcast's sequence number reliably
			// lower than the sequence number of an event reporting on it,
			// not merely usually so.
			peer_manager.process_events();

			tokio::time::sleep(Duration::from_millis(10)).await;
		}
	})
}

/// Builds a `UserConfig` with the settings every test in this suite needs:
/// manual inbound-channel acceptance (mandatory for zero-fee commitments)
/// and zero-fee-commitment negotiation. `minimum_depth` is only meaningful
/// for whichever side ends up being the channel *acceptor*.
pub fn base_user_config(acceptor_minimum_depth: u32) -> UserConfig {
	let mut config = UserConfig { manually_accept_inbound_channels: true, ..Default::default() };
	config.channel_handshake_config.negotiate_anchor_zero_fee_commitments = true;
	config.channel_handshake_config.minimum_depth = acceptor_minimum_depth;
	config
}

/// Spins up a `client` and a `server` node wired together over a real
/// localhost TCP socket, and returns them plus a fresh [`SyntheticChain`]
/// both nodes' [`BestBlock`] agree on. `client` always initiates channel
/// opens in this harness; `server` is configured as the acceptor with
/// `minimum_depth = 1`.
pub async fn setup_two_nodes() -> (Node, Node, SyntheticChain) {
	let chain = SyntheticChain::new();
	let best_block = BestBlock::new(chain.tip_hash(), chain.height());

	let client_config = base_user_config(6 /* unused: client never accepts inbound here */);
	let server_config = base_user_config(1);

	let mut client = build_node("client", 0x01, 1, 0, best_block, client_config);
	let mut server = build_node("server", 0x02, 1, 0, best_block, server_config);

	reconnect(&mut client, &mut server).await;

	(client, server, chain)
}

/// (Re-)establishes the TCP transport between `client` and `server`: binds
/// a fresh ephemeral listener for `server`, spawns its accept loop, has
/// `client` dial out, and waits for the noise handshake (and the
/// automatic `init`/`channel_reestablish` exchange for any pre-existing
/// channels) to settle. Used both by [`setup_two_nodes`] and after
/// [`Node::restart_from_persisted`], which tears the old transport down.
///
/// Retains each side's `lightning-net-tokio` task `JoinHandle` on the
/// corresponding `Node` (`server.socket_task_handle` /
/// `client.socket_task_handle`) rather than discarding it: that handle only
/// resolves once the connection is fully torn down and its processing
/// futures are freed, which is exactly what [`Node::quiesce`] needs to
/// await before it's safe to say a node (and its counterparty's side of the
/// same connection) has actually quiesced.
pub async fn reconnect(client: &mut Node, server: &mut Node) {
	let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind ephemeral port");
	let listen_addr: SocketAddr = listener.local_addr().expect("local addr");

	let server_peer_manager = server.peer_manager.clone();
	let server_socket_task_handle = server.socket_task_handle.clone();
	tokio::spawn(async move {
		loop {
			let (stream, _) = match listener.accept().await {
				Ok(v) => v,
				Err(_) => break,
			};
			let pm = server_peer_manager.clone();
			let std_stream = stream.into_std().expect("into_std");
			let handle = tokio::spawn(lightning_net_tokio::setup_inbound(pm, std_stream));
			*server_socket_task_handle.lock().unwrap() = Some(handle);
		}
	});

	let outbound_stream =
		tokio::net::TcpStream::connect(listen_addr).await.expect("connect to server");
	let std_stream = outbound_stream.into_std().expect("into_std");
	let server_id = server.node_id;
	let handle = tokio::spawn(lightning_net_tokio::setup_outbound(
		client.peer_manager.clone(),
		server_id,
		std_stream,
	));
	*client.socket_task_handle.lock().unwrap() = Some(handle);

	wait_for_connection(client, server).await;
}

async fn wait_for_connection(client: &mut Node, server: &mut Node) {
	let deadline = Instant::now() + Duration::from_secs(10);
	loop {
		let client_sees_server = client.peer_manager.peer_by_node_id(&server.node_id).is_some();
		let server_sees_client = server.peer_manager.peer_by_node_id(&client.node_id).is_some();
		if client_sees_server && server_sees_client {
			return;
		}
		if Instant::now() > deadline {
			panic!("timed out waiting for the client/server noise handshake to complete");
		}
		tokio::time::sleep(Duration::from_millis(10)).await;
	}
}

// ---------------------------------------------------------------------------
// SyntheticChain
// ---------------------------------------------------------------------------

/// A synthetic regtest header chain rooted at the real regtest genesis
/// block. Headers beyond genesis are well-formed and hash-linked but
/// otherwise arbitrary (fixed merkle root, max-target bits, incrementing
/// nonce/time) -- nothing ever validates PoW or merkle roots along this
/// path, only [`Confirm`] ordering matters. Every header ever mined is
/// retained (indexed by height) so a test can later re-feed, or feed for
/// the first time, a position other than the current tip -- see
/// [`Self::refeed_to`] and [`Self::feed_historical`].
pub struct SyntheticChain {
	/// `headers[h]` is the header at height `h`; `headers[0]` is genesis.
	headers: Vec<BlockHeader>,
}

impl SyntheticChain {
	pub fn new() -> Self {
		let genesis = bitcoin::blockdata::constants::genesis_block(Network::Regtest);
		Self { headers: vec![genesis.header] }
	}

	pub fn tip_hash(&self) -> BlockHash {
		self.tip_header().block_hash()
	}

	/// The full header of the current tip (as opposed to just its hash).
	pub fn tip_header(&self) -> BlockHeader {
		*self.headers.last().expect("genesis is always present")
	}

	pub fn height(&self) -> u32 {
		(self.headers.len() - 1) as u32
	}

	/// The header at a given height, which may be strictly below the
	/// current tip. Panics if `height` was never mined.
	pub fn header_at(&self, height: u32) -> BlockHeader {
		self.headers[height as usize]
	}

	fn build_next_header(&self) -> BlockHeader {
		let tip = self.tip_header();
		BlockHeader {
			version: BlockVersion::ONE,
			prev_blockhash: tip.block_hash(),
			merkle_root: TxMerkleNode::all_zeros(),
			time: tip.time + 1,
			bits: CompactTarget::from_consensus(0x207fffff),
			nonce: self.height() + 1,
		}
	}

	/// Feeds a new block containing `txs` (a list of `(index_in_block, tx)`
	/// pairs) to both the `ChannelManager` and `ChainMonitor` of both nodes,
	/// then advances the synthetic tip. Returns `(block_hash, height)`.
	pub fn mine_block(
		&mut self, client: &Node, server: &Node, txs: &[(usize, &Transaction)],
	) -> (BlockHash, u32) {
		let header = self.build_next_header();
		let height = self.height() + 1;

		for node in [client, server] {
			node.channel_manager.transactions_confirmed(&header, txs, height);
			node.channel_manager.best_block_updated(&header, height);
			node.chain_monitor.transactions_confirmed(&header, txs, height);
			node.chain_monitor.best_block_updated(&header, height);
		}

		self.headers.push(header);
		(header.block_hash(), height)
	}

	/// Mines `n` empty blocks.
	pub fn mine_empty(&mut self, client: &Node, server: &Node, n: u32) {
		for _ in 0..n {
			self.mine_block(client, server, &[]);
		}
	}

	/// Unconfirms `txid` on both `Confirm` impls of both nodes.
	pub fn unconfirm(&mut self, client: &Node, server: &Node, txid: &Txid) {
		for node in [client, server] {
			node.channel_manager.transaction_unconfirmed(txid);
			node.chain_monitor.transaction_unconfirmed(txid);
		}
	}

	/// Feeds an already-mined `height` (plus `txs`) to a SINGLE node,
	/// without touching the synthetic chain's own tip: both
	/// `transactions_confirmed` and `best_block_updated` at that height.
	/// Used to simulate a node resyncing/replaying history it already
	/// lived through once, e.g. after a restart.
	pub fn refeed_to(&self, node: &Node, height: u32, txs: &[(usize, &Transaction)]) {
		let header = self.header_at(height);
		node.channel_manager.transactions_confirmed(&header, txs, height);
		node.channel_manager.best_block_updated(&header, height);
		node.chain_monitor.transactions_confirmed(&header, txs, height);
		node.chain_monitor.best_block_updated(&header, height);
	}

	/// Feeds `txs` as confirmed at an OLDER, already-mined `height` to a
	/// single node, via `transactions_confirmed` ONLY -- deliberately
	/// WITHOUT a matching `best_block_updated` call, since the node's
	/// tracked best block may already be well past `height` (e.g. after
	/// `mine_empty` advanced the real tip while this position went
	/// undiscovered). Confirmation depth is computed against the node's
	/// already-known best block, so a channel can reach `ChannelReady` from
	/// this call alone if the resulting depth already satisfies
	/// `minimum_depth` -- see `test_virtual_confirmation_at_historical_height`.
	pub fn feed_historical(&self, node: &Node, height: u32, txs: &[(usize, &Transaction)]) {
		let header = self.header_at(height);
		node.channel_manager.transactions_confirmed(&header, txs, height);
		node.chain_monitor.transactions_confirmed(&header, txs, height);
	}

	/// Like [`Self::mine_block`], but feeds a DIFFERENT `txs` list --
	/// typically the same transaction(s) at a different `index_in_block` --
	/// to `client` and `server`. Both see the same header/height (there is
	/// only one real chain); what differs is purely each node's own
	/// synthesized read of which "position" the funding transaction sits
	/// at, which is exactly the fiction this harness pins the contract of.
	/// Returns `(block_hash, height)`.
	pub fn mine_block_asymmetric(
		&mut self, client: &Node, client_txs: &[(usize, &Transaction)], server: &Node,
		server_txs: &[(usize, &Transaction)],
	) -> (BlockHash, u32) {
		let header = self.build_next_header();
		let height = self.height() + 1;

		client.channel_manager.transactions_confirmed(&header, client_txs, height);
		client.channel_manager.best_block_updated(&header, height);
		client.chain_monitor.transactions_confirmed(&header, client_txs, height);
		client.chain_monitor.best_block_updated(&header, height);

		server.channel_manager.transactions_confirmed(&header, server_txs, height);
		server.channel_manager.best_block_updated(&header, height);
		server.chain_monitor.transactions_confirmed(&header, server_txs, height);
		server.chain_monitor.best_block_updated(&header, height);

		self.headers.push(header);
		(header.block_hash(), height)
	}
}

// ---------------------------------------------------------------------------
// Event expectation helper
// ---------------------------------------------------------------------------

/// Drains `rx` until an event matching `pred` arrives or `timeout` elapses.
/// On timeout (or channel closure) panics, dumping every non-matching event
/// observed in the meantime -- prefer the `expect_event!` macro below, which
/// also captures the source pattern text for the panic message.
pub async fn expect_event_matching<F: Fn(&Event) -> bool>(
	rx: &mut mpsc::UnboundedReceiver<Event>, timeout: Duration, pred: F, pat_str: &str,
) -> Event {
	let deadline = Instant::now() + timeout;
	let mut seen = Vec::new();
	loop {
		let remaining = deadline.saturating_duration_since(Instant::now());
		if remaining.is_zero() {
			panic!(
				"timed out after {:?} waiting for event matching `{}`; events seen meanwhile: {:#?}",
				timeout, pat_str, seen
			);
		}
		match tokio::time::timeout(remaining, rx.recv()).await {
			Ok(Some(ev)) => {
				if pred(&ev) {
					return ev;
				}
				seen.push(ev);
			},
			Ok(None) => panic!(
				"event channel closed while waiting for event matching `{}`; events seen meanwhile: {:#?}",
				pat_str, seen
			),
			Err(_) => panic!(
				"timed out after {:?} waiting for event matching `{}`; events seen meanwhile: {:#?}",
				timeout, pat_str, seen
			),
		}
	}
}

/// Polls `pred` every 10ms until it returns `true`, panicking if `timeout`
/// elapses first. Used where an effect (e.g. a capture-broadcaster package)
/// may land synchronously or slightly asynchronously depending on internal
/// LDK scheduling that this suite deliberately doesn't hard-code.
pub async fn wait_until<F: Fn() -> bool>(pred: F, timeout: Duration) {
	let deadline = Instant::now() + timeout;
	loop {
		if pred() {
			return;
		}
		if Instant::now() > deadline {
			panic!("condition did not become true within {:?}", timeout);
		}
		tokio::time::sleep(Duration::from_millis(10)).await;
	}
}

/// Watches BOTH `a` and `b`'s event queues CONCURRENTLY for `window`,
/// panicking the instant either produces an `Event::ChannelReady`. Any
/// OTHER event on either side is drained and ignored: it does not end the
/// quiet window early and does not fail it. Watching both queues at once
/// (rather than polling one, then the other, in sequence) catches a
/// premature `ChannelReady` on whichever side emits it first without an
/// unrelated event on the other side stalling the check.
pub async fn expect_no_channel_ready_during(
	a: &mut mpsc::UnboundedReceiver<Event>, b: &mut mpsc::UnboundedReceiver<Event>, window: Duration,
) {
	let deadline = Instant::now() + window;
	loop {
		let remaining = deadline.saturating_duration_since(Instant::now());
		if remaining.is_zero() {
			return;
		}
		tokio::select! {
			ev = a.recv() => {
				if let Some(Event::ChannelReady { .. }) = ev {
					panic!("observed ChannelReady (side a) during a window that should have had none");
				}
			},
			ev = b.recv() => {
				if let Some(Event::ChannelReady { .. }) = ev {
					panic!("observed ChannelReady (side b) during a window that should have had none");
				}
			},
			_ = tokio::time::sleep(remaining) => {},
		}
	}
}

/// Restores a previously-taken panic hook when dropped, including on
/// unwind -- so a panic anywhere between taking the hook and the end of the
/// hook-swapped region (including one that escapes `catch_unwind`, e.g. a
/// double panic while already unwinding) can never leave the process
/// permanently running with the silent hook installed.
struct RestoreHookOnDrop<T>(Option<T>, fn(T));
impl<T> Drop for RestoreHookOnDrop<T> {
	fn drop(&mut self) {
		if let Some(hook) = self.0.take() {
			(self.1)(hook);
		}
	}
}

/// Serializes the entire hook-swap window across every caller. The panic
/// hook is process-global, not per-thread: without this, two tests
/// provoking a panic concurrently (this suite's default parallel test
/// execution) could interleave their hook swaps -- one test's restore
/// clobbering the other's still-in-use silent hook, or a genuine panic in
/// an unrelated third test landing while a silent hook happens to be
/// installed for either of them. Holding this for the whole swapped window
/// (see [`catch_panic_quietly`]) makes that impossible rather than merely
/// unlikely.
static PANIC_HOOK_LOCK: Mutex<()> = Mutex::new(());

/// Runs `f`, temporarily silencing the global panic hook so an
/// intentionally provoked panic (used to pin that a specific LDK assert or
/// guard really does fire, by catching it with `catch_unwind` and checking
/// its message) doesn't spam a stack trace into otherwise-clean test
/// output. The previous hook is restored via a drop guard, so it comes back
/// even if something unexpected unwinds out of this function; the whole
/// window is additionally serialized process-wide via [`PANIC_HOOK_LOCK`].
pub fn catch_panic_quietly<F: FnOnce() -> R + std::panic::UnwindSafe, R>(
	f: F,
) -> std::thread::Result<R> {
	// Declared before `_restore` so it drops AFTER it (Rust drops locals in
	// reverse declaration order): the hook is back in place before any
	// other caller can acquire this lock and start its own swap.
	let _serialize = PANIC_HOOK_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
	let _restore = RestoreHookOnDrop(Some(std::panic::take_hook()), std::panic::set_hook);
	std::panic::set_hook(Box::new(|_| {}));
	std::panic::catch_unwind(f)
}

/// `expect_event!(rx_expr, timeout_expr, pattern)` -- awaits the next event
/// on `rx_expr` matching `pattern`, polling up to `timeout_expr`, and
/// panics (dumping every event seen along the way) if none arrives in time.
macro_rules! expect_event {
	($rx:expr, $timeout:expr, $pat:pat) => {
		$crate::common::expect_event_matching(&mut $rx, $timeout, |__ev| matches!(__ev, $pat), stringify!($pat))
			.await
	};
	($rx:expr, $timeout:expr, $pat:pat if $guard:expr) => {
		$crate::common::expect_event_matching(
			&mut $rx,
			$timeout,
			|__ev| matches!(__ev, $pat if $guard),
			stringify!($pat if $guard),
		)
		.await
	};
}
pub(crate) use expect_event;

// ---------------------------------------------------------------------------
// Channel-open helpers shared across the release-contract tests
// ---------------------------------------------------------------------------

/// Everything captured while driving a channel from `create_channel` through
/// `ChannelPending` on both sides, via manual ("virtual") funding.
pub struct OpenArtifacts {
	/// The pre-funding id every open flow starts with; superseded by
	/// `channel_id` once `ChannelPending` fires. Kept for completeness --
	/// no current test needs to refer back to it, since every event past
	/// `FundingGenerationReady` is matched on the real `channel_id`.
	#[allow(dead_code)]
	pub temp_channel_id: ChannelId,
	pub channel_id: ChannelId,
	pub funding_outpoint: LdkOutPoint,
	pub bridge_tx: Transaction,
	pub channel_value_satoshis: u64,
	pub client_channel_type: ChannelTypeFeatures,
	pub server_channel_type: ChannelTypeFeatures,
}

/// Builds a one-input, one-output "bridge" transaction paying exactly
/// `value_sat` to `output_script`. The input is a fabricated, never-signed,
/// never-validated outpoint -- standing in for whatever real presigned
/// transaction chain would carry a real Ark bridge output.
///
/// GOTCHA: the dummy input's witness must be non-empty. LDK's
/// `check_for_funding_tx_confirmed` (lightning/src/ln/channel.rs) panics
/// with "Client called ChannelManager::funding_transaction_generated with
/// bogus transaction!" if, on the funding *outbound* side, any confirmed
/// funding-tx input has an empty witness (an anti-malleability guard). The
/// witness contents themselves are never validated -- only non-emptiness is
/// checked -- so a single dummy push is enough.
pub fn build_bridge_tx(value_sat: u64, output_script: ScriptBuf, fake_input_seed: u8) -> Transaction {
	Transaction {
		version: bitcoin::transaction::Version::TWO,
		lock_time: bitcoin::absolute::LockTime::ZERO,
		input: vec![TxIn {
			previous_output: fake_outpoint(fake_input_seed),
			script_sig: ScriptBuf::new(),
			sequence: Sequence::MAX,
			witness: Witness::from_slice(&[[0u8; 1]]),
		}],
		output: vec![TxOut { value: Amount::from_sat(value_sat), script_pubkey: output_script }],
	}
}

/// Deliberately malformed sibling of [`build_bridge_tx`]: identical shape,
/// but with the dummy input's witness left EMPTY, to provoke the funder-side
/// anti-malleability guard `build_bridge_tx`'s own doc comment describes
/// (see `test_funder_panics_on_empty_witness_funding_confirmation`).
pub fn build_bridge_tx_with_empty_witness(
	value_sat: u64, output_script: ScriptBuf, fake_input_seed: u8,
) -> Transaction {
	Transaction {
		version: bitcoin::transaction::Version::TWO,
		lock_time: bitcoin::absolute::LockTime::ZERO,
		input: vec![TxIn {
			previous_output: fake_outpoint(fake_input_seed),
			script_sig: ScriptBuf::new(),
			sequence: Sequence::MAX,
			witness: Witness::new(),
		}],
		output: vec![TxOut { value: Amount::from_sat(value_sat), script_pubkey: output_script }],
	}
}

/// Reimplementation of LDK's own (private) `fee_for_weight`
/// (`chain::chaininterface::fee_for_weight`): the minimum fee, in
/// satoshis, that a transaction (or package) of the given `weight` (in
/// weight units) must pay to meet `feerate_sat_per_1000_weight`, rounding
/// UP. Used to independently recompute the floor a bump-produced
/// transaction's actual fee should be checked against, rather than trusting
/// LDK's own arithmetic circularly.
pub fn fee_for_weight(feerate_sat_per_1000_weight: u32, weight: u64) -> u64 {
	(feerate_sat_per_1000_weight as u64 * weight).div_ceil(1000)
}

// ---------------------------------------------------------------------------
// Structural + cryptographic transaction assertions
//
// Deliberate scope boundary: these bind VALUES (by locating real prevouts in
// a transaction we already hold, never by trusting an event's self-reported
// numbers), SCRIPTS (the P2WSH script-hash binding a witness claims to
// satisfy), and OUR OWN signatures (P2WPKH inputs, where we hold the key and
// can verify cryptographically). They do NOT perform full script-interpreter
// or consensus validation (e.g. of the HTLC-success/-timeout script's
// internal branches, relative/absolute locktime enforcement, or fee-rate
// policy) -- that would need a consensus library this crate deliberately
// does not depend on.
// ---------------------------------------------------------------------------

/// Locates the (unique) P2A shared-anchor output in `tx` -- the fixed,
/// channel-independent script every zero-fee-commitment commitment
/// transaction pays its anchor to (`lightning::ln::chan_utils::
/// shared_anchor_script_pubkey`) -- and returns its `(vout, TxOut)`. Panics
/// if there isn't exactly one.
pub fn find_p2a_output(tx: &Transaction) -> (u32, TxOut) {
	let mut matches =
		tx.output.iter().enumerate().filter(|(_, o)| o.script_pubkey == shared_anchor_script_pubkey());
	let (vout, txout) = matches.next().expect("commitment tx should contain a P2A anchor output");
	assert!(matches.next().is_none(), "commitment tx should contain exactly one P2A anchor output");
	(vout as u32, txout.clone())
}

/// Asserts every input of `tx` spends a distinct outpoint. Summing input
/// values is meaningless (and could hide a real bug, e.g. a coin-selection
/// double-count) if the same prevout were listed twice, so this must run
/// before any fee computation that sums inputs.
pub fn assert_no_duplicate_outpoints(tx: &Transaction) {
	let mut seen = HashSet::new();
	for (i, txin) in tx.input.iter().enumerate() {
		assert!(
			seen.insert(txin.previous_output),
			"duplicate input outpoint {:?} at index {} (and earlier) in tx {}",
			txin.previous_output,
			i,
			tx.compute_txid()
		);
	}
}

/// Cryptographically verifies a P2WPKH input's witness: reconstructs the
/// BIP-143 sighash from the given (already-trusted, e.g. from
/// [`TestWalletSource`]'s own UTXO set) prevout script/value, confirms the
/// witness's own pubkey actually hashes to that prevout's program, and
/// secp-verifies the witness's signature against it. Panics with a
/// descriptive message on any structural or cryptographic mismatch.
pub fn assert_p2wpkh_witness_valid(
	tx: &Transaction, input_index: usize, prevout_script_pubkey: &ScriptBuf, prevout_value: Amount,
) {
	let witness = &tx.input[input_index].witness;
	assert_eq!(
		witness.len(),
		2,
		"P2WPKH witness should have exactly 2 elements (signature, pubkey), input {}",
		input_index
	);
	let sig_with_type = witness.nth(0).expect("signature element");
	let pubkey_bytes = witness.nth(1).expect("pubkey element");
	let (sighash_type_byte, der_sig) =
		sig_with_type.split_last().expect("non-empty signature element");
	let sighash_type = EcdsaSighashType::from_consensus(*sighash_type_byte as u32);
	let signature = Signature::from_der(der_sig)
		.unwrap_or_else(|e| panic!("input {}: invalid DER signature: {}", input_index, e));
	let pubkey = PublicKey::from_slice(pubkey_bytes)
		.unwrap_or_else(|e| panic!("input {}: invalid pubkey encoding: {}", input_index, e));

	// Hash the witness's raw pubkey bytes directly (preserving their
	// compression flag): re-serializing through a parsed key would silently
	// normalize an uncompressed key to compressed and let it evade this
	// binding.
	let expected_script_pubkey = ScriptBuf::new_p2wpkh(&bitcoin::WPubkeyHash::hash(pubkey_bytes));
	assert_eq!(
		&expected_script_pubkey, prevout_script_pubkey,
		"input {}: witness pubkey does not hash to the prevout's own P2WPKH program",
		input_index
	);

	let sighash = SighashCache::new(tx)
		.p2wpkh_signature_hash(input_index, prevout_script_pubkey, prevout_value, sighash_type)
		.unwrap_or_else(|e| panic!("input {}: failed to reconstruct BIP-143 sighash: {}", input_index, e));
	let msg = Message::from_digest(sighash.to_byte_array());
	let secp = Secp256k1::verification_only();
	secp.verify_ecdsa(&msg, &signature, &pubkey).unwrap_or_else(|e| {
		panic!(
			"input {}: signature does not verify against its own witness pubkey and the \
			 reconstructed BIP-143 sighash: {}",
			input_index, e
		)
	});
}

/// Asserts the script-hash binding an LDK-signed P2WSH input's witness (an
/// HTLC-success/-timeout claim) must satisfy: `sha256` of the witness's
/// final element (the witness script) must equal the 32-byte program
/// embedded in the prevout's own P2WSH `script_pubkey`. This confirms the
/// witness is attempting to satisfy the EXACT script the prevout committed
/// to -- it does NOT verify the witness's internal signature(s) against
/// that script (see the module-level scope note above).
pub fn assert_p2wsh_script_hash_binding(
	tx: &Transaction, input_index: usize, prevout_script_pubkey: &ScriptBuf,
) {
	let witness = &tx.input[input_index].witness;
	let witness_script = witness
		.last()
		.unwrap_or_else(|| panic!("input {}: empty witness has no witness-script element", input_index));
	let expected_script_pubkey = ScriptBuf::new_p2wsh(&WScriptHash::hash(witness_script));
	assert_eq!(
		&expected_script_pubkey, prevout_script_pubkey,
		"input {}: witness script does not hash to the prevout's own P2WSH program",
		input_index
	);
}

/// Drives `client.create_channel(..)` all the way through `Event::ChannelPending`
/// on both sides, using manual funding. This is the manual-funding open flow end to end;
/// callers needing a fully *ready* channel should follow up with
/// [`confirm_channel_open`].
pub async fn open_channel_up_to_pending(
	client: &mut Node, server: &mut Node, value_sat: u64, push_msat: u64, fake_input_seed: u8,
) -> OpenArtifacts {
	let temp_channel_id = client
		.channel_manager
		.create_channel(server.node_id, value_sat, push_msat, 0, None, None)
		.expect("create_channel");

	let open_request = expect_event!(
		server.events,
		Duration::from_secs(10),
		Event::OpenChannelRequest { .. }
	);
	// This is the funder's PROPOSED channel_type, as received in the
	// open_channel message -- worth pinning here (negotiation hasn't
	// happened yet), but NOT what should end up in `OpenArtifacts`: the
	// server's own negotiated type comes from its own `ChannelPending`
	// event below.
	let server_side_temp_id = match &open_request {
		Event::OpenChannelRequest { temporary_channel_id, channel_type, counterparty_node_id, .. } => {
			assert_eq!(*counterparty_node_id, client.node_id);
			assert!(
				channel_type.supports_anchor_zero_fee_commitments(),
				"server should have been offered a zero-fee-commitment channel type, got {:?}",
				channel_type
			);
			*temporary_channel_id
		},
		_ => unreachable!(),
	};
	assert_eq!(server_side_temp_id, temp_channel_id);

	server
		.channel_manager
		.accept_inbound_channel(&server_side_temp_id, &client.node_id, 0, None)
		.expect("accept_inbound_channel");

	let funding_ready = expect_event!(
		client.events,
		Duration::from_secs(10),
		Event::FundingGenerationReady { .. }
	);
	let (output_script, channel_value_satoshis) = match &funding_ready {
		Event::FundingGenerationReady {
			temporary_channel_id, counterparty_node_id, output_script, channel_value_satoshis, ..
		} => {
			assert_eq!(*temporary_channel_id, temp_channel_id);
			assert_eq!(*counterparty_node_id, server.node_id);
			assert_eq!(*channel_value_satoshis, value_sat);
			(output_script.clone(), *channel_value_satoshis)
		},
		_ => unreachable!(),
	};

	let bridge_tx = build_bridge_tx(channel_value_satoshis, output_script, fake_input_seed);
	let funding_outpoint = LdkOutPoint { txid: bridge_tx.compute_txid(), index: 0 };

	client
		.channel_manager
		.unsafe_manual_funding_transaction_generated(temp_channel_id, server.node_id, funding_outpoint)
		.expect("unsafe_manual_funding_transaction_generated");

	let broadcast_safe = expect_event!(
		client.events,
		Duration::from_secs(10),
		Event::FundingTxBroadcastSafe { .. }
	);
	// NB: unlike `unsafe_manual_funding_transaction_generated`'s `OutPoint`
	// param (which is `lightning::chain::transaction::OutPoint`, txid + u16
	// index), most `Event` funding_txo fields are plain `bitcoin::OutPoint`
	// (only `ChannelClosed::channel_funding_txo` uses the LDK type) -- so
	// comparisons below go through `into_bitcoin_outpoint()`.
	let funding_outpoint_btc = funding_outpoint.into_bitcoin_outpoint();

	match &broadcast_safe {
		Event::FundingTxBroadcastSafe { funding_txo, former_temporary_channel_id, .. } => {
			assert_eq!(*funding_txo, funding_outpoint_btc);
			assert_eq!(*former_temporary_channel_id, temp_channel_id);
		},
		_ => unreachable!(),
	}

	let client_pending = expect_event!(
		client.events,
		Duration::from_secs(10),
		Event::ChannelPending { .. }
	);
	let (channel_id, client_channel_type) = match &client_pending {
		Event::ChannelPending { channel_id, funding_txo, channel_type, .. } => {
			assert_eq!(*funding_txo, funding_outpoint_btc);
			let ct = channel_type.clone().expect("channel_type present on ChannelPending");
			assert!(ct.supports_anchor_zero_fee_commitments());
			(*channel_id, ct)
		},
		_ => unreachable!(),
	};

	let server_pending = expect_event!(
		server.events,
		Duration::from_secs(10),
		Event::ChannelPending { .. }
	);
	// The server's OWN negotiated channel_type -- as opposed to the
	// funder's proposal captured from `OpenChannelRequest` above -- is what
	// actually governs this channel on the server's side.
	let server_channel_type = match &server_pending {
		Event::ChannelPending { channel_id: server_channel_id, funding_txo, channel_type, .. } => {
			assert_eq!(*server_channel_id, channel_id);
			assert_eq!(*funding_txo, funding_outpoint_btc);
			let ct = channel_type.clone().expect("channel_type present on ChannelPending");
			assert!(ct.supports_anchor_zero_fee_commitments());
			ct
		},
		_ => unreachable!(),
	};

	OpenArtifacts {
		temp_channel_id,
		channel_id,
		funding_outpoint,
		bridge_tx,
		channel_value_satoshis,
		client_channel_type,
		server_channel_type,
	}
}

/// Feeds `artifacts.bridge_tx`'s confirmation to both nodes at
/// `index_in_block`, then waits for `Event::ChannelReady` on both sides.
pub async fn confirm_channel_open(
	client: &mut Node, server: &mut Node, chain: &mut SyntheticChain, artifacts: &OpenArtifacts,
	index_in_block: usize,
) {
	chain.mine_block(client, server, &[(index_in_block, &artifacts.bridge_tx)]);

	let client_ready = expect_event!(
		client.events,
		Duration::from_secs(10),
		Event::ChannelReady { .. }
	);
	match &client_ready {
		Event::ChannelReady { channel_id, .. } => assert_eq!(*channel_id, artifacts.channel_id),
		_ => unreachable!(),
	}

	let server_ready = expect_event!(
		server.events,
		Duration::from_secs(10),
		Event::ChannelReady { .. }
	);
	match &server_ready {
		Event::ChannelReady { channel_id, .. } => assert_eq!(*channel_id, artifacts.channel_id),
		_ => unreachable!(),
	}
}

/// Full open: create, accept, manually fund, confirm, wait for readiness on
/// both sides.
pub async fn open_and_confirm_channel(
	client: &mut Node, server: &mut Node, chain: &mut SyntheticChain, value_sat: u64, push_msat: u64,
	fake_input_seed: u8,
) -> OpenArtifacts {
	let artifacts =
		open_channel_up_to_pending(client, server, value_sat, push_msat, fake_input_seed).await;
	confirm_channel_open(client, server, chain, &artifacts, 1).await;
	artifacts
}

// ---------------------------------------------------------------------------
// Payment helper shared by the reload/SCID-position tests
// ---------------------------------------------------------------------------

/// Sends `amount_msat` directly from `client` to `server` over their
/// existing channel, waits for it to show up as claimable, claims it, and
/// waits for both `PaymentClaimed` and `PaymentSent` to settle -- the
/// "there's real, non-trivial state worth preserving" and "the channel
/// still actually works" building block used throughout this suite,
/// including back-to-back in both directions.
///
/// GOTCHA: `client`'s available outbound capacity for a channel doesn't
/// necessarily reflect a just-claimed inbound payment the INSTANT
/// `PaymentClaimed`/`PaymentSent` have fired for the PREVIOUS payment --
/// the final `revoke_and_ack` finishing that claim's commitment cycle can
/// still be in flight. Sending immediately back-to-back in the opposite
/// direction can otherwise race `find_route` into seeing stale (zero)
/// liquidity and failing with `RouteNotFound`. Waiting here for the
/// resulting capacity to actually show up avoids hard-coding a settle
/// delay.
pub async fn send_and_claim_payment(client: &mut Node, server: &mut Node, amount_msat: u64) {
	wait_until(
		|| {
			client
				.channel_manager
				.list_usable_channels()
				.iter()
				.any(|c| c.counterparty.node_id == server.node_id && c.next_outbound_htlc_limit_msat >= amount_msat)
		},
		Duration::from_secs(10),
	)
	.await;

	let (payment_hash, payment_secret) = server
		.channel_manager
		.create_inbound_payment(Some(amount_msat), 3600, None)
		.expect("create_inbound_payment");

	client
		.channel_manager
		.send_payment(
			payment_hash,
			RecipientOnionFields::secret_only(payment_secret),
			PaymentId(payment_hash.0),
			RouteParameters::from_payment_params_and_value(
				PaymentParameters::from_node_id(server.node_id, 144),
				amount_msat,
			),
			Retry::Attempts(0),
		)
		.expect("send_payment");

	let claimable =
		expect_event!(server.events, Duration::from_secs(10), Event::PaymentClaimable { .. });
	let preimage = match &claimable {
		Event::PaymentClaimable { purpose, .. } => {
			purpose.preimage().expect("preimage known for a create_inbound_payment invoice")
		},
		_ => unreachable!(),
	};
	server.channel_manager.claim_funds(preimage);

	expect_event!(server.events, Duration::from_secs(10), Event::PaymentClaimed { .. });
	expect_event!(client.events, Duration::from_secs(10), Event::PaymentSent { .. });
}
