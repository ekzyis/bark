//! The channel node's broadcast seam: a durable capture, never a relay.
//!
//! LDK-originated transactions — a commitment on force-close, justice
//! transactions, its internal rebroadcasts — must not be relayed from
//! inside an LDK callback: fee attachment, package construction, and
//! tracking belong to the wallet's own machinery, which obtains what it
//! broadcasts through its own paths (the force-closed commitment from the
//! durable close-event capture; output sweeps built directly from
//! persisted descriptors). This capture is the durable record that no
//! LDK-requested broadcast was ever silently dropped: rows are written
//! here and audited, not drained.

use std::sync::Arc;

use lightning::chain::chaininterface::BroadcasterInterface;

use bitcoin::consensus::encode::serialize;
use bitcoin::Transaction;
use tokio_util::sync::CancellationToken;

use super::persist::ChannelNodeStore;

/// Captures every requested broadcast durably. Nothing is ever handed to
/// a network relay from here, and nothing reads the capture back on the
/// recovery path — it is the audit that no request was silently dropped.
pub struct QueueBroadcaster {
	store: Arc<dyn ChannelNodeStore>,
	stop: CancellationToken,
}

impl QueueBroadcaster {
	pub fn new(store: Arc<dyn ChannelNodeStore>, stop: CancellationToken) -> Self {
		Self { store, stop }
	}
}

impl BroadcasterInterface for QueueBroadcaster {
	fn broadcast_transactions(&self, txs: &[&Transaction]) {
		for tx in txs {
			let txid = tx.compute_txid();
			// The trait offers no error channel, and LDK considers a handed
			// transaction handled — so a write that did not commit stops the
			// node (fail closed, like a failed monitor persist) rather than
			// letting the only durable copy of a recovery transaction ride
			// on a log line.
			if let Err(e) = self.store.queue_broadcast(txid, &serialize(tx)) {
				log::error!(
					"failed to queue channel-node broadcast {}: {:#}; stopping the node",
					txid, e,
				);
				self.stop.cancel();
			} else {
				log::debug!("queued channel-node broadcast {}", txid);
			}
		}
	}
}
