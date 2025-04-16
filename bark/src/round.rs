use std::iter;
use std::{collections::HashMap, fmt::{self, Debug}, str::FromStr, sync::Arc};

use aspd_rpc::protos;
use bip39::rand;
use bitcoin::{OutPoint, Transaction, Txid};
use bitcoin_ext::BlockHeight;
use log::{debug, error, info, warn};
use tonic::Code;

use ark::connectors::ConnectorChain;
use ark::musig::{self, PublicNonce, SecretNonce, AggregatedNonce};
use ark::musig::secpm::{ecdsa::Signature, PublicKey, Keypair};
use ark::rounds::{RoundSeq, VtxoOwnershipChallenge, MIN_ROUND_TX_OUTPUTS, ROUND_TX_CONNECTOR_VOUT, ROUND_TX_VTXO_TREE_VOUT};
use ark::tree::signed::{SignedVtxoTreeSpec, UnsignedVtxoTree, VtxoTreeSpec};
use ark::{OffboardRequest, SignedVtxoRequest, Vtxo, VtxoId};

use crate::onchain::ChainSourceClient;
use crate::persist::{BarkPersister, StoredVtxoRequest};
use crate::{ServerConnection, AttemptError, RoundParticipation, VtxoSeed, SECP};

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

pub(crate) struct AttemptStartedArgs<'a> {
	pub db: Arc<dyn BarkPersister>,
	pub asp: &'a mut ServerConnection,
	pub vtxo_seed: &'a VtxoSeed,
	pub participation: &'a RoundParticipation,
}

pub(crate) enum AttemptStartedProgressResult {
	Progress {
		state: StatefulRound<PaymentSubmittedState>,
		vtxo_reqs: Vec<ark::SignedVtxoRequest>,
		cosign_keys: Vec<Keypair>,
		cosign_nonces: Vec<(Vec<SecretNonce>, Vec<PublicNonce>)>
	},
	WaitNewRound,
}

impl StatefulRound<AttemptStartedState> {
	pub(crate) async fn progress<'a>(self, args: AttemptStartedArgs<'a>)
		-> anyhow::Result<AttemptStartedProgressResult, AttemptError>
	{
		// Assign cosign pubkeys to the payment requests.
		let cosign_keys = iter::repeat_with(|| Keypair::new(&SECP, &mut rand::thread_rng()))
			.take(args.participation.outputs.len())
			.collect::<Vec<_>>();
		let vtxo_reqs = args.participation.outputs.iter().zip(cosign_keys.iter()).map(|(p, ck)| {
			SignedVtxoRequest { vtxo: p.to_vtxo_request(), cosign_pubkey: ck.public_key() }
		}).collect::<Vec<_>>();

		// Prepare round participation info.
		// For each of our requested vtxo output, we need a set of public and secret nonces.
		let cosign_nonces = cosign_keys.iter()
			.map(|key| {
				let mut secs = Vec::with_capacity(args.asp.info.nb_round_nonces);
				let mut pubs = Vec::with_capacity(args.asp.info.nb_round_nonces);
				for _ in 0..args.asp.info.nb_round_nonces {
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
			args.participation.inputs.len(), vtxo_reqs.len(), args.participation.offboards.len(),
		);

		let res = args.asp.client.submit_payment(protos::SubmitPaymentRequest {
			input_vtxos: args.participation.inputs.iter().map(|vtxo| {
				let challenge = self.state().challenge;

				let keypair = {
					let keypair_idx = args.db.get_vtxo_key(&vtxo)
						.expect("owned vtxo key should be in database");
					args.vtxo_seed.derive_keypair(keypair_idx)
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
			offboard_requests: args.participation.offboards.iter().map(|r| {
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
				return Err(error_before_forfeit(&args.db, self));
			} else {
				warn!("Could not submit payment, trying next round: {}", e);
				return Ok(AttemptStartedProgressResult::WaitNewRound);
			}
		}

		let state = self.to_payment_submitted(&args.db).map_err(|e| {
			warn!("DB error when trying to transition round to PaymentSubmitted: {}", e);
			AttemptError::DatabaseError(e.to_string())
		})?;

		Ok(AttemptStartedProgressResult::Progress {
			state,
			vtxo_reqs,
			cosign_keys,
			cosign_nonces,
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
	participation: RoundParticipation,
	vtxo_reqs: Vec<SignedVtxoRequest>,
	cosign_keys: Vec<Keypair>,
	cosign_nonces: Vec<(Vec<SecretNonce>, Vec<PublicNonce>)>,
}

pub(crate) struct PaymentSubmittedArgs<'a> {
	pub asp: &'a mut ServerConnection,
	pub db: Arc<dyn BarkPersister>,
	pub unsigned_round_tx: &'a Transaction,
	pub vtxo_tree: VtxoTreeSpec,
	pub vtxo_reqs: &'a [SignedVtxoRequest],
	pub participation: &'a RoundParticipation,
	pub cosign_keys: &'a [Keypair],
	pub cosign_nonces: Vec<(Vec<SecretNonce>, Vec<PublicNonce>)>,
	pub cosign_agg_nonces: &'a [AggregatedNonce],
}

pub(crate) enum PaymentSubmittedProgressResult {
	Progress {
		state: StatefulRound<VtxoTreeSignedState>,
	},
	WaitNewRound,
}

impl StatefulRound<PaymentSubmittedState> {
	pub(crate) async fn progress<'a>(self, args: PaymentSubmittedArgs<'a>)
		-> anyhow::Result<PaymentSubmittedProgressResult, AttemptError>
	{
		if args.unsigned_round_tx.output.len() < MIN_ROUND_TX_OUTPUTS {
			error!("asp sent round tx with less than 2 outputs: {}",
				bitcoin::consensus::encode::serialize_hex(&args.unsigned_round_tx),
			);
			return Err(error_before_forfeit(&args.db, self));
		}

		let vtxos_utxo = OutPoint::new(args.unsigned_round_tx.compute_txid(), ROUND_TX_VTXO_TREE_VOUT);

		// Check that the proposal contains our inputs.
		{
			let mut my_vtxos = args.vtxo_reqs.to_vec();
			for vtxo_req in args.vtxo_tree.iter_vtxos() {
				if let Some(i) = my_vtxos.iter().position(|v| v == vtxo_req) {
					my_vtxos.swap_remove(i);
				}
			}
			if !my_vtxos.is_empty() {
				error!("asp didn't include all of our vtxos, missing: {:?}", my_vtxos);
				// return Ok(AttemptResult::WaitNewRound);
			}

			let mut my_offbs = args.participation.offboards.to_vec();
			for offb in args.unsigned_round_tx.output.iter().skip(2) {
				if let Some(i) = my_offbs.iter().position(|o| o.to_txout() == *offb) {
					my_offbs.swap_remove(i);
				}
			}
			if !my_offbs.is_empty() {
				error!("asp didn't include all of our offboards, missing: {:?}", my_offbs);
				return Ok(PaymentSubmittedProgressResult::WaitNewRound);
			}
		}

		// Make vtxo signatures from top to bottom, just like sighashes are returned.
		let unsigned_vtxos = args.vtxo_tree.into_unsigned_tree(vtxos_utxo);
		for ((req, key), (sec, _pub)) in args.vtxo_reqs.iter().zip(args.cosign_keys).zip(args.cosign_nonces) {
			let leaf_idx = unsigned_vtxos.spec.leaf_idx_of(req).expect("req included");
			let part_sigs_res = unsigned_vtxos.cosign_branch(
				&args.cosign_agg_nonces, leaf_idx, key, sec,
			).context("failed to cosign branch: our request not part of tree");

			match part_sigs_res {
				Ok(part_sigs) => {
					info!("Sending {} partial vtxo cosign signatures for pk {}",
						part_sigs.len(), key.public_key(),
					);

					let res = args.asp.client.provide_vtxo_signatures(protos::VtxoSignaturesRequest {
						pubkey: key.public_key().serialize().to_vec(),
						signatures: part_sigs.iter().map(|s| s.serialize().to_vec()).collect(),
					}).await;

					if let Err(e) = res {
						error!("An error occured when providing vtxo signatures: {}", e);
						return Err(error_before_forfeit(&args.db, self));
					}
				},
				Err(e) => {
					error!("Could not cosign branch: {}", e);
					return Err(error_before_forfeit(&args.db, self));
				}
			}
		}

		let round_state = self.to_vtxo_tree_signed(&args.db)
			.map_err(|e| {
				warn!("DB error when trying to transition round to VtxoTreeSigned: {}", e);
				AttemptError::DatabaseError(e.to_string())
			})?;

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
	participation: RoundParticipation,
	unsigned_round_tx: Transaction,
}

pub(crate) struct VtxoTreeSignedArgs<'a> {
	pub tip: BlockHeight,
	pub asp: &'a mut ServerConnection,
	pub db: Arc<dyn BarkPersister>,
	pub participation: &'a RoundParticipation,
	pub unsigned_round_tx: &'a Transaction,
	pub vtxo_tree: UnsignedVtxoTree,
	pub vtxo_cosign_sigs: Vec<Signature>,
	pub forfeit_nonces: HashMap<VtxoId, Vec<PublicNonce>>,
	pub connector_pubkey: PublicKey,
	pub vtxo_seed: &'a VtxoSeed,
}

pub(crate) enum VtxoTreeSignedProgressResult {
	Progress {
		state: StatefulRound<ForfeitSignedState>,
		signed_vtxos: SignedVtxoTreeSpec,
	},
	WaitNewRound,
}

impl StatefulRound<VtxoTreeSignedState> {
	pub(crate) async fn progress<'a>(self, args: VtxoTreeSignedArgs<'a>)
		-> anyhow::Result<VtxoTreeSignedProgressResult, AttemptError>
	{
		// Validate the vtxo tree.
		if let Err(e) = args.vtxo_tree.verify_cosign_sigs(&args.vtxo_cosign_sigs) {
			error!("Received incorrect vtxo cosign signatures from asp: {}", e);
			return Err(error_before_forfeit(&args.db, self));
		}

		let signed_vtxos = args.vtxo_tree.into_signed_tree(args.vtxo_cosign_sigs);

		// Check that the connector key is correct.
		let conn_txout = args.unsigned_round_tx.output.get(ROUND_TX_CONNECTOR_VOUT as usize).expect("checked before");
		let expected_conn_txout = ConnectorChain::output(args.forfeit_nonces.len(), args.connector_pubkey);
		if *conn_txout != expected_conn_txout {
			error!("round tx from asp has unexpected connector output: {:?} (expected {:?})",
				conn_txout, expected_conn_txout,
			);
			return Err(error_before_forfeit(&args.db, self));
		}

		let conns_utxo = OutPoint::new(args.unsigned_round_tx.compute_txid(), ROUND_TX_CONNECTOR_VOUT);

		// Make forfeit signatures.
		let connectors = ConnectorChain::new(
			args.forfeit_nonces.values().next().unwrap().len(),
			conns_utxo,
			args.connector_pubkey,
		);

		let forfeit_sigs_res = args.participation.inputs.iter().map(|vtxo| {
			let keypair_idx = args.db.get_vtxo_key(vtxo)?;
			let key = args.vtxo_seed.derive_keypair(keypair_idx);

			let sigs = connectors.connectors().enumerate().map(|(i, (conn, _))| {
				let (sighash, _tx) = ark::forfeit::forfeit_sighash_exit(
					vtxo, conn, args.connector_pubkey,
				);
				let asp_nonce = args.forfeit_nonces.get(&vtxo.id())
					.with_context(|| format!("missing asp forfeit nonce for {}", vtxo.id()))?
					.get(i)
					.context("asp didn't provide enough forfeit nonces")?;

				let (nonce, sig) = musig::deterministic_partial_sign(
					&key,
					[args.asp.info.asp_pubkey],
					&[asp_nonce],
					sighash.to_byte_array(),
					Some(vtxo.output_taproot().tap_tweak().to_byte_array()),
				);
				Ok((nonce, sig))
			}).collect::<anyhow::Result<Vec<_>>>()?;
			Ok((vtxo.id(), sigs))
		}).collect::<anyhow::Result<HashMap<_, _>>>();

		let forfeit_sigs = match forfeit_sigs_res {
			Ok(sigs) => sigs,
			Err(e) => {
				error!("An error occured when signing forfeits. {}", e);
				return Err(error_before_forfeit(&args.db, self));
			}
		};

		debug!("Sending {} sets of forfeit signatures for our inputs", forfeit_sigs.len());
		let res = args.asp.client.provide_forfeit_signatures(protos::ForfeitSignaturesRequest {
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

		let round_state =  self
			.to_forfeit_signed(&args.db, args.tip, args.unsigned_round_tx.clone(), signed_vtxos.clone())
			.map_err(|e| {
				warn!("DB error when trying to transition round to ForfeitSigned: {}", e);
				AttemptError::AfterSigningForfeit
			})?;

		Ok(VtxoTreeSignedProgressResult::Progress {
			state: round_state,
			signed_vtxos,
		})
	}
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

pub struct ForfeitSignedArgs<'a> {
	pub db: Arc<dyn BarkPersister>,
	pub signed_round_tx: &'a Transaction,
	pub chain: Arc<ChainSourceClient>,
}

impl StatefulRound<ForfeitSignedState> {
	pub(crate) async fn progress<'a>(self, args: ForfeitSignedArgs<'a>)
		-> anyhow::Result<StatefulRound<PendingConfirmationState>, AttemptError>
	{
		if args.signed_round_tx.compute_txid() != self.state.unsigned_round_tx.compute_txid() {
			error!("ASP changed the round transaction during the round!");
			error!("unsigned tx: {}", bitcoin::consensus::encode::serialize_hex(&self.state.unsigned_round_tx));
			error!("signed tx: {}", bitcoin::consensus::encode::serialize_hex(&args.signed_round_tx));
			error!("unsigned and signed round txids don't match");
			return Err(AttemptError::AfterSigningForfeit);
		}

		// We also broadcast the tx, just to have it go around faster.
		info!("Broadcasting round tx {}", args.signed_round_tx.compute_txid());
		if let Err(e) = args.chain.broadcast_tx(&args.signed_round_tx).await {
			warn!("Couldn't broadcast round tx: {}", e);
		}

		let res = self.to_pending_confirmation(
			&args.db,
			args.signed_round_tx.clone(),
			args.vtxos,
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
