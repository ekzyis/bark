use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context;

use ark::ProtocolEncoding;
use ark::attestations::{Challenge, CosignerHealthCheckAttestation, CosignerRegistrationAttestation};
use bitcoin_ext::BlockHeight;
use cosignerd_log::slog;
use server_rpc::protos;

use crate::daemon::Daemon;

impl Daemon {
	pub(crate) async fn register(&mut self) -> anyhow::Result<Challenge> {
		let pubkey_bytes = self.pubkey.serialize().to_vec();

		// Step 1: Request a challenge from the server.
		let resp = self.client.request_cosigner_challenge(protos::CosignerChallengeRequest {
			pubkey: pubkey_bytes.clone(),
		}).await.context("failed to request cosigner challenge")?;

		// Step 2: Sign the challenge to prove key ownership.
		let challenge = Challenge::new(
			resp.into_inner().challenge.try_into().expect("invalid challenge"),
		);
		let attestation = CosignerRegistrationAttestation::new(challenge, &self.keypair);

		// Step 3: Register with the signed challenge.
		self.client.register_cosigner(protos::RegisterCosignerRequest {
			pubkey: pubkey_bytes,
			attestation: attestation.serialize(),
			cosigner_version: Some(env!("CARGO_PKG_VERSION").to_string()),
		}).await.map_err(|status| anyhow::anyhow!(
			"server rejected registration ({}): {}",
			status.code(), status.message(),
		))?;

		slog!(CosignerRegistered, pubkey: self.pubkey);
		Ok(challenge)
	}

	pub(crate) async fn health_check(&mut self, challenge: Challenge) -> anyhow::Result<()> {
		let timestamp_secs = SystemTime::now().duration_since(UNIX_EPOCH)
			.context("system clock before unix epoch")?
			.as_secs();
		let attestation = CosignerHealthCheckAttestation::new(
			challenge, timestamp_secs, &self.keypair
		);
		let req = protos::CosignerHealthCheckRequest {
			timestamp_secs,
			pubkey: self.pubkey.serialize().to_vec(),
			attestation: attestation.serialize(),
		};
		let resp = self.client.cosigner_health_check(req).await
			.context("failed to send health check request")?;
		let block_height = resp.into_inner().block_height as BlockHeight;
		slog!(CosignerHealthCheckOk, block_height);
		Ok(())
	}
}
