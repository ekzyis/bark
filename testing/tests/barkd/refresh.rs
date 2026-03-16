
use ark_testing::{btc, sat, TestContext};
use ark_testing::constants::BOARD_CONFIRMATIONS;
use ark_testing::daemon::barkd::Barkd;

/// Wait for the barkd daemon to finish processing all pending rounds.
///
/// The barkd REST refresh endpoints return immediately after registering for
/// the round. The daemon processes the round protocol asynchronously, so we
/// need to poll until all pending rounds are resolved.
///
/// Blocks are generated on each iteration because `trigger_round` returns
/// before the round completes (fire-and-forget). The round tx may not have
/// been broadcast when the caller's `generate_blocks` ran, so we keep mining
/// here until the tx is confirmed with enough depth.
async fn wait_for_rounds_complete(ctx: &TestContext, barkd: &Barkd) {
	for _ in 0..30 {
		barkd.sync().await;
		let pending = barkd.pending_rounds().await;
		if pending.is_empty() {
			return;
		}
		ctx.generate_blocks(1).await;
	}
	panic!("barkd pending rounds did not complete within timeout");
}

/// Verify that `POST /wallet/refresh/all` refreshes all VTXOs into a new round.
#[tokio::test]
async fn refresh_all_barkd() {
	let ctx = TestContext::new("barkd/refresh_all_barkd").await;

	let srv = ctx.new_captaind_with_funds("server", None, btc(10)).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	ctx.fund_barkd(&barkd, sat(100_000)).await;
	barkd.board_all().await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	let balance_before = barkd.bark_balance().await;
	assert!(balance_before.spendable > sat(0));

	// Refresh must happen concurrently with a round trigger.
	let (_round_info, _) = tokio::join!(
		barkd.refresh_all(),
		srv.trigger_round(),
	);

	wait_for_rounds_complete(&ctx, &barkd).await;

	let balance_after = barkd.bark_balance().await;
	// Balance should be close to original (may lose minor round fees).
	assert!(balance_after.spendable > sat(0), "balance should still be positive after refresh");
	assert!(
		balance_after.spendable <= balance_before.spendable,
		"balance should not increase after refresh",
	);
}

/// Verify that `POST /wallet/refresh/vtxos` refreshes only the specified VTXO.
#[tokio::test]
async fn refresh_vtxos_barkd() {
	let ctx = TestContext::new("barkd/refresh_vtxos_barkd").await;

	let srv = ctx.new_captaind_with_funds("server", None, btc(10)).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	// Create two VTXOs via two separate boards.
	ctx.fund_barkd(&barkd, sat(200_000)).await;
	barkd.board_amount(sat(80_000)).await;
	barkd.board_amount(sat(80_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	barkd.sync().await;
	let vtxos_before = barkd.vtxos(None).await;
	assert_eq!(vtxos_before.len(), 2, "should have two VTXOs after two boards");

	// Refresh only the first VTXO.
	let target_id = vtxos_before[0].id.to_string();
	tokio::join!(
		barkd.refresh_vtxos(vec![target_id]),
		srv.trigger_round(),
	);

	wait_for_rounds_complete(&ctx, &barkd).await;

	let vtxos_after = barkd.vtxos(None).await;
	// One old VTXO remains unchanged, the refreshed one produced a new one.
	assert_eq!(vtxos_after.len(), 2, "should still have exactly two spendable VTXOs");
}

/// Verify that `POST /wallet/refresh/counterparty` refreshes received arkoor VTXOs.
#[tokio::test]
async fn refresh_counterparty_barkd() {
	let ctx = TestContext::new("barkd/refresh_counterparty_barkd").await;

	let srv = ctx.new_captaind_with_funds("server", None, btc(10)).await;
	let sender = ctx.new_barkd("sender", &srv).await;
	let receiver = ctx.new_barkd("receiver", &srv).await;

	// Fund sender, board, confirm.
	ctx.fund_barkd(&sender, sat(200_000)).await;
	sender.board_all().await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	sender.sync().await;

	// Send arkoor to receiver to create a counterparty VTXO.
	let recv_addr = receiver.address().await;
	sender.send(&recv_addr.address, sat(50_000)).await;

	let recv_balance_before = receiver.bark_balance().await;
	assert_eq!(recv_balance_before.spendable, sat(50_000));

	// Refresh only counterparty VTXOs.
	tokio::join!(
		receiver.refresh_counterparty(),
		srv.trigger_round(),
	);

	wait_for_rounds_complete(&ctx, &receiver).await;

	let recv_balance_after = receiver.bark_balance().await;
	// Balance should be roughly the same (minus fees).
	assert!(
		recv_balance_after.spendable > sat(0),
		"receiver should still have funds after counterparty refresh",
	);
	assert!(
		recv_balance_after.spendable <= recv_balance_before.spendable,
		"balance should not increase after refresh (was {}, now {})",
		recv_balance_before.spendable, recv_balance_after.spendable,
	);
}
