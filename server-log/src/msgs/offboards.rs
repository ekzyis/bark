
use bitcoin::{Amount, FeeRate, OutPoint, Txid};

use ark::VtxoId;

use crate::LogMsg;


/// Marker trait for events in the `offboards` subsystem. Every implementor
/// carries an `offboard_txid: Txid` field; the [`impl_slog_offboards!`] macro
/// enforces this at compile time.
pub trait OffboardLogMsg: LogMsg {
	fn offboard_txid(&self) -> Txid;
}


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreparedOffboard {
	pub offboard_txid: Txid,
	pub input_vtxo_ids: Vec<VtxoId>,
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub gross_amount: Amount,
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub net_amount: Amount,
	pub fee_rate: FeeRate,
	pub wallet_utxos: Vec<OutPoint>,
}
impl_slog_offboards!(PreparedOffboard, TRACE, "prepared offboard tx");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayedOffboardSession {
	pub offboard_txid: Txid,
	pub input_vtxos: Vec<VtxoId>,
}
impl_slog!(ReplayedOffboardSession, DEBUG, "replayed pending offboard session for identical request");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedOffboard {
	pub offboard_txid: Txid,
	pub input_vtxo_ids: Vec<VtxoId>,
	pub wallet_utxos: Vec<OutPoint>,
}
impl_slog_offboards!(SignedOffboard, TRACE, "signed offboard tx");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OffboardTxRejected {
	pub offboard_txid: Txid,
	pub reject_reason: String,
	#[serde(with = "crate::serde_utils::hex")]
	pub raw_offboardtx: Vec<u8>,
	pub input_vtxo_ids: Vec<VtxoId>,
	pub wallet_utxos: Vec<OutPoint>,
}
impl_slog_offboards!(OffboardTxRejected, ERROR, "offboard tx rejected by mempool");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitOffboardFailed {
	pub offboard_txid: Txid,
	pub error: String,
	#[serde(with = "crate::serde_utils::hex")]
	pub raw_offboardtx: Vec<u8>,
	pub input_vtxo_ids: Vec<VtxoId>,
	pub wallet_utxos: Vec<OutPoint>,
}
impl_slog_offboards!(CommitOffboardFailed, ERROR, "failed to commit offboard");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OffboardSessionTimeout {
	pub offboard_txid: Txid,
	pub utxos: Vec<OutPoint>,
	pub vtxo_ids: Vec<VtxoId>,
}
impl_slog_offboards!(OffboardSessionTimeout, DEBUG,
	"offboard session timed out and dropped");
