use bitcoin::taproot::TaprootSpendInfo;
use bitcoin::secp256k1::PublicKey;

use bitcoin_ext::BlockHeight;

use crate::vtxo::{VtxoContext, VtxoPolicy};
use crate::SECP;
use crate::scripts;
use crate::musig;

use crate::lightning::PaymentHash;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ServerHtlcSendVtxoPolicy {
	pub user_pubkey: PublicKey,
	pub payment_hash: PaymentHash,
	pub htlc_expiry: BlockHeight,
}

impl ServerHtlcSendVtxoPolicy {
	/// Construct taproot spending information for a VTXO that enables outgoing
	/// Lightning payments.
	///
	/// This will build a taproot with 3 clauses:
	/// 1. The keyspend path allows Alice and Server to collaborate to spend
	/// the HTLC. The Server can use this path to revoke the HTLC if payment
	/// failed
	///
	/// 2. One leaf of the tree allows Server to spend the HTLC after the
	/// expiry, if it knows the preimage. Server can use this path if Alice
	/// tries to spend using 3rd path.
	///
	/// 3. The other leaf allows Alice to spend the HTLC after its expiry
	/// and with a delay. Alice must use this path if the server fails to
	/// provide the preimage and refuse to revoke the HTLC. It will either
	/// force the Server to reveal the preimage (by spending using 2nd path)
	/// or give Alice her money back.
	pub fn taproot(&self, ctx: &VtxoContext) -> TaprootSpendInfo {
		let server_branch = scripts::hash_delay_sign(
			self.payment_hash.to_sha256_hash(), ctx.exit_delta, ctx.server_pubkey.x_only_public_key().0,
		);
		let user_branch = scripts::delay_timelock_sign(
			2 * ctx.exit_delta, self.htlc_expiry, self.user_pubkey.x_only_public_key().0,
		);

		let combined_pk = musig::combine_keys([self.user_pubkey, ctx.server_pubkey]);
		bitcoin::taproot::TaprootBuilder::new()
			.add_leaf(1, server_branch).unwrap()
			.add_leaf(1, user_branch).unwrap()
			.finalize(&SECP, combined_pk).unwrap()
	}
}

impl From<ServerHtlcSendVtxoPolicy> for VtxoPolicy {
	fn from(policy: ServerHtlcSendVtxoPolicy) -> Self {
		Self::ServerHtlcSend(policy)
	}
}
