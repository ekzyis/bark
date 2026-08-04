//! Assembly of the embedded LDK node.
//!
//! The node's collaborator seams are LDK's own traits, type-erased behind
//! `Arc<dyn …>` so every deployment — a test harness injecting capture
//! doubles, a server injecting database-backed persistence and a
//! nursery-backed broadcaster — instantiates the same concrete node types.
//! What this module fixes deliberately:
//!
//! - **No chain-filtering source.** Confirmations are application-fed
//!   ([`lightning::chain::Confirm`]); there is no `Filter`.
//! - **No gossip, no graph-based pathfinding.** The network graph is empty
//!   and never populated; peers are known counterparties and payments ride
//!   explicit first-hop channels. A fixed-zero-penalty scorer exists solely
//!   to satisfy the router's signature over that empty graph — it is never
//!   updated and never persisted. Onion payloads are still processed (an
//!   HTLC addressed to this node decodes normally).
//! - **One [`KeysManager`]** fills the entropy, node-signer, and
//!   signer-provider roles; channel funding keys are the ordinary
//!   per-channel LDK-derived keys.

use std::io::Cursor;
use std::sync::{Arc, Mutex};

use bitcoin::hash_types::BlockHash;

use lightning::chain::chainmonitor::ChainMonitor as LdkChainMonitor;
use lightning::chain::chainmonitor::Persist;
use lightning::chain::chaininterface::{BroadcasterInterface, FeeEstimator};
use lightning::chain::channelmonitor::ChannelMonitor;
use lightning::chain::{Filter, Watch};
use lightning::events::bump_transaction::{
	BumpTransactionEventHandler, Wallet, WalletSource,
};
use lightning::ln::channelmanager::{
	ChainParameters, ChannelManager as LdkChannelManager, ChannelManagerReadArgs,
};
use lightning::ln::peer_handler::{
	IgnoringMessageHandler, MessageHandler, PeerManager as LdkPeerManager,
};
use lightning::onion_message::messenger::DefaultMessageRouter;
use lightning::routing::gossip::NetworkGraph;
use lightning::routing::router::DefaultRouter;
use lightning::routing::scoring::FixedPenaltyScorer;
use lightning::sign::{InMemorySigner, KeysManager, NodeSigner, Recipient};
use lightning::util::config::UserConfig;
use lightning::util::ser::{ReadableArgs, Writeable};

/// The signer type produced by [`KeysManager`], and thus the `ChannelSigner`
/// every generic channel-monitor-shaped type below is instantiated with.
pub type Signer = InMemorySigner;

/// Confirmations are application-fed, so the `Filter` slot is a
/// never-constructed trait object.
pub type NoFilter = Arc<dyn Filter + Send + Sync>;

/// The transaction-broadcast seam. Deployments decide what "broadcast"
/// means — a test captures, a server hands the package to its own
/// fee-bumping broadcast pipeline. The node never assumes the transaction
/// reached a mempool.
pub type Broadcaster = Arc<dyn BroadcasterInterface + Send + Sync>;

/// The fee-estimation seam.
pub type NodeFeeEstimator = Arc<dyn FeeEstimator + Send + Sync>;

/// The logging seam.
pub type NodeLogger = Arc<dyn lightning::util::logger::Logger + Send + Sync>;

/// The channel-monitor persistence seam. Persistence is synchronous
/// (persist-before-sign): a call must not return until the write is
/// durable, and the implementation must not block the caller's async
/// runtime while it waits.
pub type MonitorPersist = Arc<dyn Persist<Signer> + Send + Sync>;

/// This node's concrete `ChainMonitor` over the erased seams.
pub type ChainMonitor = LdkChainMonitor<
	Signer,
	NoFilter,
	Broadcaster,
	NodeFeeEstimator,
	NodeLogger,
	MonitorPersist,
	Arc<KeysManager>,
>;

/// A scorer with a single fixed per-hop penalty; there is no network graph
/// to score competing paths against.
pub type Scorer = Arc<Mutex<FixedPenaltyScorer>>;

/// This node's concrete pathfinding `Router`, over the (always-empty)
/// [`NetworkGraph`].
pub type Router = DefaultRouter<
	Arc<NetworkGraph<NodeLogger>>,
	NodeLogger,
	Arc<KeysManager>,
	Scorer,
	(),
	FixedPenaltyScorer,
>;

/// This node's concrete blinded-path/onion-message router.
pub type MessageRouter =
	DefaultMessageRouter<Arc<NetworkGraph<NodeLogger>>, NodeLogger, Arc<KeysManager>>;

/// This node's concrete `ChannelManager`: one [`KeysManager`] filling the
/// entropy/node-signer/signer-provider roles, wired to [`ChainMonitor`],
/// [`Router`], and [`MessageRouter`].
pub type ChannelManager = LdkChannelManager<
	Arc<ChainMonitor>,
	Broadcaster,
	Arc<KeysManager>,
	Arc<KeysManager>,
	Arc<KeysManager>,
	NodeFeeEstimator,
	Arc<Router>,
	Arc<MessageRouter>,
	NodeLogger,
>;

/// This node's concrete `PeerManager`, fixed to `lightning-net-tokio`'s
/// `SocketDescriptor` and [`ChannelManager`] as the only real message
/// handler — routing/onion/custom/send-only messages are all ignored.
pub type PeerManager = LdkPeerManager<
	lightning_net_tokio::SocketDescriptor,
	Arc<ChannelManager>,
	Arc<IgnoringMessageHandler>,
	Arc<IgnoringMessageHandler>,
	NodeLogger,
	Arc<IgnoringMessageHandler>,
	Arc<KeysManager>,
	Arc<IgnoringMessageHandler>,
>;

/// This node's concrete CPFP/HTLC fee-bumping event handler, over the same
/// broadcast seam and a [`Wallet`] wrapping an erased [`WalletSource`].
pub type NodeBumpTransactionEventHandler = BumpTransactionEventHandler<
	Broadcaster,
	Arc<Wallet<Arc<dyn WalletSource + Send + Sync>, NodeLogger>>,
	Arc<KeysManager>,
	NodeLogger,
>;

/// The collaborators a deployment injects into [`build`]/[`reload`].
///
/// Cheap to clone; all four are shared handles.
#[derive(Clone)]
pub struct Seams {
	pub broadcaster: Broadcaster,
	pub fee_estimator: NodeFeeEstimator,
	pub logger: NodeLogger,
	pub persist: MonitorPersist,
}

/// The assembled node: every handle a caller needs to run, feed, and
/// eventually persist it. Construction does not start any background
/// processing — driving the event queues is the caller's (or the event
/// driver's) job.
pub struct Handles {
	pub node_id: bitcoin::secp256k1::PublicKey,
	pub channel_manager: Arc<ChannelManager>,
	pub chain_monitor: Arc<ChainMonitor>,
	pub peer_manager: Arc<PeerManager>,
	pub keys_manager: Arc<KeysManager>,
	pub network_graph: Arc<NetworkGraph<NodeLogger>>,
}

fn routers(
	network: bitcoin::Network, logger: &NodeLogger, keys_manager: &Arc<KeysManager>,
) -> (Arc<NetworkGraph<NodeLogger>>, Arc<Router>, Arc<MessageRouter>) {
	let network_graph = Arc::new(NetworkGraph::new(network, logger.clone()));
	let scorer: Scorer = Arc::new(Mutex::new(FixedPenaltyScorer::with_penalty(0)));
	let router = Arc::new(DefaultRouter::new(
		network_graph.clone(),
		logger.clone(),
		keys_manager.clone(),
		scorer,
		(),
	));
	let message_router =
		Arc::new(DefaultMessageRouter::new(network_graph.clone(), keys_manager.clone()));
	(network_graph, router, message_router)
}

fn peer_manager_for(
	channel_manager: &Arc<ChannelManager>, keys_manager: &Arc<KeysManager>, logger: &NodeLogger,
	current_timestamp: u32, ephemeral_bytes: &[u8; 32],
) -> Arc<PeerManager> {
	let msg_handler = MessageHandler {
		chan_handler: channel_manager.clone(),
		route_handler: Arc::new(IgnoringMessageHandler {}),
		onion_message_handler: Arc::new(IgnoringMessageHandler {}),
		custom_message_handler: Arc::new(IgnoringMessageHandler {}),
		send_only_message_handler: Arc::new(IgnoringMessageHandler {}),
	};
	Arc::new(LdkPeerManager::new(
		msg_handler,
		current_timestamp,
		ephemeral_bytes,
		logger.clone(),
		keys_manager.clone(),
	))
}

/// Assembles a fresh node.
///
/// `keys_manager` carries the node identity; the caller owns the seed and
/// the `KeysManager` starting-time uniqueness contract (see [`reload`]).
/// `current_timestamp` seeds LDK's monotonic counters and `ephemeral_bytes`
/// seeds the peer transport's noise-handshake ephemeral keys: production
/// callers must pass a real wall-clock reading and CSPRNG output
/// respectively — fixed values are only acceptable in a reproducible test.
pub fn build(
	seams: Seams, keys_manager: Arc<KeysManager>, user_config: UserConfig,
	chain_params: ChainParameters, current_timestamp: u32, ephemeral_bytes: &[u8; 32],
) -> Handles {
	let (network_graph, router, message_router) =
		routers(chain_params.network, &seams.logger, &keys_manager);

	let chain_monitor: Arc<ChainMonitor> = Arc::new(LdkChainMonitor::new(
		None,
		seams.broadcaster.clone(),
		seams.logger.clone(),
		seams.fee_estimator.clone(),
		seams.persist.clone(),
		keys_manager.clone(),
		keys_manager.get_peer_storage_key(),
	));

	let channel_manager = Arc::new(LdkChannelManager::new(
		seams.fee_estimator.clone(),
		chain_monitor.clone(),
		seams.broadcaster.clone(),
		router,
		message_router,
		seams.logger.clone(),
		keys_manager.clone(),
		keys_manager.clone(),
		keys_manager.clone(),
		user_config,
		chain_params,
		current_timestamp,
	));

	let node_id = keys_manager.get_node_id(Recipient::Node).expect("node id");
	let peer_manager = peer_manager_for(
		&channel_manager,
		&keys_manager,
		&seams.logger,
		current_timestamp,
		ephemeral_bytes,
	);

	Handles { node_id, channel_manager, chain_monitor, peer_manager, keys_manager, network_graph }
}

/// Rebuilds a node from persisted state, fail-fast.
///
/// Any monitor or manager deserialization failure **panics**: continuing
/// with a fresh manager would silently drop the justice monitors that make
/// force-close claims enforceable. Every restored monitor is re-registered
/// with the fresh [`ChainMonitor`] before this returns (deserialization
/// alone does not watch anything).
///
/// The returned node is dormant: no background processing is running, no
/// timer tick has fired, and its chain view is wherever the persisted state
/// left it. The caller must re-establish the real chain view before
/// starting event processing.
///
/// `keys_manager` must reconstruct the same node identity: the same seed,
/// but a **fresh** starting time (`KeysManager::new`'s uniqueness contract
/// — the starting time seeds derivation of *future* per-channel key
/// material only; existing channels' signers re-derive from their persisted
/// `channel_keys_id`, which bakes in the *generating* instance's starting
/// time, so bumping it never orphans an open channel).
#[allow(clippy::too_many_arguments)] // a constructor taking exactly its collaborators
pub fn reload(
	seams: Seams, keys_manager: Arc<KeysManager>, user_config: UserConfig,
	network: bitcoin::Network, channel_manager_bytes: &[u8],
	monitor_bytes: impl IntoIterator<Item = Vec<u8>>, current_timestamp: u32,
	ephemeral_bytes: &[u8; 32],
) -> Handles {
	let (network_graph, router, message_router) = routers(network, &seams.logger, &keys_manager);

	let chain_monitor: Arc<ChainMonitor> = Arc::new(LdkChainMonitor::new(
		None,
		seams.broadcaster.clone(),
		seams.logger.clone(),
		seams.fee_estimator.clone(),
		seams.persist.clone(),
		keys_manager.clone(),
		keys_manager.get_peer_storage_key(),
	));

	// Deserialize every monitor first: `ChannelManagerReadArgs` wants
	// `&ChannelMonitor` references into them.
	let mut monitors: Vec<ChannelMonitor<Signer>> = Vec::new();
	for bytes in monitor_bytes {
		let (_block_hash, monitor): (BlockHash, ChannelMonitor<Signer>) = ReadableArgs::read(
			&mut Cursor::new(bytes.as_slice()),
			(keys_manager.as_ref(), keys_manager.as_ref()),
		)
		.expect("deserialize ChannelMonitor");
		monitors.push(monitor);
	}

	let (_block_hash, channel_manager): (BlockHash, Arc<ChannelManager>) = {
		let monitor_refs: Vec<&ChannelMonitor<Signer>> = monitors.iter().collect();
		let read_args = ChannelManagerReadArgs::new(
			keys_manager.clone(),
			keys_manager.clone(),
			keys_manager.clone(),
			seams.fee_estimator.clone(),
			chain_monitor.clone(),
			seams.broadcaster.clone(),
			router,
			message_router,
			seams.logger.clone(),
			user_config,
			monitor_refs,
		);
		ReadableArgs::read(&mut Cursor::new(channel_manager_bytes), read_args)
			.expect("deserialize ChannelManager")
	};

	// Per `ChannelManagerReadArgs`'s doc, reading does NOT register the
	// monitors with the chain monitor; a node running without its monitors
	// watched has no justice path, so this is not optional.
	for monitor in monitors {
		let channel_id = monitor.channel_id();
		chain_monitor.watch_channel(channel_id, monitor).expect("watch_channel on reload");
	}

	let node_id = keys_manager.get_node_id(Recipient::Node).expect("node id");
	let peer_manager = peer_manager_for(
		&channel_manager,
		&keys_manager,
		&seams.logger,
		current_timestamp,
		ephemeral_bytes,
	);

	Handles { node_id, channel_manager, chain_monitor, peer_manager, keys_manager, network_graph }
}

/// Serializes the current `ChannelManager` for [`reload`]. Monitors are the
/// [`Persist`] implementation's responsibility; the manager blob is the
/// caller's. Snapshot only a quiesced node: with event processing and peer
/// transports still running, the serialized manager can be newer than the
/// monitors a crash would leave behind.
pub fn serialize_channel_manager(channel_manager: &ChannelManager) -> Vec<u8> {
	channel_manager.encode()
}
