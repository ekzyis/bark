
use bitcoin::Amount;

use ark_testing::{btc, sat, TestContext};
use ark_testing::constants::BOARD_CONFIRMATIONS;

/// Verify that `POST /wallet/offboard/all` moves all Ark funds back on-chain.
#[tokio::test]
async fn offboard_all_barkd() {
	let ctx = TestContext::new("barkd/offboard_all_barkd").await;

	let srv = ctx.new_captaind_with_funds("server", None, btc(10)).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	ctx.fund_barkd(&barkd, sat(100_000)).await;
	barkd.board_all().await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	let balance_before = barkd.bark_balance().await;
	assert!(balance_before.spendable > sat(0));

	let onchain_addr = barkd.onchain_address().await;
	let addr_str = onchain_addr.to_string();
	tokio::join!(
		barkd.offboard_all(Some(&addr_str)),
		srv.trigger_round(),
	);

	ctx.generate_blocks(1).await;

	let balance_after = barkd.bark_balance().await;
	assert_eq!(balance_after.spendable, Amount::ZERO, "ark balance should be zero after offboard");

	let onchain_balance = barkd.onchain_balance().await;
	assert!(onchain_balance > sat(0), "on-chain wallet should have received funds");
}

/// Verify that `POST /wallet/offboard/vtxos` offboards only the specified VTXO.
#[tokio::test]
async fn offboard_vtxos_barkd() {
	let ctx = TestContext::new("barkd/offboard_vtxos_barkd").await;

	let srv = ctx.new_captaind_with_funds("server", None, btc(10)).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	// Create two VTXOs.
	ctx.fund_barkd(&barkd, sat(200_000)).await;
	barkd.board_amount(sat(80_000)).await;
	barkd.board_amount(sat(80_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	barkd.sync().await;
	let vtxos = barkd.vtxos(None).await;
	assert_eq!(vtxos.len(), 2, "should have two VTXOs");

	let target_id = vtxos[0].id.to_string();
	let other_amount = vtxos[1].amount;

	let onchain_addr = barkd.onchain_address().await;
	let addr_str = onchain_addr.to_string();
	tokio::join!(
		barkd.offboard_vtxos(Some(&addr_str), vec![target_id]),
		srv.trigger_round(),
	);

	ctx.generate_blocks(1).await;

	// Only one VTXO should remain.
	barkd.sync().await;
	let vtxos_after = barkd.vtxos(None).await;
	assert_eq!(vtxos_after.len(), 1, "should have one VTXO remaining");
	assert_eq!(vtxos_after[0].amount, other_amount, "remaining VTXO should be the untouched one");
}

/// Verify that `POST /wallet/send-onchain` sends a specific amount from Ark to on-chain.
#[tokio::test]
async fn send_onchain_from_ark_barkd() {
	let ctx = TestContext::new("barkd/send_onchain_from_ark_barkd").await;

	let srv = ctx.new_captaind_with_funds("server", None, btc(10)).await;
	let sender = ctx.new_barkd("sender", &srv).await;
	let receiver = ctx.new_barkd("receiver", &srv).await;

	ctx.fund_barkd(&sender, sat(200_000)).await;
	sender.board_all().await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	sender.sync().await;

	let recv_addr = receiver.onchain_address().await;
	let send_amount = sat(50_000);

	sender.send_onchain(&recv_addr.to_string(), send_amount).await;
	ctx.generate_blocks(1).await;

	let recv_balance = receiver.onchain_balance().await;
	assert_eq!(recv_balance, send_amount, "receiver should have received the sent amount on-chain");
}
