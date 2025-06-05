
use bitcoin::{Amount, OutPoint};
use bitcoin::secp256k1::PublicKey;

use ark::{Vtxo, VtxoId, VtxoPolicy};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct InvoiceInfo {
	pub invoice: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct UtxoInfo {
	pub outpoint: OutPoint,
	#[serde(rename = "amount_sat", with = "bitcoin::amount::serde::as_sat")]
	pub amount: Amount,
	pub confirmation_height: Option<u32>

}

/// The type of VTXO output.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
pub enum VtxoOutputType {
	/// A regular VTXO with a user pubkey.
	Regular,
	/// An outgoing (send) HTLC vtxo with the Ark server.
	ServerHtlcSend,
	/// An incoming (receive) HTLC vtxo with the Ark server.
	ServerHtlcRecv,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct VtxoInfo {
	pub id: VtxoId,
	#[serde(rename = "amount_sat", with = "bitcoin::amount::serde::as_sat")]
	pub amount: Amount,
	pub output_type: VtxoOutputType,
	/// The offchain UTXO.
	pub utxo: OutPoint,
	pub user_pubkey: PublicKey,
	pub asp_pubkey: PublicKey,
	pub expiry_height: u32,
	pub exit_delta: u16,
}

impl From<Vtxo> for VtxoInfo {
	fn from(v: Vtxo) -> VtxoInfo {
		VtxoInfo {
			id: v.id(),
			amount: v.amount(),
			output_type: match v.policy() {
				VtxoPolicy::Pubkey { .. } => VtxoOutputType::Regular,
				VtxoPolicy::ServerHtlcSend { .. } => VtxoOutputType::ServerHtlcSend,
				VtxoPolicy::ServerHtlcRecv { .. } => VtxoOutputType::ServerHtlcRecv,
			},
			utxo: v.point(),
			user_pubkey: v.user_pubkey(),
			asp_pubkey: v.asp_pubkey(),
			expiry_height: v.expiry_height(),
			exit_delta: v.exit_delta(),
		}
	}
}
