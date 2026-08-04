//! The channel node's broadcast seam: suppress, never relay.
//!
//! Everything LDK hands its broadcaster in this subsystem spends outputs
//! that live inside presigned, unbroadcast transaction chains — a
//! commitment on a virtual funding output cannot relay, and what MUST
//! reach the chain (the parent-exit response, the expiry sweep, claims
//! against a counterparty's landed force-close) is driven through the
//! watchman / transaction nursery by the code that understands which is
//! which, not by LDK's own broadcast calls. So every broadcast here is
//! dropped — and logged loudly, because an unexpected one is a bug.

use bitcoin::Transaction;

use lightning::chain::chaininterface::BroadcasterInterface;

pub struct CaptureBroadcaster;

impl CaptureBroadcaster {
	pub fn new() -> Self {
		CaptureBroadcaster
	}
}

impl BroadcasterInterface for CaptureBroadcaster {
	fn broadcast_transactions(&self, txs: &[&Transaction]) {
		// Log and drop: retaining the transactions would grow without
		// bound across rebroadcasts, and nothing consumes them — the
		// sanctioned on-chain acts have their own driven paths.
		tracing::warn!(
			"channel node emitted a broadcast package ({} txs: {:?}); suppressed, not relayed",
			txs.len(),
			txs.iter().map(|tx| tx.compute_txid()).collect::<Vec<_>>(),
		);
	}
}
