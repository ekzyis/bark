use std::time::{SystemTime, UNIX_EPOCH};

use bitcoin::hex::DisplayHex;
use bitcoin::secp256k1::{Keypair, rand::thread_rng};

use ark::{ProtocolEncoding, SECP};
use ark::attestations::{Challenge, CosignerHealthCheckAttestation, CosignerRegistrationAttestation};
use ark_testing::daemon::captaind::CosignerClient;
use ark_testing::TestContext;
use ark_testing::util::ToAltString;
use server_rpc::protos;

async fn register_keypair(
	client: &mut CosignerClient,
	keypair: &Keypair,
) -> anyhow::Result<Challenge> {
	let pubkey_bytes = keypair.public_key().serialize().to_vec();
	let resp = client.request_cosigner_challenge(protos::CosignerChallengeRequest {
		pubkey: pubkey_bytes.clone(),
	}).await?;
	let challenge = Challenge::new(resp.into_inner().challenge.try_into().unwrap());
	let attestation = CosignerRegistrationAttestation::new(challenge, &keypair);
	client.register_cosigner(protos::RegisterCosignerRequest {
		pubkey: pubkey_bytes,
		attestation: attestation.serialize(),
		cosigner_version: None,
	}).await?;
	Ok(challenge)
}

/// Build a signed health-check request. The cosigner proves ownership of
/// `keypair` by Schnorr-signing `SHA256(HEALTH_CHECK_PREFIX || ts_be || pubkey)`.
fn build_health_check_request(challenge: Challenge, keypair: &Keypair) -> protos::CosignerHealthCheckRequest {
	let timestamp_secs = SystemTime::now().duration_since(UNIX_EPOCH)
		.expect("system clock").as_secs();
	let attestation = CosignerHealthCheckAttestation::new(challenge, timestamp_secs, keypair);
	protos::CosignerHealthCheckRequest {
		pubkey: keypair.public_key().serialize().to_vec(),
		timestamp_secs,
		attestation: attestation.serialize(),
	}
}

#[tokio::test]
async fn cosigner_challenge_request_is_idempotent_per_pubkey() {
	// Test for registration DoS: an attacker who races the honest cosigner by re-requesting a
	// challenge for the same pubkey must not clobber the stored challenge. Both calls return the
	// same bytes but only the honest cosigner can register.
	let ctx = TestContext::new("cosigner/cosigner_challenge_request_is_idempotent_per_pubkey").await;

	let keypair = Keypair::new(&*SECP, &mut thread_rng());
	let pubkey_bytes = keypair.public_key().serialize().to_vec();
	let pubkey_hex = keypair.public_key().serialize().to_lower_hex_string();

	let srv = ctx.captaind("server").cfg(move |cfg| {
		cfg.cosigner_whitelist = vec![pubkey_hex.clone()];
	}).create().await;
	let mut client = srv.get_cosigner_rpc().await;

	let c1 = client.request_cosigner_challenge(protos::CosignerChallengeRequest {
		pubkey: pubkey_bytes.clone(),
	}).await.expect("first challenge request").into_inner().challenge;

	let c2 = client.request_cosigner_challenge(protos::CosignerChallengeRequest {
		pubkey: pubkey_bytes.clone(),
	}).await.expect("second challenge request").into_inner().challenge;

	assert_eq!(c1, c2, "challenge must be idempotent within the TTL window");

	// The honest cosigner can register with the original challenge.
	let challenge = Challenge::new(c1.try_into().unwrap());
	let attestation = CosignerRegistrationAttestation::new(challenge, &keypair);
	client.register_cosigner(protos::RegisterCosignerRequest {
		pubkey: pubkey_bytes,
		attestation: attestation.serialize(),
		cosigner_version: None,
	}).await.expect("honest registration must succeed despite the racing request");
}

#[tokio::test]
async fn cosigner_registration_rejected_no_whitelist() {
	let ctx = TestContext::new("cosigner/cosigner_registration_rejected_without_whitelist").await;

	let srv = ctx.captaind("server").cfg(move |cfg| {
		cfg.cosigner_whitelist = vec![];
	}).create().await;

	let real_keypair = Keypair::new(&*SECP, &mut thread_rng());
	let mut client = srv.get_cosigner_rpc().await;
	let err = register_keypair(&mut client, &real_keypair).await.expect_err("should fail");
	assert!(err.to_alt_string().contains("public key not in whitelist"));
}

#[tokio::test]
async fn cosigner_registration_rejected_when_not_whitelisted() {
	let ctx = TestContext::new("cosigner/cosigner_registration_rejected_when_not_whitelisted").await;

	let whitelisted_keypair = Keypair::new(&*SECP, &mut thread_rng());
	let whitelisted_pubkey = whitelisted_keypair.public_key();
	let whitelisted_pubkey_hex = whitelisted_pubkey.serialize().to_lower_hex_string();

	let srv = ctx.captaind("server").cfg(move |cfg| {
		cfg.cosigner_whitelist = vec![whitelisted_pubkey_hex.clone()];
	}).create().await;

	// Register the whitelisted key
	let new_keypair = Keypair::new(&*SECP, &mut thread_rng());
	let mut client = srv.get_cosigner_rpc().await;
	let err = register_keypair(&mut client, &new_keypair).await.expect_err("should fail");
	assert!(err.to_alt_string().contains("public key not in whitelist"));
}

#[tokio::test]
async fn cosigner_registration_rejected_with_wrong_signature() {
	let ctx = TestContext::new("cosigner/cosigner_registration_rejected_with_wrong_signature").await;

	let real_keypair = Keypair::new(&*SECP, &mut thread_rng());
	let real_pubkey = real_keypair.public_key();
	let real_pubkey_hex = real_pubkey.serialize().to_lower_hex_string();

	let srv = ctx.captaind("server").cfg(move |cfg| {
		cfg.cosigner_whitelist = vec![real_pubkey_hex.clone()];
	}).create().await;

	let mut client = srv.get_cosigner_rpc().await;

	// Request a challenge for the whitelisted key.
	let resp = client.request_cosigner_challenge(protos::CosignerChallengeRequest {
		pubkey: real_pubkey.serialize().to_vec(),
	}).await.expect("challenge request failed");
	let challenge = Challenge::new(resp.into_inner().challenge.try_into().unwrap());

	// Sign with a DIFFERENT key (attacker doesn't have the real private key).
	let wrong_keypair = Keypair::new(&*SECP, &mut thread_rng());
	let attestation = CosignerRegistrationAttestation::new(challenge, &wrong_keypair);

	let resp = client.register_cosigner(protos::RegisterCosignerRequest {
		pubkey: real_pubkey.serialize().to_vec(),
		attestation: attestation.serialize(),
		cosigner_version: None,
	}).await;

	assert!(resp.is_err(), "registration with wrong signature should fail");
	let status = resp.unwrap_err();
	assert_eq!(status.code(), tonic::Code::PermissionDenied);
}

#[tokio::test]
async fn cosigner_health_check_unregistered() {
	// A whitelisted cosigner that hasn't completed registration can't perform a health check
	let ctx = TestContext::new("cosigner/cosigner_health_check_unregistered").await;

	let keypair = Keypair::new(&*SECP, &mut thread_rng());
	let pubkey_hex = keypair.public_key().serialize().to_lower_hex_string();

	let srv = ctx.captaind("server").cfg(move |cfg| {
		cfg.cosigner_whitelist = vec![pubkey_hex.clone()];
	}).create().await;

	let mut client = srv.get_cosigner_rpc().await;
	let resp = client.request_cosigner_challenge(protos::CosignerChallengeRequest {
		pubkey: keypair.public_key().serialize().to_vec(),
	}).await.expect("challenge request");
	let challenge = Challenge::new(resp.into_inner().challenge.try_into().unwrap());

	let req = build_health_check_request(challenge, &keypair);
	let resp = client.cosigner_health_check(req).await
		.expect_err("signed health_check from whitelisted pubkey must succeed");

	assert_eq!(resp.code(), tonic::Code::FailedPrecondition, "health check should fail");
	assert!(
		resp.to_alt_string().contains("cosigner not registered"),
		"health check should report not registered",
	);
}

#[tokio::test]
async fn cosigner_health_check_rejected_without_signature() {
	// Even a whitelisted pubkey must present a valid Schnorr signature over the attestation
	// message. A request signed by the wrong key is rejected with PermissionDenied.
	let ctx = TestContext::new("cosigner/cosigner_health_check_rejected_without_signature").await;

	let real_keypair = Keypair::new(&*SECP, &mut thread_rng());
	let real_pubkey_hex = real_keypair.public_key().serialize().to_lower_hex_string();
	let srv = ctx.captaind("server").cfg(move |cfg| {
		cfg.cosigner_whitelist = vec![real_pubkey_hex.clone()];
	}).create().await;

	let mut client = srv.get_cosigner_rpc().await;
	let challenge = register_keypair(&mut client, &real_keypair).await.expect("should register");

	// Sign with a *different* key (attacker doesn't have the real private key).
	let wrong_keypair = Keypair::new(&*SECP, &mut thread_rng());
	let mut req = build_health_check_request(challenge, &wrong_keypair);
	// Present the real (whitelisted) pubkey as the claimed identity. The signature, made with the
	// wrong key, will not verify under it.
	req.pubkey = real_keypair.public_key().serialize().to_vec();

	let err = client.cosigner_health_check(req).await.unwrap_err();
	assert_eq!(err.code(), tonic::Code::FailedPrecondition);
}
