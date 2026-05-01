pub use crate::attestations::{
	Challenge, CosignerEphemeralKeyAttestation, RoundAttemptAttestation,
};

use std::fmt;
use std::str::FromStr;

use bitcoin::{OutPoint, Transaction, Txid};
use bitcoin::hashes::Hash as _;
use bitcoin::hex::DisplayHex;
use bitcoin::secp256k1::{self, schnorr, PublicKey, XOnlyPublicKey};

use crate::musig;
use crate::tree::signed::VtxoTreeSpec;

/// The output index of the vtxo tree root in the round tx.
pub const ROUND_TX_VTXO_TREE_VOUT: u32 = 0;

/// Unique identifier for a round.
///
/// It is a simple sequence number.
///
/// It is used to identify a round before we have a round tx.
/// [RoundId] should be used as soon as we have a round tx.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RoundSeq(u64);

impl RoundSeq {
	pub const fn new(seq: u64) -> Self {
		Self(seq)
	}

	pub fn increment(&mut self) {
		self.0 += 1;
	}

	pub fn inner(&self) -> u64 {
		self.0
	}
}

impl From<u64> for RoundSeq {
	fn from(v: u64) -> Self {
	    Self::new(v)
	}
}

impl From<RoundSeq> for u64 {
	fn from(v: RoundSeq) -> u64 {
	    v.0
	}
}

impl fmt::Display for RoundSeq {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result { write!(f, "{}", self.0) }
}

impl fmt::Debug for RoundSeq {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result { fmt::Display::fmt(self, f) }
}

/// Identifier for a past round.
///
/// It is the txid of the round tx.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RoundId(Txid);

impl RoundId {
	/// Create a new [RoundId] from the round tx's [Txid].
	pub const fn new(txid: Txid) -> RoundId {
		RoundId(txid)
	}

	pub fn from_slice(bytes: &[u8]) -> Result<RoundId, bitcoin::hashes::FromSliceError> {
		Txid::from_slice(bytes).map(RoundId::new)
	}

	pub fn as_round_txid(&self) -> Txid {
		self.0
	}
}

impl From<Txid> for RoundId {
	fn from(txid: Txid) -> RoundId {
		RoundId::new(txid)
	}
}

impl std::ops::Deref for RoundId {
	type Target = Txid;
	fn deref(&self) -> &Self::Target {
		&self.0
	}
}

impl fmt::Display for RoundId {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "{}", self.0)
	}
}

impl FromStr for RoundId {
	type Err = bitcoin::hashes::hex::HexToArrayError;
	fn from_str(s: &str) -> Result<Self, Self::Err> {
		Txid::from_str(s).map(RoundId::new)
	}
}

impl serde::Serialize for RoundId {
	fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
		if s.is_human_readable() {
			s.collect_str(self)
		} else {
			s.serialize_bytes(self.as_ref())
		}
	}
}

impl<'de> serde::Deserialize<'de> for RoundId {
	fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		struct Visitor;
		impl<'de> serde::de::Visitor<'de> for Visitor {
			type Value = RoundId;
			fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
				write!(f, "a RoundId, which is a Txid")
			}
			fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<Self::Value, E> {
				RoundId::from_slice(v).map_err(serde::de::Error::custom)
			}
			fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
				RoundId::from_str(v).map_err(serde::de::Error::custom)
			}
		}
		if d.is_human_readable() {
			d.deserialize_str(Visitor)
		} else {
			d.deserialize_bytes(Visitor)
		}
	}
}

#[derive(Debug, Clone)]
pub struct RoundAttempt {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub challenge: Challenge,
}

#[derive(Debug, Clone)]
pub struct VtxoProposal {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub unsigned_round_tx: Transaction,
	pub vtxos_spec: VtxoTreeSpec,
	pub cosign_agg_nonces: Vec<musig::AggregatedNonce>,
	/// One entry per cosigner committed to this attempt. Bark clients
	/// audit each one against an out-of-band whitelist of master pubkeys
	/// via [`VtxoProposal::verify_cosigner_participation`].
	pub cosigner_participations: Vec<CosignerParticipation>,
}

/// Errors that can occur when verifying that a whitelisted cosigner co-signed
/// a specific broadcast round, via [`VtxoProposal::verify_cosigner_participation`].
#[derive(Debug, Clone, thiserror::Error)]
pub enum VerifyParticipationError {
	/// No `CosignerParticipation` entry on the proposal carries the
	/// requested `master_pubkey`. The cosigner did not commit to this
	/// attempt — or captaind dropped them before `VtxoProposal`.
	#[error("no cosigner_participation entry for master_pubkey {master_pubkey}")]
	NotParticipating { master_pubkey: PublicKey },

	/// The Schnorr proof linking `master_pubkey` to `ephemeral_pubkey`
	/// failed verification: either the entry is impostor or it was tampered
	/// with on the wire.
	#[error("ephemeral key binding: {0}")]
	BindingFailed(#[from] CosignerParticipationVerifyError),

	/// The cosigner's `ephemeral_pubkey` is not in
	/// `vtxos_spec.global_cosign_pubkeys`, so captaind never put it in the
	/// MuSig agg-pk input set for this attempt.
	#[error("ephemeral_pubkey {ephemeral_pubkey} not in global_cosign_pubkeys")]
	EphemeralNotInAggSet { ephemeral_pubkey: PublicKey },

	/// `signed_round_tx.output[ROUND_TX_VTXO_TREE_VOUT]` does not match
	/// `vtxos_spec.funding_tx_txout()`. The cosigners signed sighashes that
	/// committed to spec-derived `(scriptPubKey, amount)`, but the broadcast
	/// tx's tree-root output has different content. Either the spec is inconsistent
	/// with what captaind actually broadcast, or the proposal/finished pair don't match.
	#[error("signed_round_tx[vout={ROUND_TX_VTXO_TREE_VOUT}] does not match vtxos_spec.funding_tx_txout()")]
	RoundAnchorMismatch,

	/// The aggregate `cosign_sigs` failed Schnorr verification under at
	/// least one internal node's recomputed `agg_pk`.
	/// Field is the failing aggregate's x-only output key.
	#[error("cosign_sigs failed Schnorr verification under recomputed agg_pk (failing pk: {failing_pk})")]
	CosignSigsInvalid { failing_pk: XOnlyPublicKey },
}

impl VtxoProposal {
	/// Cryptographically verify that the cosigner identified by `master_pubkey` co-signed the
	/// broadcast round described by `round_finished`.
	///
	/// The proof is the chain laid out in the module documentation:
	///
	/// 1. Find the `CosignerParticipation` entry on this proposal whose
	///    `master_pubkey` matches.
	/// 2. Verify the entry's structural binding: the holder of
	///    `master_pubkey` knew the tweak linking it to
	///    `ephemeral_pubkey`.
	/// 3. Confirm `ephemeral_pubkey` is in `vtxos_spec.global_cosign_pubkeys`
	///    — i.e. captaind committed to including this cosigner in MuSig
	///    aggregation for every internal node.
	/// 4. Anchor the broadcast tx to the spec: confirm
	///    `signed_round_tx.output[ROUND_TX_VTXO_TREE_VOUT]` matches
	///    `vtxos_spec.funding_tx_txout()`. The cosigners signed sighashes
	///    that committed to spec-derived `(scriptPubKey, amount)`; if the
	///    broadcast tx's vout=0 disagrees, the `cosign_sigs` are
	///    mathematically valid but unusable as witnesses on chain.
	/// 5. Verify each internal-node aggregate signature in
	///    `round_finished.cosign_sigs` under its recomputed `agg_pk`.
	pub fn verify_cosigner_participation(
		&self,
		round_finished: &RoundFinished,
		master_pubkey: &PublicKey,
	) -> Result<(), VerifyParticipationError> {
		// (1) Find the entry.
		let entry = self.cosigner_participations.iter()
			.find(|a| a.master_pubkey == *master_pubkey)
			.ok_or(VerifyParticipationError::NotParticipating {
				master_pubkey: *master_pubkey,
			})?;

		// (2) Structural binding.
		entry.verify_link()?;

		// (3) Captaind put the ephemeral in the agg-pk input set. global_cosign_pubkeys
		// is fixed per round and chained into every internal node's KeyAgg, so
		// membership here ⇒ membership in S_i for every internal node i.
		if !self.vtxos_spec.global_cosign_pubkeys.contains(&entry.ephemeral_pubkey) {
			return Err(VerifyParticipationError::EphemeralNotInAggSet {
				ephemeral_pubkey: entry.ephemeral_pubkey,
			});
		}

		// (4) Round anchor: broadcast tx's tree-root output matches the spec
		// the cosigners signed for. `verify_cosign_sigs` builds prev_outs from
		// `vtxos_spec.funding_tx_txout()`, so a mismatch here means the sigs
		// are unusable on chain even though the math may verify.
		let vout_idx = ROUND_TX_VTXO_TREE_VOUT as usize;
		let expected_root = self.vtxos_spec.funding_tx_txout();
		let actual_root = round_finished.signed_round_tx.output.get(vout_idx)
			.ok_or(VerifyParticipationError::RoundAnchorMismatch)?;
		if *actual_root != expected_root {
			return Err(VerifyParticipationError::RoundAnchorMismatch);
		}

		// (5) The aggregate sigs verify. Anchor the OutPoint to the broadcast
		// tx so any txid mismatch with `unsigned_round_tx` surfaces here as a
		// Schnorr verification failure (the cosigners signed sighashes built
		// from `unsigned_round_tx.txid`).
		let utxo = OutPoint::new(
			round_finished.signed_round_tx.compute_txid(),
			ROUND_TX_VTXO_TREE_VOUT,
		);
		let unsigned = self.vtxos_spec.clone().into_unsigned_tree(utxo);
		unsigned.verify_cosign_sigs(&round_finished.cosign_sigs)
			.map_err(|failing_pk| VerifyParticipationError::CosignSigsInvalid {
				failing_pk,
			})?;

		Ok(())
	}
}

/// The minimum-viable public participation record bark clients need to audit
/// that a whitelisted cosigner co-signed their VTXO.
///
/// The proof of participation reduces to two checks the bark client does
/// against the broadcast round:
///
/// 1. The structural binding: `verify_link()` confirms the producer knew tweak between
///    `master_pubkey` and `ephemeral_pubkey`, so the ephemeral can't be an impostor.
/// 2. MuSig soundness: if `ephemeral_pubkey ∈ vtxos_spec.global_cosign_pubkeys`
///    AND `unsigned_tree.verify_cosign_sigs(&round_finished.cosign_sigs)`
///    succeeds, then the holder of `ephemeral_seckey` necessarily produced
///    a partial signature.
///
/// (1) + (2) ⇒ holder of `master_seckey`
#[derive(Debug, Clone)]
pub struct CosignerParticipation {
	pub master_pubkey: PublicKey,
	pub ephemeral_pubkey: PublicKey,
	pub binding_attestation: CosignerEphemeralKeyAttestation,
}

/// Errors that can occur when verifying the structural link between a
/// `master_pubkey` and `ephemeral_pubkey` advertised in a `CosignerParticipation`.
#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum CosignerParticipationVerifyError {
	#[error("binding attestation does not verify under (master, ephemeral): {0}")]
	BindingFailed(secp256k1::Error),
}

impl CosignerParticipation {
	/// Verify only the *structural binding* between `master_pubkey` and
	/// `ephemeral_pubkey` — i.e. that the producer knew the discrete log
	/// linking the two.
	pub fn verify_link(&self) -> Result<(), CosignerParticipationVerifyError> {
		self.binding_attestation
			.verify(&self.master_pubkey, &self.ephemeral_pubkey)
			.map_err(CosignerParticipationVerifyError::BindingFailed)
	}
}

#[derive(Debug, Clone)]
pub struct RoundFinished {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub cosign_sigs: Vec<schnorr::Signature>,
	pub signed_round_tx: Transaction,
}

#[derive(Debug, Clone)]
pub struct RoundFailed {
	pub round_seq: RoundSeq,
}

#[derive(Debug, Clone)]
pub enum RoundEvent {
	Attempt(RoundAttempt),
	VtxoProposal(VtxoProposal),
	Finished(RoundFinished),
	Failed(RoundFailed),
}

impl RoundEvent {
	/// String representation of the kind of event
	pub fn kind(&self) -> &'static str {
		match self {
			Self::Attempt(_) => "RoundAttempt",
			Self::VtxoProposal { .. } => "VtxoProposal",
			Self::Finished { .. } => "Finished",
			Self::Failed { .. } => "Failed",
		}
	}

	pub fn round_seq(&self) -> RoundSeq {
		match self {
			Self::Attempt(e) => e.round_seq,
			Self::VtxoProposal(e) => e.round_seq,
			Self::Finished(e) => e.round_seq,
			Self::Failed(e) => e.round_seq,
		}
	}

	pub fn attempt_seq(&self) -> usize {
		match self {
			Self::Attempt(e) => e.attempt_seq,
			Self::VtxoProposal(e) => e.attempt_seq,
			Self::Finished(e) => e.attempt_seq,
			Self::Failed(_) => 0,
		}
	}
}

/// A more concise way to display [RoundEvent].
impl fmt::Display for RoundEvent {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		match self {
			Self::Attempt(RoundAttempt { round_seq, attempt_seq, challenge }) => {
				f.debug_struct("RoundAttempt")
					.field("round_seq", round_seq)
					.field("attempt_seq", attempt_seq)
					.field("challenge", &challenge.inner().as_hex())
					.finish()
			},
			Self::VtxoProposal(VtxoProposal { round_seq, attempt_seq, unsigned_round_tx, .. }) => {
				f.debug_struct("VtxoProposal")
					.field("round_seq", round_seq)
					.field("attempt_seq", attempt_seq)
					.field("unsigned_round_txid", &unsigned_round_tx.compute_txid())
					.finish()
			},
			Self::Finished(RoundFinished {
				round_seq, attempt_seq, signed_round_tx, ..
			}) => {
				f.debug_struct("Finished")
					.field("round_seq", round_seq)
					.field("attempt_seq", attempt_seq)
					.field("signed_round_txid", &signed_round_tx.compute_txid())
					.finish()
			},
			Self::Failed(RoundFailed { round_seq }) => {
				f.debug_struct("Failed")
					.field("round_seq", round_seq)
					.finish()
			},
		}
	}
}
