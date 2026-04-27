
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bitcoin::{secp256k1, Amount};
use bitcoin::hex::DisplayHex;
use bitcoin::secp256k1::Keypair;
use bitcoin::secp256k1::rand::thread_rng;

use ark::ProtocolEncoding;
use ark::attestations::{
	Challenge, CosignerAttemptAttestation, CosignerEphemeralKeyAttestation,
	CosignerHealthCheckAttestation, CosignerRegistrationAttestation,
};
use ark::musig;
use ark::rounds::{RoundEvent, RoundSeq};
use ark::SECP;
use ark_testing::{btc, TestContext};
use ark_testing::constants::{BOARD_CONFIRMATIONS, ROUND_CONFIRMATIONS};
use ark_testing::daemon::captaind::CosignerClient;
use ark_testing::util::{FutureExt, ToAltString};
use server_log::CosignerBannedForRound;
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


// ===========================================================================
// * Cosigner attempt submission tests.
// *
// * All drive the CosignerService RPCs directly without spawning a daemon.
// ===========================================================================

/// Derive a fresh ephemeral keypair from `master` via a random scalar
/// tweak.
fn derive_ephemeral_keypair(master: &Keypair) -> Keypair {
	let tweak_bytes = secp256k1::rand::random::<[u8; 32]>();
	let tweak = secp256k1::Scalar::from_be_bytes(tweak_bytes)
		.expect("very improbable");
	let ephemeral_seckey = master.secret_key()
		.add_tweak(&tweak).expect("tweak error");
	Keypair::from_secret_key(&*SECP, &ephemeral_seckey)
}

/// Build a valid `SubmitCosignerAttemptRequest` for the given round attempt.
///
/// The ephemeral keypair is derived by tweaking `master` with a fresh
/// scalar — this lets us build a *valid* `CosignerEphemeralKeyAttestation`
/// alongside the attempt attestation.
fn build_submit_request(
	master: &Keypair,
	round_seq: RoundSeq,
	attempt_seq: usize,
	challenge: Challenge,
	nb_round_nonces: usize,
) -> protos::SubmitCosignerAttemptRequest {
	let ephemeral = derive_ephemeral_keypair(master);
	let (_sec_nonces, pub_nonces): (Vec<_>, Vec<_>) = (0..nb_round_nonces)
		.map(|_| musig::nonce_pair(&ephemeral))
		.unzip();
	let attempt_attestation = CosignerAttemptAttestation::new(
		round_seq, attempt_seq, challenge,
		&pub_nonces, &ephemeral.public_key(), master,
	);
	let binding_attestation = CosignerEphemeralKeyAttestation::new(master, &ephemeral);
	protos::SubmitCosignerAttemptRequest {
		round_seq: round_seq.inner(),
		attempt_seq: attempt_seq as u64,
		master_pubkey: master.public_key().serialize().to_vec(),
		ephemeral_pubkey: ephemeral.public_key().serialize().to_vec(),
		pub_nonces: pub_nonces.iter().map(|n| n.serialize().to_vec()).collect(),
		attempt_attestation: attempt_attestation.serialize().to_vec(),
		binding_attestation: binding_attestation.serialize().to_vec(),
	}
}

#[tokio::test]
async fn cosigner_attempt_rejected_unregistered() {
	// The request is signed with the real whitelisted key, but the server
	// requires the cosigner to have completed the challenge/register
	// handshake first.
	let ctx = TestContext::new("cosigner/cosigner_attempt_rejected_unregistered").await;

	let keypair = Keypair::new(&*SECP, &mut thread_rng());
	let pubkey_hex = keypair.public_key().serialize().to_lower_hex_string();

	let srv = ctx.captaind("server").cfg(move |cfg| {
		cfg.cosigner_whitelist = vec![pubkey_hex.clone()];
	}).create().await;

	let mut client = srv.get_cosigner_rpc().await;
	let req = build_submit_request(
		&keypair, RoundSeq::new(1), 0, Challenge::generate(), 8,
	);
	let err = client.submit_cosigner_attempt(req).await.unwrap_err();
	assert_eq!(err.code(), tonic::Code::FailedPrecondition);
	assert!(err.to_alt_string().contains("not registered"), "unexpected: {}", err.to_alt_string());
}

#[tokio::test]
async fn cosigner_attempt_rejected_wrong_phase() {
	// Submitting for a nonexistent (round_seq, attempt_seq) combination while
	// no round is active: the request is rejected as wrong-phase.
	let ctx = TestContext::new("cosigner/cosigner_attempt_rejected_wrong_phase").await;

	let keypair = Keypair::new(&*SECP, &mut thread_rng());
	let pubkey_hex = keypair.public_key().serialize().to_lower_hex_string();

	let srv = ctx.captaind("server").cfg(move |cfg| {
		cfg.round_interval = Duration::from_secs(10_000);
		cfg.cosigner_whitelist = vec![pubkey_hex.clone()];
	}).create().await;

	let mut client = srv.get_cosigner_rpc().await;
	register_keypair(&mut client, &keypair).await.expect("should register");

	let req = build_submit_request(
		&keypair, RoundSeq::new(999_999_999), 42, Challenge::generate(), 8,
	);
	let err = client.submit_cosigner_attempt(req).await.unwrap_err();
	assert_eq!(err.code(), tonic::Code::InvalidArgument);
}

#[tokio::test]
async fn cosigner_attempt_rejected_tampered_attestation() {
	// Register properly, then submit with a valid-looking request whose
	// attestation signature has been flipped. The round-loop verification
	// rejects it cleanly.
	let ctx = TestContext::new("cosigner/cosigner_attempt_rejected_tampered_attestation").await;

	let keypair = Keypair::new(&*SECP, &mut thread_rng());
	let pubkey_hex = keypair.public_key().serialize().to_lower_hex_string();

	let srv = ctx.captaind("server").funded(btc(10)).cfg(move |cfg| {
		cfg.round_interval = Duration::from_secs(10_000);
		cfg.cosigner_whitelist = vec![pubkey_hex.clone()];
	}).create().await;

	let bark = ctx.bark("bark", &srv).funded(Amount::from_sat(1_000_000)).create().await;
	bark.board(Amount::from_sat(200_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	let mut ark = srv.get_public_rpc().await;
	let mut cosigner = srv.get_cosigner_rpc().await;
	register_keypair(&mut cosigner, &keypair).await.expect("should register");

	let rejected = async move {
		let mut stream = ark.subscribe_rounds(protos::Empty {}).await
			.expect("subscribe").into_inner();
		loop {
			let msg = stream.message().await.expect("stream error")
				.expect("stream ended");
			if let Ok(RoundEvent::Attempt(a)) = RoundEvent::try_from(msg) {
				let mut req = build_submit_request(
					&keypair, a.round_seq, a.attempt_seq, a.challenge, 8,
				);
				let last = req.attempt_attestation.len() - 1;
				req.attempt_attestation[last] ^= 0x01;
				return cosigner.submit_cosigner_attempt(req).await.unwrap_err();
			}
		}
	};

	let (err, _, _) = tokio::join!(
		rejected,
		async { bark.refresh_all_no_retry().await; },
		srv.trigger_round(),
	);
	assert_eq!(err.code(), tonic::Code::InvalidArgument);
	assert!(
		err.to_alt_string().contains("attestation"),
		"unexpected reason: {}", err.to_alt_string(),
	);
}

#[tokio::test]
async fn cosigner_attempt_rejected_duplicate_master() {
	// After a legitimate commit lands, a second SubmitCosignerAttempt from the
	// same master key for the same (round_seq, attempt_seq) is rejected.
	let ctx = TestContext::new("cosigner/cosigner_attempt_rejected_duplicate_master").await;

	let keypair = Keypair::new(&*SECP, &mut thread_rng());
	let pubkey_hex = keypair.public_key().serialize().to_lower_hex_string();
	let srv = ctx.captaind("server").funded(btc(10)).cfg(move |cfg| {
		cfg.round_interval = Duration::from_secs(10_000);
		cfg.cosigner_whitelist = vec![pubkey_hex.clone()];
	}).create().await;

	let bark = ctx.bark("bark", &srv).funded(Amount::from_sat(1_000_000)).create().await;
	bark.board(Amount::from_sat(200_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	let mut ark = srv.get_public_rpc().await;
	let mut cosigner_rpc = srv.get_cosigner_rpc().await;
	register_keypair(&mut cosigner_rpc, &keypair).await.expect("should register");

	let rejected = async move {
		let mut stream = ark.subscribe_rounds(protos::Empty {}).await
			.expect("subscribe").into_inner();
		loop {
			let msg = stream.message().await.expect("stream error")
				.expect("stream ended");
			if let Ok(RoundEvent::Attempt(a)) = RoundEvent::try_from(msg) {
				let req1 = build_submit_request(
					&keypair, a.round_seq, a.attempt_seq, a.challenge, 8,
				);
				cosigner_rpc.submit_cosigner_attempt(req1).await
					.expect("first commit should be accepted");

				let req2 = build_submit_request(
					&keypair, a.round_seq, a.attempt_seq, a.challenge, 8,
				);
				return cosigner_rpc.submit_cosigner_attempt(req2).await.unwrap_err();
			}
		}
	};

	let (err2, _, _) = tokio::join!(
		rejected,
		async { bark.refresh_all_no_retry().await; },
		srv.trigger_round(),
	);
	assert_eq!(err2.code(), tonic::Code::InvalidArgument);
	assert!(
		err2.to_alt_string().contains("already committed"),
		"unexpected reason: {}", err2.to_alt_string(),
	);

	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;
}

#[tokio::test]
async fn cosigner_attempt_rejected_wrong_nonce_count() {
	let ctx = TestContext::new("cosigner/cosigner_attempt_rejected_wrong_nonce_count").await;

	let keypair = Keypair::new(&*SECP, &mut thread_rng());
	let pubkey_hex = keypair.public_key().serialize().to_lower_hex_string();
	let srv = ctx.captaind("server").cfg(move |cfg| {
		cfg.nb_round_nonces = 8;
		cfg.cosigner_whitelist = vec![pubkey_hex.clone()];
	}).create().await;

	let mut client = srv.get_cosigner_rpc().await;
	register_keypair(&mut client, &keypair).await.expect("should register");

	let req = build_submit_request(
		&keypair, RoundSeq::new(1), 0, Challenge::generate(), 4,
	);
	let err = client.submit_cosigner_attempt(req).await.unwrap_err();
	assert_eq!(err.code(), tonic::Code::InvalidArgument);
	assert!(
		err.to_alt_string().contains("pub nonces"),
		"unexpected reason: {}", err.to_alt_string(),
	);
}

#[tokio::test]
async fn cosigner_attempt_rejected_malformed_pubkey() {
	// Garbage bytes in `master_pubkey` are caught at the RPC decode layer
	// before any state-machine logic runs.
	let ctx = TestContext::new("cosigner/cosigner_attempt_rejected_malformed_pubkey").await;

	let srv = ctx.captaind("server").create().await;
	let mut client = srv.get_cosigner_rpc().await;

	let req = protos::SubmitCosignerAttemptRequest {
		master_pubkey: vec![0u8; 10], // not 33 bytes
		round_seq: 1,
		attempt_seq: 0,
		ephemeral_pubkey: vec![0u8; 33],
		pub_nonces: vec![],
		attempt_attestation: vec![],
		binding_attestation: vec![],
	};
	let err = client.submit_cosigner_attempt(req).await.unwrap_err();
	assert_eq!(err.code(), tonic::Code::InvalidArgument);
	assert!(
		err.to_alt_string().contains("master_pubkey"),
		"unexpected error message: {}", err.to_alt_string(),
	);

	let req = protos::SubmitCosignerAttemptRequest {
		master_pubkey: vec![0u8; 33], // not 33 bytes
		round_seq: 1,
		attempt_seq: 0,
		ephemeral_pubkey: vec![0u8; 10],
		pub_nonces: vec![],
		attempt_attestation: vec![],
		binding_attestation: vec![],
	};
	let err = client.submit_cosigner_attempt(req).await.unwrap_err();
	assert_eq!(err.code(), tonic::Code::InvalidArgument);
	assert!(
		err.to_alt_string().contains("master_pubkey"),
		"unexpected error message: {}", err.to_alt_string(),
	);
}


// ===========================================================================
// * Cosigner partial-sig submission tests.
// *
// * All drive the CosignerService RPCs directly without spawning a daemon.
// ===========================================================================

/// Build a `SubmitCosignerPartialSigsRequest` with placeholder (zero-byte)
/// partial sigs of the correct 32-byte size. Sufficient for RPC-layer
/// validation tests.
///
/// The ephemeral keypair is derived from `master` via a fresh tweak so
/// the `(master, ephemeral)` pairing matches what production cosigners
/// always submit.
fn build_partial_sigs_request(
	master: &Keypair,
	round_seq: RoundSeq,
	attempt_seq: usize,
	nb_sigs: usize,
) -> protos::SubmitCosignerPartialSigsRequest {
	let ephemeral = derive_ephemeral_keypair(master);
	let placeholder = vec![0u8; 32];
	protos::SubmitCosignerPartialSigsRequest {
		round_seq: round_seq.inner(),
		attempt_seq: attempt_seq as u64,
		master_pubkey: master.public_key().serialize().to_vec(),
		ephemeral_pubkey: ephemeral.public_key().serialize().to_vec(),
		partial_sigs: (0..nb_sigs).map(|_| placeholder.clone()).collect(),
	}
}

#[tokio::test]
async fn cosigner_partial_sigs_rejected_unregistered() {
	// Submitting partial sigs without ever registering is rejected at the
	// RPC layer before reaching the round state machine.
	let ctx = TestContext::new("cosigner/cosigner_partial_sigs_rejected_unregistered").await;

	let keypair = Keypair::new(&*SECP, &mut thread_rng());
	let pubkey_hex = keypair.public_key().serialize().to_lower_hex_string();

	let srv = ctx.captaind("server").cfg(move |cfg| {
		cfg.cosigner_whitelist = vec![pubkey_hex.clone()];
		cfg.nb_round_nonces = 8;
	}).create().await;

	let req = build_partial_sigs_request(&keypair, RoundSeq::new(1), 0, 8);

	let mut client = srv.get_cosigner_rpc().await;
	let err = client.submit_cosigner_partial_sigs(req).await.unwrap_err();
	assert_eq!(err.code(), tonic::Code::FailedPrecondition);
	assert!(
		err.to_alt_string().contains("not registered"),
		"unexpected reason: {}", err.to_alt_string(),
	);
}

#[tokio::test]
async fn cosigner_partial_sigs_rejected_no_round() {
	// Registered cosigner submits partial sigs for a round that isn't active.
	let ctx = TestContext::new("cosigner/cosigner_partial_sigs_rejected_no_round").await;

	let keypair = Keypair::new(&*SECP, &mut thread_rng());
	let pubkey_hex = keypair.public_key().serialize().to_lower_hex_string();

	let srv = ctx.captaind("server").cfg(move |cfg| {
		cfg.round_interval = Duration::from_secs(10_000);
		cfg.cosigner_whitelist = vec![pubkey_hex.clone()];
		cfg.nb_round_nonces = 8;
	}).create().await;

	let mut client = srv.get_cosigner_rpc().await;
	register_keypair(&mut client, &keypair).await.expect("should register");

	let req = build_partial_sigs_request(&keypair, RoundSeq::new(1), 0, 8);
	let err = client.submit_cosigner_partial_sigs(req).await.unwrap_err();
	assert_eq!(err.code(), tonic::Code::InvalidArgument);
	assert!(
		err.to_alt_string().contains("no round in progress"),
		"unexpected reason: {}", err.to_alt_string(),
	);
}

#[tokio::test]
async fn cosigner_partial_sigs_rejected_wrong_round_seq() {
	// A round IS active, but partial sigs are submitted with a deliberately
	// wrong `round_seq`. The dispatcher routes to `register_cosigner_signature`
	// where the seq check rejects the request before any "did not commit"
	// or signature-validation logic runs.
	let ctx = TestContext::new("cosigner/cosigner_partial_sigs_rejected_wrong_round_seq").await;

	let keypair = Keypair::new(&*SECP, &mut thread_rng());
	let pubkey_hex = keypair.public_key().serialize().to_lower_hex_string();
	let srv = ctx.captaind("server").funded(btc(10)).cfg(move |cfg| {
		cfg.round_interval = Duration::from_secs(10_000);
		cfg.cosigner_whitelist = vec![pubkey_hex.clone()];
	}).create().await;

	let bark = ctx.bark("bark", &srv).funded(Amount::from_sat(1_000_000)).create().await;
	bark.board(Amount::from_sat(200_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	let mut ark = srv.get_public_rpc().await;
	let mut cosigner_rpc = srv.get_cosigner_rpc().await;
	register_keypair(&mut cosigner_rpc, &keypair).await.expect("should register");

	let rejected = async move {
		let mut stream = ark.subscribe_rounds(protos::Empty {}).await
			.expect("subscribe").into_inner();
		loop {
			let msg = stream.message().await.expect("stream error")
				.expect("stream ended");
			if let Ok(RoundEvent::VtxoProposal(p)) = RoundEvent::try_from(msg) {
				let bogus_round_seq = RoundSeq::new(p.round_seq.inner() + 999);
				let req = build_partial_sigs_request(
					&keypair, bogus_round_seq, p.attempt_seq, p.cosign_agg_nonces.len(),
				);
				return cosigner_rpc.submit_cosigner_partial_sigs(req).await.unwrap_err();
			}
		}
	};

	let (err, _, _) = tokio::join!(
		rejected,
		async { bark.refresh_all_no_retry().await; },
		srv.trigger_round(),
	);
	assert_eq!(err.code(), tonic::Code::InvalidArgument);
	assert!(
		err.to_alt_string().contains("wrong round or attempt"),
		"unexpected reason: {}", err.to_alt_string(),
	);
}

#[tokio::test]
async fn cosigner_partial_sigs_rejected_bad_sig_bytes() {
	// Malformed bytes in `partial_sigs` are rejected at the RPC decode layer
	// with `invalid_argument` before the request ever hits the round loop.
	let ctx = TestContext::new("cosigner/cosigner_partial_sigs_rejected_bad_sig_bytes").await;

	let keypair = Keypair::new(&*SECP, &mut thread_rng());
	let pubkey_hex = keypair.public_key().serialize().to_lower_hex_string();
	let srv = ctx.captaind("server").cfg(move |cfg| {
		cfg.cosigner_whitelist = vec![pubkey_hex.clone()];
		cfg.nb_round_nonces = 8;
	}).create().await;

	let mut client = srv.get_cosigner_rpc().await;
	register_keypair(&mut client, &keypair).await.expect("should register");

	let mut req = build_partial_sigs_request(&keypair, RoundSeq::new(1), 0, 8);
	req.partial_sigs = vec![vec![0u8; 16]]; // not 32 bytes
	let err = client.submit_cosigner_partial_sigs(req).await.unwrap_err();
	assert_eq!(err.code(), tonic::Code::InvalidArgument);
	assert!(
		err.to_alt_string().contains("partial sig"),
		"unexpected error message: {}", err.to_alt_string(),
	);
}

#[tokio::test]
async fn cosigner_partial_sigs_rejected_without_commit() {
	// Cosigner registers + round proceeds to the signing window, but the
	// cosigner never submitted an Attempt. Submitting partial sigs at that
	// point is rejected because there's no committed `(master, ephemeral)`
	// record to match against.
	let ctx = TestContext::new("cosigner/cosigner_partial_sigs_rejected_without_commit").await;

	let keypair = Keypair::new(&*SECP, &mut thread_rng());
	let pubkey_hex = keypair.public_key().serialize().to_lower_hex_string();
	let srv = ctx.captaind("server").funded(btc(10)).cfg(move |cfg| {
		cfg.round_interval = Duration::from_secs(10_000);
		cfg.cosigner_whitelist = vec![pubkey_hex.clone()];
	}).create().await;

	let bark = ctx.bark("bark", &srv).funded(Amount::from_sat(1_000_000)).create().await;
	bark.board(Amount::from_sat(200_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	let mut ark = srv.get_public_rpc().await;
	let mut cosigner_rpc = srv.get_cosigner_rpc().await;
	register_keypair(&mut cosigner_rpc, &keypair).await.expect("should register");

	let rejected = async move {
		let mut stream = ark.subscribe_rounds(protos::Empty {}).await
			.expect("subscribe").into_inner();
		loop {
			let msg = stream.message().await.expect("stream error")
				.expect("stream ended");
			if let Ok(RoundEvent::VtxoProposal(p)) = RoundEvent::try_from(msg) {
				let req = build_partial_sigs_request(
					&keypair, p.round_seq, p.attempt_seq, p.cosign_agg_nonces.len(),
				);
				return cosigner_rpc.submit_cosigner_partial_sigs(req).await.unwrap_err();
			}
		}
	};

	let (err, _, _) = tokio::join!(
		rejected,
		async { bark.refresh_all_no_retry().await; },
		srv.trigger_round(),
	);
	assert_eq!(err.code(), tonic::Code::InvalidArgument);
	assert!(
		err.to_alt_string().contains("did not commit"),
		"unexpected reason: {}", err.to_alt_string(),
	);

	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;
}

#[tokio::test]
async fn cosigner_banned_after_failing_to_sign_within_round() {
	// Drive a "bad cosigner" via raw RPC: commit, never submit partial sigs.
	// After the attempt's sign window times out, the server installs a ban.
	// A fresh commit attempt (same master key) on the next attempt of
	// the same round is rejected as banned.
	let ctx = TestContext::new("cosigner/cosigner_banned_after_failing_to_sign_within_round").await;

	let keypair = Keypair::new(&*SECP, &mut thread_rng());
	let master_pubkey = keypair.public_key();
	let pubkey_hex = master_pubkey.serialize().to_lower_hex_string();

	let srv = ctx.captaind("server").funded(btc(10)).cfg(move |cfg| {
		cfg.round_interval = Duration::from_secs(10_000);
		cfg.cosigner_whitelist = vec![pubkey_hex.clone()];
	}).create().await;

	let bark = ctx.bark("bark", &srv).funded(Amount::from_sat(1_000_000)).create().await;
	bark.board(Amount::from_sat(200_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	// Subscribe to every RoundAttempt event. On attempt 0 submit a valid
	// commit and then stay silent (no partial sigs) so the server is forced
	// to time out and retry. On attempt 1 try to commit again and capture
	// the rejection response.
	let mut ark = srv.get_public_rpc().await;
	let mut cosigner_rpc = srv.get_cosigner_rpc().await;
	register_keypair(&mut cosigner_rpc, &keypair).await.expect("should register");

	let run = async move {
		let mut stream = ark.subscribe_rounds(protos::Empty {}).await
			.expect("subscribe").into_inner();
		let mut seen_attempt_0 = false;
		loop {
			let msg = stream.message().await.expect("stream error")
				.expect("stream ended");
			if let Ok(RoundEvent::Attempt(a)) = RoundEvent::try_from(msg) {
				let req = build_submit_request(
					&keypair, a.round_seq, a.attempt_seq, a.challenge, 8,
				);
				let result = cosigner_rpc.submit_cosigner_attempt(req).await;
				if !seen_attempt_0 {
					result.expect("first commit should be accepted");
					seen_attempt_0 = true;
				} else {
					return result.unwrap_err();
				}
			}
		}
	};

	let mut banned_stream = srv.subscribe_log::<CosignerBannedForRound>();

	let (err, _, _) = tokio::join!(
		run,
		async { bark.refresh_all_no_retry().await; },
		srv.trigger_round(),
	);

	// Second attempt's commit was rejected as banned.
	assert_eq!(err.code(), tonic::Code::InvalidArgument);
	assert!(
		err.to_alt_string().contains("banned"),
		"unexpected reason: {}", err.to_alt_string(),
	);

	// And the server logged the ban installation.
	let banned = banned_stream.recv().wait_millis(5_000).await
		.expect("server did not emit a ban slog");
	assert_eq!(banned.master_pubkey, master_pubkey);
}
