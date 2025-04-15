use std::{fmt::{self, Debug}, str::FromStr};

use bitcoin::{Transaction, Txid};
use bitcoin_ext::BlockHeight;

use ark::musig::{secpm::Keypair, PublicNonce, SecretNonce};
use ark::rounds::{RoundSeq, VtxoOwnershipChallenge};
use ark::tree::signed::{SignedVtxoTreeSpec, UnsignedVtxoTree};
use ark::{OffboardRequest, SignedVtxoRequest, Vtxo, VtxoId};

use crate::RoundParticipation;

use crate::persist::StoredVtxoRequest;


#[derive(Debug)]
pub struct RoundData {
	pub seq: RoundSeq,
	pub inputs: Vec<VtxoId>,
	pub payment_requests: Vec<StoredVtxoRequest>,
	pub offboard_requests: Vec<OffboardRequest>,
}

const ROUND_STARTED: &'static str = "RoundStarted";
const ATTEMPT_STARTED: &'static str = "AttemptStarted";
const PAYMENT_SUBMITTED: &'static str = "PaymentSubmitted";
const VTXO_TREE_SIGNED: &'static str = "VtxoTreeSigned";
const FORFEIT_SIGNED: &'static str = "ForfeitSigned";
const PENDING_CONFIRMATION: &'static str = "PendingConfirmation";
const ROUND_CONFIRMED: &'static str = "RoundConfirmed";
const ROUND_ABANDONNED: &'static str = "RoundAbandonned";
const ROUND_CANCELLED: &'static str = "RoundCancelled";

#[derive(Debug, Serialize, Deserialize)]
pub enum RoundStateKind {
	/// see [`RoundStartedState`]
	RoundStarted,
	/// see [`AttemptStartedState`]
	AttemptStarted,
	/// see [`PaymentSubmittedState`]
	PaymentSubmitted,
	/// see [`VtxoTreeSignedState`]
	VtxoTreeSigned,
	/// see [`ForfeitSignedState`]
	ForfeitSigned,
	/// see [`PendingConfirmationState`]
	PendingConfirmation,
	/// see [`RoundConfirmedState`]
	RoundConfirmed,
	/// see [`RoundAbandonedState`]
	RoundAbandonned,
	/// see [`RoundCancelledState`]
	RoundCancelled,
}

impl RoundStateKind {
	pub fn as_str(&self) -> &str {
		match self {
			Self::RoundStarted => ROUND_STARTED,
			Self::AttemptStarted => ATTEMPT_STARTED,
			Self::PaymentSubmitted => PAYMENT_SUBMITTED,
			Self::VtxoTreeSigned => VTXO_TREE_SIGNED,
			Self::ForfeitSigned => FORFEIT_SIGNED,
			Self::PendingConfirmation => PENDING_CONFIRMATION,
			Self::RoundConfirmed => ROUND_CONFIRMED,
			Self::RoundAbandonned => ROUND_ABANDONNED,
			Self::RoundCancelled => ROUND_CANCELLED,
		}
	}
}

impl fmt::Display for RoundStateKind {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "{}", self.as_str())
	}
}

impl FromStr for RoundStateKind {
	type Err = anyhow::Error;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		match s {
			ROUND_STARTED => Ok(RoundStateKind::RoundStarted),
			ATTEMPT_STARTED => Ok(RoundStateKind::AttemptStarted),
			PAYMENT_SUBMITTED => Ok(RoundStateKind::PaymentSubmitted),
			VTXO_TREE_SIGNED => Ok(RoundStateKind::VtxoTreeSigned),
			FORFEIT_SIGNED => Ok(RoundStateKind::ForfeitSigned),
			PENDING_CONFIRMATION => Ok(RoundStateKind::PendingConfirmation),
			ROUND_CONFIRMED => Ok(RoundStateKind::RoundConfirmed),
			ROUND_CANCELLED => Ok(RoundStateKind::RoundCancelled),
			ROUND_ABANDONNED => Ok(RoundStateKind::RoundAbandonned),
			_ => bail!("Invalid RoundStateKind: {}", s),
		}
	}
}

pub enum RoundState {
	/// see [`RoundStartedState`]
	RoundStarted(RoundStartedState),
	/// see [`AttemptStartedState`]
	AttemptStarted(AttemptStartedState),
	/// see [`PaymentSubmittedState`]
	PaymentSubmitted(PaymentSubmittedState),
	/// see [`VtxoTreeSignedState`]
	VtxoTreeSigned(VtxoTreeSignedState),
	/// see [`ForfeitSignedState`]
	ForfeitSigned(ForfeitSignedState),
	/// see [`PendingConfirmationState`]
	PendingConfirmation(PendingConfirmationState),
	/// see [`RoundConfirmedState`]
	RoundConfirmed(RoundConfirmedState),
	/// see [`RoundAbandonedState`]
	RoundAbandoned(RoundAbandonedState),
	/// see [`RoundCancelledState`]
	RoundCancelled(RoundCancelledState),
}

impl RoundState {
	pub fn kind(&self) -> RoundStateKind {
		match &self {
			Self::RoundStarted(_) => RoundStateKind::RoundStarted,
			Self::AttemptStarted(_) => RoundStateKind::AttemptStarted,
			Self::PaymentSubmitted(_) => RoundStateKind::PaymentSubmitted,
			Self::VtxoTreeSigned(_) => RoundStateKind::VtxoTreeSigned,
			Self::ForfeitSigned(_) => RoundStateKind::ForfeitSigned,
			Self::PendingConfirmation(_) => RoundStateKind::PendingConfirmation,
			Self::RoundConfirmed(_) => RoundStateKind::RoundConfirmed,
			Self::RoundAbandoned(_) => RoundStateKind::RoundAbandonned,
			Self::RoundCancelled(_) => RoundStateKind::RoundCancelled,
		}
	}
}

/// A struct holding both the round data (see [`RoundData`])
/// and its current state reference and content
///
/// It is used to perform transition from one inner state
/// to another when eligible
#[derive(Debug)]
#[allow(private_bounds)]
pub struct StatefulRound<T> {
	round: RoundData,
	state_id: u64,
	state: T,
}

impl StatefulRound<RoundState> {
	pub fn into_round_started(self) -> Option<StatefulRound<RoundStartedState>> {
		match self.state {
			RoundState::RoundStarted(state) =>
				Some(StatefulRound::from_parts(self.round, self.state_id, state)),
			_ => None,
		}
	}

	pub fn into_attempt_started(self) -> Option<StatefulRound<AttemptStartedState>> {
		match self.state {
			RoundState::AttemptStarted(state) =>
				Some(StatefulRound::from_parts(self.round, self.state_id, state)),
			_ => None,
		}
	}

	pub fn into_payment_submitted(self) -> Option<StatefulRound<PaymentSubmittedState>> {
		match self.state {
			RoundState::PaymentSubmitted(state) =>
				Some(StatefulRound::from_parts(self.round, self.state_id, state)),
			_ => None,
		}
	}

	pub fn into_vtxo_tree_signed(self) -> Option<StatefulRound<VtxoTreeSignedState>> {
		match self.state {
			RoundState::VtxoTreeSigned(state) =>
				Some(StatefulRound::from_parts(self.round, self.state_id, state)),
			_ => None,
		}
	}

	pub fn into_forfeit_signed(self) -> Option<StatefulRound<ForfeitSignedState>> {
		match self.state {
			RoundState::ForfeitSigned(state) =>
				Some(StatefulRound::from_parts(self.round, self.state_id, state)),
			_ => None,
		}
	}

	pub fn into_pending_confirmation(self) -> Option<StatefulRound<PendingConfirmationState>> {
		match self.state {
			RoundState::PendingConfirmation(state) =>
				Some(StatefulRound::from_parts(self.round, self.state_id, state)),
			_ => None,
		}
	}

	pub fn into_round_confirmed(self) -> Option<StatefulRound<RoundConfirmedState>> {
		match self.state {
			RoundState::RoundConfirmed(state) =>
				Some(StatefulRound::from_parts(self.round, self.state_id, state)),
			_ => None,
		}
	}

	pub fn into_round_abandoned(self) -> Option<StatefulRound<RoundAbandonedState>> {
		match self.state {
			RoundState::RoundAbandoned(state) =>
				Some(StatefulRound::from_parts(self.round, self.state_id, state)),
			_ => None,
		}
	}

	pub fn into_round_cancelled(self) -> Option<StatefulRound<RoundCancelledState>> {
		match self.state {
			RoundState::RoundCancelled(state) =>
				Some(StatefulRound::from_parts(self.round, self.state_id, state)),
			_ => None,
		}
	}
}

#[allow(private_bounds)]
impl<T> StatefulRound<T> {
	pub fn from_parts(round: RoundData, state_id: u64, state: T) -> Self {
		Self { round, state_id, state }
	}

	pub fn state(&self) -> &T { &self.state }
}

pub trait GetStatefulRoundParts {
	fn round(&self) -> &RoundData;
	fn state_id(&self) -> u64;
}

impl<T> GetStatefulRoundParts for StatefulRound<T> {
	fn round(&self) -> &RoundData { &self.round }
	fn state_id(&self) -> u64 { self.state_id }
}

// StatefulRound variants

/// When Bark suscribe participate to a new round, the round data
/// is stored, along with the initial `RoundStartedState` state
pub struct RoundStartedState {}

/// When the Server has started a new attempt
///
/// Can transition to states:
/// - `AttemptStartedState`: when new round attempt is started
/// - `PaymentSubmittedState`: when payment submission step is over
/// - `AbandonedState`: when client decides to leave the current round
#[derive(Debug)]
pub struct AttemptStartedState {
	pub attempt_seq: usize,
	pub challenge: VtxoOwnershipChallenge,
}

/// Each time the client has submitted a new payment request (either
/// after new round start or because of round attempt failure and retry)
///
/// Can transition to states:
/// - `AttemptStartedState`: when a new round attempt is started
/// - `VtxoTreeSignedState`: when payment submission step is over
/// - `AbandonedState`: when client decides to leave the current round
#[derive(Debug)]
pub struct PaymentSubmittedState {
	participation: RoundParticipation,
	vtxo_reqs: Vec<SignedVtxoRequest>,
	cosign_keys: Vec<Keypair>,
	cosign_nonces: Vec<(Vec<SecretNonce>, Vec<PublicNonce>)>,
}

/// When client has submitted VTXO tree signatures to the Ark Server
///
/// Can transition to states:
/// - `AttemptStartedState`: when new round attempt is started (most probably
/// VTXO signatures submission step is over and some participant failed to
///provide them in time
/// - `ForfeitSignedState`: when VTXO signatures submission step is
/// over and all participants submitted
/// - `AbandonedState`: when client decides to leave the current round
#[derive(Debug)]
pub struct VtxoTreeSignedState {
	vtxo_tree: UnsignedVtxoTree,
	participation: RoundParticipation,
	unsigned_round_tx: Transaction,
}

/// When client has submitted forfeit signatures to the Ark Server
///
/// Can transition to states:
/// - `AttemptStartedState`: when new round attempt is started (most probably
/// forfeit signatures submission step is over and some participant failed to
/// provide them in time
/// - `RoundPendingConfirmationState`: when VTXO signatures submission step is
/// over and all participants submitted
/// - `RoundCancelledState`: when the Ark Server decided to invalidate a round,
/// makes input VTXOs valid again
///
/// Note: after forfeit signature, round cannot be left by client anymore
/// Note 2: client should not trust Server invalidation, it needs to remember
/// about it in case the server ever broadcast forfeit of one of the input VTXOs.
/// In that case, round tx would need to be broadcast so payment request should
/// be fulfilled and new VTXO created
#[derive(Debug)]
pub struct ForfeitSignedState {
	pub tip: BlockHeight,
	pub unsigned_round_tx: Transaction,
	pub signed_vtxos: SignedVtxoTreeSpec,
}

/// When Ark Server successfully finished the round and provided the
/// funding tx to client but it is not confirmed yet
///
/// Can transition to states:
/// - `RoundConfirmedState`: when funding tx has been confirmed deeply enough.
/// Input VTXO can then be marked as spent and new VTXOs created
/// - `RoundCancelledState`: when the Ark Server decided to invalidate a round,
/// makes input VTXOs valid again
///
/// Note: after forfeit signature, round cannot be left by client anymore
/// Note 2: client should not trust Server invalidation, it needs to remember
/// about it in case the server ever broadcast forfeit of one of the input VTXOs.
/// In that case, round tx would need to be broadcast so payment request should
/// be fulfilled and new VTXO created
#[derive(Debug)]
pub struct PendingConfirmationState {
	pub round_tx: Transaction,
	/// Our VTXOs that will be created in the round
	pub vtxos: Vec<Vtxo>,
}

/// When round's funding tx has been confirmed deeply enough.
///
/// This is a final state.
#[derive(Debug)]
pub struct RoundConfirmedState {
	pub round_tx: Transaction,
}

/// When round has been left by the client (before the forfeit signature
/// step).
///
/// This is a final state.
#[derive(Debug)]
pub struct RoundAbandonedState {}

/// When round has been cancelled by the Ark Server (after the forfeit signature
/// step).
///
/// This is a final state.
#[derive(Debug)]
pub struct RoundCancelledState {
	pub double_spent_tx: Txid,
}
