
use ark_testing::{btc, sat, TestContext};
use ark_testing::constants::{BOARD_CONFIRMATIONS, ROUND_CONFIRMATIONS};

use ark_testing::wait::{
	wait_for_boards_synced, wait_for_onchain_balance,
	wait_for_rounds_complete, wait_for_vtxos_count,
};

/// Verify `POST /wallet/refresh/all` rolls every spendable VTXO into a new
/// round-issued VTXO with a fresh id and an extended expiry.
#[tokio::test]
async fn refresh_all_barkd() {
	let ctx = TestContext::new("barkd/refresh_all_barkd").await;

	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let barkd = ctx.barkd("barkd1", &srv).boarded(sat(500_000)).create().await;

	let vtxos_before = barkd.vtxos(None).await;
	assert_eq!(vtxos_before.len(), 1, "should have one board VTXO before refresh");
	let id_before = vtxos_before[0].id.to_string();
	let expiry_before = vtxos_before[0].expiry_height;

	tokio::join!(barkd.refresh_all(), srv.trigger_round());
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;
	wait_for_rounds_complete(&ctx, &barkd).await;

	let vtxos_after = barkd.vtxos(None).await;
	assert_eq!(vtxos_after.len(), 1, "should still have exactly one VTXO after refresh");
	assert_ne!(
		vtxos_after[0].id.to_string(), id_before,
		"VTXO id should change after refresh",
	);
	assert!(
		vtxos_after[0].expiry_height > expiry_before,
		"expiry_height should increase after refresh ({} -> {})",
		expiry_before, vtxos_after[0].expiry_height,
	);

	let balance = barkd.bark_balance().await;
	assert!(balance.spendable > sat(0), "spendable balance should be positive after refresh");
}

/// Verify `POST /wallet/refresh/vtxos` refreshes only the requested VTXO and
/// leaves the rest of the wallet untouched.
#[tokio::test]
async fn refresh_vtxos_barkd() {
	let ctx = TestContext::new("barkd/refresh_vtxos_barkd").await;

	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let barkd = ctx.barkd("barkd1", &srv).funded(sat(500_000)).create().await;

	wait_for_onchain_balance(&barkd, sat(500_000)).await;
	barkd.board_amount(sat(200_000)).await;
	barkd.board_amount(sat(200_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	wait_for_boards_synced(&barkd).await;

	let vtxos_before = barkd.vtxos(None).await;
	assert_eq!(vtxos_before.len(), 2, "should have two board VTXOs before refresh");

	let target_id = vtxos_before[0].id.to_string();
	let other_id = vtxos_before[1].id.to_string();
	let other_expiry = vtxos_before[1].expiry_height;

	tokio::join!(
		barkd.refresh_vtxos(vec![target_id.clone()]),
		srv.trigger_round(),
	);
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;
	wait_for_rounds_complete(&ctx, &barkd).await;

	let vtxos_after = barkd.vtxos(None).await;
	assert_eq!(vtxos_after.len(), 2, "should still have two VTXOs after partial refresh");

	let kept = vtxos_after.iter().find(|v| v.id.to_string() == other_id)
		.expect("the non-refreshed VTXO should still be present with its original id");
	assert_eq!(
		kept.expiry_height, other_expiry,
		"untouched VTXO's expiry_height must not change",
	);

	assert!(
		!vtxos_after.iter().any(|v| v.id.to_string() == target_id),
		"the refreshed VTXO id {} should no longer be present", target_id,
	);
}

/// Verify `POST /wallet/refresh/counterparty` rolls only counterparty
/// (arkoor-received) VTXOs into a new round and leaves self-issued VTXOs
/// (board, in-round) untouched.
#[tokio::test]
async fn refresh_counterparty_barkd() {
	let ctx = TestContext::new("barkd/refresh_counterparty_barkd").await;

	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let barkd1 = ctx.barkd("barkd1", &srv).funded(sat(1_000_000)).create().await;
	let barkd2 = ctx.barkd("barkd2", &srv).funded(sat(1_000_000)).create().await;

	wait_for_onchain_balance(&barkd1, sat(1_000_000)).await;
	wait_for_onchain_balance(&barkd2, sat(1_000_000)).await;

	// barkd1: board + refresh so it owns one in-round VTXO.
	barkd1.board_amount(sat(500_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	wait_for_boards_synced(&barkd1).await;
	tokio::join!(barkd1.refresh_all(), srv.trigger_round());
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;
	wait_for_rounds_complete(&ctx, &barkd1).await;

	// barkd1: a second board, never refreshed — stays a board VTXO.
	barkd1.board_amount(sat(200_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	wait_for_boards_synced(&barkd1).await;

	// barkd2: board + refresh so it has a spendable VTXO to send arkoor.
	barkd2.board_amount(sat(500_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	wait_for_boards_synced(&barkd2).await;
	tokio::join!(barkd2.refresh_all(), srv.trigger_round());
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;
	wait_for_rounds_complete(&ctx, &barkd2).await;

	// barkd2 sends an arkoor payment to barkd1.
	let barkd1_addr = barkd1.ark_address().await;
	barkd2.try_send(barkd1_addr, Some(sat(330_000)), None).await
		.expect("barkd2 try_send to barkd1 should succeed");

	// barkd1 now holds 3 VTXOs: one in-round, one board, one arkoor.
	wait_for_vtxos_count(&barkd1, 3).await;

	let vtxos_before = barkd1.vtxos(None).await;
	assert_eq!(vtxos_before.len(), 3, "barkd1 should have 3 VTXOs before refresh_counterparty");

	// The arkoor VTXO is the only one with amount 330_000.
	let arkoor = vtxos_before.iter().find(|v| v.amount == sat(330_000))
		.expect("should have a 330_000-sat arkoor VTXO");
	let arkoor_id = arkoor.id.to_string();
	let other_ids: Vec<String> = vtxos_before.iter()
		.filter(|v| v.id.to_string() != arkoor_id)
		.map(|v| v.id.to_string())
		.collect();
	assert_eq!(other_ids.len(), 2, "should have exactly two non-counterparty VTXOs");

	let (result, _) = tokio::join!(
		barkd1.try_refresh_counterparty(),
		srv.trigger_round(),
	);
	result.expect("refresh_counterparty should succeed");
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;
	wait_for_rounds_complete(&ctx, &barkd1).await;

	let vtxos_after = barkd1.vtxos(None).await;
	assert_eq!(vtxos_after.len(), 3, "barkd1 should still have 3 VTXOs after refresh_counterparty");

	assert!(
		!vtxos_after.iter().any(|v| v.id.to_string() == arkoor_id),
		"arkoor VTXO id {} should change after refresh_counterparty", arkoor_id,
	);
	for id in &other_ids {
		assert!(
			vtxos_after.iter().any(|v| v.id.to_string() == *id),
			"non-counterparty VTXO {} should still be present after refresh_counterparty", id,
		);
	}
}
