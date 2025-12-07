use bitcoin::taproot::TaprootSpendInfo;
use bitcoin::secp256k1::PublicKey;

use bitcoin_ext::{BlockHeight, BlockDelta};

use crate::vtxo::{VtxoContext, VtxoPolicy};
use crate::SECP;
use crate::scripts;
use crate::musig;

use crate::lightning::PaymentHash;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ServerHtlcRecvVtxoPolicy {
	pub user_pubkey: PublicKey,
	pub payment_hash: PaymentHash,
	pub htlc_expiry_delta: BlockDelta,
	pub htlc_expiry: BlockHeight,
}

impl ServerHtlcRecvVtxoPolicy {
	/// Construct taproot spending information for a VTXO that enables incoming
	/// Lightning payments.
	///
	/// This will build a taproot with 3 clauses:
	/// 1. The keyspend path allows Alice and Server to collaborate to spend
	/// the HTLC. This is the expected path to be used. Server should only
	/// accept to collaborate if Alice reveals the preimage.
	///
	/// 2. One leaf of the tree allows Server to spend the HTLC after the
	/// expiry, with an exit delta delay. Server can use this path if Alice
	/// tries to spend the HTLC using the 3rd path after the HTLC expiry
	///
	/// 3. The other leaf of the tree allows Alice to spend the HTLC if she
	/// knows the preimage, but with a greater exit delta delay than Server.
	/// Alice must use this path if she revealed the preimage but Server
	/// refused to collaborate using the 1rst path.
	pub fn taproot(&self, ctx: &VtxoContext) -> TaprootSpendInfo {
		let server_branch =
			scripts::delay_timelock_sign(ctx.exit_delta, self.htlc_expiry, ctx.server_pubkey.x_only_public_key().0);
		let user_branch = scripts::hash_delay_sign(
			self.payment_hash.to_sha256_hash(),
			ctx.exit_delta + self.htlc_expiry_delta,
			self.user_pubkey.x_only_public_key().0,
		);

		let combined_pk = musig::combine_keys([self.user_pubkey, ctx.server_pubkey]);
		bitcoin::taproot::TaprootBuilder::new()
			.add_leaf(1, server_branch).unwrap()
			.add_leaf(1, user_branch).unwrap()
			.finalize(&SECP, combined_pk).unwrap()
	}

}

impl From<ServerHtlcRecvVtxoPolicy> for VtxoPolicy {
	fn from(policy: ServerHtlcRecvVtxoPolicy) -> Self {
		Self::ServerHtlcRecv(policy)
	}
}

