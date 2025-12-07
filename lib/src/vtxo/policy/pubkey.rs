use bitcoin::taproot::{TaprootBuilder, TaprootSpendInfo};
use bitcoin::secp256k1::PublicKey;
use bitcoin::ScriptBuf;


use bitcoin_ext::BlockDelta;
use crate::vtxo::VtxoContext;
use crate::vtxo::policy::VtxoPolicy;
use crate::scripts;
use crate::musig;
use crate::SECP;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PubkeyVtxoPolicy {
	pub user_pubkey: PublicKey,
}

impl PubkeyVtxoPolicy {

	pub fn taproot(&self, ctx: &VtxoContext) -> TaprootSpendInfo {
		let combined_pk = musig::combine_keys([self.user_pubkey, ctx.server_pubkey]);
		TaprootBuilder::new()
			.add_leaf(0, exit_clause(self.user_pubkey, ctx.exit_delta)).unwrap()
			.finalize(&SECP, combined_pk).unwrap()
	}
}

impl From<PubkeyVtxoPolicy> for VtxoPolicy {
	fn from(policy: PubkeyVtxoPolicy) -> Self {
		Self::Pubkey(policy)
	}
}

/// Returns the clause to unilaterally spend a VTXO
pub(crate) fn exit_clause(
	user_pubkey: PublicKey,
	exit_delta: BlockDelta,
) -> ScriptBuf {
	scripts::delayed_sign(exit_delta, user_pubkey.x_only_public_key().0)
}
