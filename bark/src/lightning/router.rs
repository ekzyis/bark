//! Client-side Lightning pathfinding: a [`NetworkGraph`] (synced via RGS) + a
//! [`ProbabilisticScorer`], and [`Router::build_onion`] which runs `find_route`
//! with the gateway as the source node and returns a wire-ready onion for the
//! gateway to emit via CLN `SendOnion`. See `docs/lightning-client-pathfinding.md`.
//! v1 is single-path (no MPP) and single-attempt.

use std::cmp;
use std::sync::Arc;

use bitcoin::Network;
use bitcoin::hashes::Hash;
use bitcoin::secp256k1::{PublicKey, SecretKey};
use lightning::ln::channelmanager::RecipientOnionFields;
use lightning::ln::onion_utils::create_payment_onion;
use lightning::routing::gossip::NetworkGraph;
use lightning::routing::router::{find_route, PaymentParameters, RouteParameters};
use lightning::routing::scoring::{
	ProbabilisticScorer, ProbabilisticScoringDecayParameters, ProbabilisticScoringFeeParameters,
};
use lightning::util::logger::{Level, Logger, Record};
use lightning::util::ser::{ReadableArgs, Writeable};
use lightning_invoice::Bolt11Invoice;
use lightning_rapid_gossip_sync::RapidGossipSync;
use parking_lot::Mutex;

use crate::SECP;

/// A finished onion plus the clear-text the gateway needs to emit the first
/// HTLC (it learns only these, never the route or destination).
#[derive(Debug, Clone)]
pub struct OnionPart {
	/// The 1366-byte BOLT-04 onion packet.
	pub onion: Vec<u8>,
	/// The gateway's peer to send the first HTLC to (`path.hops[0]`).
	pub first_hop_peer_id: PublicKey,
	/// First HTLC amount in msat (payment + downstream routing fees).
	pub first_hop_amount_msat: u64,
	/// Absolute first-hop CLTV LDK computed against `cur_block_height`; the
	/// gateway must reconcile it against its own tip when it emits (see §7 skew).
	pub first_hop_cltv: u32,
}

/// Bridges LDK's [`Logger`] onto the `log` crate.
struct LogAdapter;

impl Logger for LogAdapter {
	fn log(&self, record: Record) {
		let level = match record.level {
			Level::Gossip | Level::Trace => log::Level::Trace,
			Level::Debug => log::Level::Debug,
			Level::Info => log::Level::Info,
			Level::Warn => log::Level::Warn,
			Level::Error => log::Level::Error,
		};
		log::log!(target: "bark::ln::router", level, "{}", record.args);
	}
}

type Graph = NetworkGraph<Arc<LogAdapter>>;
type Scorer = ProbabilisticScorer<Arc<Graph>, Arc<LogAdapter>>;

/// Errors building a route/onion for a Lightning send.
#[derive(Debug, thiserror::Error)]
pub enum RouterError {
	#[error("no route found to destination: {0}")]
	NoRoute(&'static str),
	/// v1 does not split payments; surfaced so the caller can fall back.
	#[error("route requires multipath (MPP), which is not supported in v1")]
	MultiPathUnsupported,
	#[error("failed to build payment onion: {0:?}")]
	OnionBuild(lightning::util::errors::APIError),
}

/// The client's view of the Lightning network used for pathfinding.
pub struct Router {
	network_graph: Arc<Graph>,
	scorer: Mutex<Scorer>,
	logger: Arc<LogAdapter>,
}

impl Router {
	/// Creates a router for `network`, deserializing `persisted` (from
	/// [`serialize_graph`](Self::serialize_graph)) when present. Absent or corrupt
	/// data falls back to an empty graph so a bad blob never blocks wallet open;
	/// it re-syncs from RGS next sync.
	pub fn load(network: Network, persisted: Option<&[u8]>) -> Router {
		let logger = Arc::new(LogAdapter);
		let network_graph = persisted
			.and_then(|bytes| {
				match <Graph as ReadableArgs<Arc<LogAdapter>>>::read(&mut &bytes[..], logger.clone()) {
					Ok(graph) => Some(graph),
					Err(e) => {
						log::warn!("ignoring corrupt persisted gossip graph, re-syncing: {:?}", e);
						None
					},
				}
			})
			.unwrap_or_else(|| NetworkGraph::new(network, logger.clone()));
		Router::from_graph(Arc::new(network_graph), logger)
	}

	fn from_graph(network_graph: Arc<Graph>, logger: Arc<LogAdapter>) -> Router {
		let scorer = ProbabilisticScorer::new(
			ProbabilisticScoringDecayParameters::default(),
			network_graph.clone(),
			logger.clone(),
		);
		Router { network_graph, scorer: Mutex::new(scorer), logger }
	}

	/// Serializes the current network graph for persistence. Feed the bytes back
	/// to [`load`](Self::load) on the next startup to avoid a full re-sync.
	pub fn serialize_graph(&self) -> Vec<u8> {
		self.network_graph.encode()
	}

	/// The `last_sync_timestamp` to pass on the next incremental RGS fetch, or
	/// `None` if no RGS snapshot has ever been applied (fetch a full snapshot).
	pub fn last_sync_timestamp(&self) -> Option<u32> {
		self.network_graph.get_last_rapid_gossip_sync_timestamp()
	}

	/// Number of channels in the graph, to distinguish "no route to this
	/// destination" from "no graph at all".
	pub fn channel_count(&self) -> usize {
		self.network_graph.read_only().channels().len()
	}

	/// Applies a Rapid Gossip Sync snapshot (full or incremental) fetched from an
	/// RGS server. Returns the timestamp to pass as `last_seen` on the next
	/// incremental fetch.
	pub fn apply_rgs_snapshot(&self, snapshot: &[u8]) -> anyhow::Result<u32> {
		let rgs = RapidGossipSync::new(self.network_graph.clone(), self.logger.clone());
		let timestamp = rgs.update_network_graph(snapshot)
			.map_err(|e| anyhow!("failed to apply RGS snapshot: {:?}", e))?;
		Ok(timestamp)
	}

	/// Builds the onion for paying `invoice` of `amount_msat`, routed from the
	/// gateway's node over the synced graph. `cur_block_height` is best-height + 1
	/// (LDK's final-CLTV anchor).
	///
	/// `max_total_routing_fee_msat` caps the fee: the HTLC-VTXO collateral is
	/// sized to the route's first-hop amount, so an uncapped fee is uncapped
	/// collateral. `max_total_cltv_expiry_delta` caps the route's stacked CLTV
	/// (and thus the first-hop CLTV): the server rejects onions whose first-hop
	/// CLTV comes too close to the HTLC-VTXO expiry, and finding that out at
	/// initiate costs a cosign + revocation cycle. No route within the caps
	/// returns [`RouterError::NoRoute`] (the caller falls back). Returns
	/// [`RouterError::MultiPathUnsupported`] if the only route needs MPP.
	pub fn build_onion(
		&self,
		gateway_node_id: &PublicKey,
		invoice: &Bolt11Invoice,
		amount_msat: u64,
		cur_block_height: u32,
		max_total_routing_fee_msat: Option<u64>,
		max_total_cltv_expiry_delta: Option<u32>,
	) -> Result<OnionPart, RouterError> {
		let mut payment_params = PaymentParameters::from_bolt11_invoice(invoice);
		if let Some(max_cltv) = max_total_cltv_expiry_delta {
			// Only ever tighten LDK's default (1008).
			payment_params.max_total_cltv_expiry_delta =
				cmp::min(payment_params.max_total_cltv_expiry_delta, max_cltv);
		}
		let mut route_params = RouteParameters::from_payment_params_and_value(payment_params, amount_msat);
		route_params.max_total_routing_fee_msat = max_total_routing_fee_msat;

		let score_params = ProbabilisticScoringFeeParameters::default();
		let random_seed_bytes: [u8; 32] = rand::random();

		// `first_hops = None`: route off the public graph with the gateway as
		// source. v1 accepts that this is blind to the gateway's real channel
		// balances (gossip carries none); GetGatewayRoutingInfo adds them later.
		let route = {
			let scorer = self.scorer.lock();
			find_route(
				gateway_node_id,
				&route_params,
				&self.network_graph,
				None,
				self.logger.clone(),
				&*scorer,
				&score_params,
				&random_seed_bytes,
			).map_err(RouterError::NoRoute)?
		};

		if route.paths.len() != 1 {
			return Err(RouterError::MultiPathUnsupported);
		}
		let path = &route.paths[0];

		let first_hop_peer_id = path.hops.first()
			.ok_or(RouterError::NoRoute("route has no hops"))?
			.pubkey;

		let session_priv = random_secret_key();
		let prng_seed: [u8; 32] = rand::random();
		let payment_hash = lightning::types::payment::PaymentHash(*invoice.payment_hash().as_byte_array());
		let recipient_onion = RecipientOnionFields::secret_only(*invoice.payment_secret());

		let (onion_packet, first_hop_amount_msat, first_hop_cltv) = create_payment_onion(
			&*SECP,
			path,
			&session_priv,
			amount_msat,
			&recipient_onion,
			cur_block_height,
			&payment_hash,
			&None,
			None,
			prng_seed,
		).map_err(RouterError::OnionBuild)?;

		Ok(OnionPart {
			onion: onion_packet.encode(),
			first_hop_peer_id,
			first_hop_amount_msat,
			first_hop_cltv,
		})
	}
}

/// A random secp256k1 scalar for the onion session key, retrying invalid bytes.
fn random_secret_key() -> SecretKey {
	loop {
		let bytes: [u8; 32] = rand::random();
		if let Ok(sk) = SecretKey::from_slice(&bytes) {
			return sk;
		}
	}
}

#[cfg(test)]
mod test {
	use super::*;

	#[test]
	fn empty_router_is_constructible() {
		// Exercises the graph + scorer + logger type plumbing most likely to
		// break on an LDK bump.
		let _router = Router::load(Network::Bitcoin, None);
	}

	#[test]
	fn graph_persistence_roundtrips() {
		let router = Router::load(Network::Bitcoin, None);
		let bytes = router.serialize_graph();
		let _reloaded = Router::load(Network::Bitcoin, Some(&bytes));

		// Corrupt or absent data falls back to an empty graph, not a failed open.
		let _fallback = Router::load(Network::Bitcoin, Some(&[0xde, 0xad, 0xbe, 0xef]));
		let _empty = Router::load(Network::Bitcoin, None);
	}

	#[test]
	fn rgs_snapshot_garbage_errors_cleanly() {
		// Malformed RGS data must error, never panic.
		let router = Router::load(Network::Bitcoin, None);
		assert!(router.apply_rgs_snapshot(&[]).is_err());
		assert!(router.apply_rgs_snapshot(&[0xde, 0xad, 0xbe, 0xef]).is_err());
	}
}
