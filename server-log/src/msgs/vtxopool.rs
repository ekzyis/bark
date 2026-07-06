
use bitcoin::{Amount, Txid};

use ark::VtxoId;
use ark::arkoor::ArkoorDestination;
use bitcoin_ext::BlockHeight;


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpentPoolVtxo {
	pub vtxo_id: VtxoId,
	/// The amount of the spent VTXO
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub amount: Amount,
	pub destination: ArkoorDestination,
}
impl_slog_vtxopool!(SpentPoolVtxo, DEBUG, "a VTXO pool vtxo was spent");


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangePoolVtxo {
	pub vtxo_id: VtxoId,
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub amount: Amount,
}
impl_slog_vtxopool!(ChangePoolVtxo, DEBUG, "we created a change VTXO from the VTXO pool");


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreparingPoolIssuance {
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub amount: Amount,
	pub count: usize,
}
impl_slog_vtxopool!(PreparingPoolIssuance, INFO,
	"preparing to issue VTXOs for VTXO pool");


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreparingPoolIssuanceTx {
	pub txid: Txid,
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub total_amount: Amount,
	pub total_count: usize,
}
impl_slog_vtxopool!(PreparingPoolIssuanceTx, INFO,
	"preparing funding tx for signed VTXO tree");


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinishedPoolIssuance {
	pub txid: Txid,
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub total_amount: Amount,
	pub total_count: usize,
}
impl_slog_vtxopool!(FinishedPoolIssuance, INFO,
	"finished issuing new pool VTXOs");


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VtxoBucketPruned {
	pub threshold_block_height: BlockHeight,
	pub expiry_block_height: BlockHeight,
}
impl_slog_vtxopool!(VtxoBucketPruned, DEBUG, "Pruning vtxo bucket");


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MustIssueVtxos {
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub target_amount: Amount,
	pub nb_current_vtxos: usize,
	pub nb_target_vtxos: usize,
}
impl_slog_vtxopool!(MustIssueVtxos, DEBUG, "Must issue vtxos for target");
