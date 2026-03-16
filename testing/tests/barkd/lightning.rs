
use std::time::Duration;

use ark_testing::{btc, sat, TestContext};
use ark_testing::constants::BOARD_CONFIRMATIONS;

/// Verify that `POST /lightning/receives/invoice` generates a bolt11 invoice and
/// the status tracking endpoints return consistent data.
#[tokio::test]
async fn lightning_invoice_and_status_barkd() {
	let ctx = TestContext::new("barkd/lightning_invoice_and_status_barkd").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;
	let srv = ctx.new_captaind_with_funds("server", Some(&lightning.receiver), btc(10)).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	// Fund and board so the wallet has an Ark VTXO (required for invoice generation).
	ctx.fund_barkd(&barkd, sat(500_000)).await;
	barkd.board_all().await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	barkd.sync().await;

	let invoice_info = barkd.generate_invoice(sat(50_000)).await;
	assert!(!invoice_info.invoice.is_empty(), "invoice string should not be empty");

	// List receives should show one pending entry.
	let receives = barkd.list_receive_statuses().await;
	assert_eq!(receives.len(), 1, "should have one pending receive");
	assert_eq!(receives[0].invoice, invoice_info.invoice);
	assert!(receives[0].finished_at.is_none(), "receive should not be finished yet");

	// Query by invoice string.
	let status = barkd.get_receive_status(&invoice_info.invoice).await;
	assert_eq!(status.invoice, invoice_info.invoice);
}

/// Verify that a Lightning payment from an external node is received by barkd
/// and reflected in the wallet balance.
#[tokio::test]
async fn lightning_receive_barkd() {
	let ctx = TestContext::new("barkd/lightning_receive_barkd").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;
	let srv = ctx.new_captaind_with_funds("server", Some(&lightning.receiver), btc(10)).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	ctx.fund_barkd(&barkd, sat(500_000)).await;
	barkd.board_all().await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	barkd.sync().await;

	let balance_before = barkd.bark_balance().await;

	let pay_amount = sat(50_000);
	let invoice_info = barkd.generate_invoice(pay_amount).await;

	// Pay from the external LN sender node.
	let invoice_str = invoice_info.invoice.clone();
	let pay_handle = tokio::spawn(async move {
		lightning.sender.pay_bolt11(invoice_str).await;
	});

	srv.wait_for_vtxopool(&ctx).await;

	// barkd syncs lightning automatically; poll until the receive finishes.
	for _ in 0..30 {
		barkd.sync().await;
		let status = barkd.get_receive_status(&invoice_info.invoice).await;
		if status.finished_at.is_some() {
			break;
		}
		tokio::time::sleep(Duration::from_millis(500)).await;
	}

	pay_handle.await.expect("LN payment should succeed");

	let balance_after = barkd.bark_balance().await;
	assert!(
		balance_after.spendable > balance_before.spendable,
		"balance should increase after receiving lightning payment",
	);
}

/// Verify that `POST /lightning/pay` pays a bolt11 invoice from an external node.
#[tokio::test]
async fn lightning_pay_barkd() {
	let ctx = TestContext::new("barkd/lightning_pay_barkd").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;
	lightning.sync().await;

	// For paying, captaind needs to be linked to the sender LN node.
	let srv = ctx.new_captaind_with_funds("server", Some(&lightning.sender), btc(10)).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	ctx.fund_barkd(&barkd, btc(3)).await;
	barkd.board_all().await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	barkd.sync().await;

	let balance_before = barkd.bark_balance().await;

	let pay_amount = sat(100_000);
	let invoice = lightning.receiver.invoice(Some(pay_amount), "test_pay", "barkd pay test").await;

	barkd.lightning_pay(&invoice, None).await;

	let balance_after = barkd.bark_balance().await;
	assert!(
		balance_after.spendable < balance_before.spendable,
		"balance should decrease after paying lightning invoice",
	);
}
