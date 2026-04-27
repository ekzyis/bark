use std::time::Duration;

use ark_testing::TestContext;
use ark_testing::util::{FutureExt, ToAltString};
use cosignerd_log::{CosignerHealthCheckOk, CosignerRegistered, CosignerRoundEventObserved};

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
