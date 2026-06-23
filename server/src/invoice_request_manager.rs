use std::collections::HashMap;
use std::time::Duration;

use ark::lightning::Bolt12Invoice;
use bitcoin::secp256k1::PublicKey;
use cln_rpc::plugins::hold;
use tokio::sync::oneshot;

/// How long the server keeps a pending invoice-request reply path around waiting
/// for the receiving client to respond with a built invoice. After this the
/// reply path is evicted so the in-memory map can't grow unboundedly when a
/// client is offline (also bounding a spam vector, since anyone can trigger an
/// invoice request for a known offer). The payer's own `fetchinvoice` timeout
/// covers the no-reply case; sending an explicit `invoice_error` over the onion
/// reply path is future work (the onion monitor has no onion-send capability).
pub const INVOICE_REQUEST_REPLY_TIMEOUT: Duration = Duration::from_secs(60);

/// How to reply with the built invoice — either via onion (external payer)
/// or via a direct channel (intra-server payer).
pub enum InvoiceReplyPath {
	/// External payer: send the invoice back via the onion reply blinded path.
	Onion(hold::onion_message::ReplyBlindedPath),
	/// Intra-server payer: send the invoice directly through a channel.
	Local(oneshot::Sender<Bolt12Invoice>),
}

/// Correlates an in-flight bolt12 invoice request with the way to reply to its
/// payer, between the onion hook receiving the request and the receiving client
/// answering via `StartBolt12LightningReceive`.
///
/// NB: this is in-process state, so the onion hook that stores a reply path and
/// the RPC handler that takes it must run in the same captaind process. This
/// matches the existing in-memory [`crate::mailbox_manager::MailboxManager`]
/// assumption; a multi-process/HA deployment would need to externalize both.
pub struct InvoiceRequestManager {
	/// Stores the reply mechanism for each invoice request, keyed by
	/// (issuer_signing_pubkey, payer_pubkey).
	reply_paths: parking_lot::RwLock<HashMap<(PublicKey, PublicKey), InvoiceReplyPath>>,
}

impl InvoiceRequestManager {
	pub fn new() -> InvoiceRequestManager {
		InvoiceRequestManager {
			reply_paths: parking_lot::RwLock::new(HashMap::new()),
		}
	}

	/// Store a reply mechanism for an invoice request.
	pub fn store_reply_path(
		&self,
		offer_issuer_pubkey: PublicKey,
		payer_pubkey: PublicKey,
		reply_path: InvoiceReplyPath,
	) {
		self.reply_paths.write().insert((offer_issuer_pubkey, payer_pubkey), reply_path);
	}

	/// Take the stored reply mechanism for the given key pair.
	pub fn take_reply_path(
		&self,
		offer_issuer_pubkey: PublicKey,
		payer_pubkey: PublicKey,
	) -> Option<InvoiceReplyPath> {
		self.reply_paths.write().remove(&(offer_issuer_pubkey, payer_pubkey))
	}
}
