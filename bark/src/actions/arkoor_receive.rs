//! Action for claiming incoming arkoor payments.
//!
//! An arkoor mailbox message delivers a logical payment as one cosigned
//! package of one or more vtxos. The action persists only the received
//! vtxo ids; a single drive fetches the full vtxos from the server,
//! validates them, stores them as spendable and records the movement.

use bitcoin::hashes::{sha256, Hash, HashEngine};
use bitcoin::hex::DisplayHex;

use ark::VtxoId;

use crate::actions::WalletActionId;

const ARKOOR_RECEIVE_NAMESPACE: &str = "arkoor_receive";

/// Derive the action id for an arkoor receive package from its vtxo ids.
///
/// The vtxo ids are sorted first so re-delivery in a different order
/// produces the same id.
pub(crate) fn arkoor_receive_action_id<I>(vtxo_ids: I) -> WalletActionId
where
	I: IntoIterator<Item = VtxoId>,
{
	let mut ids: Vec<[u8; VtxoId::ENCODE_SIZE]> = vtxo_ids.into_iter().map(|id| id.to_bytes()).collect();
	ids.sort_unstable();
	let mut engine = sha256::HashEngine::default();
	for id in &ids {
		engine.input(id);
	}
	let digest = sha256::Hash::from_engine(engine);
	format!("{ARKOOR_RECEIVE_NAMESPACE}.{}", digest.as_byte_array().as_hex())
}

/// An incoming arkoor package being claimed by the wallet, persisted as
/// a single checkpoint row and driven across crashes by the executor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArkoorReceive {
	/// The ids of the received vtxos. The full vtxos are fetched from the
	/// server when the action is driven, so the checkpoint stays small and
	/// the claim is recoverable after a crash from the ids alone.
	pub vtxo_ids: Vec<VtxoId>,
}

impl ArkoorReceive {
	pub fn id(&self) -> WalletActionId {
		arkoor_receive_action_id(self.vtxo_ids.iter().copied())
	}
}
