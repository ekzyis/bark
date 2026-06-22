
use ark::VtxoId;
use bitcoin::{address::NetworkUnchecked, Amount, OutPoint};


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CosignedBoard {
	pub utxo: OutPoint,
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub amount: Amount,
	pub fee: Amount,
}
impl_slog_board!(CosignedBoard, TRACE, "cosigned board tx for user");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisteredBoard {
	/// The utxo of the vtxo.
	pub vtxo_utxo: OutPoint,
	/// The on-chain utxo of the board.
	pub onchain_utxo: OutPoint,
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub amount: Amount,
}
impl_slog_board!(RegisteredBoard, TRACE, "registered board vtxo");


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnconfirmedBoardRegisterAttempt {
	pub vtxo_id: VtxoId,
	pub confirmations: usize,
}
impl_slog_board!(UnconfirmedBoardRegisterAttempt, TRACE,
	"user attempted to register a board not sufficiently confirmed");


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardAttemptBlockedAddress {
	pub address: bitcoin::Address<NetworkUnchecked>,
	pub vtxo_id: VtxoId,
	pub amount: Amount,
}
impl_slog_board!(BoardAttemptBlockedAddress, WARN,
	"user boarded using blocked address");
