
use std::ops::Deref;

use ark::lightning::{PaymentHash, Preimage};
use bitcoin::{Amount, BlockHash, OutPoint};
use bitcoin::secp256k1::PublicKey;
use bitcoin_ext::BlockHeight;

use utoipa::ToSchema;

use ark::{Vtxo, VtxoId};
use ark::vtxo::VtxoPolicyKind;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
pub struct InvoiceInfo {
	pub invoice: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
pub struct BlockRef {
	#[schema(value_type = String)]
	pub hash: BlockHash,
	#[schema(value_type = u32)]
	pub height: BlockHeight,
}

impl From<bitcoin_ext::BlockRef> for BlockRef {
	fn from(block_ref: bitcoin_ext::BlockRef) -> Self {
		Self {
			hash: block_ref.hash,
			height: block_ref.height,
		}
	}
}

impl From<BlockRef> for bitcoin_ext::BlockRef {
	fn from(block_ref: BlockRef) -> Self {
		Self {
			hash: block_ref.hash,
			height: block_ref.height,
		}
	}
}

/// Struct representing information about an Unspent Transaction Output (UTXO).
///
/// This structure provides details about a UTXO, which includes the outpoint (transaction ID and
/// index), the associated amount in satoshis, and the block height at which the transaction was
/// confirmed (if available).
///
/// # Serde Behavior
///
/// * The `amount` field is serialized and deserialized with a custom function from the `bitcoin`
///   crate that ensures the value is interpreted as satoshis with the name `amount_sat`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
pub struct UtxoInfo {
	#[schema(value_type = String)]
	/// Contains the reference to the specific transaction output via transaction ID and index.
	pub outpoint: OutPoint,
	/// The value of the UTXO in satoshis.
	#[serde(rename = "amount_sat", with = "bitcoin::amount::serde::as_sat")]
	#[schema(value_type = u64)]
	pub amount: Amount,
	/// An optional field that specifies the block height at which the transaction was confirmed. If
	/// the transaction is unconfirmed, this value will be `None`.
	pub confirmation_height: Option<u32>,
}

/// Struct representing information about a VTXO.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
pub struct VtxoInfo {
	#[schema(value_type = String)]
	pub id: VtxoId,
	/// The value of the VTXO in satoshis.
	#[serde(rename = "amount_sat", with = "bitcoin::amount::serde::as_sat")]
	#[schema(value_type = u64)]
	pub amount: Amount,
	#[schema(value_type = String)]
	pub policy_type: VtxoPolicyKind,
	#[schema(value_type = String)]
	pub user_pubkey: PublicKey,
	#[schema(value_type = String)]
	pub server_pubkey: PublicKey,
	pub expiry_height: u32,
	pub exit_delta: u16,
	#[schema(value_type = String)]
	pub chain_anchor: OutPoint,
	pub exit_depth: u16,
	pub arkoor_depth: u16,
}

impl<'a> From<&'a Vtxo> for VtxoInfo {
	fn from(v: &'a Vtxo) -> VtxoInfo {
		VtxoInfo {
			id: v.id(),
			amount: v.amount(),
			policy_type: v.policy().policy_type(),
			user_pubkey: v.user_pubkey(),
			server_pubkey: v.server_pubkey(),
			expiry_height: v.expiry_height(),
			exit_delta: v.exit_delta(),
			chain_anchor: v.chain_anchor(),
			exit_depth: v.exit_depth(),
			arkoor_depth: v.arkoor_depth(),
		}
	}
}

impl From<Vtxo> for VtxoInfo {
	fn from(v: Vtxo) -> VtxoInfo {
		VtxoInfo::from(&v)
	}
}

/// Same as [VtxoInfo], but with the current VTXO state.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
pub struct WalletVtxoInfo {
	#[serde(flatten)]
	pub vtxo: VtxoInfo,
	pub state: String,
}

impl Deref for WalletVtxoInfo {
	type Target = VtxoInfo;

	fn deref(&self) -> &Self::Target {
		&self.vtxo
	}
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
pub struct RecipientInfo {
	/// Can either be a publickey, spk or a bolt11 invoice
	pub recipient: String,
	#[serde(rename = "amount_sat", with = "bitcoin::amount::serde::as_sat")]
	#[schema(value_type = u64)]
	pub amount: Amount
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct LightningReceiveInfo {
	pub payment_hash: PaymentHash,
	pub payment_preimage: Preimage,
	pub preimage_revealed_at: Option<u64>,
	pub invoice: String,
	pub htlc_vtxos: Option<Vec<WalletVtxoInfo>>,
}