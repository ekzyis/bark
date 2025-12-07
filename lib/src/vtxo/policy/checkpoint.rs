use bitcoin::taproot::{TaprootBuilder, TaprootSpendInfo};
use bitcoin::secp256k1::PublicKey;
use bitcoin::ScriptBuf;

use bitcoin_ext::BlockHeight;

use crate::vtxo::VtxoContext;
use crate::vtxo::policy::VtxoPolicy;
use crate::SECP;
use crate::scripts;
use crate::musig;


#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CheckpointVtxoPolicy {
	pub user_pubkey: PublicKey,
}

impl CheckpointVtxoPolicy {
	pub fn taproot(&self, ctx: &VtxoContext) -> TaprootSpendInfo {
		let combined_pk = musig::combine_keys([self.user_pubkey, ctx.server_pubkey]);
		TaprootBuilder::new()
			.add_leaf(0, expiry_clause(ctx.server_pubkey, ctx.expiry_height)).unwrap()
			.finalize(&SECP, combined_pk).unwrap()
	}
}

impl From<CheckpointVtxoPolicy> for VtxoPolicy {
	fn from(policy: CheckpointVtxoPolicy) -> Self {
		Self::Checkpoint(policy)
	}
}

/// Returns the clause which allows the server to sweep funds after expiry
pub fn expiry_clause(
	server_pubkey: PublicKey,
	expiry_height: BlockHeight,
) -> ScriptBuf {
	let pk = server_pubkey.x_only_public_key().0;
	scripts::timelock_sign(expiry_height, pk)
}
