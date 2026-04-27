
use std::time::{SystemTime, UNIX_EPOCH};

use bitcoin::secp256k1::PublicKey;
use tokio::sync::oneshot;
use tracing::info;

use ark::attestations::{
	CosignerAttemptAttestation, CosignerEphemeralKeyAttestation,
	CosignerHealthCheckAttestation, CosignerRegistrationAttestation,
};
use ark::musig;
use ark::ProtocolEncoding;
use ark::rounds::RoundSeq;
use server_rpc::{self as rpc, protos, TryFromBytes};

use crate::Server;
use crate::round::RoundInput;
use crate::rpcserver::ReceiverExt;

/// Maximum permitted clock skew between cosigner and server for a health check request, in seconds.
const HEALTH_CHECK_FRESHNESS_SECS: u64 = 10;

#[async_trait]
impl rpc::server::CosignerService for Server {
	#[tracing::instrument(skip(self, req))]
	async fn request_cosigner_challenge(
		&self,
		req: tonic::Request<protos::CosignerChallengeRequest>,
	) -> Result<tonic::Response<protos::CosignerChallengeResponse>, tonic::Status> {
		let req = req.into_inner();

		let pubkey = PublicKey::from_slice(&req.pubkey)
			.map_err(|_| tonic::Status::invalid_argument("invalid public key"))?;
		if !self.is_cosigner_whitelisted(&pubkey) {
			info!("Rejected cosigner challenge request from non-whitelisted key: {}", pubkey);
			return Err(tonic::Status::permission_denied("public key not in whitelist"));
		}

		let challenge = self.cosigners.lock().get_or_insert_challenge(&pubkey);
		Ok(tonic::Response::new(protos::CosignerChallengeResponse {
			challenge: challenge.inner().to_vec(),
		}))
	}

	#[tracing::instrument(skip(self, req))]
	async fn register_cosigner(
		&self,
		req: tonic::Request<protos::RegisterCosignerRequest>,
	) -> Result<tonic::Response<protos::Empty>, tonic::Status> {
		let req = req.into_inner();

		let pubkey = PublicKey::from_slice(&req.pubkey)
			.map_err(|_| tonic::Status::invalid_argument("invalid public key"))?;
		let attestation = CosignerRegistrationAttestation::deserialize(&req.attestation)
			.map_err(|_| tonic::Status::invalid_argument("invalid attestation"))?;

		if !self.is_cosigner_whitelisted(&pubkey) {
			info!("Rejected cosigner registration from non-whitelisted key: {}", pubkey);
			return Err(tonic::Status::permission_denied("public key not in whitelist"));
		}

		// Verify the challenge was issued by us and hasn't expired.
		self.cosigners.lock().register(&pubkey, &attestation, req.cosigner_version)
			.map_err(|e| tonic::Status::permission_denied(
				format!("cosigner registration failed: {:#}", e),
			))?;
		info!("Registered cosigner: {}", pubkey);
		Ok(tonic::Response::new(protos::Empty {}))
	}

	#[tracing::instrument(skip(self, req))]
	async fn cosigner_health_check(
		&self,
		req: tonic::Request<protos::CosignerHealthCheckRequest>,
	) -> Result<tonic::Response<protos::CosignerHealthCheckResponse>, tonic::Status> {
		let req = req.into_inner();

		let pubkey = PublicKey::from_slice(&req.pubkey)
			.map_err(|_| tonic::Status::invalid_argument("invalid public key"))?;
		let attestation = CosignerHealthCheckAttestation::deserialize(&req.attestation)
			.map_err(|_| tonic::Status::invalid_argument("invalid attestation"))?;

		// Verify whitelist.
		if !self.is_cosigner_whitelisted(&pubkey) {
			return Err(tonic::Status::permission_denied("public key not in whitelist"));
		}
		// Verify timestamp.
		let now = SystemTime::now().duration_since(UNIX_EPOCH)
			.map_err(|_| tonic::Status::internal("system clock before unix epoch"))?
			.as_secs();
		let skew = now.abs_diff(req.timestamp_secs);
		if skew > HEALTH_CHECK_FRESHNESS_SECS {
			return Err(tonic::Status::failed_precondition(
				format!("timestamp skew too large: {}s (max {}s)",
					skew, HEALTH_CHECK_FRESHNESS_SECS),
			));
		}
		self.cosigners.lock().try_update_health_check(&pubkey, req.timestamp_secs, &attestation)
			.map_err(|e| tonic::Status::failed_precondition(
				format!("cosigner health check failed: {:#}", e),
			))?;

		let block_height = self.chain_tip().height as u64;
		Ok(tonic::Response::new(protos::CosignerHealthCheckResponse {
			block_height,
		}))
	}

	#[tracing::instrument(skip(self, req))]
	async fn submit_cosigner_attempt(
		&self,
		req: tonic::Request<protos::SubmitCosignerAttemptRequest>,
	) -> Result<tonic::Response<protos::Empty>, tonic::Status> {
		let req = req.into_inner();

		let master_pubkey = PublicKey::from_slice(&req.master_pubkey)
			.map_err(|_| tonic::Status::invalid_argument("invalid master_pubkey"))?;
		let ephemeral_pubkey = PublicKey::from_slice(&req.ephemeral_pubkey)
			.map_err(|_| tonic::Status::invalid_argument("invalid ephemeral_pubkey"))?;

		// RPC-layer short-circuit: reject whitelist and registration violations before touching
		// the round state machine.
		if !self.is_cosigner_whitelisted(&master_pubkey) {
			let reason = "pubkey not in whitelist";
			slog!(CosignerAttemptUnregistered,
				master_pubkey,
				ephemeral_pubkey,
				round_seq: RoundSeq::new(req.round_seq),
				attempt_seq: req.attempt_seq as usize,
				reason: reason.to_string(),
			);
			return Err(tonic::Status::permission_denied(reason));
		}
		if !self.is_cosigner_registered(&master_pubkey) {
			let reason = "cosigner not registered";
			slog!(CosignerAttemptUnregistered,
				master_pubkey,
				ephemeral_pubkey,
				round_seq: RoundSeq::new(req.round_seq),
				attempt_seq: req.attempt_seq as usize,
				reason: reason.to_string(),
			);
			return Err(tonic::Status::failed_precondition(reason));
		}

		if req.pub_nonces.len() != self.config.nb_round_nonces {
			return Err(tonic::Status::invalid_argument(format!(
				"expected {} pub nonces, got {}",
				self.config.nb_round_nonces, req.pub_nonces.len(),
			)));
		}
		let pub_nonces = req.pub_nonces.iter()
			.map(|n| musig::PublicNonce::from_bytes(n))
			.collect::<Result<Vec<_>, _>>()
			.map_err(|e| tonic::Status::invalid_argument(format!("invalid pub nonce: {e}")))?;

		let attempt_attestation = CosignerAttemptAttestation::deserialize(&req.attempt_attestation)
			.map_err(|e| tonic::Status::invalid_argument(
				format!("invalid attempt attestation: {e}"),
			))?;
		let binding_attestation = CosignerEphemeralKeyAttestation::deserialize(
			&req.binding_attestation,
		).map_err(|e| tonic::Status::invalid_argument(
			format!("invalid binding attestation: {e}"),
		))?;

		let (tx, rx) = oneshot::channel();
		let inp = RoundInput::SubmitCosignerAttempt {
			master_pubkey,
			ephemeral_pubkey,
			pub_nonces,
			attempt_attestation,
			binding_attestation,
			round_seq: RoundSeq::new(req.round_seq),
			attempt_seq: req.attempt_seq as usize,
		};
		self.rounds.round_input_tx.send((inp, tx))
			.expect("input channel closed");

		rx.wait_for_status().await?;
		Ok(tonic::Response::new(protos::Empty {}))
	}

	#[tracing::instrument(skip(self, req))]
	async fn submit_cosigner_partial_sigs(
		&self,
		req: tonic::Request<protos::SubmitCosignerPartialSigsRequest>,
	) -> Result<tonic::Response<protos::Empty>, tonic::Status> {
		let req = req.into_inner();

		let master_pubkey = PublicKey::from_slice(&req.master_pubkey)
			.map_err(|_| tonic::Status::invalid_argument("invalid master_pubkey"))?;
		let ephemeral_pubkey = PublicKey::from_slice(&req.ephemeral_pubkey)
			.map_err(|_| tonic::Status::invalid_argument("invalid ephemeral_pubkey"))?;

		if !self.is_cosigner_whitelisted(&master_pubkey) {
			let reason = "pubkey not in whitelist";
			slog!(CosignerPartialSigsUnregistered,
				master_pubkey,
				ephemeral_pubkey,
				round_seq: RoundSeq::new(req.round_seq),
				attempt_seq: req.attempt_seq as usize,
				reason: reason.to_string(),
			);
			return Err(tonic::Status::permission_denied(reason));
		}
		if !self.is_cosigner_registered(&master_pubkey) {
			let reason = "cosigner not registered";
			slog!(CosignerPartialSigsUnregistered,
				master_pubkey,
				ephemeral_pubkey,
				round_seq: RoundSeq::new(req.round_seq),
				attempt_seq: req.attempt_seq as usize,
				reason: reason.to_string(),
			);
			return Err(tonic::Status::failed_precondition(reason));
		}

		let partial_sigs = req.partial_sigs.iter()
			.map(|s| musig::PartialSignature::from_bytes(s))
			.collect::<Result<Vec<_>, _>>()
			.map_err(|e| tonic::Status::invalid_argument(format!("invalid partial sig: {e}")))?;

		let (tx, rx) = oneshot::channel();
		let inp = RoundInput::SubmitCosignerPartialSigs {
			master_pubkey,
			round_seq: RoundSeq::new(req.round_seq),
			attempt_seq: req.attempt_seq as usize,
			ephemeral_pubkey,
			partial_sigs,
		};
		self.rounds.round_input_tx.send((inp, tx))
			.expect("input channel closed");

		rx.wait_for_status().await?;
		Ok(tonic::Response::new(protos::Empty {}))
	}
}
