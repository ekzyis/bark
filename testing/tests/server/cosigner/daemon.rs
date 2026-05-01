use std::collections::HashSet;
use std::time::Duration;

use bitcoin::Amount;

use ark::rounds::{RoundEvent, RoundFinished, VtxoProposal};
use ark_testing::{btc, Captaind, TestContext};
use ark_testing::constants::BOARD_CONFIRMATIONS;
use ark_testing::util::{FutureExt, ToAltString};
use cosignerd_log::{CosignerHealthCheckOk, CosignerRegistered, CosignerRoundAttemptSubmitted, CosignerRoundEventObserved, CosignerRoundPartialSigsSubmitted, CosignerRoundSignedSuccessfully};
use server_log::{
	CosignerAttemptAccepted, CosignerBannedForRound, CosignerPartialSigsAccepted,
};
use server_rpc::protos;

/// Subscribe to `srv`'s round events, drive `body` concurrently, and return
/// the [`VtxoProposal`] + [`RoundFinished`] events emitted while `body` ran.
///
/// `body` is typically a `tokio::join!` that drives a bark refresh and
/// triggers the round. Its output is discarded. Panics if the stream ends
/// before a `Finished` event arrives or if `Finished` arrives before a
/// matching `VtxoProposal`.
pub async fn capture_signed_round<F>(
	srv: &Captaind,
	body: F,
) -> (VtxoProposal, RoundFinished)
where F: Future,
{
	let mut ark = srv.get_public_rpc().await;
	let events = async move {
		let mut stream = ark.subscribe_rounds(protos::Empty {}).await
			.expect("subscribe").into_inner();
		let mut proposal = None;
		loop {
			let msg = stream.message().await.expect("stream error")
				.expect("stream ended");
			match RoundEvent::try_from(msg) {
				Ok(RoundEvent::VtxoProposal(p)) => proposal = Some(p),
				Ok(RoundEvent::Finished(f)) => {
					return (proposal.expect("VtxoProposal before Finished"), f);
				},
				_ => continue,
			}
		}
	};
	let (events, _) = tokio::join!(events, body);
	events
}

#[tokio::test]
async fn daemon_register_and_health_check() {
	// Spawns the real bark-cosignerd against a whitelisted captaind.
	let ctx = TestContext::new("cosigner/daemon_register_and_health_check").await;

	let cosignerd_builder = ctx.cosignerd("cosigner")
		.health_check_interval_secs(1);
	let pubkey_hex = cosignerd_builder.pubkey_hex();

	let srv = ctx.captaind("server").cfg(move |cfg| {
		cfg.cosigner_whitelist = vec![pubkey_hex.clone()];
	}).create().await;

	let cosignerd = cosignerd_builder.create(&srv).await;
	let r = cosignerd.scan_log::<CosignerRegistered>()
		.expect("cosignerd should emit CosignerRegistered");
	assert_eq!(r.pubkey, *cosignerd.pubkey(), "pubkey should be the same");
	let r = cosignerd.wait_for_log::<CosignerHealthCheckOk>()
		.wait(Duration::from_secs(10)).await;
	assert!(r.block_height > 0, "block height should be non-zero");
}

#[tokio::test]
async fn daemon_rejected_when_not_whitelisted() {
	// Spawns the real bark-cosignerd against a captaind with an empty
	// whitelist. The daemon emits a `CosignerRegistrationFailed` slog with
	// the server's rejection reason; the test wrapper at
	// `testing/src/daemon/cosignerd.rs::post_start` consumes that slog and
	// surfaces it as `Err("cosignerd registration failed: <reason>")`. We
	// assert on the *underlying* reason ("not in whitelist") rather than
	// the wrapper-level prefix, so the test would notice if the server
	// started rejecting via a different code path with a different reason.
	let ctx = TestContext::new("cosigner/daemon_rejected_when_not_whitelisted").await;

	let srv = ctx.captaind("server").create().await;
	let err = match ctx.cosignerd("cosigner").try_create(&srv).await {
		Ok(_) => panic!("cosignerd should fail to start when not whitelisted"),
		Err(e) => e,
	};
	assert!(
		err.to_alt_string().contains("not in whitelist"),
		"expected whitelist-rejection reason, got: {:#}", err,
	);
}

#[tokio::test]
async fn daemon_subscribes_and_observes_round_attempt() {
	// Verifies the observer flow end-to-end: the real bark-cosignerd binary
	// registers with the server, subscribes to round events, and emits a
	// `CosignerRoundEventObserved` slog when a round is triggered.
	let ctx = TestContext::new("cosigner/daemon_subscribes_and_observes_round_attempt").await;

	let cosignerd_builder = ctx.cosignerd("cosigner");
	let pubkey_hex = cosignerd_builder.pubkey_hex();

	// Long round_interval so rounds only fire when we trigger them.
	let srv = ctx.captaind("server").cfg(move |cfg| {
		cfg.round_interval = Duration::from_secs(10_000);
		cfg.cosigner_whitelist = vec![pubkey_hex.clone()];
	}).create().await;
	let cosignerd = cosignerd_builder.create(&srv).await;

	// Trigger a round and assert the daemon observed the Attempt event via its own slog output.
	let log_wait = cosignerd.wait_for_log_and::<CosignerRoundEventObserved, _>(
		|e| e.kind == "RoundAttempt",
	);
	tokio::join!(
		srv.trigger_round(),
		log_wait.wait(Duration::from_secs(10)),
	);
}

#[tokio::test]
async fn daemon_happy_path() {
	// End-to-end via the real daemon: when a round proceeds past
	// CollectingPayments, the cosigner's daemon submits its pre-computed
	// attestation, the captaind accepts it, and the daemon's own
	// post-broadcast self-audit confirms its participation. We also pin
	// the round signatures cryptographically by running
	// `verify_cosigner_participation` on the captured proposal/finished
	// pair.
	let ctx = TestContext::new("cosigner/daemon_happy_path").await;

	let cosignerd_builder = ctx.cosignerd("signer");
	let pubkey_hex = cosignerd_builder.pubkey_hex();

	let srv = ctx.captaind("server").funded(btc(10)).cfg(move |cfg| {
		cfg.round_interval = Duration::from_secs(10_000);
		cfg.cosigner_whitelist = vec![pubkey_hex.clone()];
	}).create().await;

	let cosignerd = cosignerd_builder.create(&srv).await;
	let pubkey= cosignerd.pubkey();

	// A bark user must actually participate so the round proceeds past the empty-round
	// short-circuit and into the signing phase.
	let bark = ctx.bark("bark", &srv).funded(Amount::from_sat(1_000_000)).create().await;
	bark.board(Amount::from_sat(200_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	let mut accepted_stream = srv.subscribe_log::<CosignerAttemptAccepted>();
	let mut sigs_stream = srv.subscribe_log::<CosignerPartialSigsAccepted>();

	let (proposal, finished) = capture_signed_round(&srv, async {
		tokio::join!(
			async { bark.refresh_all_no_retry().await; },
			srv.trigger_round(),
		);
	}).await;

	let server_accepted = accepted_stream.recv().wait_millis(15_000).await
		.expect("server did not accept a cosigner attempt");
	assert_eq!(server_accepted.master_pubkey, *pubkey);

	let server_sigs = sigs_stream.recv().wait_millis(15_000).await
		.expect("server did not accept cosigner partial sigs");
	assert_eq!(server_sigs.master_pubkey, *pubkey);
	assert_eq!(server_sigs.round_seq, server_accepted.round_seq);
	assert_eq!(server_sigs.attempt_seq, server_accepted.attempt_seq);

	// Cryptographic check that this cosigner actually signed the broadcast round: ephemeral
	// linked to master, ephemeral in the agg-pk set, round anchor matches, and aggregate sigs
	// verify.
	proposal.verify_cosigner_participation(&finished, &pubkey)
		.expect("cosigner must have signed the broadcast round");

	// The daemon's own self-audit must agree. This ensures the daemon recognized its participation
	// rather than just the server happening to broadcast a valid round alongside it.
	let attempt = cosignerd.scan_log::<CosignerRoundAttemptSubmitted>().unwrap();
	assert_eq!(attempt.round_seq, server_accepted.round_seq);
	assert_eq!(attempt.attempt_seq, server_accepted.attempt_seq);
	assert_eq!(attempt.ephemeral_pubkey, server_accepted.ephemeral_pubkey);

	let sigs = cosignerd.scan_log::<CosignerRoundPartialSigsSubmitted>().unwrap();
	assert_eq!(sigs.round_seq, server_sigs.round_seq);
	assert_eq!(sigs.attempt_seq, server_sigs.attempt_seq);
	assert_eq!(sigs.ephemeral_pubkey, server_sigs.ephemeral_pubkey);

	// Unlike the attempt/partial-sigs slogs above (both emitted before the
	// round broadcast), `CosignerRoundSignedSuccessfully` is emitted by the
	// daemon's own subscriber after it processes the Finished event — that
	// processing happens in parallel with the test's stream so the slog
	// may not yet be on disk when control reaches here. Poll briefly.
	let success = async {
		loop {
			if let Some(s) = cosignerd.scan_log::<CosignerRoundSignedSuccessfully>() {
				return s;
			}
			tokio::time::sleep(Duration::from_millis(100)).await;
		}
	}.wait(Duration::from_secs(10)).await;
	assert_eq!(success.round_seq, server_accepted.round_seq);
	assert_eq!(success.attempt_seq, server_accepted.attempt_seq);
	assert_eq!(success.ephemeral_pubkey, server_accepted.ephemeral_pubkey);
	assert_eq!(success.transaction, finished.signed_round_tx);
}

#[tokio::test]
async fn daemon_disconnect_between_commit_and_sig_retries_without_it() {
	// Three cosigners commit; we kill one (signer1) after it commits but
	// before it submits partial sigs. The first attempt's signing window
	// times out, the server bans the silent cosigner for the rest of the
	// round, and the retry attempt completes with the surviving two.
	// Bark's refresh succeeds end-to-end and the broadcast round verifies
	// cryptographically under both survivors but NOT under the banned one.
	//
	// Same shape as `daemon_concurrent_commits_all_accepted` (3 daemons +
	// per-cosigner verification) but with one daemon deliberately killed
	// to exercise the ban + retry path.
	let ctx = TestContext::new("cosigner/daemon_disconnect_between_commit_and_sig_retries_without_it").await;

	let c1 = ctx.cosignerd("signer1");
	let c2 = ctx.cosignerd("signer2");
	let c3 = ctx.cosignerd("signer3");
	let hex1 = c1.pubkey_hex().to_string();
	let hex2 = c2.pubkey_hex().to_string();
	let hex3 = c3.pubkey_hex().to_string();

	let srv = ctx.captaind("server").funded(btc(10)).cfg({
		move |cfg| {
			cfg.round_interval = Duration::from_secs(10_000);
			// Stretch the payment-collection window so the test has
			// headroom between d1's commit landing and captaind's
			// transition to SigningVtxoTree.
			cfg.round_submit_time = Duration::from_secs(10);
			cfg.cosigner_whitelist = vec![hex1, hex2, hex3];
		}
	}).create().await;

	let d1 = c1.create(&srv).await;
	let d2 = c2.create(&srv).await;
	let d3 = c3.create(&srv).await;
	let pk1 = d1.pubkey();
	let pk2 = d2.pubkey();
	let pk3 = d3.pubkey();

	let bark = ctx.bark("bark", &srv).funded(Amount::from_sat(1_000_000)).create().await;
	bark.board(Amount::from_sat(200_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	let mut accepted_stream = srv.subscribe_log::<CosignerAttemptAccepted>();
	let mut banned_stream = srv.subscribe_log::<CosignerBannedForRound>();

	// Wait for d1's commit to land on the first attempt, then kill d1
	// before it submits partial sigs. captaind stays in the
	// payment-collection window for `round_submit_time` (set above) so
	// there's a wide margin between commit-accepted and the server's
	// transition to SigningVtxoTree (where d1 would otherwise sign).
	let kill_d1 = async {
		loop {
			let accepted = accepted_stream.recv().wait_millis(15_000).await
				.expect("server did not accept a cosigner attempt");
			if accepted.master_pubkey == *pk1 {
				d1.stop().await.expect("stop d1");
				return;
			}
		}
	};

	let (proposal, finished) = capture_signed_round(&srv, async {
		tokio::join!(
			async { bark.refresh_all().await; },
			srv.trigger_round(),
			kill_d1,
		);
	}).await;

	// First attempt's signing window times out; the server bans d1 for
	// the rest of the round.
	let banned = banned_stream.recv().wait_millis(30_000).await
		.expect("server did not ban the silent cosigner");
	assert_eq!(banned.master_pubkey, *pk1);

	// The retry attempt completes with d2 and d3; the broadcast round
	// verifies cryptographically under both.
	for pk in [pk2, pk3] {
		proposal.verify_cosigner_participation(&finished, pk)
			.unwrap_or_else(|e| panic!("survivor cosigner {pk}: {e}"));
	}

	// The banned cosigner must NOT appear in the broadcast round — verify
	// that explicitly so the test would notice if the ban regressed and
	// d1's stale (uncountersigned-on-this-attempt) entry leaked through.
	assert!(
		proposal.verify_cosigner_participation(&finished, pk1).is_err(),
		"banned cosigner {pk1} unexpectedly verified against broadcast round",
	);

	// Survivors' own self-audits.
	for d in [&d2, &d3] {
		let confirmed = d.scan_log::<CosignerRoundSignedSuccessfully>().unwrap();
		assert_eq!(confirmed.round_seq, finished.round_seq);
		assert_eq!(confirmed.attempt_seq, finished.attempt_seq);
		assert_eq!(confirmed.transaction, finished.signed_round_tx);
	}

	// d1's slog footprint pins where in the flow it actually got: it
	// submitted its commit on attempt 0 (positive proof it was alive
	// long enough to do that) but never reached partial-sig submission
	// or the post-broadcast self-audit (negative proof it stopped where
	// we wanted).
	assert!(
		d1.scan_log::<CosignerRoundAttemptSubmitted>().is_some(),
		"d1 should have logged its attempt commit before being killed",
	);
	assert!(
		d1.scan_log::<CosignerRoundPartialSigsSubmitted>().is_none(),
		"d1 must not have submitted partial sigs after being killed",
	);
	assert!(
		d1.scan_log::<CosignerRoundSignedSuccessfully>().is_none(),
		"d1 must not have confirmed the broadcast round after being killed",
	);
}

#[tokio::test]
async fn daemon_concurrent_commits_all_accepted() {
	// Three cosigners all commit in parallel, all submit partial sigs, and
	// the round completes with every cosigner's signature folded into the
	// aggregate. Proves the musig path scales past one cosigner and that
	// concurrent commit/sign doesn't race.
	//
	// Per-daemon slog assertions confirm each daemon individually reached
	// commit + sign — without them the test could pass on a degenerate
	// aggregate (e.g. two daemons signed, one excluded but the round
	// happened to complete anyway).
	let ctx = TestContext::new("cosigner/daemon_concurrent_commits_all_accepted").await;

	let c1 = ctx.cosignerd("signer1");
	let c2 = ctx.cosignerd("signer2");
	let c3 = ctx.cosignerd("signer3");
	let hex1 = c1.pubkey_hex().to_string();
	let hex2 = c2.pubkey_hex().to_string();
	let hex3 = c3.pubkey_hex().to_string();

	let srv = ctx.captaind("server").funded(btc(10)).cfg({
		move |cfg| {
			cfg.round_interval = Duration::from_secs(10_000);
			cfg.cosigner_whitelist = vec![hex1, hex2, hex3];
		}
	}).create().await;

	let d1 = c1.create(&srv).await;
	let d2 = c2.create(&srv).await;
	let d3 = c3.create(&srv).await;
	let pk1 = d1.pubkey();
	let pk2 = d2.pubkey();
	let pk3 = d3.pubkey();

	let bark = ctx.bark("bark", &srv).funded(Amount::from_sat(1_000_000)).create().await;
	bark.board(Amount::from_sat(200_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	let mut accepted_stream = srv.subscribe_log::<CosignerAttemptAccepted>();
	let mut sigs_stream = srv.subscribe_log::<CosignerPartialSigsAccepted>();

	let (proposal, finished) = capture_signed_round(&srv, async {
		tokio::join!(
			async { bark.refresh_all_no_retry().await; },
			srv.trigger_round(),
		);
	}).await;

	let mut seen_commits = HashSet::new();
	for _ in 0..3 {
		let accepted = accepted_stream.recv().wait_millis(15_000).await
			.expect("server did not accept a cosigner attempt");
		seen_commits.insert(accepted.master_pubkey);
	}
	for pk in [&pk1, &pk2, &pk3] {
		assert!(seen_commits.contains(pk), "did not see accept from {pk}");
	}

	let mut seen_sigs = HashSet::new();
	for _ in 0..3 {
		let accepted = sigs_stream.recv().wait_millis(15_000).await
			.expect("server did not accept cosigner partial sigs");
		seen_sigs.insert(accepted.master_pubkey);
	}
	for pk in [&pk1, &pk2, &pk3] {
		assert!(seen_sigs.contains(pk), "did not see partial sigs from {pk}");
	}

	for pk in [&pk1, &pk2, &pk3] {
		proposal.verify_cosigner_participation(&finished, pk)
			.unwrap_or_else(|e| panic!("cosigner {pk}: {e}"));
	}

	// Each daemon's own self-audit must agree the broadcast round was
	// signed. The cryptographic check above proves the aggregate verifies
	// against the published agg-pk set; this assertion confirms every
	// daemon ran its own `verify_cosigner_participation` and got Ok.
	// Catches drift where a daemon would otherwise emit an exclusion or
	// verification-error slog that the test wouldn't notice.
	for d in [&d1, &d2, &d3] {
		let confirmed = d.scan_log::<CosignerRoundSignedSuccessfully>().unwrap();
		assert_eq!(confirmed.round_seq, finished.round_seq);
		assert_eq!(confirmed.attempt_seq, finished.attempt_seq);
		assert_eq!(confirmed.transaction, finished.signed_round_tx);
	}
}
