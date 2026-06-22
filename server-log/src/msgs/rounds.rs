use std::time::Duration;

use ark::tree::signed::UnlockHash;
use bitcoin::{Amount, OutPoint, Txid};
use bitcoin::secp256k1::PublicKey;

use ark::VtxoId;
use ark::rounds::RoundSeq;
use ark::vtxo::VtxoPolicyKind;
use bitcoin_ext::BlockHeight;

use crate::LogMsg;


/// Marker trait for events in the `rounds` subsystem. Every implementor carries
/// a `round_seq: RoundSeq` field; the [`impl_slog_round!`] macro generates the
/// impl and enforces this at compile time. Events that don't have a round_seq
/// (e.g. cleanup jobs, hArk-level events) use plain `impl_slog!` with
/// `subsystem = "rounds"` instead.
pub trait RoundLogMsg: LogMsg {
	fn round_seq(&self) -> RoundSeq;
}

/// Round events that happen during a numbered attempt within a round. Every
/// implementor carries an `attempt_seq: usize` field; the per-operation macros
/// (`impl_slog_round_register!`, `_sign!`, `_finalize!`) generate the impl and
/// enforce the field at compile time.
pub trait RoundAttemptLogMsg: RoundLogMsg {
	fn attempt_seq(&self) -> usize;
}

/// Round events in the `finalize` phase. In addition to what
/// [`RoundAttemptLogMsg`] requires, every finalize event carries a
/// `server_duration: Duration` field; [`impl_slog_round_finalize!`] generates
/// the impl and enforces this at compile time.
pub trait RoundFinalizeLogMsg: RoundAttemptLogMsg {
	fn server_duration(&self) -> Duration;
}


// ****************************************************************************
// * Round start
// ****************************************************************************

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundStarted {
	pub round_seq: RoundSeq,
}
impl_slog_round_start!(RoundStarted, INFO, "Round started");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttemptingRound {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	#[serde(with = "crate::serde_utils::hex")]
	pub challenge: Vec<u8>,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub server_duration: Duration,
}
impl_slog_round_start!(AttemptingRound, DEBUG, "Initiating a round attempt");

// ****************************************************************************
// * Payment registration
// ****************************************************************************

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundPaymentRegistrationFailed {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub error: String,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub client_duration: Duration,
}
impl_slog_round_register!(RoundPaymentRegistrationFailed, TRACE,
	"Participant failed to register a payment");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundUserVtxoDuplicateInput {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub vtxo_id: VtxoId,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub client_duration: Duration,
}
impl_slog_round_register!(RoundUserVtxoDuplicateInput, TRACE,
	"user attempted to spend same input vtxo twice");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundUserVtxoAlreadyRegistered {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub vtxo_id: VtxoId,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub client_duration: Duration,
}
impl_slog_round_register!(RoundUserVtxoAlreadyRegistered, TRACE,
	"user attempted to spend vtxo already registered in round");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundUserVtxoNotAllowed {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub vtxo_id: VtxoId,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub client_duration: Duration,
}
impl_slog_round_register!(RoundUserVtxoNotAllowed, TRACE,
	"user attempted to spend vtxo not allowed in this round");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundUserVtxoInFlux {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub vtxo_id: VtxoId,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub client_duration: Duration,
}
impl_slog_round_register!(RoundUserVtxoInFlux, TRACE,
	"user attempted to submit vtxo already in flux to round");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundUserVtxoUnknown {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub vtxo_id: Option<VtxoId>,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub client_duration: Duration,
}
impl_slog_round_register!(RoundUserVtxoUnknown, TRACE,
	"user attempted to spend unknown vtxo");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundUserDuplicateCosignPubkey {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub cosign_pubkey: PublicKey,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub client_duration: Duration,
}
impl_slog_round_register!(RoundUserDuplicateCosignPubkey, TRACE,
	"user attempted to register two payments with the same cosign pubkey");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundUserBadNbNonces {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub nb_cosign_nonces: usize,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub client_duration: Duration,
}
impl_slog_round_register!(RoundUserBadNbNonces, TRACE,
	"user attempted to register output vtxo with incorrect number of cosign nonces");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundUserBadOutputAmount {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub amount: Amount,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub client_duration: Duration,
}
impl_slog_round_register!(RoundUserBadOutputAmount, TRACE,
	"user requested an output with an amount exceeding maximum vtxo amount");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundPaymentRegistered {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub nb_input_vtxo_ids: usize,
	pub nb_output_vtxo_ids: usize,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub client_duration: Duration,
	pub unlock_hash: UnlockHash,
}
impl_slog_round_register!(RoundPaymentRegistered, TRACE,
	"Registered payment from a participant");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DelegatedRoundParticipationRegistered {
	pub input_vtxo_ids: Vec<VtxoId>,
	pub unlock_hash: UnlockHash,
}
impl_slog_round_register_misc!(DelegatedRoundParticipationRegistered, TRACE,
	"Registered a non-interactive (delegated) round participation");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FullRound {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub nb_output_vtxo_ids: usize,
	pub max_output_vtxos: usize,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub server_duration: Duration,
}
impl_slog_round_register!(FullRound, INFO,
	"Round is full, no longer adding payments");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoRoundPayments {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub max_round_submit_duration: Duration,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub server_duration: Duration,
}
impl_slog_round_register!(NoRoundPayments, INFO,
	"Nothing to do this round, sitting it out...");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceivedRoundPayments {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub total_input_amount: Amount,
	pub nb_input_vtxo_ids: usize,
	pub nb_output_vtxo_ids: usize,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub server_duration: Duration,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub max_round_submit_duration: Duration,
}
impl_slog_round_register!(ReceivedRoundPayments, INFO,
	"Finished collecting round payments");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NeedNewRound {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub max_round_sign_duration: Duration,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub server_duration: Duration,
}
impl_slog_round_register!(NeedNewRound, INFO, "New round is required...");

// ****************************************************************************
// * VTXO signatures
// ****************************************************************************

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConstructingRoundVtxoTree {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub block_height: BlockHeight,
	pub expiry_block_height: BlockHeight,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub server_duration: Duration,
}
impl_slog_round_sign!(ConstructingRoundVtxoTree, DEBUG,
	"Beginning VTXO tree construction and signing");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendVtxoProposal {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub server_duration: Duration,
}
impl_slog_round_sign!(SendVtxoProposal, DEBUG,
	"Sending VTXO tree propsals to participants");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DroppingLateVtxoSignatureVtxos {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub disallowed_vtxo_ids: Vec<VtxoId>,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub server_duration: Duration,
}
impl_slog_round_sign!(DroppingLateVtxoSignatureVtxos, TRACE,
	"Dropping VTXOs from the round because we didn't receive the participants VTXO tree signature in time");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VtxoSignatureRegistrationFailed {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub error: String,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub client_duration: Duration,
}
impl_slog_round_sign!(VtxoSignatureRegistrationFailed, INFO,
	"Participant failed to provide a valid VTXO tree signature");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundVtxoSignaturesRegistered {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub nb_vtxo_signatures: usize,
	pub cosigner: PublicKey,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub client_duration: Duration,
}
impl_slog_round_sign!(RoundVtxoSignaturesRegistered, TRACE,
	"Registered VTXO tree signatures from a participant");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceivedRoundVtxoSignatures {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub server_duration: Duration,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub max_round_sign_duration: Duration,
}
impl_slog_round_sign!(ReceivedRoundVtxoSignatures, DEBUG,
	"Finished receiving VTXO tree signatures");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatedSignedVtxoTree {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub nb_vtxo_signatures: usize,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub server_duration: Duration,
}
impl_slog_round_sign!(CreatedSignedVtxoTree, DEBUG,
	"Created the final signed VTXO tree, ready to broadcast to participants");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestartMissingVtxoSigs {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub server_duration: Duration,
}
impl_slog_round_sign!(RestartMissingVtxoSigs, DEBUG,
	"Restarting round because of missing VTXO tree signatures");

// ****************************************************************************
// * Round end
// ****************************************************************************

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BroadcastRoundFundingTx {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub txid: Txid,
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub round_tx_fee: Amount,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub server_duration: Duration,
}
impl_slog_round_finalize!(BroadcastRoundFundingTx, INFO,
	"Broadcasted round transaction to the network and all participants");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundVtxoCreated {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub vtxo_id: VtxoId,
	pub vtxo_type: VtxoPolicyKind,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub server_duration: Duration,
}
impl_slog_round_finalize!(RoundVtxoCreated, DEBUG, "New VTXO created in round");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundFinished {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub txid: Txid,
	pub expiry_block_height: BlockHeight,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub server_duration: Duration,
	pub nb_input_vtxo_ids: usize,
}
impl_slog_round_finalize!(RoundFinished, INFO, "Round finished");

// ****************************************************************************
// * hArk leaf and forfeit signing
// ****************************************************************************

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarkLeafSigned {
	pub vtxo_id: VtxoId,
	pub funding_txid: Txid,
}
impl_slog_round_hark!(HarkLeafSigned, TRACE, "signed hArk leaf output");

// ****************
// * general hArk *
// ****************

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundParticipationRejected {
	pub unlock_hash: UnlockHash,
	pub reason: String,
}
impl_slog_round_hark!(RoundParticipationRejected, DEBUG,
	"rejected hArk participation for round");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundForfeitNonceCleanup {
	pub removed_finished: usize,
	pub removed_unfinished: usize,
	pub remaining: usize,
}
impl_slog_round_hark!(RoundForfeitNonceCleanup, DEBUG,
	"cleaned up hArk round forfeit nonce sessions");

// ****************************************************************************
// * general round
// ****************************************************************************

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundError {
	pub round_seq: RoundSeq,
	pub error: String,
}
impl_slog_round!(RoundError, ERROR, "error during round, restarting");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundSyncError {
	pub error: String,
}
impl_slog_round_misc!(RoundSyncError, WARN, "onchain wallet sync failed during round");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FatalStoringRound {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub error: String,
	#[serde(with = "crate::serde_utils::hex")]
	pub unsigned_funding_tx: Vec<u8>,
	#[serde(with = "crate::serde_utils::hex")]
	pub vtxo_tree: Vec<u8>,
	pub input_vtxo_ids: Vec<VtxoId>,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub server_duration: Duration,
}
impl_slog_round!(FatalStoringRound, ERROR, "failed to store finished and signed round");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundFundingTxBuilt {
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub total_output_amount: Amount,
	pub pinned_input: OutPoint,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub build_duration: Duration,
}
impl_slog_round_misc!(RoundFundingTxBuilt, TRACE, "Round funding tx built");
