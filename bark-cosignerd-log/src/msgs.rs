use bitcoin::{Transaction, XOnlyPublicKey};
use bitcoin::secp256k1::PublicKey;

use ark::rounds::{RoundSeq};
use bitcoin_ext::BlockHeight;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CosignerStarted {
	pub pubkey: PublicKey,
	pub server_url: String,
}
impl_slog!(CosignerStarted, INFO, "cosigner daemon starting");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CosignerRegistered {
	pub pubkey: PublicKey,
}
impl_slog!(CosignerRegistered, INFO, "cosigner registered with server");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CosignerRegistrationFailed {
	pub reason: String,
}
impl_slog!(CosignerRegistrationFailed, ERROR, "cosigner registration failed");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CosignerHealthCheckOk {
	pub block_height: BlockHeight,
}
impl_slog!(CosignerHealthCheckOk, DEBUG, "cosigner health check ok");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CosignerHealthCheckFailed {
	pub reason: String,
}
impl_slog!(CosignerHealthCheckFailed, DEBUG, "cosigner health check failed");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CosignerRoundEventObserved {
	pub kind: String,
}
impl_slog!(CosignerRoundEventObserved, DEBUG, "cosigner observed round event");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CosignerRoundAttemptSubmitted {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub ephemeral_pubkey: PublicKey,
}
impl_slog!(CosignerRoundAttemptSubmitted, INFO, "cosigner submitted attempt commitment");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CosignerRoundAttemptRejected {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub reason: String,
}
impl_slog!(CosignerRoundAttemptRejected, WARN, "cosigner attempt rejected by server");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CosignerRoundPartialSigsSubmitted {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub ephemeral_pubkey: PublicKey,
}
impl_slog!(CosignerRoundPartialSigsSubmitted, INFO, "cosigner submitted partial signatures");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CosignerRoundPartialSigsRejected {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub reason: String,
}
impl_slog!(CosignerRoundPartialSigsRejected, WARN, "cosigner partial sigs rejected by server");

/// Post-broadcast self-audit succeeded: the broadcast round's signatures verify
/// under the recomputed agg_pks AND our ephemeral was in the agg-pk input set.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CosignerRoundSignedSuccessfully {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub ephemeral_pubkey: PublicKey,
	pub transaction: Transaction,
}
impl_slog!(CosignerRoundSignedSuccessfully, INFO, "cosigner partial sigs confirmed in broadcast round");

/// Captaind never put our ephemeral pubkey in the agg-pk set for this attempt.
/// Emitted at `VtxoProposal` time as a fast-fail, before we waste musig partial
/// sigs on a tree we've been excluded from. This is a malicious-or-buggy server
/// signal.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CosignerExcludedFromAggregation {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub ephemeral_pubkey: PublicKey,
}
impl_slog!(CosignerExcludedFromAggregation, WARN, "captaind did not include cosigner ephemeral in aggregation set");

/// Post-broadcast self-audit found our ephemeral missing from the broadcast
/// round's agg-pk set, even though the captaind acknowledged our
/// `SubmitCosignerAttempt`. The cosigner was silently dropped.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CosignerEphemeralExcludedFromBroadcastRound {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub ephemeral_pubkey: PublicKey,
	pub transaction: Transaction,
}
impl_slog!(CosignerEphemeralExcludedFromBroadcastRound, WARN, "cosigner ephemeral missing from broadcast round agg-pk set");

/// Post-broadcast self-audit detected invalid aggregate signatures on the
/// broadcast round. This shouldn't happen on an honest captaind.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CosignerBroadcastRoundSignaturesInvalid {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub ephemeral_pubkey: PublicKey,
	pub transaction: Transaction,
	pub failing_pk: XOnlyPublicKey,
}
impl_slog!(CosignerBroadcastRoundSignaturesInvalid, ERROR, "broadcast round cosign signatures failed verification");

/// A catch-all for errors that we don't expect to encounter unless the server is being buggy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CosignerRoundVerificationError {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub ephemeral_pubkey: PublicKey,
	pub transaction: Transaction,
	pub error: String,
}
impl_slog!(CosignerRoundVerificationError, ERROR, "an unexpected error occurred when verifying round participation");