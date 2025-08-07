use std::borrow::Borrow;
use std::iter;
use std::{collections::HashMap, fmt::{self, Debug}, str::FromStr, sync::Arc};

use anyhow::Context;
use aspd_rpc::protos;
use bip39::rand;
use bitcoin::key::Keypair;
use bitcoin::params::Params;
use bitcoin::secp256k1::schnorr::Signature;
use bitcoin::secp256k1::PublicKey;
use bitcoin::{Address, OutPoint, Transaction, Txid};
use bitcoin::hashes::Hash;
use bitcoin_ext::rpc::TxStatus;
use bitcoin_ext::BlockHeight;
use log::{debug, error, info, warn};
use tonic::Code;

use ark::connectors::ConnectorChain;
use ark::musig::{self, PublicNonce, SecretNonce, AggregatedNonce};
use ark::rounds::{RoundAttempt, RoundId, RoundSeq, VtxoOwnershipChallenge, MIN_ROUND_TX_OUTPUTS, ROUND_TX_CONNECTOR_VOUT, ROUND_TX_VTXO_TREE_VOUT};
use ark::tree::signed::{SignedVtxoTreeSpec, VtxoTreeSpec};
use ark::{util, OffboardRequest, ProtocolEncoding, SignedVtxoRequest, Vtxo, VtxoId, VtxoPolicy, VtxoRequest};

use crate::{persist::StoredVtxoRequest, vtxo_state::{VtxoIterExt, VtxoState, WalletVtxo}, RoundParticipation};
use crate::movement::{MovementArgs, MovementKind};
use crate::onchain::ChainSourceClient;
use crate::persist::BarkPersister;
use crate::vtxo_selection::{FilterVtxos, VtxoFilter};
use crate::{ServerConnection, AttemptError, VtxoSeed, Wallet, ROUND_DEEPLY_CONFIRMED};

pub fn build_vtxos_from_signed_tree(reqs: &[StoredVtxoRequest], signed_vtxos: SignedVtxoTreeSpec, wallet: &Wallet, round_tx: &Transaction) -> Result<Vec<Vtxo>, AttemptError> {
	let signed_vtxos = signed_vtxos.into_cached_tree();

	let mut new_vtxos = vec![];
	for (idx, req) in signed_vtxos.spec.spec.vtxos.iter().enumerate() {
		let req = reqs.iter().find(|p| p.to_vtxo_request() == req.vtxo);
		if req.is_some() {
			let vtxo = wallet.build_vtxo(&signed_vtxos, idx).map_err(|e| {
				warn!("Error building vtxo: {}", e);
				AttemptError::AfterSigningForfeit
			})?.expect("must be in tree");

			// validate the received vtxos
			// This is more like a sanity check since we crafted them ourselves.
			vtxo.validate(&round_tx).map_err(|e| {
				warn!("Built invalid vtxo: {}", e);
				AttemptError::AfterSigningForfeit
			})?;

			info!("New VTXO from round: {} ({}, {})", vtxo.id(), vtxo.amount(), vtxo.policy_type());

			new_vtxos.push(vtxo);
		}
	}

	Ok(new_vtxos)
}

#[derive(Debug, Clone)]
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

#[derive(Debug, Serialize, Deserialize, PartialEq)]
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
#[derive(Debug, Clone)]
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

pub trait ToAttemptStarted: Sized + GetStatefulRoundParts {
	/// Transition to `AttemptStartedState` state
	///
	/// Note: this consumes the previous `StatefulRound` to make sure we always
	/// deal with latest stored data
	fn to_attempt_started(self, db: &Arc<dyn BarkPersister>, attempt: RoundAttempt)
		-> anyhow::Result<StatefulRound<AttemptStartedState>>
	{
		Ok(db.update_round_state_checked(
			self.round(),
			self.state_id(),
			RoundState::AttemptStarted(AttemptStartedState {
				round_seq: self.round().seq,
				attempt_seq: attempt.attempt_seq,
			})
		)?.into_attempt_started().unwrap())
	}
}

/// Trait to enable transition to `PaymentSubmittedState` state for a given round state
pub trait ToPaymentSubmitted: Sized + GetStatefulRoundParts {}

/// Trait to enable transition to `VtxoTreeSignedState` state for a given round state
pub trait ToVtxoTreeSigned: Sized + GetStatefulRoundParts {}

/// Trait to enable transition to `ForfeitSignedState` state for a given round state
pub trait ToForfeitSigned: Sized + GetStatefulRoundParts {}

/// Trait to enable transition to `PendingConfirmationState` state for a given round state
pub trait ToPendingConfirmation: Sized + GetStatefulRoundParts {
	/// Transition to `PendingConfirmationState` state
	///
	/// Note: this consumes the previous `StatefulRound` to make sure we always
	/// deal with latest stored data
	fn to_pending_confirmation(
		self,
		db: &Arc<dyn BarkPersister>,
		round_tx: Transaction,
		vtxos: Vec<Vtxo>,
	) -> anyhow::Result<StatefulRound<PendingConfirmationState>> {
		Ok(db.update_round_state_checked(
			self.round(),
			self.state_id(),
			RoundState::PendingConfirmation(PendingConfirmationState { round_tx, vtxos })
		)?.into_pending_confirmation().unwrap())
	}
}

/// Trait to enable transition to `RoundConfirmedState` state for a given round state
pub trait ToConfirmed: Sized + GetStatefulRoundParts {
	/// Transition to `RoundConfirmedState` state
	///
	/// Note: this consumes the previous `StatefulRound` to make sure we always
	/// deal with latest stored data
	fn to_confirmed(self, db: &Arc<dyn BarkPersister>, round_tx: Transaction)
		-> anyhow::Result<StatefulRound<RoundConfirmedState>>
	{
		Ok(db.update_round_state_checked(
			self.round(),
			self.state_id(),
	RoundState::RoundConfirmed(RoundConfirmedState { round_tx })
		)?.into_round_confirmed().unwrap())
	}
}

/// Trait to enable transition to `RoundAbandonedState` state for a given round state
pub trait ToAbandoned: Sized + GetStatefulRoundParts {
	/// Transition to `RoundAbandonedState` state
	///
	/// Note: this consumes the previous `StatefulRound` to make sure we always
	/// deal with latest stored data
	fn to_abandoned(self, db: &Arc<dyn BarkPersister>)
		-> anyhow::Result<StatefulRound<RoundAbandonedState>>
	{
		Ok(db.update_round_state_checked(
			self.round(),
			self.state_id(),
			RoundState::RoundAbandoned(RoundAbandonedState {})
		)?.into_round_abandoned().unwrap())
	}
}

/// Trait to enable transition to `RoundCancelledState` state for a given round state
pub trait ToCancelled: Sized + GetStatefulRoundParts {
	/// Transition to `RoundCancelledState` state
	///
	/// Note: this consumes the previous `StatefulRound` to make sure we always
	/// deal with latest stored data
	fn to_cancelled(self, db: &Arc<dyn BarkPersister>, double_spent_tx: Txid)
		-> anyhow::Result<StatefulRound<RoundCancelledState>>
	{
		Ok(db.update_round_state_checked(
			self.round(),
			self.state_id(),
			RoundState::RoundCancelled(RoundCancelledState { double_spent_tx })
		)?.into_round_cancelled().unwrap())
	}
}

/// When Bark suscribe participate to a new round, the round data
/// is stored, along with the initial `RoundStartedState` state
pub struct RoundStartedState {
	pub round_seq: RoundSeq,
}
impl ToAttemptStarted for StatefulRound<RoundStartedState> {}
impl ToAbandoned for StatefulRound<RoundStartedState> {}

/// When the Server has started a new attempt
///
/// Can transition to states:
/// - `AttemptStartedState`: when new round attempt is started
/// - `PaymentSubmittedState`: when payment submission step is over
/// - `AbandonedState`: when client decides to leave the current round
#[derive(Debug)]
pub struct AttemptStartedState {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
}
impl ToAbandoned for StatefulRound<AttemptStartedState> {}

/// Should be called when an error occurs before forfeiting.
///
/// This will transition the round to the `Abandoned` state.
fn error_before_forfeit<Rst: ToAbandoned>(db: &Arc<dyn BarkPersister>, round_state: Rst) -> AttemptError {
	match round_state.to_abandoned(db) {
		Ok(r) => AttemptError::BeforeSigningForfeit(r),
		Err(e) => {
			warn!("DB error when trying to transition round to Abandoned: {}", e);
			AttemptError::DatabaseError(e.to_string())
		}
	}
}

pub(crate) enum AttemptStartedProgressResult {
	Progress {
		state: StatefulRound<PaymentSubmittedState>,
	},
	WaitNewRound,
}

impl StatefulRound<AttemptStartedState> {
	pub(crate) async fn progress<'a>(self, asp: &'a mut ServerConnection, challenge: VtxoOwnershipChallenge, vtxo_seed: &'a VtxoSeed, db: Arc<dyn BarkPersister>, participation: &'a RoundParticipation)
		-> anyhow::Result<AttemptStartedProgressResult, AttemptError>
	{
		// Assign cosign pubkeys to the payment requests.
		let cosign_keys = iter::repeat_with(|| Keypair::new(&util::SECP, &mut rand::thread_rng()))
			.take(participation.outputs.len())
			.collect::<Vec<_>>();
		let vtxo_reqs = participation.outputs.iter().zip(cosign_keys.iter()).map(|(p, ck)| {
			SignedVtxoRequest { vtxo: p.to_vtxo_request(), cosign_pubkey: ck.public_key() }
		}).collect::<Vec<_>>();

		// Prepare round participation info.
		// For each of our requested vtxo output, we need a set of public and secret nonces.
		let cosign_nonces = cosign_keys.iter()
			.map(|key| {
				let mut secs = Vec::with_capacity(asp.info.nb_round_nonces);
				let mut pubs = Vec::with_capacity(asp.info.nb_round_nonces);
				for _ in 0..asp.info.nb_round_nonces {
					let (s, p) = musig::nonce_pair(key);
					secs.push(s);
					pubs.push(p);
				}
				(secs, pubs)
			})
			.take(vtxo_reqs.len())
			.collect::<Vec<(Vec<SecretNonce>, Vec<PublicNonce>)>>();

		// The round has now started. We can submit our payment.
		debug!("Submitting payment request with {} inputs, {} vtxo outputs and {} offboard outputs",
			participation.inputs.len(), vtxo_reqs.len(), participation.offboards.len(),
		);

		let res = asp.client.submit_payment(protos::SubmitPaymentRequest {
			input_vtxos: participation.inputs.iter().map(|vtxo| {
				let keypair = {
					let keypair_idx = db.get_vtxo_key(&vtxo)
						.expect("owned vtxo key should be in database");
					vtxo_seed.derive_keypair(keypair_idx)
				};

				protos::InputVtxo {
					vtxo_id: vtxo.id().to_bytes().to_vec(),
					ownership_proof: challenge.sign_with(vtxo.id(), keypair).serialize().to_vec(),
				}
			}).collect(),
			vtxo_requests: vtxo_reqs.iter().zip(cosign_nonces.iter()).map(|(r, n)| {
				protos::SignedVtxoRequest {
					vtxo: Some(protos::VtxoRequest {
						amount: r.vtxo.amount.to_sat(),
						policy: r.vtxo.policy.serialize(),
					}),
					cosign_pubkey: r.cosign_pubkey.serialize().to_vec(),
					public_nonces: n.1.iter().map(|n| n.serialize().to_vec()).collect(),
				}
			}).collect(),
			offboard_requests: participation.offboards.iter().map(|r| {
				protos::OffboardRequest {
					amount: r.amount.to_sat(),
					offboard_spk: r.script_pubkey.to_bytes(),
				}
			}).collect(),
		}).await;

		if let Err(e) = res {
			// TODO: maybe make this more robust
			if [Code::InvalidArgument, Code::NotFound].contains(&e.code()) {
				warn!("Ark Server refused our payment submission, leaving round: {}", e);
				return Err(error_before_forfeit(&db, self));
			} else {
				warn!("Could not submit payment, trying next round: {}", e);
				return Ok(AttemptStartedProgressResult::WaitNewRound);
			}
		}

		let state = PaymentSubmittedState {
			attempt_seq: self.state.attempt_seq,
			participation: participation.clone(),
			cosign_keys,
			cosign_nonces,
		};

		// TODO: implement persistence later
		// let state = args.db.update_round_state_checked(
		// 	self.round(),
		// 	self.state_id(),
		// 	RoundState::PaymentSubmitted(PaymentSubmittedState {
		// 	vtxo_reqs,
		// 	cosign_keys,
		// 	cosign_nonces,
		// 	})
		// ).map_err(|e| {
		// 	warn!("DB error when trying to transition round to PaymentSubmitted: {}", e);
		// 	AttemptError::DatabaseError(e.to_string())
		// })?.into_payment_submitted().unwrap()

		Ok(AttemptStartedProgressResult::Progress {
			// TODO: fix stateid
			state: StatefulRound::from_parts(self.round().clone(), self.state_id(), state),
		})
	}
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
	pub attempt_seq: usize,
	pub participation: RoundParticipation,
	pub cosign_keys: Vec<Keypair>,
	pub cosign_nonces: Vec<(Vec<SecretNonce>, Vec<PublicNonce>)>,
}
impl ToAttemptStarted for StatefulRound<PaymentSubmittedState>{}
impl ToVtxoTreeSigned for StatefulRound<PaymentSubmittedState>{}
impl ToAbandoned for StatefulRound<PaymentSubmittedState>{}

pub(crate) enum PaymentSubmittedProgressResult {
	Progress {
		state: StatefulRound<VtxoTreeSignedState>,
	},
	WaitNewRound,
}

impl StatefulRound<PaymentSubmittedState> {
	pub(crate) async fn progress<'a>(self, asp: &'a mut ServerConnection, db: Arc<dyn BarkPersister>, unsigned_round_tx: &'a Transaction, vtxo_tree: VtxoTreeSpec, cosign_agg_nonces: &'a [AggregatedNonce])
		-> anyhow::Result<PaymentSubmittedProgressResult, AttemptError>
	{
		if unsigned_round_tx.output.len() < MIN_ROUND_TX_OUTPUTS {
			error!("asp sent round tx with less than 2 outputs: {}",
				bitcoin::consensus::encode::serialize_hex(&unsigned_round_tx),
			);
			return Err(error_before_forfeit(&db, self));
		}

		let vtxos_utxo = OutPoint::new(unsigned_round_tx.compute_txid(), ROUND_TX_VTXO_TREE_VOUT);

		let mut my_vtxos = self.state.participation.outputs.iter().zip(self.state.cosign_keys.iter())
			.map(|(r, k)| SignedVtxoRequest {
				vtxo: VtxoRequest {
					amount: r.amount,
					policy: r.request_policy.clone(),
				},
				cosign_pubkey: k.public_key(),
			})
			.collect::<Vec<_>>();

		// Check that the proposal contains our inputs.
		{
			for vtxo_req in vtxo_tree.iter_vtxos() {
				if let Some(i) = my_vtxos.iter().position(|v| v.vtxo.policy == vtxo_req.vtxo.policy && v.vtxo.amount == vtxo_req.vtxo.amount) {
					my_vtxos.swap_remove(i);
				}
			}
			if !my_vtxos.is_empty() {
				error!("asp didn't include all of our vtxos, missing: {:?}", my_vtxos);
				// return Ok(AttemptResult::WaitNewRound);
			}

			let mut my_offbs = self.state.participation.offboards.to_vec();
			for offb in unsigned_round_tx.output.iter().skip(2) {
				if let Some(i) = my_offbs.iter().position(|o| o.to_txout() == *offb) {
					my_offbs.swap_remove(i);
				}
			}
			if !my_offbs.is_empty() {
				error!("asp didn't include all of our offboards, missing: {:?}", my_offbs);
				return Ok(PaymentSubmittedProgressResult::WaitNewRound);
			}
		}

		let state_id = self.state_id();

		// Make vtxo signatures from top to bottom, just like sighashes are returned.
		let unsigned_vtxos = vtxo_tree.clone().into_unsigned_tree(vtxos_utxo);
		for ((req, key), (sec, _pub)) in my_vtxos.iter().zip(&self.state.cosign_keys).zip(self.state.cosign_nonces) {
			let leaf_idx = unsigned_vtxos.spec.leaf_idx_of(req).expect("req included");
			let part_sigs_res = unsigned_vtxos.cosign_branch(
				&cosign_agg_nonces, leaf_idx, key, sec,
			).context("failed to cosign branch: our request not part of tree");

			match part_sigs_res {
				Ok(part_sigs) => {
					info!("Sending {} partial vtxo cosign signatures for pk {}",
						part_sigs.len(), key.public_key(),
					);

					let res = asp.client.provide_vtxo_signatures(protos::VtxoSignaturesRequest {
						pubkey: key.public_key().serialize().to_vec(),
						signatures: part_sigs.iter().map(|s| s.serialize().to_vec()).collect(),
					}).await;

					if let Err(e) = res {
						error!("An error occured when providing vtxo signatures: {}", e);
						// return Err(error_before_forfeit(&args.db, self));
						return Err(AttemptError::AfterSigningForfeit); // TODO: fix
					}
				},
				Err(e) => {
					error!("Could not cosign branch: {}", e);
					// return Err(error_before_forfeit(&args.db, self));
					return Err(AttemptError::AfterSigningForfeit); // TODO: fix
				}
			}
		}

		let round_state = db.update_round_state_checked(
			&self.round,
			state_id,
			RoundState::VtxoTreeSigned(VtxoTreeSignedState {
				attempt_seq: self.state.attempt_seq,
				participation: self.state.participation.clone(),
				unsigned_round_tx: unsigned_round_tx.clone(),
			})
		).map_err(|e| {
			warn!("DB error when trying to transition round to VtxoTreeSigned: {}", e);
			AttemptError::DatabaseError(e.to_string())
		})?
		.into_vtxo_tree_signed().unwrap();


		Ok(PaymentSubmittedProgressResult::Progress { state: round_state })
	}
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
	pub attempt_seq: usize,
	pub participation: RoundParticipation,
	pub unsigned_round_tx: Transaction,
}
impl ToAttemptStarted for StatefulRound<VtxoTreeSignedState>{}
impl ToForfeitSigned for StatefulRound<VtxoTreeSignedState>{}
impl ToAbandoned for StatefulRound<VtxoTreeSignedState>{}

pub(crate) enum VtxoTreeSignedProgressResult {
	Progress {
		state: StatefulRound<ForfeitSignedState>,
	},
	WaitNewRound,
}

impl StatefulRound<VtxoTreeSignedState> {
	pub(crate) async fn progress<'a>(
		self,
		asp: &'a mut ServerConnection,
		wallet: &'a Wallet,
		db: Arc<dyn BarkPersister>,
		vtxo_seed: &'a VtxoSeed,
		tip: BlockHeight,
		vtxo_tree: VtxoTreeSpec,
		vtxo_cosign_sigs: Vec<Signature>,
		forfeit_nonces: HashMap<VtxoId, Vec<PublicNonce>>,
		connector_pubkey: PublicKey) -> anyhow::Result<VtxoTreeSignedProgressResult, AttemptError>
	{
		let round_txid = self.state.unsigned_round_tx.compute_txid();
		let vtxos_utxo = OutPoint::new(round_txid, ROUND_TX_VTXO_TREE_VOUT);

		let vtxo_tree = vtxo_tree.into_unsigned_tree(vtxos_utxo);

		// Validate the vtxo tree.
		if let Err(e) = vtxo_tree.verify_cosign_sigs(&vtxo_cosign_sigs) {
			error!("Received incorrect vtxo cosign signatures from asp: {}", e);
			return Err(error_before_forfeit(&db, self));
		}

		let signed_vtxos = vtxo_tree.clone().into_signed_tree(vtxo_cosign_sigs);

		// Check that the connector key is correct.
		let conn_txout = self.state.unsigned_round_tx.output.get(ROUND_TX_CONNECTOR_VOUT as usize).expect("checked before");
		let expected_conn_txout = ConnectorChain::output(forfeit_nonces.len(), connector_pubkey);
		if *conn_txout != expected_conn_txout {
			error!("round tx from asp has unexpected connector output: {:?} (expected {:?})",
				conn_txout, expected_conn_txout,
			);
			return Err(error_before_forfeit(&db, self));
		}

		let conns_utxo = OutPoint::new(self.state.unsigned_round_tx.compute_txid(), ROUND_TX_CONNECTOR_VOUT);

		// Make forfeit signatures.
		let connectors = ConnectorChain::new(
			forfeit_nonces.values().next().unwrap().len(),
			conns_utxo,
			connector_pubkey,
		);

		let mut forfeits = vec![];
		let forfeit_sigs_res = self.state.participation.inputs.iter().map(|vtxo| {
			let keypair_idx = db.get_vtxo_key(vtxo)?;
			let key = vtxo_seed.derive_keypair(keypair_idx);

			let sigs = connectors.connectors().enumerate().map(|(i, (conn, _))| {
				let (sighash, _tx) = ark::forfeit::forfeit_sighash_exit(
					vtxo, conn, connector_pubkey,
				);
				let asp_nonce = forfeit_nonces.get(&vtxo.id())
					.with_context(|| format!("missing asp forfeit nonce for {}", vtxo.id()))?
					.get(i)
					.context("asp didn't provide enough forfeit nonces")?;

				let (nonce, sig) = musig::deterministic_partial_sign(
					&key,
					[asp.info.asp_pubkey],
					&[asp_nonce],
					sighash.to_byte_array(),
					Some(vtxo.output_taproot().tap_tweak().to_byte_array()),
				);
				Ok((nonce, sig))
			}).collect::<anyhow::Result<Vec<_>>>()?;

			forfeits.push(Forfeit {
				round_seq: self.round().seq,
				attempt_seq: self.state.attempt_seq,
				round_txid: round_txid,
				vtxo_id: vtxo.id(),
			});

			Ok((vtxo.id(), sigs))
		}).collect::<anyhow::Result<HashMap<_, _>>>();

		let forfeit_sigs = match forfeit_sigs_res {
			Ok(sigs) => sigs,
			Err(e) => {
				error!("An error occured when signing forfeits. {}", e);
				return Err(error_before_forfeit(&db, self));
			}
		};

		debug!("Sending {} sets of forfeit signatures for our inputs", forfeit_sigs.len());
		let res = asp.client.provide_forfeit_signatures(protos::ForfeitSignaturesRequest {
			signatures: forfeit_sigs.into_iter().map(|(id, sigs)| {
				protos::ForfeitSignatures {
					input_vtxo_id: id.to_bytes().to_vec(),
					pub_nonces: sigs.iter().map(|s| s.0.serialize().to_vec()).collect(),
					signatures: sigs.iter().map(|s| s.1.serialize().to_vec()).collect(),
				}
			}).collect(),
		}).await;

		if let Err(e) = res {
			warn!("Could not provide forfeit signatures, trying next round: {}", e);
			return Ok(VtxoTreeSignedProgressResult::WaitNewRound);
		}

		let vtxos = build_vtxos_from_signed_tree(&self.round().payment_requests, signed_vtxos, wallet, &self.state.unsigned_round_tx)?;

		let round_state = db.update_round_state_checked(
			self.round(),
			self.state_id(),
			RoundState::ForfeitSigned(ForfeitSignedState {
				vtxos,
				unsigned_round_tx: self.state.unsigned_round_tx.clone(),
				forfeits,
			})
		).map_err(|e| {
			warn!("DB error when trying to transition round to ForfeitSigned: {}", e);
			AttemptError::AfterSigningForfeit
		})?.into_forfeit_signed().unwrap();

		Ok(VtxoTreeSignedProgressResult::Progress {
			state: round_state,
		})
	}
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Forfeit {
	pub round_seq: RoundSeq,
	pub attempt_seq: usize,
	pub round_txid: Txid,
	pub vtxo_id: VtxoId,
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
	pub unsigned_round_tx: Transaction,
	pub vtxos: Vec<Vtxo>,
	pub forfeits: Vec<Forfeit>,
}
impl ToPendingConfirmation for StatefulRound<ForfeitSignedState> {}
impl ToCancelled for StatefulRound<ForfeitSignedState> {}

impl StatefulRound<ForfeitSignedState> {
	pub(crate) async fn progress<'a>(self, db: Arc<dyn BarkPersister>, chain: Arc<ChainSourceClient>, signed_round_tx: &'a Transaction)
		-> anyhow::Result<StatefulRound<PendingConfirmationState>, AttemptError>
	{
		if signed_round_tx.compute_txid() != self.state.unsigned_round_tx.compute_txid() {
			error!("ASP changed the round transaction during the round!");
			error!("unsigned tx: {}", bitcoin::consensus::encode::serialize_hex(&self.state.unsigned_round_tx));
			error!("signed tx: {}", bitcoin::consensus::encode::serialize_hex(&signed_round_tx));
			error!("unsigned and signed round txids don't match");
			return Err(AttemptError::AfterSigningForfeit);
		}

		// We also broadcast the tx, just to have it go around faster.
		info!("Broadcasting round tx {}", signed_round_tx.compute_txid());
		if let Err(e) = chain.broadcast_tx(&signed_round_tx).await {
			warn!("Couldn't broadcast round tx: {}", e);
		}

		let vtxos = self.state.vtxos.clone();

		let res = self.to_pending_confirmation(
			&db,
			signed_round_tx.clone(),
			vtxos,
		);

		if let Err(e) = res {
			warn!("DB error when trying to transition round to PendingConfirmationState. {}", e);
			return Err(AttemptError::AfterSigningForfeit);
		}

		Ok(res.unwrap())
	}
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
impl ToConfirmed for StatefulRound<PendingConfirmationState> {}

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

/// Extension trait for Wallet to sync round states
pub (crate) trait PendingRoundSync: Borrow<Wallet> {
	/// Try to catch up the round if not moved on yet (either finished or new attempt started)
	async fn sync_round_started(&self, round: StatefulRound<RoundStartedState>) -> anyhow::Result<()> {
		round.to_abandoned(&self.borrow().db)?;
		Ok(())
	}

	/// Try to catch up the round if not moved on yet (either finished or new attempt started)
	async fn sync_attempt_started(&self, round: StatefulRound<AttemptStartedState>) -> anyhow::Result<()> {
		round.to_abandoned(&self.borrow().db)?;
		Ok(())
	}

	/// Try to catch up the round if not moved on yet (either finished or new attempt started)
	async fn sync_payment_submitted(&self, round: StatefulRound<PaymentSubmittedState>) -> anyhow::Result<()> {
		// TODO: implement logic to catch up a round if not finished
		round.to_abandoned(&self.borrow().db)?;
		Ok(())
	}

	/// Try to catch up the round if not moved on yet (either finished or new attempt started)
	async fn sync_vtxo_signed(&self, round: StatefulRound<VtxoTreeSignedState>) -> anyhow::Result<()> {
		// TODO: implement logic to catch up a round if not finished
		round.to_abandoned(&self.borrow().db)?;
		Ok(())
	}

	/// Check if the round forfeit signed state is seen onchain
	/// If so, transition to pending confirmation state
	/// If not, check if any of the round inputs were spent deeply enough, the
	/// round tx is then not valid anymore and we can safely consider the round
	/// cancelled
	async fn sync_forfeit_signed(&self, round: StatefulRound<ForfeitSignedState>, tip: u32) -> anyhow::Result<()> {
		let wallet = self.borrow();
		let txid = round.state().unsigned_round_tx.compute_txid();
		let vtxos = round.state().vtxos.clone();

		// If the tx is seen onchain or in the mempool, we can transition to pending confirmation
		if let Some(tx) = wallet.chain.get_tx(&txid).await? {
			round.to_pending_confirmation(&wallet.db, tx, vtxos)?;
		} else {
			// If any of the round inputs were spent deeply enough, the round tx is not
			// valid anymore and we can safely consider the round cancelled
			let outpoints = round.state().unsigned_round_tx.input
				.iter().map(|o| o.previous_output).collect::<Vec<_>>();
			let spent_outpoints = wallet.chain
				.txs_spending_inputs(outpoints, tip).await?;

			if let Some((txid, _)) = spent_outpoints.map.values().find(|(_, status)| {
				if let TxStatus::Confirmed(block_ref) = status {
					tip - block_ref.height - 1 > ROUND_DEEPLY_CONFIRMED
				} else {
					false
				}
			}) {
				round.to_cancelled(&wallet.db, *txid)?;
			} else {
				warn!("Round {} for which forfeit were signed is still not confirmed nor cancelled.", round.round.seq);
			}
		}

		Ok(())
	}

	/// Check if the round pending confirmation state is confirmed
	/// If so, register the movement and transition to confirmed state
	/// If not, rebroadcast the tx and wait for confirmation
	async fn sync_pending_confirmation(&self, round_with_state: StatefulRound<PendingConfirmationState>, tip: u32) -> anyhow::Result<()> {
		let wallet = self.borrow();
		let state = round_with_state.state();
		let stored_round = round_with_state.round();

		let params = Params::new(wallet.properties().unwrap().network);
		let round_tx = state.round_tx.clone();

		let confirmed_in = wallet.chain.tx_confirmed(&round_tx.compute_txid()).await?;

		if let Some(confirmed_in) = confirmed_in {
			let confs = tip - (confirmed_in - 1);
			if confs >= ROUND_DEEPLY_CONFIRMED {
				let filter = VtxoFilter::new(wallet).include_many(stored_round.inputs.clone());
				let inputs = filter.filter(wallet.db.get_in_round_vtxos()?)?;

				debug_assert_eq!(inputs.len(), stored_round.inputs.len());

				// Finally we save state after refresh
				let vtxos = state.vtxos.clone().into_iter().map(|vtxo| {
					let req = stored_round.payment_requests.iter()
						.find(|p| &p.request_policy == vtxo.policy() && p.amount == vtxo.amount());
					// If the vtxo is not in the payment requests, we default to spendable
					let state = req.map(|r| r.state.clone()).unwrap_or(VtxoState::Spendable);
					Ok(WalletVtxo { vtxo, state })
				}).collect::<anyhow::Result<Vec<_>>>()?;

				let sent = stored_round.offboard_requests.iter().map(|o| {
					let address = Address::from_script(&o.script_pubkey, &params)?;
					Ok((address.to_string(), o.amount))
				}).collect::<anyhow::Result<Vec<_>>>()?;

				round_with_state.to_confirmed(&wallet.db, round_tx)?;

				let register_res = wallet.db.register_movement(MovementArgs {
					kind: MovementKind::Round,
					spends: &inputs.iter().all_spent(),
					receives: &vtxos.iter().map(|v| (&v.vtxo, v.state.clone())).collect::<Vec<_>>(),
					recipients: &sent.iter().map(|(addr, amount)| (addr.as_str(), *amount)).collect::<Vec<_>>(),
					fees: None
				}).context("failed to store OOR vtxo");

				if let Err(e) = register_res {
					warn!("Failed to store VTXOs received in round: {}", e);
				}

				for vtxo in vtxos {
					match vtxo.vtxo.policy() {
						VtxoPolicy::ServerHtlcRecv { .. } => {
							if let Err(e) = wallet.claim_htlc_vtxo(&vtxo).await {
								warn!("Failed to claim offchain onboard: {}", e);
							}
						},
						_ => {}
					}
				}

				return Ok(())
			}
		}

		// Rebroadcast the tx to help confirm
		if let Err(e) = wallet.chain.broadcast_tx(&state.round_tx).await {
			warn!("Couldn't re-broadcast round tx: {}", e);
		};

		// TODO: after some point, if the round tx is still not confirmed, we might want to ask
		// ASP to cancel the round

		Ok(())
	}

	async fn sync_pending_rounds(&self, tip: u32) -> anyhow::Result<()> {
		info!("Syncing pending rounds at tip: {}", tip);
		let rounds = self.borrow().db.list_pending_rounds()?;

		for round in rounds {
			match round.state().kind() {
				RoundStateKind::RoundStarted => {
					self.sync_round_started(
						round.into_round_started().unwrap()).await?;
				},
				RoundStateKind::AttemptStarted => {
					self.sync_attempt_started(
						round.into_attempt_started().unwrap()).await?;
				},
				RoundStateKind::PaymentSubmitted => {
					self.sync_payment_submitted(
						round.into_payment_submitted().unwrap()).await?;
				},
				RoundStateKind::VtxoTreeSigned => {
					self.sync_vtxo_signed(
						round.into_vtxo_tree_signed().unwrap()).await?;
				},
				RoundStateKind::ForfeitSigned => {
					self.sync_forfeit_signed(
						round.into_forfeit_signed().unwrap(), tip).await?;
				},
				RoundStateKind::PendingConfirmation => {
					self.sync_pending_confirmation(
						round.into_pending_confirmation().unwrap(), tip).await?;
				},
				RoundStateKind::RoundConfirmed |
				RoundStateKind::RoundAbandonned |
				RoundStateKind::RoundCancelled => {
					continue;
				},
			}
		}

		Ok(())
	}
}

impl PendingRoundSync for Wallet {}
