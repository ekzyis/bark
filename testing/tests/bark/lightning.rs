use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ark::lightning::{Invoice, PaymentHash};
use ark::vtxo::VtxoPolicyKind;
use bark::lightning_invoice::Bolt11Invoice;
use bark_json::primitives::VtxoStateInfo;
use log::info;

use ark_testing::{TestContext, btc, require_bark_version, sat};
use ark_testing::constants::BOARD_CONFIRMATIONS;
use ark_testing::daemon::captaind::{self, ArkClient};
use ark_testing::util::{FutureExt, ToAltString};
use server_rpc::protos::{
	self, prepare_lightning_receive_claim_request::LightningReceiveAntiDos,
};

#[tokio::test]
async fn bark_check_lightning_payment_twice_succeeds() {
	// Bucket B — uses bark_1.client() to call wallet.check_lightning_payment.
	require_bark_version!(> "0.1.4");


	let ctx = TestContext::new("lightningd/bark_check_lightning_payment_twice_succeeds").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	let srv = ctx.captaind("server").lightningd(&lightning.internal).create().await;

	let bark_1 = ctx.bark_cli("bark-1", &srv).funded(btc(7)).create().await;

	bark_1.board_and_confirm_and_register(&ctx, btc(5)).await;

	let invoice_amount = btc(2);
	let invoice = lightning.external.invoice(Some(invoice_amount), "test_payment", "A test payment").await;

	lightning.sync().await;

	// First check happens internally via --wait
	bark_1.pay_lightning_wait(invoice.clone(), None).await;

	// Get wallet client and call check_lightning_payment again on same payment
	let wallet = bark_1.client().await;
	let bolt11 = Bolt11Invoice::from_str(&invoice).unwrap();
	let payment_hash = PaymentHash::from(&bolt11);

	// Second check should report the payment as Paid, with a valid preimage.
	let state = wallet.check_lightning_payment(payment_hash, false).await
		.expect("check_lightning_payment should not error on second call");
	let paid = match state {
		bark::actions::lightning::pay::LightningSendState::Paid(p) => p,
		other => panic!("expected Paid state, got {:?}", other),
	};
	assert_eq!(paid.preimage.compute_payment_hash(), payment_hash, "should return correct preimage on second call");
}

/// Test that when receiver doesn't claim an intra-ark payment, the sender:
/// 1. Gets notified promptly (not waiting for invoice_poll_interval)
/// 2. Can revoke and recover their funds
#[tokio::test]
async fn bark_can_revoke_on_intra_ark_send_when_receiver_leaves() {
	let ctx = TestContext::new("lightningd/bark_can_revoke_on_intra_ark_send_when_receiver_leaves").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.external).cfg(|cfg| {
		// Short timeout for when HTLCs are held but receiver doesn't claim
		cfg.receive_htlc_forward_timeout = Duration::from_secs(5);
		// Speed up htlc subscription check
		cfg.invoice_check_interval = Duration::from_secs(1);
		// Use a long poll interval to verify that cancellation notification works
		// (without the notification, the sender would wait this long to discover failure)
		cfg.invoice_poll_interval = Duration::from_secs(30);
	}).create().await;
	ctx.fund_captaind(&srv, btc(10)).await;
	srv.wait_for_vtxopool(&ctx).await;

	// bark_1 is the receiver that intentionally never claims. We use a CLI
	// bark here because the daemon-backed wrapper runs `run_lightning_sync`
	// in the background and would auto-claim the receive — defeating the
	// premise of this test. bark_2 (the sender) stays as the daemon under
	// test so we can exercise its autonomous revocation path.
	let bark_1 = ctx.bark_cli("bark-1", &srv).funded(btc(3)).create().await;
	let bark_2 = ctx.bark("bark-2", &srv).funded(btc(3)).create().await;

	let board_amount = btc(2);
	bark_1.board_and_confirm_and_register(&ctx, board_amount).await;
	bark_2.board_and_confirm_and_register(&ctx, board_amount).await;

	let pay_amount = btc(0.5);
	let invoice_info = bark_1.bolt11_invoice(pay_amount).await;

	// Pay with wait=true and measure how long it takes to detect the failure.
	// The receiver never claims, so this should fail after receive_htlc_forward_timeout (5s).
	// Without proper notification, it would take receive_htlc_forward_timeout + invoice_poll_interval (~35s).
	let start = std::time::Instant::now();
	let _result = bark_2.try_pay_lightning(invoice_info.invoice, None, true).await;
	let elapsed = start.elapsed();

	// Verify the cancellation was detected promptly (within ~25s, not ~35s)
	// We allow some buffer for processing overhead, but it should be well under invoice_poll_interval (30s)
	let max_expected = Duration::from_secs(25);
	assert!(
		elapsed < max_expected,
		"Payment cancellation took {:?}, expected < {:?}. \
		Sender may not be receiving prompt notification when payment is cancelled.",
		elapsed, max_expected
	);
	info!("Intra-ark payment cancellation detected in {:?}", elapsed);

	// Now verify the sender can revoke and recover funds. barkd's
	// background lightning-sync loop runs the revocation autonomously, so
	// we wait for the resulting two VTXOs (change + revocation arkoor)
	// rather than calling `maintain()`.
	ark_testing::wait::wait_for_vtxos_count(bark_2.barkd(), 2).await;

	let vtxos = bark_2.vtxos().await;
	assert_eq!(vtxos.len(), 2, "user should get 2 VTXOs, change and revocation one");
	assert!(vtxos.iter().any(|v| {
		v.policy_type == VtxoPolicyKind::Pubkey && v.amount == (board_amount - pay_amount)
	}), "user should get a change VTXO of 1btc");
	assert!(vtxos.iter().any(|v| {
		v.policy_type == VtxoPolicyKind::Pubkey && v.amount == pay_amount
	}), "user should get a revocation arkoor of payment_amount + forwarding fee");

	assert_eq!(bark_2.offchain_balance().await.pending_lightning_send, btc(0), "pending lightning send should be reset after payment");
	let vtxos = bark_1.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");
}

#[tokio::test]
async fn server_rejects_claim_receive_for_bad_vtxo_proof() {
	let ctx = TestContext::new("lightningd/server_rejects_claim_receive_for_bad_vtxo_proof").await;

	#[derive(Clone)]
	struct InvalidVtxoProofProxy;

	#[async_trait::async_trait]
	impl captaind::proxy::ArkRpcProxy for InvalidVtxoProofProxy {
		async fn prepare_lightning_receive_claim(
			&self, upstream: &mut ArkClient, mut req: protos::PrepareLightningReceiveClaimRequest,
		) -> Result<protos::PrepareLightningReceiveClaimResponse, tonic::Status> {
			let bad_anti_dos = match req.lightning_receive_anti_dos.unwrap() {
				LightningReceiveAntiDos::Token(_) => panic!("unexpected token"),
				LightningReceiveAntiDos::InputVtxo(mut input) => {
					input.attestation = vec![0; 64];
					LightningReceiveAntiDos::InputVtxo(input)
				},
			};
			req.lightning_receive_anti_dos = Some(bad_anti_dos);
			Ok(upstream.prepare_lightning_receive_claim(req).await?.into_inner())
		}
	}

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server with anti-dos enabled and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).cfg(|cfg| {
		cfg.ln_receive_anti_dos_required = true;
	}).create().await;
	ctx.fund_captaind(&srv, btc(10)).await;
	srv.wait_for_vtxopool(&ctx).await;

	// create a proxy to invalidate the proof
	let proxy = srv.start_proxy_no_mailbox(InvalidVtxoProofProxy).await;

	// Start a bark and create a VTXO to be able to board. This stays on
	// `BarkCli`: the test polls `try_lightning_receive_no_wait` expecting
	// the claim attempt itself to surface an "vtxo attestation invalid"
	// error. On `barkd` the autonomous lightning-sync loop performs the
	// claim and only logs failures internally — the REST surface has no
	// equivalent of "trigger one claim attempt and return its error".
	let bark = Arc::new(ctx.bark_cli("bark1", &proxy.address).funded(btc(3)).create().await);
	bark.board_and_confirm_and_register(&ctx, btc(2)).await;

	let invoice_info = bark.bolt11_invoice(btc(1)).await;

	let invoice = invoice_info.invoice.clone();
	let _ = tokio::spawn(async move {
		lightning.external.pay_bolt11(invoice).await;
	});

	let mut err = None;
	for _ in 0..10 {
		tokio::time::sleep(std::time::Duration::from_secs(1)).await;

		match bark.try_lightning_receive_no_wait(&invoice_info.invoice).wait_millis(10_000).await {
			Ok(_) => {},
			Err(error) => {
				err = Some(error);
				break;
			},
		}
	}

	let err = err.expect("should fail").to_alt_string();
	assert!(err.contains("vtxo attestation invalid"), "{err}");

	assert_eq!(bark.spendable_balance().await, btc(2));
}

#[tokio::test]
async fn server_allows_claim_receive_for_valid_token_but_not_for_invalid_or_used() {
	let ctx = TestContext::new("lightningd/server_allows_claim_receive_for_valid_token_but_not_for_invalid_or_used").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server with anti-dos enabled and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).cfg(|cfg| {
		cfg.ln_receive_anti_dos_required = true;
	}).create().await;
	ctx.fund_captaind(&srv, btc(10)).await;

	// Add integration `single-use-board` token configuration for "captaind" with 1 open token count and a 60 seconds activity.
	let stdout = srv.integration_cmd(&["configure-token-type", "captaind", "single-use-board", "1", "100"]).await;
	let number = stdout.parse::<i64>().expect("Failed to convert stdout to i64");
	assert_ne!(number, 0);
	// Generate integration token of type single-use-board for "captaind" with a 60 seconds activity.
	let stdout = srv.integration_cmd(&["generate-token", "captaind", "single-use-board"]).await;
	let mut parts = stdout.split(' ');
	assert_eq!(parts.next().unwrap(), "Token:");
	let token = parts.next().unwrap().trim().to_string();

	// Start a bark and don't board anything
	let bark = Arc::new(ctx.bark_cli("bark1", &srv).funded(btc(3)).create().await);

	let invoice_info_1 = bark.bolt11_invoice(btc(1)).await;
	let invoice_info_2 = bark.bolt11_invoice(btc(1)).await;
	let invoice_1 = invoice_info_1.invoice.clone();
	let invoice_2 = invoice_info_2.invoice.clone();

	let _res = tokio::spawn(async move {
		tokio::join!(
			lightning.external.pay_bolt11(invoice_1),
			lightning.external.pay_bolt11(invoice_2),
		)
	});

	srv.wait_for_vtxopool(&ctx).await;

	// First try claim with invalid token
	let res = bark.try_lightning_receive_with_token(&invoice_info_1.invoice.clone(), "badtoken").await;
	assert!(res.is_err());
	assert_eq!(bark.spendable_balance_no_sync().await, btc(0));
	// Then claim with valid token
	let res = bark.try_lightning_receive_with_token(&invoice_info_1.invoice, &token).await;
	assert!(res.is_ok());
	assert_eq!(bark.spendable_balance_no_sync().await, btc(1));
	// Claiming with token that has already been used should fail
	let res = bark.try_lightning_receive_with_token(&invoice_info_2.invoice, &token).await;
	assert!(res.is_err());
	assert_eq!(bark.spendable_balance_no_sync().await, btc(1));
}

/// Test that concurrent lightning payment attempts for the same invoice are handled correctly.
///
/// This test spawns multiple concurrent tasks that all try to pay the same invoice
/// using the wallet client directly. The expected behavior is:
/// 1. Only one payment attempt should proceed
/// 2. All other concurrent attempts should fail immediately with "Payment already in progress"
/// 3. No orphaned state (locked VTXOs, pending movements) should remain after completion
///
/// This test verifies the fix for the race condition where multiple concurrent calls
/// could all pass the initial `get_lightning_send` check before any of them completed,
/// leading to orphaned wallet state.
#[tokio::test]
async fn concurrent_payment_attempts_same_invoice() {
	require_bark_version!(> "0.1.4");

	let ctx = TestContext::new("lightningd/concurrent_payment_attempts_same_invoice").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).create().await;

	// Bucket B — drives concurrent in-process payments via bark.client(),
	// and uses bark.maintain() to settle revoke state. Stays on BarkCli.
	// Start a bark with enough funds for multiple potential payments
	let onchain_amount = btc(10);
	let board_amount = btc(8);
	let bark = ctx.bark_cli("bark", &srv).funded(onchain_amount).create().await;

	bark.board_and_confirm_and_register(&ctx, board_amount).await;

	lightning.sync().await;

	// Create a payable invoice
	let invoice_amount = btc(1);
	let invoice = lightning.external.invoice(Some(invoice_amount), "race_test", "Race condition test").await;

	// Get the wallet client - we'll use this directly to trigger concurrent payments
	let wallet = Arc::new(bark.client().await);

	// Record initial state
	let initial_balance = bark.spendable_balance().await;
	let initial_vtxos = bark.vtxos().await;
	info!("Initial balance: {}, vtxos: {}", initial_balance, initial_vtxos.len());

	// Spawn multiple concurrent payment attempts
	const NUM_CONCURRENT: usize = 5;
	let mut handles = Vec::new();

	for i in 0..NUM_CONCURRENT {
		let wallet_clone = wallet.clone();
		let invoice_clone = invoice.clone();

		let handle = tokio::spawn(async move {
			info!("Task {} starting payment attempt", i);
			let result = wallet_clone.pay_lightning_invoice(invoice_clone, None, false).await;
			info!("Task {} result: {:?}", i, result.is_ok());
			(i, result)
		});
		handles.push(handle);
	}

	// Wait for all tasks to complete
	let mut results = Vec::new();
	for handle in handles {
		let (i, result) = handle.await.expect("task panicked");
		results.push((i, result));
	}

	// Count successes and failures
	let successes: Vec<_> = results.iter().filter(|(_, r)| r.is_ok()).collect();
	let failures: Vec<_> = results.iter().filter(|(_, r)| r.is_err()).collect();

	info!("Results: {} successes, {} failures", successes.len(), failures.len());

	// Exactly one should succeed
	assert_eq!(
		successes.len(), 1,
		"Expected exactly 1 successful payment, got {}. Results: {:?}",
		successes.len(),
		results.iter().map(|(i, r)| (i, r.is_ok())).collect::<Vec<_>>()
	);

	// The rest should fail with an appropriate error
	for (i, result) in &failures {
		let err = result.as_ref().unwrap_err();
		let err_str = err.to_string();
		info!("Task {} error: {}", i, err_str);

		// Acceptable errors:
		// - "already been paid" / "already in progress" - wallet caught duplicate early
		// - "htlc request failed" - server caught duplicate during cosign
		// - "UNIQUE constraint" - DB caught duplicate at insert
		// All of these indicate the duplicate was caught somewhere, which is acceptable.
		// The real problem would be if the payment succeeded twice or if we see state corruption.
		let acceptable = err_str.contains("already been paid") ||
			err_str.contains("already in progress") ||
			err_str.contains("UNIQUE constraint") ||
			err_str.contains("htlc request failed");

		assert!(
			acceptable,
			"Task {} got unexpected error: {}. Expected duplicate detection error.",
			i, err_str
		);
	}

	// Wait for the successful payment to complete by calling check_lightning_payment
	// which will wait for the payment to settle (or fail and get revoked)
	let bolt11 = Bolt11Invoice::from_str(&invoice).unwrap();
	let payment_hash = PaymentHash::from(&bolt11);
	let _ = wallet.check_lightning_payment(payment_hash, true).await;

	// Now run maintain to process any pending state
	bark.maintain().await;

	// Check final state - should have exactly one payment's worth deducted
	let final_balance = bark.spendable_balance().await;
	let final_vtxos = bark.vtxos().await;

	info!("Final balance: {}, vtxos: {}", final_balance, final_vtxos.len());

	// The balance should reflect exactly one payment (minus the invoice amount)
	// If there's orphaned state, we might see unexpected balance changes
	let expected_spent = invoice_amount;
	let actual_spent = initial_balance - final_balance;

	// Allow for some variance due to change VTXO handling, but it should be close
	assert!(
		actual_spent >= expected_spent && actual_spent <= expected_spent + sat(10_000),
		"Expected to spend ~{}, but spent {}. This may indicate orphaned state from failed concurrent payments.",
		expected_spent, actual_spent
	);

	// No VTXOs should be stuck in a locked state
	let locked_vtxos: Vec<_> = final_vtxos.iter()
		.filter(|v| matches!(v.state, VtxoStateInfo::Locked { .. }))
		.collect();

	assert!(
		locked_vtxos.is_empty(),
		"Found {} locked VTXOs after concurrent payment test - this indicates orphaned state: {:?}",
		locked_vtxos.len(), locked_vtxos
	);

	// Check that pending lightning send is zero (no orphaned pending payments)
	let balance = bark.offchain_balance().await;
	assert_eq!(
		balance.pending_lightning_send, btc(0),
		"pending_lightning_send should be 0 after payment completes, got {}. This may indicate orphaned payment state.",
		balance.pending_lightning_send
	);

	info!("Concurrent payment test completed");
}

/// Exhaust the Lightning receive claim retry budget and confirm the receive
/// is kept pending rather than auto-exited: a later claim retry or an
/// explicit exit attempt decides what happens next.
///
/// Stays on `bark_cli`: drives `lightning_receive_status` via the in-process
/// `bark::Wallet`, which has no barkd REST endpoint. The CLI also has no
/// autonomous per-tick claim loop, so the server sees exactly the budgeted
/// number of claim attempts (`retries + 1`).
#[tokio::test]
async fn bark_keeps_lightning_receive_pending_after_retry_budget_exhausted() {
	require_bark_version!(== "DIRTY");

	let ctx = TestContext::new("lightningd/keeps_pending_after_retry_budget_exhausted").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	let srv = ctx.captaind("srv").lightningd(&lightning.internal).funded(btc(10)).create().await;

	/// Counts and rejects every claim attempt so the retry budget is always
	/// exhausted.
	#[derive(Clone)]
	struct AlwaysFailClaim(Arc<AtomicUsize>);
	#[async_trait::async_trait]
	impl captaind::proxy::ArkRpcProxy for AlwaysFailClaim {
		async fn claim_lightning_receive(
			&self,
			_upstream: &mut ArkClient,
			_req: protos::ClaimLightningReceiveRequest,
		) -> Result<protos::ArkoorPackageCosignResponse, tonic::Status> {
			self.0.fetch_add(1, Ordering::Relaxed);
			Err(tonic::Status::internal("simulated transient claim failure"))
		}
	}

	let attempts = Arc::new(AtomicUsize::new(0));
	let proxy = srv.start_proxy_no_mailbox(AlwaysFailClaim(attempts.clone())).await;

	// Cap the retry budget so the test doesn't pay the full default backoff.
	let retries: u8 = 3;
	let bark = ctx.bark_cli("bark", &proxy.address).funded(btc(3)).cfg(move |cfg| {
		cfg.lightning_receive_claim_retries = retries;
	}).create().await;
	bark.board(btc(2)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	let invoice_info = bark.bolt11_invoice(btc(1)).await;

	let cloned_invoice = invoice_info.clone();
	tokio::spawn(async move {
		lightning.external.pay_bolt11(cloned_invoice.invoice).await;
	});

	bark.try_lightning_receive(&invoice_info.invoice).await
		.expect_err("claim should fail after retry budget is exhausted");

	assert_eq!(attempts.load(Ordering::Relaxed), usize::from(retries) + 1,
		"server should see one claim per attempt (initial + each retry)");

	// We no longer auto-exit when the budget runs out: the receive stays
	// pending so the claim can be retried later.
	assert!(bark.list_exits().await.is_empty(),
		"no exit should start without an explicit exit attempt");

	let invoice = Invoice::from_str(&invoice_info.invoice).unwrap();
	let receive = bark.client().await.lightning_receive_status(invoice.payment_hash()).await.unwrap()
		.expect("the lightning receive should still be pending");
	assert!(receive.preimage_revealed_at.is_some(),
		"preimage should have been revealed before the claim failed");
	assert!(receive.finished_at.is_none(), "the receive should not be finished");
}
