use std::collections::HashMap;

use ark::lightning::Bolt12Invoice;
use bitcoin::secp256k1::PublicKey;
use cln_rpc::plugins::hold;
use tokio::sync::oneshot;

/// How to reply with the built invoice — either via onion (external payer)
/// or via a direct channel (intra-server payer).
pub enum InvoiceReplyPath {
	/// External payer: send the invoice back via the onion reply blinded path.
	Onion(hold::onion_message::ReplyBlindedPath),
	/// Intra-server payer: send the invoice directly through a channel.
	Local(oneshot::Sender<Bolt12Invoice>),
}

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
