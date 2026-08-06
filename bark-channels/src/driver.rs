//! The background event driver.
//!
//! Composes `lightning-background-processor`'s async processor over the
//! node's handles: it drains both event queues (`ChannelManager` and
//! `ChainMonitor`) through the caller's handler, drives pending HTLC
//! forwards, peer events, and timer ticks, and persists the singleton
//! `ChannelManager` blob through the [`ManagerStore`] whenever LDK flags it
//! dirty. Channel-*monitor* persistence is not this driver's business — it
//! stays on the node's synchronous [`MonitorPersist`] seam.
//!
//! Because the manager blob is written asynchronously, "the handler returned"
//! never implies "the manager state is durable": any release the application
//! derives from an event must either be re-derivable from its own durable
//! state or wait for a manager-persistence barrier.
//!
//! [`MonitorPersist`]: crate::node::MonitorPersist

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lightning::events::{Event, ReplayEvent};
use lightning::routing::gossip::{NetworkGraph, P2PGossipSync};
use lightning::routing::scoring::FixedPenaltyScorer;
use lightning::routing::utxo::UtxoLookup;
use lightning::sign::{ChangeDestinationSource, OutputSpender};
use lightning::util::persist::KVStore;
use lightning::util::sweep::OutputSweeper;
use lightning_background_processor::{
	process_events_async, GossipSync, NO_LIQUIDITY_MANAGER, NO_ONION_MESSENGER,
};
use lightning_rapid_gossip_sync::RapidGossipSync;
use tokio_util::sync::CancellationToken;

use crate::node::{
	Broadcaster, ChainMonitor, ChannelManager, NoFilter, NodeFeeEstimator, NodeLogger, PeerManager,
};

/// The store holding the singleton serialized `ChannelManager` (and nothing
/// else this node writes). Implementations must honor [`KVStore`]'s
/// same-key write-ordering contract — the driver issues manager writes
/// back-to-back and an older blob must never survive a newer one.
pub type ManagerStore = Arc<dyn KVStore + Send + Sync>;

/// Phantom for the on-chain output sweeper this node never runs: nothing
/// LDK could sweep here relays on its own, every claim rides the
/// application's broadcast pipeline. Only names the `None` below.
type NoSweeper = Arc<
	OutputSweeper<
		Broadcaster,
		Arc<dyn ChangeDestinationSource + Send + Sync>,
		NodeFeeEstimator,
		NoFilter,
		ManagerStore,
		NodeLogger,
		Arc<dyn OutputSpender + Send + Sync>,
	>,
>;

/// Phantom for the pathfinding scorer this node never persists (no gossip,
/// no scoring). Only names the `None` below.
type NoScorer = Arc<Mutex<FixedPenaltyScorer>>;

/// Phantom for the gossip sync this node never runs, pinned to `'static`:
/// `GossipSync::none()`'s reference-typed phantoms otherwise pick up an
/// anonymous lifetime that infects the whole driver future and breaks
/// spawning it.
type NoGossip = GossipSync<
	&'static P2PGossipSync<
		&'static NetworkGraph<NodeLogger>,
		&'static (dyn UtxoLookup + Send + Sync),
		NodeLogger,
	>,
	&'static RapidGossipSync<&'static NetworkGraph<NodeLogger>, NodeLogger>,
	&'static NetworkGraph<NodeLogger>,
	&'static (dyn UtxoLookup + Send + Sync),
	NodeLogger,
>;

/// Runs the node's event processing until `shutdown` is cancelled or
/// persistence fails; the returned future is the node's whole background
/// life and completes only on one of those two.
///
/// The handler is invoked for every `ChannelManager` and `ChainMonitor`
/// event. Returning `Err(ReplayEvent)` makes LDK re-deliver the same event
/// later — with the whole queue behind it: replay is for *transient local*
/// failures only, never a response to peer-controlled input (a poisoned
/// event would wedge every channel's events behind it).
///
/// The future is boxed here rather than returned as an `async fn`'s opaque
/// type: the processor's state machine only proves `Send + 'static` where
/// its concrete internals are visible, so the reveal must happen inside
/// this crate for callers to be able to spawn it.
pub fn run<Handler, HandlerFuture>(
	manager_store: ManagerStore, event_handler: Handler, channel_manager: Arc<ChannelManager>,
	chain_monitor: Arc<ChainMonitor>, peer_manager: Arc<PeerManager>, logger: NodeLogger,
	shutdown: CancellationToken,
) -> Pin<Box<dyn Future<Output = Result<(), lightning::io::Error>> + Send>>
where
	Handler: Fn(Event) -> HandlerFuture + Send + Sync + 'static,
	HandlerFuture: Future<Output = Result<(), ReplayEvent>> + Send + 'static,
{
	let sleeper = move |d: Duration| {
		let shutdown = shutdown.clone();
		Box::pin(async move {
			tokio::select! {
				_ = tokio::time::sleep(d) => false,
				_ = shutdown.cancelled_owned() => true,
			}
		}) as Pin<Box<dyn Future<Output = bool> + Send>>
	};

	let gossip_sync: NoGossip = GossipSync::none();
	Box::pin(process_events_async(
		manager_store,
		event_handler,
		chain_monitor,
		channel_manager,
		NO_ONION_MESSENGER,
		gossip_sync,
		peer_manager,
		NO_LIQUIDITY_MANAGER,
		None::<NoSweeper>,
		logger,
		None::<NoScorer>,
		sleeper,
		false,
		|| None,
	))
}

// Compile-time pin: the driver future must be spawnable ('static) — the
// server hands it to its runtime.
#[allow(dead_code)]
fn driver_future_is_spawnable(
	store: ManagerStore, cm: Arc<ChannelManager>, mon: Arc<ChainMonitor>, pm: Arc<PeerManager>,
	logger: NodeLogger, token: CancellationToken,
) {
	fn is_static<T: 'static>(_: T) {}
	is_static(run(store, |_e| std::future::ready(Ok(())), cm, mon, pm, logger, token));
}
