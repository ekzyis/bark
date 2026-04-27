
use std::time::{SystemTime, UNIX_EPOCH};

use bitcoin::secp256k1::PublicKey;
use tracing::info;

use ark::ProtocolEncoding;
use ark::attestations::{CosignerHealthCheckAttestation, CosignerRegistrationAttestation};
use server_rpc::{self as rpc, protos};

use crate::Server;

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
}
