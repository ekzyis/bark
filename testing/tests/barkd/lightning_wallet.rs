
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicI8, AtomicUsize, Ordering};
use std::time::Duration;

use ark::VtxoId;
use ark::lightning::{Invoice, PaymentHash, Preimage};
use ark::vtxo::VtxoPolicyKind;
use ark_testing::context::LightningPaymentSetup;
use bark::lightning_invoice::Bolt11Invoice;
use bark_json::exit::ExitState;
use bark_json::movements::{MovementDestination, MovementStatus, PaymentMethod};
use bark_json::primitives::VtxoStateInfo;
use log::{info, trace};

use ark_testing::{Captaind, Lightningd, TestContext, btc, lightning_test, require_bark_version, sat};
use ark_testing::constants::{BOARD_CONFIRMATIONS, ROUND_CONFIRMATIONS};
use ark_testing::daemon::captaind::{self, ArkClient};
use ark_testing::util::FutureExt;
use bitcoin_ext::P2TR_DUST_SAT;
use bitcoin_ext::rpc::BitcoinRpcExt;
use server_rpc::protos::{self, lightning_payment_status};

/// All the send test can be checked on only inter-lightning topolgy, receive test will be run on both topologies so Ark-to-Ark is not covered twice.

#[tokio::test]
async fn bark_pay_ln_succeeds() {
	let ctx = TestContext::new("lightningd/bark_pay_ln_succeeds").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).create().await;

	// Start a bark and create a VTXO
	let onchain_amount = btc(7);
	let board_amount = btc(5);
	let bark_1 = ctx.bark("bark-1", &srv).funded(onchain_amount).create().await;

	bark_1.board_and_confirm_and_register(&ctx, board_amount).await;

	lightning.sync().await;

	{
		// Create a payable invoice
		let invoice_amount = btc(2);
		let invoice = lightning.external.invoice(Some(invoice_amount), "test_payment", "A test payment").await;

		assert_eq!(bark_1.spendable_balance().await, board_amount);
		bark_1.pay_lightning_wait(invoice, None).await;
		assert_eq!(bark_1.spendable_balance().await, btc(3));
	}

	{
		// Test invoice without amount, reusing previous change output
		let invoice_amount = btc(1);
		let invoice = lightning.external.invoice(None, "test_payment2", "A test payment").await;
		bark_1.pay_lightning_wait(invoice, Some(invoice_amount)).await;
		assert_eq!(bark_1.spendable_balance().await, btc(2));
	}

	{
		// Test invoice with msat amount
		let invoice = lightning.external.invoice_msat(330300, "test_payment3", "msat").await;
		bark_1.pay_lightning_wait(invoice, None).await;
		assert_eq!(bark_1.spendable_balance().await, btc(2) - sat(331));
	}

	assert_eq!(bark_1.offchain_balance().await.pending_lightning_send, btc(0), "pending lightning send should be reset after payment");
	let vtxos = bark_1.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");
}

#[tokio::test]
async fn bark_pay_ln_with_multiple_inputs() {
	let ctx = TestContext::new("lightningd/bark_pay_ln_with_multiple_inputs").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).funded(btc(10)).create().await;

	// Start a bark and create a VTXO
	let bark_1 = ctx.bark("bark-1", &srv).funded(btc(10)).create().await;
	let bark_2 = ctx.bark("bark-2", &srv).funded(btc(10)).create().await;

	bark_1.board(btc(1)).await;
	bark_2.board(btc(2)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ctx.refresh_all(&srv, &[&bark_1]).await;
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;
	bark_1.board(btc(1)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	// Wait for bark_2's daemon to ingest its 2-BTC board before sending,
	// and for bark_1's daemon to register the second 1-BTC board so that
	// after the arkoor receive bark_1 ends up with all three pieces.
	ark_testing::wait::wait_for_boards_synced(bark_1.barkd()).await;
	ark_testing::wait::wait_for_boards_synced(bark_2.barkd()).await;
	bark_2.send_oor(bark_1.address().await, btc(1)).await;
	ark_testing::wait::wait_for_spendable_balance(bark_1.barkd(), btc(3)).await;

	let expected_balance = btc(3);
	assert_eq!(bark_1.spendable_balance().await, expected_balance, "bark should have 3BTC spendable offchain");

	lightning.sync().await;

	let invoice = lightning.external.invoice(Some(expected_balance - sat(10_000)), "test_payment", "A test payment").await.clone();
	bark_1.pay_lightning_wait(invoice.clone(), None).await;

	assert_eq!(bark_1.offchain_balance().await.pending_lightning_send, btc(0), "pending lightning send should be reset after payment");
	let vtxos = bark_1.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");
}


#[tokio::test]
async fn bark_pay_invoice_twice() {
	let ctx = TestContext::new("lightningd/bark_pay_invoice_twice").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).create().await;

	// Start a bark and create a VTXO
	let bark_1 = ctx.bark("bark-1", &srv).funded(btc(7)).create().await;

	bark_1.board_and_confirm_and_register(&ctx, btc(5)).await;

	// Create a payable invoice
	let invoice_amount = btc(2);
	let invoice = lightning.external.invoice(Some(invoice_amount), "test_payment", "A test payment").await;

	lightning.sync().await;

	bark_1.pay_lightning_wait(invoice.clone(), None).await;

	let res = bark_1.try_pay_lightning(invoice, None, false).await;
	let err = res.unwrap_err();
	let err_str = format!("{:#}", err);
	assert!(err_str.contains("Invoice has already been paid"), "actual error: {}", err_str);

	assert_eq!(bark_1.offchain_balance().await.pending_lightning_send, btc(0), "pending lightning send should be reset after payment");
	let vtxos = bark_1.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");
}

#[tokio::test]
async fn another_bark_pays_invoice_after_first() {
	let ctx = TestContext::new("lightningd/another_bark_pays_invoice_after_first").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).create().await;

	// Start a bark and create a VTXO
	let bark_1 = ctx.bark("bark-1", &srv).funded(btc(4)).create().await;
	let bark_2 = ctx.bark("bark-2", &srv).funded(btc(4)).create().await;

	bark_1.board_and_confirm_and_register(&ctx, btc(3)).await;
	bark_2.board_and_confirm_and_register(&ctx, btc(3)).await;

	// Create a payable invoice
	let invoice_amount = btc(2);
	let invoice = lightning.external.invoice(Some(invoice_amount), "test_payment", "A test payment").await;

	lightning.sync().await;

	bark_1.pay_lightning_wait(invoice.clone(), None).await;

	let res = bark_2.try_pay_lightning(invoice, None, true).await;
	let err_str = format!("{:#}", res.unwrap_err());
	assert!(err_str.contains("invoice has already been paid"), "actual error: {}", err_str);

	assert_eq!(bark_2.offchain_balance().await.pending_lightning_send, btc(0), "pending lightning send should be reset after payment");
	let vtxos = bark_2.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");
}


#[tokio::test]
async fn two_barks_try_to_pay_same_invoice() {
	let ctx = TestContext::new("lightningd/two_barks_try_to_pay_same_invoice").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).create().await;

	// Start a bark and create a VTXO
	let bark_1 = ctx.bark("bark-1", &srv).funded(btc(4)).create().await;
	let bark_2 = ctx.bark("bark-2", &srv).funded(btc(4)).create().await;
	let bark_receiver = ctx.bark("bark-receiver", &srv).funded(btc(2)).create().await;

	bark_1.board_and_confirm_and_register(&ctx, btc(3)).await;
	bark_2.board_and_confirm_and_register(&ctx, btc(3)).await;
	bark_receiver.board_and_confirm_and_register(&ctx, btc(1)).await;

	// Create a payable invoice
	let invoice_amount = btc(2);
	let invoice = bark_receiver.bolt11_invoice(invoice_amount).await;

	lightning.sync().await;

	// Will initiate, but not wait for payment to settle.
	bark_1.pay_lightning(invoice.invoice.clone(), None).await;

	let res = bark_2.try_pay_lightning(invoice.invoice, None, true).await;
	let err_str = format!("{:#}", res.unwrap_err());
	assert!(err_str.contains("payment already in progress"), "actual error: {}", err_str);

	assert_eq!(bark_2.offchain_balance().await.pending_lightning_send, btc(0), "pending lightning send should not have changed");
	let vtxos = bark_2.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");
}

#[tokio::test]
async fn bark_pay_ln_fails_then_succeeds() {
	let ctx = TestContext::new("lightningd/bark_pay_ln_fails_then_succeeds").await;

	let lightning = ctx.new_lightning_setup_no_channel("lightningd").await;

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).funded(btc(10)).create().await;
	srv.wait_for_vtxopool(&ctx).await;

	// Start a bark and create a VTXO
	let onchain_amount = btc(3);
	let board_amount = btc(2);
	let bark = ctx.bark("bark", &srv).funded(onchain_amount).create().await;

	// Board funds into the Ark
	bark.board(board_amount).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ark_testing::wait::wait_for_boards_synced(bark.barkd()).await;
	let board_vtxo = bark.vtxos().await.into_iter().next().unwrap().id;

	// Create a payable invoice
	let invoice_amount = btc(0.5);
	let invoice = lightning.external.invoice(Some(invoice_amount), "test_payment", "A test payment").await;

	// Try send coins through lightning
	assert_eq!(bark.spendable_balance().await, board_amount);
	bark.pay_lightning_wait(invoice.clone(), None).await;

	let vtxos = bark.vtxos().await;
	assert!(!vtxos.iter().any(|v| v.id == board_vtxo), "board vtxo not spent");
	assert_eq!(vtxos.len(), 2,
		"user should get 2 VTXOs, change and revocation one, got: {:?}", vtxos,
	);
	assert!(
		vtxos.iter().any(|v| v.amount == (board_amount - invoice_amount)),
		"user should get a change VTXO of 1btc, got: {:?}", vtxos,
	);

	assert!(
		vtxos.iter().any(|v| v.amount == invoice_amount),
		"user should get a revocation arkoor of payment_amount + forwarding fee, got: {:?}", vtxos,
	);

	assert_eq!(bark.offchain_balance().await.pending_lightning_send, btc(0), "pending lightning send should be reset after payment");
	let vtxos = bark.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");

	// Now if we create a channel and try pay the same invoice again, the payment should succeed.
	// This tests if we're able to retry payments to invoices that are safe to retry.
	lightning.open_channel(&ctx, btc(2)).await;

	trace!("Retrying send to same invoice after channel exists");
	// Try send coins through lightning again with the same invoice
	bark.pay_lightning_wait(invoice, None).await;
	assert_eq!(bark.spendable_balance().await, board_amount - invoice_amount);

	assert_eq!(bark.offchain_balance().await.pending_lightning_send, btc(0), "pending lightning send should be reset after payment");
	let vtxos = bark.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");
}

#[tokio::test]
async fn bark_refresh_ln_change_vtxo() {
	let ctx = TestContext::new("lightningd/bark_refresh_ln_change_vtxo").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).funded(btc(10)).create().await;

	// Start a bark and create a VTXO
	let onchain_amount = btc(7);
	let board_amount = btc(5);
	let bark_1 = ctx.bark("bark-1", &srv).funded(onchain_amount).create().await;

	bark_1.board(board_amount).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ark_testing::wait::wait_for_boards_synced(bark_1.barkd()).await;

	// Create a payable invoice
	let invoice_amount = btc(2);
	let invoice = lightning.external.invoice(Some(invoice_amount), "test_payment", "A test payment").await;

	lightning.sync().await;

	assert_eq!(bark_1.spendable_balance().await, board_amount);
	bark_1.pay_lightning(invoice, None).await;
	assert_eq!(bark_1.spendable_balance().await, btc(3));

	ctx.refresh_all(&srv, &[&bark_1]).await;
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;
	let vtxos = bark_1.vtxos().await;
	assert_eq!(vtxos.len(), 1, "there should be only one vtxo after refresh {:?}", vtxos);
	assert_eq!(vtxos[0].amount, btc(3));

	assert_eq!(bark_1.offchain_balance().await.pending_lightning_send, btc(0), "pending lightning send should be reset after payment");
	let vtxos = bark_1.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");
}

#[tokio::test]
async fn bark_refresh_payment_revocation() {
	let ctx = TestContext::new("lightningd/bark_refresh_payment_revocation").await;

	let lightning = ctx.new_lightning_setup_no_channel("lightningd").await;

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).funded(btc(10)).create().await;

	// Start a bark and create a VTXO
	let onchain_amount = btc(3);
	let board_amount = btc(2);
	let bark_1 = ctx.bark("bark-1", &srv).funded(onchain_amount).create().await;

	// Board funds into the Ark
	bark_1.board(board_amount).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ark_testing::wait::wait_for_boards_synced(bark_1.barkd()).await;

	// Create a payable invoice
	let invoice_amount = btc(1);
	let invoice = lightning.external.invoice(Some(invoice_amount), "test_payment", "A test payment").await;

	// Try send coins through lightning
	assert_eq!(bark_1.spendable_balance().await, board_amount);
	bark_1.pay_lightning_wait(invoice, None).await;

	ctx.refresh_all(&srv, &[&bark_1]).await;
	ctx.generate_blocks(srv.config().htlc_send_expiry_delta as u32 + 6).await;
	let vtxos = bark_1.vtxos().await;
	assert_eq!(vtxos.len(), 1, "there should be only one vtxo after refresh {:?}", vtxos);
	assert_eq!(vtxos[0].amount, btc(2));

	assert_eq!(bark_1.offchain_balance().await.pending_lightning_send, btc(0), "pending lightning send should be reset after payment");
	let vtxos = bark_1.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");
}

#[tokio::test]
async fn bark_allows_sending_dust_bolt11_payment() {
	let ctx = TestContext::new("lightningd/bark_allows_sending_dust_bolt11_payment").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).create().await;

	// Start a bark and create a VTXO
	let onchain_amount = btc(7);
	let board_amount = btc(5);
	let bark_1 = ctx.bark("bark-1", &srv).funded(onchain_amount).create().await;

	bark_1.board_and_confirm_and_register(&ctx, board_amount).await;

	{
		// Invoice with amount
		let invoice = lightning.external.invoice(Some(sat(P2TR_DUST_SAT - 1)), "test_payment", "A test payment").await;
		bark_1.try_pay_lightning(invoice, None, false).await.unwrap();
	}

	{
		// Invoice with no amount
		let invoice = lightning.external.invoice(None, "test_payment2", "A test payment").await;
		bark_1.try_pay_lightning(invoice, Some(sat(P2TR_DUST_SAT - 1)), false).await.unwrap();
	}
}

#[tokio::test]
async fn bark_can_send_full_balance_on_lightning() {
	let ctx = TestContext::new("lightningd/bark_can_send_full_balance_on_lightning").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).create().await;

	// Start a bark and create a VTXO
	let onchain_amount = btc(2);
	let board_amount = btc(1);
	let bark_1 = ctx.bark("bark-1", &srv).funded(onchain_amount).create().await;

	bark_1.board_and_confirm_and_register(&ctx, board_amount).await;

	lightning.sync().await;

	let invoice = lightning.external.invoice(Some(board_amount), "test_payment2", "A test payment").await;
	bark_1.pay_lightning_wait(invoice, None).await;

	let balance = bark_1.offchain_balance().await;
	assert_eq!(balance.spendable, btc(0));
	assert_eq!(balance.pending_lightning_send, btc(0), "pending lightning send should be reset after payment");
	let vtxos = bark_1.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");
}

async fn bark_can_receive_lightning(
	ctx: &TestContext,
	_lightning: &LightningPaymentSetup,
	srv: &Captaind,
	pay: impl AsyncFn(String),
) {
	srv.wait_for_vtxopool(&ctx).await;

	// Start a bark and create a VTXO to be able to board
	let bark = Arc::new(ctx.bark("bark", srv).funded(btc(3)).create().await);
	let board_amount = btc(2);
	bark.board_and_confirm_and_register(&ctx, board_amount).await;

	let pay_amount = btc(1);
	let description = "coffee for Alice";
	let invoice_info = bark.bolt11_invoice(pay_amount).await;
	let invoice = Invoice::from_str(&invoice_info.invoice).unwrap();
	let _ = bark.lightning_receive_status(&invoice).await.unwrap();

	let receives = bark.list_lightning_receives().await;
	assert_eq!(receives.len(), 1);
	assert_eq!(receives[0].invoice.to_string(), invoice_info.invoice);
	assert!(receives[0].preimage_revealed_at.is_none());

	tokio::join!(
		pay(invoice_info.invoice.clone()),
		bark.lightning_receive(&invoice_info.invoice).wait_millis(10_000),
	);

	let vtxos = bark.vtxos().await;
	let board_vtxo = vtxos.iter().find(|v| v.amount == board_amount).unwrap();
	let ln_receive_vtxo = vtxos.iter().find(|v| v.amount == pay_amount).unwrap();

	let [board_mvt, ln_receive_mvt] = bark.history().await
		.try_into().expect("should have 2 movements");

	// Check the board movement
	assert_eq!(board_mvt.status, MovementStatus::Successful);
	assert_eq!(board_mvt.subsystem.name, "bark.board");
	assert_eq!(board_mvt.subsystem.kind, "board");
	assert_eq!(board_mvt.intended_balance, board_amount.to_signed().unwrap());
	assert_eq!(board_mvt.effective_balance, board_amount.to_signed().unwrap());
	assert_eq!(board_mvt.offchain_fee, sat(0));
	assert_eq!(board_mvt.sent_to.len(), 0);
	assert_eq!(board_mvt.received_on.len(), 0);
	assert_eq!(board_mvt.input_vtxos.len(), 0);
	assert_eq!(board_mvt.output_vtxos.len(), 1);
	assert_eq!(board_mvt.output_vtxos, vec![board_vtxo.id]);
	assert_eq!(board_mvt.exited_vtxos.len(), 0);
	assert_eq!(board_mvt.time.completed_at.is_some(), true);

	assert_eq!(board_mvt.metadata.is_some(), true);
	let metadata = board_mvt.metadata.as_ref().unwrap();
	assert!(metadata.get("onchain_fee_sat").is_some());
	assert!(metadata.get("chain_anchor").is_some());

	// Check the receive movement
	assert_eq!(ln_receive_mvt.status, MovementStatus::Successful);
	assert_eq!(ln_receive_mvt.subsystem.name, "bark.lightning_receive");
	assert_eq!(ln_receive_mvt.subsystem.kind, "receive");
	assert_eq!(ln_receive_mvt.intended_balance, pay_amount.to_signed().unwrap());
	assert_eq!(ln_receive_mvt.effective_balance, pay_amount.to_signed().unwrap());
	assert_eq!(ln_receive_mvt.offchain_fee, sat(0));
	assert_eq!(ln_receive_mvt.sent_to.len(), 0);
	assert_eq!(ln_receive_mvt.received_on.len(), 1);
	assert_eq!(ln_receive_mvt.received_on.first().unwrap(), &MovementDestination {
		destination: PaymentMethod::Invoice(invoice.to_string()),
		amount: pay_amount,
	});
	assert_eq!(ln_receive_mvt.input_vtxos.len(), 0);
	assert_eq!(ln_receive_mvt.output_vtxos.len(), 1);
	assert_eq!(ln_receive_mvt.output_vtxos, vec![ln_receive_vtxo.id]);
	assert_eq!(ln_receive_mvt.exited_vtxos.len(), 0);
	assert_eq!(ln_receive_mvt.time.completed_at.is_some(), true);

	assert_eq!(ln_receive_mvt.metadata.is_some(), true);
	let metadata = ln_receive_mvt.metadata.as_ref().unwrap();
	let payment_hash = metadata.get("payment_hash").map(|ph| serde_json::from_value::<PaymentHash>(ph.clone()).unwrap());
	assert_eq!(payment_hash, Some(invoice.payment_hash()));
	assert_eq!(metadata.get("htlc_vtxos").map(|v| serde_json::from_value::<Vec<VtxoId>>(v.clone()).unwrap()).unwrap().len(), 1);

	// Verify our balance
	assert_eq!(bark.spendable_balance().await, board_amount + pay_amount);

	let receives = bark.list_lightning_receives().await;
	assert!(receives.is_empty());

	assert_eq!(bark.offchain_balance().await.claimable_lightning_receive, btc(0),
		"claimable lightning receive should be reset after payment");
	let vtxos = bark.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })),
		"should not be any locked vtxo left");

	require_bark_version!(> "0.1.3");
	let invoice_info = bark.bolt11_invoice_with_description(pay_amount, description).await;
	let invoice = Invoice::from_str(&invoice_info.invoice).unwrap();
	let _ = bark.lightning_receive_status(&invoice).await.unwrap();

	// The description provided to the server must survive as the BOLT-11 memo.
	let parsed = Bolt11Invoice::from_str(&invoice_info.invoice).unwrap();
	assert_eq!(parsed.description().to_string(), description);
}
lightning_test!(bark_can_receive_lightning);

async fn bark_check_lightning_receive_no_wait(
	ctx: &TestContext,
	_lightning: &LightningPaymentSetup,
	srv: &Captaind,
	pay: impl AsyncFn(String),
) {
	srv.wait_for_vtxopool(&ctx).await;

	// Start a bark and create a VTXO to be able to board
	let bark = Arc::new(ctx.bark("bark", srv).funded(btc(3)).create().await);
	let board_amount = btc(2);
	bark.board_and_confirm_and_register(&ctx, board_amount).await;

	let pay_amount = btc(1);
	let invoice_info = bark.bolt11_invoice(pay_amount).await;
	let invoice = Bolt11Invoice::from_str(&invoice_info.invoice).unwrap();
	let _ = bark.lightning_receive_status(&invoice).await.unwrap();

	// Before the sender pays, the claim should return quickly (just a status check).
	bark.try_lightning_receive_no_wait(&invoice_info.invoice)
		.wait(Duration::from_secs(2)).await.expect("no-op claim should complete within 2s");
	bark.lightning_receive_status(&invoice).await.expect("should still be pending");

	tokio::join!(
		pay(invoice_info.invoice.clone()),
		async {
			let mut success = false;
			for _ in 0..10 {
				tokio::time::sleep(std::time::Duration::from_secs(1)).await;

				// When the HTLC has arrived, the claim does a full arkoor round-trip
				// with the server plus chain validation, which takes longer than a
				// no-op status check. Use a generous timeout to avoid flakes.
				bark.try_lightning_receive_no_wait(&invoice_info.invoice)
					.wait(Duration::from_secs(10)).await.expect("should not fail");

				if let Some(receive) = bark.lightning_receive_status(&invoice).await {
					if receive.finished_at.is_some() {
						success = true;
						break;
					}
				}
			}
			assert!(success, "Lightning receive could not be claimed");
		},
	);

	assert_eq!(bark.offchain_balance().await.claimable_lightning_receive, btc(0),
		"claimable lightning receive should be reset after payment");
	let vtxos = bark.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");
}
lightning_test!(bark_check_lightning_receive_no_wait);

async fn bark_can_pay_ark_invoice(
	ctx: &TestContext,
	_lightning: &LightningPaymentSetup,
	srv: &Captaind,
	pay: impl AsyncFn(String),
) {
	srv.wait_for_vtxopool(&ctx).await;

	let bark = Arc::new(ctx.bark("bark-1", srv).funded(btc(3)).create().await);
	let board_amount = btc(2);
	bark.board_and_confirm_and_register(&ctx, board_amount).await;

	let pay_amount = btc(1);
	let invoice_info = bark.bolt11_invoice(pay_amount).await;

	let cloned = bark.clone();
	let inv = invoice_info.invoice.clone();
	tokio::join!(
		pay(invoice_info.invoice.clone()),
		cloned.lightning_receive(&inv).wait_millis(10_000),
	);

	let vtxos = bark.vtxos().await;
	assert!(vtxos.iter().any(|v| v.amount == pay_amount), "should have received lightning amount");
	assert!(vtxos.iter().any(|v| v.amount == board_amount), "should have board amount");

	assert_eq!(bark.spendable_balance().await, board_amount + pay_amount);

	assert_eq!(bark.offchain_balance().await.claimable_lightning_receive, btc(0),
		"claimable lightning receive should be reset after payment");
	let vtxos = bark.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");
}
lightning_test!(bark_can_pay_ark_invoice);

#[tokio::test]
async fn bark_can_revoke_on_intra_ark_timeout_invoice_pay_failure() {
	let ctx = TestContext::new("lightningd/bark_can_revoke_on_intra_ark_timeout_invoice_pay_failure").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.external).cfg(|cfg| {
		cfg.invoice_expiry = Duration::from_secs(0);
		cfg.invoice_check_interval = Duration::from_secs(1);
	}).create().await;
	ctx.fund_captaind(&srv, btc(10)).await;
	srv.wait_for_vtxopool(&ctx).await;

	// Start a bark and create a VTXO to be able to board
	let bark_1 = Arc::new(ctx.bark("bark-1", &srv).funded(btc(3)).create().await);
	let bark_2 = ctx.bark("bark-2", &srv).funded(btc(3)).create().await;

	let board_amount = btc(2);
	bark_1.board_and_confirm_and_register(&ctx, board_amount).await;
	bark_2.board_and_confirm_and_register(&ctx, board_amount).await;

	let pay_amount = btc(0.5);
	let invoice_info = bark_1.bolt11_invoice(pay_amount).await;

	trace!("Sleeping to let invoice subscription timeout");
	tokio::time::sleep(Duration::from_secs(2)).await;

	let cloned = bark_1.clone();
	let cloned_invoice_info = invoice_info.clone();
	tokio::spawn(async move {
		cloned.lightning_receive(&cloned_invoice_info.invoice).wait_millis(10_000).await;
	});

	bark_2.pay_lightning_wait(invoice_info.invoice, None).await;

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
async fn bark_revoke_expired_pending_ln_payment() {
	let ctx = TestContext::new("lightningd/bark_revoke_expired_pending_ln_payment").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;
	// No channels are created so that payment will fail

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).funded(btc(10)).create().await;
	/// This proxy will refuse to revoke the htlc out.
	#[derive(Clone)]
	struct Proxy;

	#[async_trait::async_trait]
	impl captaind::proxy::ArkRpcProxy for Proxy {
		async fn initiate_lightning_payment(
			&self,
			_upstream: &mut ArkClient,
			_req: server_rpc::protos::InitiateLightningPaymentRequest,
		) -> Result<server_rpc::protos::Empty, tonic::Status> {
			Ok(server_rpc::protos::Empty {})
		}

		async fn check_lightning_payment(
			&self,
			_upstream: &mut ArkClient,
			_req: server_rpc::protos::CheckLightningPaymentRequest,
		) -> Result<server_rpc::protos::LightningPaymentStatus, tonic::Status> {
			Ok(server_rpc::protos::LightningPaymentStatus {
				payment_status: Some(lightning_payment_status::PaymentStatus::Pending(protos::Empty {})),
			})
		}
	}

	let proxy = srv.start_proxy_no_mailbox(Proxy).await;

	// Start a bark and create a VTXO
	let onchain_amount = btc(3);
	let board_amount = btc(2);
	let bark_1 = ctx.bark("bark-1", &proxy.address).funded(onchain_amount).create().await;

	// Board funds into the Ark
	bark_1.board_and_confirm_and_register(&ctx, board_amount).await;

	// Create a payable invoice
	let invoice_amount = btc(1);
	let invoice = lightning.external.invoice(
		Some(invoice_amount), "test_payment", "A test payment",
	).await;

	lightning.sync().await;

	assert_eq!(bark_1.spendable_balance().await, board_amount);
	info!("Try send coins through lightning...");
	bark_1.pay_lightning(invoice, None).await;

	// htlc expiry is 6 ahead of current block
	ctx.generate_blocks(srv.config().htlc_send_expiry_delta as u32 + 6).await;
	// Wait for the daemon's lightning-sync loop to detect the expired
	// HTLC, revoke it, and produce the change + revocation VTXOs.
	ark_testing::wait::wait_for_vtxos_count(bark_1.barkd(), 2).await;
	ark_testing::wait::wait_for_pending_lightning_send_cleared(bark_1.barkd()).await;

	let vtxos = bark_1.vtxos().await;
	assert_eq!(vtxos.len(), 2, "user should get 2 VTXOs, change and revocation one");
	assert!(
		vtxos.iter().any(|v| v.amount == (board_amount - invoice_amount)),
		"user should get a change VTXO of 1btc");

	assert!(
		vtxos.iter().any(|v| v.amount == invoice_amount),
		"user should get a revocation arkoor of payment_amount + forwarding fee");

	assert_eq!(bark_1.offchain_balance().await.pending_lightning_send, btc(0),
		"pending lightning send should be reset after payment",
	);
	let vtxos = bark_1.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })),
		"should not be any locked vtxo left, vtxos: {:#?}", vtxos,
	);
}


#[tokio::test]
async fn bark_pay_ln_offer() {
	let ctx = TestContext::new("lightningd/bark_pay_ln_offer").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start an Ark Server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.external).create().await;

	// Start a bark and create a VTXO
	let onchain_amount = btc(7);
	let board_amount = btc(5);
	let bark_1 = ctx.bark("bark-1", &srv).funded(onchain_amount).create().await;

	bark_1.board_and_confirm_and_register(&ctx, board_amount).await;

	lightning.sync().await;

	// Pay invoice with no amount specified
	{
		let offer = lightning.external.offer(None, Some("A test payment")).await;
		bark_1.pay_lightning_wait(offer, Some(btc(1))).await;

		let balance = bark_1.offchain_balance().await;
		assert_eq!(balance.spendable, btc(4));
		assert_eq!(balance.pending_lightning_send, btc(0), "pending lightning send should be reset after payment");
		let vtxos = bark_1.vtxos().await;
		assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");
	}

	// Pay invoice with amount specified
	{
		let offer = lightning.external.offer(Some(btc(1)), Some("A test payment")).await;
		bark_1.pay_lightning_wait(offer, None).await;

		let balance = bark_1.offchain_balance().await;
		assert_eq!(balance.spendable, btc(3));
		assert_eq!(balance.pending_lightning_send, btc(0), "pending lightning send should be reset after payment");
		let vtxos = bark_1.vtxos_no_sync().await;
		assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");
	}
}

#[tokio::test]
async fn bark_pay_twice_ln_offer() {
	let ctx = TestContext::new("lightningd/bark_pay_twice_ln_offer").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start an Ark Server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).create().await;

	// Start a bark and create a VTXO
	let onchain_amount = btc(7);
	let board_amount = btc(5);
	let bark_1 = ctx.bark("bark-1", &srv).funded(onchain_amount).create().await;

	bark_1.board_and_confirm_and_register(&ctx, board_amount).await;

	let offer = lightning.external.offer(None, Some("A test payment")).await;

	lightning.sync().await;

	bark_1.pay_lightning_wait(offer.clone(), Some(btc(1))).await;
	assert_eq!(bark_1.spendable_balance().await, btc(4));

	bark_1.pay_lightning_wait(offer, Some(btc(2))).await;

	let balance = bark_1.offchain_balance().await;
	assert_eq!(balance.spendable, btc(2));
	assert_eq!(balance.pending_lightning_send, btc(0), "pending lightning send should be reset after payment");
	let vtxos = bark_1.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");
}


/// ==============================
///
/// Lightning receive tests
/// Those tests are run on both topologies: Inside the same Ark and from external lightning node.
///
/// ==============================

async fn bark_sends_on_lightning_after_receiving_from_lightning(
	ctx: &TestContext,
	lightning: &LightningPaymentSetup,
	srv: &Captaind,
	pay: impl AsyncFn(String),
) {
	// Start a bark and create a VTXO to be able to board
	let bark = Arc::new(ctx.bark("bark", srv).funded(btc(3)).create().await);

	let pay_amount = btc(1);
	let invoice_recv_info = bark.bolt11_invoice(pay_amount).await;
	let invoice_recv = Bolt11Invoice::from_str(&invoice_recv_info.invoice).unwrap();
	let _ = bark.lightning_receive_status(&invoice_recv).await.unwrap();

	srv.wait_for_vtxopool(&ctx).await;

	let cloned_invoice_info = invoice_recv_info.clone();
	tokio::join!(
		pay(cloned_invoice_info.invoice),
		bark.lightning_receive(&invoice_recv_info.invoice).wait_millis(10_000),
	);

	assert_eq!(bark.spendable_balance().await, pay_amount);

	let invoice_send = lightning.external.invoice(Some(sat(500_000)), "test_payment", "A test payment").await;
	bark.pay_lightning(invoice_send, None).await;

	assert_eq!(bark.spendable_balance().await, pay_amount - sat(500_000));
}

lightning_test!(bark_sends_on_lightning_after_receiving_from_lightning);

/// Receive a Lightning VTXO, push past its expiry without triggering a
/// refresh round, then immediately try to pay an outgoing Lightning invoice.
/// The expected behaviour is that the payment still goes through — the
/// daemon must handle the expired receive VTXO on its own rather than
/// relying on a prior maintenance refresh having been driven from outside.
#[tokio::test]
async fn bark_can_pay_ln_with_expired_receive_vtxo() {
	require_bark_version!(> "0.2.0");
	let ctx = TestContext::new("lightningd/bark_can_pay_ln_with_expired_receive_vtxo").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	let srv = ctx.captaind("server").lightningd(&lightning.internal)
		.funded(btc(10)).create().await;
	srv.wait_for_vtxopool(&ctx).await;

	// Onchain funds aren't spent in this test; the Lightning-received VTXO
	// is what backs the outgoing payment below.
	let bark = Arc::new(ctx.bark("bark", &srv).funded(btc(1)).create().await);

	// External lightningd pays our invoice; the receive lands as a single
	// Ark VTXO that we'll later let expire.
	let receive_amount = btc(1);
	let invoice_info = bark.bolt11_invoice(receive_amount).await;
	tokio::join!(
		lightning.external.pay_bolt11(invoice_info.invoice.clone()),
		bark.lightning_receive(&invoice_info.invoice).wait_millis(30_000),
	);

	let vtxos_before = bark.vtxos().await;
	let recv_vtxo = vtxos_before.iter()
		.find(|v| v.amount == receive_amount)
		.expect("lightning-received VTXO should exist");
	let recv_vtxo_id = recv_vtxo.id;
	let expiry_height = recv_vtxo.expiry_height;

	// Push past the VTXO's expiry. Crucially, we do NOT call
	// `srv.trigger_round()` or otherwise drive a refresh — the daemon must
	// handle paying out of an already-expired receive VTXO with no external
	// help.
	let tip = ctx.bitcoind().sync_client().tip().unwrap().height;
	ctx.generate_blocks(expiry_height.saturating_sub(tip) + 1).await;
	ark_testing::wait::wait_for_chain_tip_synced(&ctx, bark.barkd()).await;

	// Sanity-check: the same VTXO is still the only spendable one — no
	// background refresh has substituted it.
	let vtxos_after_expiry = bark.vtxos().await;
	assert!(
		vtxos_after_expiry.iter().any(|v| v.id == recv_vtxo_id),
		"the receive VTXO should still be present before any refresh",
	);

	// Capture the chain tip just before the pay so we can prove the receive
	// VTXO's expiry_height is in the past at the moment the wallet selects
	// it as an input.
	let tip_at_pay = ctx.bitcoind().sync_client().tip().unwrap().height;
	assert!(
		tip_at_pay > expiry_height,
		"tip {} should be past receive VTXO expiry {} before pay",
		tip_at_pay, expiry_height,
	);

	// Pay an outgoing invoice straight out of the expired receive VTXO;
	// this should succeed.
	let pay_amount = sat(500_000);
	let invoice = lightning.external
		.invoice(Some(pay_amount), "expired_vtxo_pay", "A test payment").await;
	bark.pay_lightning_wait(invoice, None).await;

	// The lightning_send movement records which VTXOs were consumed. Assert
	// the expired receive VTXO is in there — that proves the wallet paid
	// directly from the expired VTXO without an intermediate refresh.
	let lightning_send_mvt = bark.history().await.into_iter()
		.find(|m| m.subsystem.name == "bark.lightning_send")
		.expect("lightning_send movement should exist");
	assert!(
		lightning_send_mvt.input_vtxos.contains(&recv_vtxo_id),
		"lightning_send should consume the expired receive VTXO {} (got inputs {:?})",
		recv_vtxo_id, lightning_send_mvt.input_vtxos,
	);

	assert_eq!(
		bark.spendable_balance().await, receive_amount - pay_amount,
		"spendable balance should reflect the outgoing payment",
	);
	let vtxos = bark.vtxos().await;
	assert!(
		!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })),
		"should not be any locked vtxo left",
	);
}

/// =============================================================
/// Expired-VTXO exploration suite
///
/// Exercises the lightning-pay auto-exit path. The relevant code is in
/// `bark/src/lightning/pay.rs` — when a lightning pay returns
/// failed/pending/error and revocation also fails, an exit is started for
/// the HTLC VTXOs if the chain tip is within `vtxo_refresh_expiry_threshold`
/// of their expiry. These tests exercise the surrounding conditions to
/// surface whether/where expired VTXOs cause that path to fire.
/// =============================================================

/// **No route + source VTXO close to (but inside) expiry.**
///
/// Lightning pay fails because no channel exists. Revocation runs on a
/// source VTXO that is within `vtxo_refresh_expiry_threshold` (24 blocks)
/// of its `expiry_height`. The server's revocation handler does not reject
/// near-expiry inputs, so the wallet should walk away with change +
/// revocation VTXOs and **no auto-exit**.
///
/// Negative control: if this test passes, the auto-exit at
/// `bark/src/lightning/pay.rs:384` can only fire when something else makes
/// revocation fail.
#[tokio::test]
async fn bark_pay_near_expiry_vtxo_no_route_revokes_no_exit() {
	require_bark_version!(> "0.2.0");
	let ctx = TestContext::new(
		"lightningd/bark_pay_near_expiry_vtxo_no_route_revokes_no_exit",
	).await;
	let lightning = ctx.new_lightning_setup_no_channel("lightningd").await;
	let srv = ctx.captaind("server").lightningd(&lightning.internal)
		.funded(btc(10)).create().await;
	srv.wait_for_vtxopool(&ctx).await;

	let bark = ctx.bark("bark", &srv).funded(btc(3)).create().await;
	let board_amount = btc(2);
	bark.board(board_amount).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ark_testing::wait::wait_for_boards_synced(bark.barkd()).await;
	let source_vtxo = bark.vtxos().await.into_iter().next().unwrap();

	// Push the source into the refresh-threshold window: tip ends 10 blocks
	// before expiry, which is well inside `vtxo_refresh_expiry_threshold=24`.
	let refresh_threshold = bark.config().vtxo_refresh_expiry_threshold;
	let tip = ctx.bitcoind().sync_client().tip().unwrap().height;
	let target_tip = source_vtxo.expiry_height - 10;
	assert!(target_tip > tip, "test precondition: chain must have room to advance");
	ctx.generate_blocks(target_tip - tip).await;
	ark_testing::wait::wait_for_chain_tip_synced(&ctx, bark.barkd()).await;
	let post_push_tip = ctx.bitcoind().sync_client().tip().unwrap().height;
	let remaining = source_vtxo.expiry_height.saturating_sub(post_push_tip);
	assert!(
		remaining > 0 && remaining < refresh_threshold,
		"source VTXO should be inside the refresh threshold (got {} remaining, threshold {})",
		remaining, refresh_threshold,
	);

	// Pay — no channel, so the CLN payment will fail; bark should revoke.
	let invoice_amount = btc(1);
	let invoice = lightning.external
		.invoice(Some(invoice_amount), "no_route_near_expiry", "x").await;
	bark.pay_lightning_wait(invoice, None).await;

	let exits = bark.list_exits().await;
	assert_eq!(exits.len(), 0, "no auto-exit expected when revocation succeeds, got: {:?}", exits);
	let vtxos = bark.vtxos().await;
	assert_eq!(
		vtxos.len(), 2,
		"expected change + revocation VTXOs after no-route pay, got: {:?}", vtxos,
	);
	assert!(
		!vtxos.iter().any(|v| v.id == source_vtxo.id),
		"source VTXO should have been spent",
	);
	assert!(
		!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })),
		"no VTXO should remain locked",
	);

	// Strong proof that revocation (not exit) was the path taken: the
	// lightning_send movement must be Failed with the source as input,
	// output VTXOs produced, and no exited_vtxos.
	let send_mvt = bark.history().await.into_iter()
		.find(|m| m.subsystem.name == "bark.lightning_send")
		.expect("lightning_send movement should exist");
	assert_eq!(send_mvt.status, MovementStatus::Failed);
	assert!(send_mvt.input_vtxos.contains(&source_vtxo.id),
		"source VTXO must appear as the lightning_send input");
	assert!(!send_mvt.output_vtxos.is_empty(),
		"revocation must produce a spendable output VTXO");
	assert!(send_mvt.exited_vtxos.is_empty(),
		"exited_vtxos must be empty — this is the revocation branch, not the exit branch");
}

/// **No route + source VTXO already past its expiry.**
///
/// Same flow as the previous test but `tip > source.expiry_height` before
/// the pay. CLN reports `Failed` (no route), so the server-side revocation
/// handler accepts the request regardless of expiry. The wallet ends with
/// change + revocation VTXOs and no exit — proves revocation still works
/// against an on-chain-expired source.
#[tokio::test]
async fn bark_pay_expired_vtxo_no_route_revokes_no_exit() {
	require_bark_version!(> "0.2.0");
	let ctx = TestContext::new(
		"lightningd/bark_pay_expired_vtxo_no_route_revokes_no_exit",
	).await;
	let lightning = ctx.new_lightning_setup_no_channel("lightningd").await;
	let srv = ctx.captaind("server").lightningd(&lightning.internal)
		.funded(btc(10)).create().await;
	srv.wait_for_vtxopool(&ctx).await;

	let bark = ctx.bark("bark", &srv).funded(btc(3)).create().await;
	let board_amount = btc(2);
	bark.board(board_amount).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ark_testing::wait::wait_for_boards_synced(bark.barkd()).await;
	let source_vtxo = bark.vtxos().await.into_iter().next().unwrap();

	// Push past expiry by a small margin so we're firmly in the
	// auto-exit-eligible window of `bark/src/lightning/pay.rs:377`.
	let tip = ctx.bitcoind().sync_client().tip().unwrap().height;
	ctx.generate_blocks(source_vtxo.expiry_height.saturating_sub(tip) + 5).await;
	ark_testing::wait::wait_for_chain_tip_synced(&ctx, bark.barkd()).await;
	let post_push_tip = ctx.bitcoind().sync_client().tip().unwrap().height;
	assert!(
		post_push_tip > source_vtxo.expiry_height,
		"source VTXO should be past expiry (tip {} vs expiry {})",
		post_push_tip, source_vtxo.expiry_height,
	);

	// CLN reports Failed (no route). With status=Failed, the server allows
	// revocation regardless of expiry, so we expect revocation to succeed:
	// pay returns Ok, change + revocation VTXOs in the wallet, no exit.
	let invoice_amount = btc(1);
	let invoice = lightning.external
		.invoice(Some(invoice_amount), "no_route_expired", "x").await;
	bark.pay_lightning_wait(invoice, None).await;

	let exits = bark.list_exits().await;
	assert_eq!(
		exits.len(), 0,
		"no auto-exit expected when revocation succeeds on Failed status",
	);

	let vtxos = bark.vtxos().await;
	assert_eq!(
		vtxos.len(), 2,
		"expected change + revocation VTXOs, got {:?}", vtxos,
	);
	assert!(
		!vtxos.iter().any(|v| v.id == source_vtxo.id),
		"source VTXO should have been spent by the pay attempt",
	);

	// Strong proof that the revocation path ran: the lightning_send
	// movement must be `Failed` with the source VTXO as input and a
	// revocation VTXO produced as output (NOT in exited_vtxos).
	let send_mvt = bark.history().await.into_iter()
		.find(|m| m.subsystem.name == "bark.lightning_send")
		.expect("lightning_send movement should exist");
	assert_eq!(send_mvt.status, MovementStatus::Failed,
		"lightning_send must be Failed after no-route revocation");
	assert!(send_mvt.input_vtxos.contains(&source_vtxo.id),
		"source VTXO must be the input to the failed send");
	assert!(!send_mvt.output_vtxos.is_empty(),
		"revocation must produce at least one spendable output VTXO");
	assert!(send_mvt.exited_vtxos.is_empty(),
		"no VTXOs should be exited — revocation path, not exit path");
}

/// **Server-side: vtxopool can hand out near-pre-expiry VTXOs.**
///
/// The vtxopool's `prune_expiring` runs on the `issue_interval` timer
/// (`vtxopool.issue_interval`, default 3s in tests). Between ticks the
/// in-memory pool may still contain buckets that are inside
/// `vtxo_pre_expiry`. This test sets `issue_interval` very long so the
/// pool cannot refresh, drives the chain to where pool VTXOs are near
/// expiry, then receives lightning and inspects the expiry inherited by
/// the receive VTXO.
///
/// If the received VTXO comes back with `expiry_height - tip <
/// vtxo_refresh_expiry_threshold`, the user is forced into an immediate
/// refresh on their next round event — and any failed lightning send
/// from that VTXO will sit in the auto-exit-eligible window.
#[tokio::test]
async fn lightning_receive_with_stale_vtxopool() {
	require_bark_version!(> "0.2.0");
	let ctx = TestContext::new("lightningd/lightning_receive_with_stale_vtxopool").await;
	let lightning = ctx.new_lightning_setup("lightningd").await;
	// Pool's `run()` ticks on `vtxopool.issue_interval`; the first tick is
	// immediate so we can stretch the interval without starving the initial
	// issuance, BUT the first tick happens before `.funded()` runs and the
	// wallet has no UTXOs yet — that attempt fails. The next tick must
	// still be soon enough for `wait_for_vtxopool` to return inside the
	// nextest slow-timeout. 15s threads that needle: funding completes in
	// ~5s, the second tick at 15s sees the funded wallet and succeeds, then
	// the next tick (at 30s after issuance) gives us ~15s of headroom to
	// push blocks + receive without the pool pruning the near-expiry
	// buckets out from under us.
	let srv = ctx.captaind("server").lightningd(&lightning.internal)
		.funded(btc(10))
		.cfg(|cfg| {
			cfg.vtxopool.issue_interval = Duration::from_secs(15);
		})
		.create().await;
	srv.wait_for_vtxopool(&ctx).await;

	let vtxo_lifetime = srv.config().vtxopool.vtxo_lifetime;
	let vtxo_pre_expiry = srv.config().vtxopool.vtxo_pre_expiry;
	// Pool VTXOs were funded around the current tip; assume their expiry is
	// roughly `current_tip + vtxo_lifetime`. Push to `vtxo_lifetime - (vtxo_pre_expiry - 1)`
	// blocks so we end up just inside the pre-expiry window.
	let blocks = vtxo_lifetime as u32 - vtxo_pre_expiry as u32 + 1;
	ctx.generate_blocks(blocks).await;

	let bark = Arc::new(ctx.bark("bark", &srv).funded(btc(1)).create().await);

	// Receive — pool serves whatever VTXOs are still in-memory.
	let receive_amount = btc(1);
	let invoice_info = bark.bolt11_invoice(receive_amount).await;
	tokio::join!(
		lightning.external.pay_bolt11(invoice_info.invoice.clone()),
		bark.lightning_receive(&invoice_info.invoice).wait_millis(60_000),
	);

	let vtxos = bark.vtxos().await;
	let recv_vtxo = vtxos.iter().find(|v| v.amount == receive_amount)
		.expect("lightning-received VTXO should exist");
	let tip = ctx.bitcoind().sync_client().tip().unwrap().height;
	let remaining: i64 = recv_vtxo.expiry_height as i64 - tip as i64;

	println!(
		"stale-vtxopool receive: tip={} recv_expiry={} remaining={} \
		 vtxo_pre_expiry={} refresh_threshold={}",
		tip, recv_vtxo.expiry_height, remaining, vtxo_pre_expiry,
		bark.config().vtxo_refresh_expiry_threshold,
	);

	// Hard assertions:
	// (1) the receive landed (not past on-chain expiry), and
	// (2) the received VTXO IS inside `vtxo_refresh_expiry_threshold`. This
	//     is the bug — a fresh receive whose remaining lifetime is below the
	//     wallet's "must refresh" threshold. If the vtxopool is fixed to
	//     prune at `tip + vtxo_pre_expiry + refresh_threshold` (or some
	//     wider margin), this assertion fails and we learn the fix took
	//     effect.
	assert!(
		remaining >= 0,
		"server should not hand out an already-expired VTXO (remaining {})",
		remaining,
	);
	let refresh_threshold = bark.config().vtxo_refresh_expiry_threshold as i64;
	assert!(
		remaining < refresh_threshold,
		"received VTXO has {} blocks remaining, which is at or beyond the \
		 wallet's refresh threshold of {}. This test exists to prove the \
		 vtxopool can serve near-expiry VTXOs — if the assertion fails the \
		 vtxopool's pruning policy may have been widened to honor \
		 `refresh_threshold`, in which case retire this test.",
		remaining, refresh_threshold,
	);
}

/// **Server cosigns an HTLC arkoor whose `policy.htlc_expiry` outlives
/// its own `expiry_height`.**
///
/// `bark/src/lightning/pay.rs:610` sets `policy.htlc_expiry = tip +
/// htlc_send_expiry_delta`. The new arkoor inherits its `expiry_height`
/// from the source. The server's `request_lightning_pay_htlc_cosign`
/// (`server/src/ln/mod.rs:78`) only validates a *lower* bound on
/// `htlc_expiry`; there's no upper bound vs the source's `expiry_height`.
///
/// To observe the cosigned HTLC we use a HOLD invoice so the payment
/// stays Pending and the HTLC VTXO is not consumed before we can read
/// its policy. Hard-asserts the inversion: `policy.htlc_expiry > expiry_height`.
#[tokio::test]
async fn server_cosigns_htlc_with_expiry_exceeding_source() {
	require_bark_version!(> "0.2.0");
	let ctx = TestContext::new(
		"lightningd/server_cosigns_htlc_with_expiry_exceeding_source",
	).await;
	let lightning = ctx.new_lightning_setup("lightningd").await;
	let srv = ctx.captaind("server").lightningd(&lightning.internal)
		.funded(btc(10)).create().await;
	srv.wait_for_vtxopool(&ctx).await;

	let bark = ctx.bark("bark", &srv).funded(btc(3)).create().await;
	let board_amount = btc(2);
	bark.board(board_amount).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ark_testing::wait::wait_for_boards_synced(bark.barkd()).await;
	let source_vtxo = bark.vtxos().await.into_iter().next().unwrap();

	// Push the chain so source remaining lifetime is strictly less than
	// htlc_send_expiry_delta. The new HTLC's policy.htlc_expiry must then
	// be larger than source.expiry_height.
	let htlc_delta = srv.config().htlc_send_expiry_delta as u32;
	let tip = ctx.bitcoind().sync_client().tip().unwrap().height;
	let half_delta = htlc_delta / 2;
	let target_tip = source_vtxo.expiry_height.saturating_sub(half_delta);
	assert!(target_tip > tip, "test precondition: chain must have room to advance");
	ctx.generate_blocks(target_tip - tip).await;
	ark_testing::wait::wait_for_chain_tip_synced(&ctx, bark.barkd()).await;
	let post_push_tip = ctx.bitcoind().sync_client().tip().unwrap().height;
	let source_remaining = source_vtxo.expiry_height.saturating_sub(post_push_tip);
	assert!(
		source_remaining > 0 && source_remaining < htlc_delta,
		"source should have {} blocks remaining (< htlc_send_expiry_delta={})",
		source_remaining, htlc_delta,
	);

	// Use a HOLD invoice so the HTLC stays in the wallet — otherwise a
	// fast LN settlement would consume it before we read its policy.
	let preimage = Preimage::from(rand::random::<[u8; 32]>());
	let payment_hash = preimage.compute_payment_hash();
	let payment_hash_bytes: [u8; 32] = payment_hash.into();
	let bolt11 = lightning.external
		.hold_invoice(payment_hash_bytes, btc(0.5)).await;

	bark.try_pay_lightning(bolt11, None, false).await
		.expect("server cosigned HTLC even though policy.htlc_expiry > source.expiry_height");

	// The HTLC VTXO is now in the wallet. Hard-assert the inversion.
	let vtxos = bark.vtxos().await;
	let htlc_vtxo = vtxos.iter().find(|v|
		v.policy_type == VtxoPolicyKind::ServerHtlcSend
	).cloned().expect("HTLC VTXO should be in the wallet while HOLD invoice is pending");

	let raw = bark.raw_vtxo(htlc_vtxo.id).await;
	let htlc_policy = raw.policy().as_server_htlc_send()
		.expect("HTLC VTXO's policy must be ServerHtlcSend");

	assert_eq!(
		htlc_vtxo.expiry_height, source_vtxo.expiry_height,
		"HTLC VTXO inherits expiry_height from its source",
	);
	assert!(
		htlc_policy.htlc_expiry > htlc_vtxo.expiry_height,
		"policy.htlc_expiry ({}) is NOT greater than VTXO.expiry_height ({}). \
		 The server should be rejecting this cosign — if the assertion fails, \
		 the upper-bound check has been added.",
		htlc_policy.htlc_expiry, htlc_vtxo.expiry_height,
	);
	println!(
		"htlc-expiry-overflow: policy.htlc_expiry={} > vtxo.expiry_height={} \
		 (source_remaining_at_init={}, htlc_send_expiry_delta={})",
		htlc_policy.htlc_expiry, htlc_vtxo.expiry_height, source_remaining, htlc_delta,
	);

	// Cancel the hold invoice so the daemon can revoke cleanly (cleanup).
	lightning.external.cancel_hold_invoice(payment_hash_bytes).await;
}

/// =============================================================
/// Revocation-failure exploration suite
///
/// `bark/src/lightning/pay.rs:81-158` calls `process_lightning_revocation`,
/// which can fail at several points:
///
///   - `request_lightning_pay_htlc_revocation` RPC error (network, server
///     restart, timeout).
///   - Server returns a badarg from `server/src/ln/mod.rs:288-313`:
///       * "invoice has already been paid" (settled race)
///       * "This lightning payment has completed" (status=Succeeded)
///       * "This lightning payment is not eligible for revocation yet"
///         (status in Requested/Submitted AND tip ≤ htlc_expiry) — the
///         primary case this suite exercises: a slow LN payment leaves the
///         server stuck in a non-final status while the user's source VTXO
///         drifts into the refresh window.
///       * `validate_cosign_request` rejection (exit depth, etc.).
///   - Bad response parsing / user_cosign mismatch.
///   - DB write errors.
///
/// When any of these fails AND `tip > min_vtxo_expiry - vtxo_refresh_expiry_threshold`,
/// `bark/src/lightning/pay.rs:384` calls `start_exit_for_vtxos` for the HTLC
/// VTXOs — this is the auto-exit. These tests force each failure type and
/// check whether the auto-exit fires.
/// =============================================================

/// **Server returns "not eligible for revocation yet" + source near expiry
/// → auto-exit fires.**
///
/// The server thinks the LN payment may still complete
/// (status=Submitted, tip ≤ htlc_expiry), but the bark wallet has already
/// decided the source VTXO is too close to expiry to wait. The wallet asks
/// for revocation; server says no; the auto-exit at
/// `bark/src/lightning/pay.rs:384` fires.
#[tokio::test]
async fn revoke_not_eligible_near_expiry_triggers_exit() {
	require_bark_version!(> "0.2.0");
	let ctx = TestContext::new(
		"lightningd/revoke_not_eligible_near_expiry_triggers_exit",
	).await;
	let lightning = ctx.new_lightning_setup_no_channel("lightningd").await;
	let srv = ctx.captaind("server").lightningd(&lightning.internal)
		.funded(btc(10)).create().await;
	srv.wait_for_vtxopool(&ctx).await;

	/// Returns the same badarg string the server would produce when an LN
	/// payment is in a non-final state and tip ≤ htlc_expiry
	/// (`server/src/ln/mod.rs:312`).
	#[derive(Clone)]
	struct NotEligibleRevokeProxy;

	#[async_trait::async_trait]
	impl captaind::proxy::ArkRpcProxy for NotEligibleRevokeProxy {
		async fn request_lightning_pay_htlc_revocation(
			&self,
			_upstream: &mut ArkClient,
			_req: protos::ArkoorPackageCosignRequest,
		) -> Result<protos::ArkoorPackageCosignResponse, tonic::Status> {
			Err(tonic::Status::invalid_argument(
				"This lightning payment is not eligible for revocation yet",
			))
		}
	}

	let proxy = srv.start_proxy_no_mailbox(NotEligibleRevokeProxy).await;
	let bark = ctx.bark("bark", &proxy.address).funded(btc(3)).create().await;
	let board_amount = btc(2);
	bark.board(board_amount).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ark_testing::wait::wait_for_boards_synced(bark.barkd()).await;
	let source_vtxo = bark.vtxos().await.into_iter().next().unwrap();

	// Push the source into the auto-exit window (tip > expiry - refresh_threshold).
	let refresh_threshold = bark.config().vtxo_refresh_expiry_threshold;
	let tip = ctx.bitcoind().sync_client().tip().unwrap().height;
	let target_tip = source_vtxo.expiry_height - 10;
	ctx.generate_blocks(target_tip.saturating_sub(tip)).await;
	ark_testing::wait::wait_for_chain_tip_synced(&ctx, bark.barkd()).await;
	let post_push_tip = ctx.bitcoind().sync_client().tip().unwrap().height;
	let remaining = source_vtxo.expiry_height.saturating_sub(post_push_tip);
	assert!(
		remaining > 0 && remaining < refresh_threshold,
		"source must be inside refresh threshold (remaining {}, threshold {})",
		remaining, refresh_threshold,
	);

	// Initiate pay. CLN reports Failed (no route) → daemon's background
	// `sync_pending_lightning_send_vtxos` calls revocation → proxy returns
	// badarg → auto-exit fires → finish_lightning_send clears the pending
	// record so `wait_for_pending_lightning_send_cleared` unblocks.
	let invoice = lightning.external
		.invoice(Some(btc(1)), "not_eligible_near_expiry", "x").await;
	let res = bark.try_pay_lightning(invoice, None, true).await;
	println!("pay result: {:?}", res.as_ref().map(|_| "Ok").map_err(|e| format!("{:#}", e)));

	ark_testing::wait::wait_for_exit_count(bark.barkd(), 1).await;
	let exits = bark.list_exits().await;
	assert_eq!(
		exits.len(), 1,
		"expected one auto-exit from the failed revocation",
	);
	println!("auto-exit triggered: state={:?}", exits[0].state);
}

/// **Server returns "not eligible for revocation yet" + source has plenty of
/// lifetime → no auto-exit, pay just fails.**
///
/// The boundary control for the previous test. The auto-exit branch at
/// `bark/src/lightning/pay.rs:377` is gated by
/// `tip > min_vtxo_expiry - vtxo_refresh_expiry_threshold`. With a fresh
/// source the gate is closed; the bark wallet surfaces the revoke error to
/// the caller but doesn't escalate to an exit.
#[tokio::test]
async fn revoke_not_eligible_fresh_source_no_exit() {
	require_bark_version!(> "0.2.0");
	let ctx = TestContext::new(
		"lightningd/revoke_not_eligible_fresh_source_no_exit",
	).await;
	let lightning = ctx.new_lightning_setup_no_channel("lightningd").await;
	let srv = ctx.captaind("server").lightningd(&lightning.internal)
		.funded(btc(10)).create().await;
	srv.wait_for_vtxopool(&ctx).await;

	// Counting proxy: returns "not eligible" badarg AND increments a counter
	// each time bark calls revocation. The test waits for the counter to
	// reach ≥ 2 before asserting no exit — that proves the daemon actually
	// tried (and was repeatedly refused) rather than being silently stuck.
	#[derive(Clone)]
	struct CountingNotEligibleProxy {
		revoke_attempts: Arc<AtomicUsize>,
	}

	#[async_trait::async_trait]
	impl captaind::proxy::ArkRpcProxy for CountingNotEligibleProxy {
		async fn request_lightning_pay_htlc_revocation(
			&self,
			_upstream: &mut ArkClient,
			_req: protos::ArkoorPackageCosignRequest,
		) -> Result<protos::ArkoorPackageCosignResponse, tonic::Status> {
			self.revoke_attempts.fetch_add(1, Ordering::Relaxed);
			Err(tonic::Status::invalid_argument(
				"This lightning payment is not eligible for revocation yet",
			))
		}
	}

	let revoke_attempts = Arc::new(AtomicUsize::new(0));
	let proxy = srv.start_proxy_no_mailbox(
		CountingNotEligibleProxy { revoke_attempts: revoke_attempts.clone() },
	).await;
	let bark = ctx.bark("bark", &proxy.address).funded(btc(3)).create().await;
	let board_amount = btc(2);
	bark.board(board_amount).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ark_testing::wait::wait_for_boards_synced(bark.barkd()).await;
	let source_vtxo = bark.vtxos().await.into_iter().next().unwrap();
	let refresh_threshold = bark.config().vtxo_refresh_expiry_threshold;

	// No block-pushing — source still has ~ vtxo_lifetime blocks of life,
	// well outside refresh_threshold.
	let tip = ctx.bitcoind().sync_client().tip().unwrap().height;
	let remaining = source_vtxo.expiry_height - tip;
	assert!(
		remaining > refresh_threshold + 100,
		"source must be far from expiry for this control (remaining {}, threshold {})",
		remaining, refresh_threshold,
	);

	let invoice = lightning.external
		.invoice(Some(btc(1)), "not_eligible_fresh", "x").await;
	let _ = bark.try_pay_lightning(invoice, None, false).await;

	// Wait until the daemon has actually attempted revocation at least
	// twice. Without this, a fixed sleep could let the test pass for the
	// wrong reason (daemon hung, no ticks fired) — `exits=0` and `HTLC
	// stuck` would still hold trivially.
	wait_for_at_least(&revoke_attempts, 2, Duration::from_secs(30)).await;

	let exits = bark.list_exits().await;
	assert_eq!(
		exits.len(), 0,
		"no auto-exit should fire for a fresh source even when revocation keeps failing; got {:?}",
		exits,
	);

	// And the HTLC VTXO should still be sitting in pending state since the
	// daemon couldn't revoke it.
	let vtxos = bark.vtxos().await;
	let has_htlc = vtxos.iter().any(|v| v.policy_type == VtxoPolicyKind::ServerHtlcSend);
	let pending = bark.offchain_balance().await.pending_lightning_send;
	assert!(
		has_htlc && pending > btc(0),
		"expected the HTLC VTXO to remain stuck (has_htlc={}, pending={}) — \
		 if it cleared, revocation somehow succeeded against the proxy",
		has_htlc, pending,
	);
	println!(
		"fresh-source outcome: revoke_attempts={} exits={} has_htlc_vtxo={} pending_lightning_send={}",
		revoke_attempts.load(Ordering::Relaxed),
		exits.len(), has_htlc, pending,
	);
}

/// **Revocation RPC returns Unavailable + source near expiry → auto-exit.**
///
/// Distinct from a badarg: the bark wallet sees a transport error rather
/// than a server-side rejection. The auto-exit branch only checks
/// `process_lightning_revocation` returned `Err`, so any error class lands
/// in the same path — this test covers the transport-error variant.
/// =============================================================
/// HOLD-invoice exploration suite
///
/// The proxy-based tests above force the server's `not eligible for
/// revocation yet` reply directly. These three tests reach the same
/// downstream path *without a proxy* by using a real BOLT-11 HODL invoice
/// on the external lightningd: the receiver holds the HTLC, so CLN keeps
/// the payment in `Pending`, the server stores the attempt as `Submitted`,
/// and bark's `expired` predicate decides when (or whether) to call
/// revocation.
///
/// The three tests vary only in the source VTXO's position relative to its
/// `expiry_height`:
///   1. fresh (lots of remaining lifetime)
///   2. near-expiry (within `vtxo_refresh_expiry_threshold`)
///   3. past `expiry_height`
/// =============================================================

/// **Pay HOLD invoice with a fresh source VTXO — no auto-exit.**
///
/// Source has its full original lifetime, so bark's
/// `expired = tip > min_vtxo_expiry - refresh_threshold` evaluates false.
/// The wallet sees `Pending`, computes `should_revoke = expired = false`,
/// and does NOT call revocation. The HTLC VTXO stays locked while the
/// receiver holds the invoice — exactly what users would expect.
#[tokio::test]
async fn pay_hold_invoice_with_fresh_source_no_exit() {
	require_bark_version!(> "0.2.0");
	let ctx = TestContext::new("lightningd/pay_hold_invoice_with_fresh_source_no_exit").await;
	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Counting proxy: forwards everything but counts check_lightning_payment
	// (daemon liveness) and request_lightning_pay_htlc_revocation (the
	// behaviour we're asserting NOT happens). With a fresh source the
	// daemon's `expired` predicate is false, so it must NOT call revocation
	// — counter must stay at 0.
	#[derive(Clone)]
	struct CountingPassthroughProxy {
		checks: Arc<AtomicUsize>,
		revokes: Arc<AtomicUsize>,
	}

	#[async_trait::async_trait]
	impl captaind::proxy::ArkRpcProxy for CountingPassthroughProxy {
		async fn check_lightning_payment(
			&self,
			upstream: &mut ArkClient,
			req: protos::CheckLightningPaymentRequest,
		) -> Result<protos::LightningPaymentStatus, tonic::Status> {
			self.checks.fetch_add(1, Ordering::Relaxed);
			Ok(upstream.check_lightning_payment(req).await?.into_inner())
		}
		async fn request_lightning_pay_htlc_revocation(
			&self,
			upstream: &mut ArkClient,
			req: protos::ArkoorPackageCosignRequest,
		) -> Result<protos::ArkoorPackageCosignResponse, tonic::Status> {
			self.revokes.fetch_add(1, Ordering::Relaxed);
			Ok(upstream.request_lightning_pay_htlc_revocation(req).await?.into_inner())
		}
	}

	let srv = ctx.captaind("server").lightningd(&lightning.internal)
		.funded(btc(10)).create().await;
	srv.wait_for_vtxopool(&ctx).await;

	let checks = Arc::new(AtomicUsize::new(0));
	let revokes = Arc::new(AtomicUsize::new(0));
	let proxy = srv.start_proxy_no_mailbox(
		CountingPassthroughProxy { checks: checks.clone(), revokes: revokes.clone() },
	).await;
	let bark = ctx.bark("bark", &proxy.address).funded(btc(3)).create().await;
	let board_amount = btc(2);
	bark.board(board_amount).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ark_testing::wait::wait_for_boards_synced(bark.barkd()).await;
	let source_vtxo = bark.vtxos().await.into_iter().next().unwrap();

	// Sanity-check the source is well outside the refresh window.
	let tip = ctx.bitcoind().sync_client().tip().unwrap().height;
	let remaining = source_vtxo.expiry_height - tip;
	let refresh_threshold = bark.config().vtxo_refresh_expiry_threshold;
	assert!(
		remaining > refresh_threshold + 100,
		"source must be far from expiry (remaining {}, threshold {})",
		remaining, refresh_threshold,
	);

	// Create a HODL invoice on the external lightningd.
	let preimage = Preimage::from(rand::random::<[u8; 32]>());
	let payment_hash = preimage.compute_payment_hash();
	let payment_hash_bytes: [u8; 32] = payment_hash.into();
	let bolt11 = lightning.external.hold_invoice(payment_hash_bytes, btc(1)).await;

	// Initiate the pay with wait=false: the HOLD invoice will keep the
	// payment Pending indefinitely, so wait=true would just panic the
	// pay_lightning_wait helper after 15s.
	let _ = bark.try_pay_lightning(bolt11, None, false).await;

	// Wait until the daemon has polled the payment status at least twice
	// (deterministic proof of liveness). Then assert that despite those
	// polls, ZERO revocation attempts were made — confirming the daemon
	// correctly computed `expired=false` and skipped revocation.
	wait_for_at_least(&checks, 2, Duration::from_secs(30)).await;

	let exits = bark.list_exits().await;
	assert_eq!(
		exits.len(), 0,
		"no auto-exit should fire with a fresh source while HOLD invoice is pending; got {:?}",
		exits,
	);
	assert_eq!(
		revokes.load(Ordering::Relaxed), 0,
		"with a fresh source the daemon must NOT attempt revocation while HOLD invoice is pending; \
		 got {} revoke attempts after {} status checks",
		revokes.load(Ordering::Relaxed), checks.load(Ordering::Relaxed),
	);

	let vtxos = bark.vtxos().await;
	let has_htlc = vtxos.iter().any(|v| v.policy_type == VtxoPolicyKind::ServerHtlcSend);
	let pending = bark.offchain_balance().await.pending_lightning_send;
	assert!(
		has_htlc && pending > btc(0),
		"HTLC VTXO should remain pending (has_htlc={}, pending={})",
		has_htlc, pending,
	);
	println!(
		"fresh-source-hold: checks={} revokes=0 exits=0 has_htlc=true pending={} source_remaining={}",
		checks.load(Ordering::Relaxed), pending, remaining,
	);

	// Release the held HTLC so CLN reports Failed and the daemon can
	// revoke cleanly on the next tick (cleanup, not part of the assertion).
	lightning.external.cancel_hold_invoice(payment_hash_bytes).await;
}

/// **Pay HOLD invoice with a near-expiry source VTXO — auto-exit fires.**
///
/// Reaches the auto-exit path *without* a proxy. Source's
/// `expiry_height - tip < vtxo_refresh_expiry_threshold`, so bark's
/// `expired` predicate evaluates true the moment status is Pending.
/// The wallet asks the real server for revocation, which refuses with
/// "not eligible for revocation yet" because the stored attempt is
/// `Submitted` and `tip ≤ htlc_expiry`. Bark's auto-exit branch at
/// `bark/src/lightning/pay.rs:384` then fires.
#[tokio::test]
async fn pay_hold_invoice_with_near_expiry_source_triggers_exit() {
	require_bark_version!(> "0.2.0");
	let ctx = TestContext::new(
		"lightningd/pay_hold_invoice_with_near_expiry_source_triggers_exit",
	).await;
	let lightning = ctx.new_lightning_setup("lightningd").await;
	let srv = ctx.captaind("server").lightningd(&lightning.internal)
		.funded(btc(10)).create().await;
	srv.wait_for_vtxopool(&ctx).await;

	let bark = ctx.bark("bark", &srv).funded(btc(3)).create().await;
	let board_amount = btc(2);
	bark.board(board_amount).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ark_testing::wait::wait_for_boards_synced(bark.barkd()).await;
	let source_vtxo = bark.vtxos().await.into_iter().next().unwrap();

	// Position source 10 blocks from expiry. Push blocks in chunks so the
	// daemon's onchain sync + round-events stream stay alive — pushing 400+
	// blocks at once destabilises the gRPC stream and `run_lightning_sync`
	// can get skipped for many seconds, masking whether the auto-exit fired.
	let refresh_threshold = bark.config().vtxo_refresh_expiry_threshold;
	let target_tip = source_vtxo.expiry_height - 10;
	push_blocks_chunked(&ctx, &bark, target_tip, 20).await;
	let post_push_tip = ctx.bitcoind().sync_client().tip().unwrap().height;
	let remaining = source_vtxo.expiry_height.saturating_sub(post_push_tip);
	assert!(
		remaining > 0 && remaining < refresh_threshold,
		"source must be inside refresh threshold (remaining {}, threshold {})",
		remaining, refresh_threshold,
	);

	let preimage = Preimage::from(rand::random::<[u8; 32]>());
	let payment_hash = preimage.compute_payment_hash();
	let payment_hash_bytes: [u8; 32] = payment_hash.into();
	let bolt11 = lightning.external.hold_invoice(payment_hash_bytes, btc(1)).await;

	// Snapshot the HTLC VTXO ID before initiating so we can later prove
	// that THAT specific VTXO was exited (not some unrelated VTXO from
	// another auto-exit path).
	let _ = bark.try_pay_lightning(bolt11, None, false).await;
	let htlc_id = bark.vtxos().await.into_iter()
		.find(|v| v.policy_type == VtxoPolicyKind::ServerHtlcSend)
		.expect("HTLC VTXO must exist immediately after initiating pay")
		.id;

	wait_for_exit_count_loose(&bark, 1, Duration::from_secs(90)).await;
	let exits = bark.list_exits().await;
	assert_eq!(
		exits.len(), 1,
		"a near-expiry source + stuck HOLD invoice should produce one auto-exit",
	);
	assert_eq!(
		exits[0].vtxo_id, htlc_id,
		"the auto-exit must be for the HTLC VTXO produced by THIS pay",
	);

	// Movement-level proof that the exit came from the lightning-pay
	// revocation-failure branch at bark/src/lightning/pay.rs:384, not from
	// some other auto-exit path.
	let send_mvt = bark.history().await.into_iter()
		.find(|m| m.subsystem.name == "bark.lightning_send")
		.expect("lightning_send movement should exist");
	assert_eq!(send_mvt.status, MovementStatus::Failed,
		"lightning_send must be marked Failed by the auto-exit branch");
	assert!(send_mvt.exited_vtxos.contains(&htlc_id),
		"lightning_send.exited_vtxos must contain the HTLC VTXO — proves the \
		 exit came from bark/src/lightning/pay.rs:384 (not a different path)");
	assert!(send_mvt.output_vtxos.is_empty() || send_mvt.output_vtxos.iter().all(|id| *id != htlc_id),
		"HTLC VTXO must be in exited_vtxos, not output_vtxos");

	println!(
		"near-expiry-hold: source_remaining={} auto-exit state={:?}",
		remaining, exits[0].state,
	);

	lightning.external.cancel_hold_invoice(payment_hash_bytes).await;
}

/// **Pay HOLD invoice with a source VTXO already past `expiry_height` —
/// auto-exit fires.**
///
/// Same shape as the near-expiry test but more extreme: tip is past the
/// source's `expiry_height` at the time of pay. Bark's `expired`
/// predicate is true; server's attempt is `Submitted` and
/// `tip ≤ htlc_expiry` (still well within the 258-block HTLC delta), so
/// the server still refuses revocation. Auto-exit fires.
#[tokio::test]
async fn pay_hold_invoice_with_expired_source_triggers_exit() {
	require_bark_version!(> "0.2.0");
	let ctx = TestContext::new(
		"lightningd/pay_hold_invoice_with_expired_source_triggers_exit",
	).await;
	let lightning = ctx.new_lightning_setup("lightningd").await;
	let srv = ctx.captaind("server").lightningd(&lightning.internal)
		.funded(btc(10)).create().await;
	srv.wait_for_vtxopool(&ctx).await;

	let bark = ctx.bark("bark", &srv).funded(btc(3)).create().await;
	let board_amount = btc(2);
	bark.board(board_amount).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ark_testing::wait::wait_for_boards_synced(bark.barkd()).await;
	let source_vtxo = bark.vtxos().await.into_iter().next().unwrap();

	// Push tip 5 blocks past source.expiry_height in chunks so the daemon's
	// onchain sync + round-events stream stay alive (see comment on the
	// near-expiry test).
	push_blocks_chunked(&ctx, &bark, source_vtxo.expiry_height + 5, 20).await;
	let post_push_tip = ctx.bitcoind().sync_client().tip().unwrap().height;
	assert!(
		post_push_tip > source_vtxo.expiry_height,
		"tip {} should be past source expiry {}",
		post_push_tip, source_vtxo.expiry_height,
	);

	let preimage = Preimage::from(rand::random::<[u8; 32]>());
	let payment_hash = preimage.compute_payment_hash();
	let payment_hash_bytes: [u8; 32] = payment_hash.into();
	let bolt11 = lightning.external.hold_invoice(payment_hash_bytes, btc(1)).await;

	bark.try_pay_lightning(bolt11, None, false).await
		.expect("initiating the pay should succeed even with expired source");

	// Snapshot the HTLC VTXO ID so we can prove it was the exited one.
	let htlc_id = bark.vtxos().await.into_iter()
		.find(|v| v.policy_type == VtxoPolicyKind::ServerHtlcSend)
		.expect("HTLC VTXO must exist immediately after initiating pay")
		.id;

	wait_for_exit_count_loose(&bark, 1, Duration::from_secs(90)).await;
	let exits = bark.list_exits().await;
	assert_eq!(
		exits.len(), 1,
		"an already-expired source + stuck HOLD invoice should produce one auto-exit",
	);
	assert_eq!(
		exits[0].vtxo_id, htlc_id,
		"the auto-exit must be for the HTLC VTXO produced by THIS pay, \
		 not some unrelated VTXO from another auto-exit path",
	);

	let send_mvt = bark.history().await.into_iter()
		.find(|m| m.subsystem.name == "bark.lightning_send")
		.expect("lightning_send movement should exist");
	assert_eq!(send_mvt.status, MovementStatus::Failed,
		"lightning_send must be marked Failed by the auto-exit branch");
	assert!(send_mvt.exited_vtxos.contains(&htlc_id),
		"lightning_send.exited_vtxos must contain the HTLC VTXO — proves the \
		 exit came from bark/src/lightning/pay.rs:384");

	println!(
		"expired-source-hold: source_expiry={} tip={} auto-exit state={:?}",
		source_vtxo.expiry_height, post_push_tip, exits[0].state,
	);

	lightning.external.cancel_hold_invoice(payment_hash_bytes).await;
}

/// Wait until an `AtomicUsize` reaches at least `target`. Used to wait for
/// the daemon to have produced a deterministic, observable side-effect
/// (e.g. proxy received N RPC calls) before asserting a negative outcome.
async fn wait_for_at_least(
	counter: &Arc<AtomicUsize>, target: usize, timeout: Duration,
) {
	let poll = Duration::from_millis(250);
	let start = std::time::Instant::now();
	loop {
		if counter.load(Ordering::Relaxed) >= target {
			return;
		}
		if start.elapsed() > timeout {
			panic!(
				"counter did not reach {} within {:?} (current: {})",
				target, timeout, counter.load(Ordering::Relaxed),
			);
		}
		tokio::time::sleep(poll).await;
	}
}

/// Push the chain to `target_tip` in chunks no larger than `chunk_size`,
/// waiting for the daemon to sync each chunk. This avoids the destabilising
/// effect of dumping 400+ blocks at once, which can knock the round-events
/// gRPC stream offline and skip `run_lightning_sync` ticks.
async fn push_blocks_chunked(
	ctx: &TestContext, bark: &ark_testing::Bark, target_tip: bitcoin_ext::BlockHeight,
	chunk_size: u32,
) {
	use bitcoin_ext::rpc::BitcoinRpcExt;
	loop {
		let tip = ctx.bitcoind().sync_client().tip().unwrap().height;
		if tip >= target_tip {
			return;
		}
		let remaining = target_tip - tip;
		let n = std::cmp::min(remaining, chunk_size);
		ctx.generate_blocks(n).await;
		ark_testing::wait::wait_for_chain_tip_synced(ctx, bark.barkd()).await;
	}
}

/// Loose-timeout variant of `wait_for_exit_count`. The shared helper's 30s
/// ceiling is too tight when these tests run alongside other resource-heavy
/// integration tests — the daemon sync loop can take more than one full tick
/// to land the auto-exit after the lightning send is initiated.
async fn wait_for_exit_count_loose(
	bark: &ark_testing::Bark, expected: usize, timeout: Duration,
) {
	let poll = Duration::from_millis(500);
	let start = std::time::Instant::now();
	loop {
		let count = bark.list_exits().await.len();
		if count == expected {
			return;
		}
		if start.elapsed() > timeout {
			panic!(
				"exit count did not reach {} within {:?} (current: {})",
				expected, timeout, count,
			);
		}
		tokio::time::sleep(poll).await;
	}
}

#[tokio::test]
async fn revoke_rpc_unavailable_near_expiry_triggers_exit() {
	require_bark_version!(> "0.2.0");
	let ctx = TestContext::new(
		"lightningd/revoke_rpc_unavailable_near_expiry_triggers_exit",
	).await;
	let lightning = ctx.new_lightning_setup_no_channel("lightningd").await;
	let srv = ctx.captaind("server").lightningd(&lightning.internal)
		.funded(btc(10)).create().await;
	srv.wait_for_vtxopool(&ctx).await;

	#[derive(Clone)]
	struct UnavailableRevokeProxy;

	#[async_trait::async_trait]
	impl captaind::proxy::ArkRpcProxy for UnavailableRevokeProxy {
		async fn request_lightning_pay_htlc_revocation(
			&self,
			_upstream: &mut ArkClient,
			_req: protos::ArkoorPackageCosignRequest,
		) -> Result<protos::ArkoorPackageCosignResponse, tonic::Status> {
			Err(tonic::Status::unavailable("server temporarily unavailable"))
		}
	}

	let proxy = srv.start_proxy_no_mailbox(UnavailableRevokeProxy).await;
	let bark = ctx.bark("bark", &proxy.address).funded(btc(3)).create().await;
	let board_amount = btc(2);
	bark.board(board_amount).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ark_testing::wait::wait_for_boards_synced(bark.barkd()).await;
	let source_vtxo = bark.vtxos().await.into_iter().next().unwrap();

	let refresh_threshold = bark.config().vtxo_refresh_expiry_threshold;
	let tip = ctx.bitcoind().sync_client().tip().unwrap().height;
	let target_tip = source_vtxo.expiry_height - 10;
	ctx.generate_blocks(target_tip.saturating_sub(tip)).await;
	ark_testing::wait::wait_for_chain_tip_synced(&ctx, bark.barkd()).await;
	let post_push_tip = ctx.bitcoind().sync_client().tip().unwrap().height;
	let remaining = source_vtxo.expiry_height.saturating_sub(post_push_tip);
	assert!(remaining > 0 && remaining < refresh_threshold);

	let invoice = lightning.external
		.invoice(Some(btc(1)), "unavailable_near_expiry", "x").await;
	let _ = bark.try_pay_lightning(invoice, None, true).await;

	ark_testing::wait::wait_for_exit_count(bark.barkd(), 1).await;
	let exits = bark.list_exits().await;
	assert_eq!(exits.len(), 1, "RPC error during revocation should also trigger the auto-exit");
	println!("auto-exit triggered on RPC error: state={:?}", exits[0].state);
}

#[tokio::test]
async fn server_allows_claim_receive_with_vtxo_proof() {
	let ctx = TestContext::new("lightningd/server_allows_claim_receive_with_vtxo_proof").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server with anti-dos enabled and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).cfg(|cfg| {
		cfg.ln_receive_anti_dos_required = true;
	}).create().await;
	ctx.fund_captaind(&srv, btc(10)).await;

	// Start a bark and create a VTXO to be able to board
	let bark = Arc::new(ctx.bark("bark1", &srv).funded(btc(3)).create().await);
	bark.board_and_confirm_and_register(&ctx, btc(2)).await;

	let invoice_info = bark.bolt11_invoice(btc(1)).await;

	let res = tokio::spawn(async move {
		lightning.external.pay_bolt11(invoice_info.invoice).await;
	});

	srv.wait_for_vtxopool(&ctx).await;

	bark.lightning_receive_all().wait_millis(20_000).await;

	// HTLC settlement on lightning side
	res.ready().await.unwrap();

	assert_eq!(bark.spendable_balance().await, btc(3));
}



/// Stress test for the TrackAll stream subscription.
///
/// This test creates multiple invoices and pays them concurrently to verify
/// that the TrackAll stream correctly handles multiple simultaneous HTLC
/// subscriptions without missing any events.
#[tokio::test]
async fn stress_test_track_all_stream() {
	let ctx = TestContext::new("lightningd/stress_test_track_all_stream").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server linked to the receiver lightning node (for incoming payments)
	let srv = ctx.captaind("server").lightningd(&lightning.internal).funded(btc(50)).create().await;
	srv.wait_for_vtxopool(&ctx).await;

	// Create a bark wallet that will receive multiple payments
	const NUM_INVOICES: usize = 5;
	let invoice_amount = sat(100_000);
	let board_amount = btc(1);

	info!("Creating bark wallet with {} invoices", NUM_INVOICES);

	let bark = Arc::new(ctx.bark("bark", &srv).funded(btc(3)).create().await);
	bark.board_and_confirm_and_register(&ctx, board_amount).await;

	// Create all invoices upfront
	info!("Creating {} invoices", NUM_INVOICES);
	let mut invoices = Vec::new();
	for i in 0..NUM_INVOICES {
		let invoice_info = bark.bolt11_invoice(invoice_amount).await;
		let invoice = Bolt11Invoice::from_str(&invoice_info.invoice).unwrap();
		info!("Created invoice {} with payment_hash {}", i, invoice.payment_hash());
		invoices.push(invoice_info.invoice.clone());
	}

	// Pay all invoices and claim them - payments go in background, claims happen concurrently
	info!("Starting payments and claims for {} invoices", NUM_INVOICES);

	// Move sender into a single spawn that pays all invoices using join
	let invoices_for_payment = invoices.clone();
	let payment_handle = tokio::spawn(async move {
		// Use join to pay all invoices concurrently with the same sender
		let i1 = invoices_for_payment[0].clone();
		let i2 = invoices_for_payment[1].clone();
		let i3 = invoices_for_payment[2].clone();
		let i4 = invoices_for_payment[3].clone();
		let i5 = invoices_for_payment[4].clone();
		tokio::join!(
			lightning.external.pay_bolt11(i1),
			lightning.external.pay_bolt11(i2),
			lightning.external.pay_bolt11(i3),
			lightning.external.pay_bolt11(i4),
			lightning.external.pay_bolt11(i5),
		)
	});

	// Claim all invoices concurrently
	let mut claim_handles = Vec::new();
	for (i, invoice) in invoices.into_iter().enumerate() {
		let bark_clone = bark.clone();
		let handle = tokio::spawn(async move {
			info!("Claiming invoice {}", i);
			bark_clone.lightning_receive(&invoice).wait_millis(60_000).await;
			info!("Claim {} completed", i);
			i
		});
		claim_handles.push(handle);
	}

	// Wait for all payments to complete
	info!("Waiting for all payments to complete");
	payment_handle.await.expect("payment task panicked");

	info!("Waiting for all claims to complete");
	for handle in claim_handles {
		let i = handle.await.expect("claim task panicked");
		info!("Claim task {} completed", i);
	}

	// Verify bark wallet received the correct amount
	info!("Verifying balance");
	let expected_received = invoice_amount * NUM_INVOICES as u64;
	let expected_balance = board_amount + expected_received;
	let actual_balance = bark.spendable_balance().await;

	info!("Expected {}, actual {}", expected_balance, actual_balance);
	assert_eq!(
		actual_balance, expected_balance,
		"Balance mismatch: expected {}, got {}",
		expected_balance, actual_balance
	);

	// Verify no pending receives left
	let receives = bark.list_lightning_receives().await;
	assert!(
		receives.is_empty(),
		"Should have no pending receives, but has {}",
		receives.len()
	);

	// Verify no locked VTXOs
	let vtxos = bark.vtxos().await;
	assert!(
		!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })),
		"Should not have any locked VTXOs"
	);

	info!("Stress test completed successfully: {} invoices processed", NUM_INVOICES);
}


async fn bark_can_claim_all_claimable_receives(
	ctx: &TestContext,
	_lightning: &LightningPaymentSetup,
	srv: &Captaind,
	pay: impl AsyncFn(String),
) {
	srv.wait_for_vtxopool(&ctx).await;

	// Start a bark and create a VTXO to be able to board
	let bark = ctx.bark("bark1", srv).funded(btc(3)).create().await;
	bark.board_and_confirm_and_register(&ctx, btc(2)).await;

	let invoice_info_1 = bark.bolt11_invoice(btc(1)).await;
	let invoice_info_2 = bark.bolt11_invoice(btc(1)).await;

	tokio::join!(
		pay(invoice_info_1.invoice),
		pay(invoice_info_2.invoice),
		bark.lightning_receive_all().wait_millis(30_000),
	);

	assert_eq!(bark.spendable_balance().await, btc(4));
}
lightning_test!(bark_can_claim_all_claimable_receives);

#[tokio::test]
async fn bark_can_cancel_lightning_receive() {
	require_bark_version!(== "DIRTY");

	let ctx = TestContext::new("lightningd/bark_can_cancel_lightning_receive").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).funded(btc(10)).create().await;

	// Start a bark and create a VTXO to be able to board
	let bark = ctx.bark("bark", &srv).funded(btc(3)).create().await;
	let board_amount = btc(2);
	bark.board_and_confirm_and_register(&ctx, board_amount).await;

	// Create an invoice but don't pay it
	let pay_amount = btc(1);
	let invoice_info = bark.bolt11_invoice(pay_amount).await;

	// The invoice should appear as a pending receive
	let receives = bark.list_lightning_receives().await;
	assert_eq!(receives.len(), 1);

	// Cancel the pending receive
	bark.cancel_lightning_receive(&invoice_info.invoice).await;

	// The pending receive should be gone
	let receives = bark.list_lightning_receives().await;
	assert!(receives.is_empty(), "pending receive should be removed after cancellation");

	// Balance should be unchanged
	assert_eq!(bark.spendable_balance().await, board_amount);
}

#[tokio::test]
async fn bark_cannot_cancel_lightning_receive_after_preimage_revealed() {
	require_bark_version!(== "DIRTY");

	let ctx = TestContext::new("lightningd/bark_cannot_cancel_after_preimage_revealed").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	let srv = ctx.captaind("srv").lightningd(&lightning.internal).funded(btc(10)).create().await;

	// Proxy drops claim_lightning_receive so the cooperative settlement fails,
	// but the preimage has already been revealed locally before the RPC.
	#[derive(Clone)]
	struct DropClaim;
	#[async_trait::async_trait]
	impl captaind::proxy::ArkRpcProxy for DropClaim {
		async fn claim_lightning_receive(
			&self,
			_upstream: &mut ArkClient,
			_req: protos::ClaimLightningReceiveRequest,
		) -> Result<protos::ArkoorPackageCosignResponse, tonic::Status> {
			Err(tonic::Status::internal("blocked claim"))
		}
	}

	let proxy = srv.start_proxy_no_mailbox(DropClaim).await;

	let bark = ctx.bark("bark", &proxy.address).funded(btc(3)).create().await;
	bark.board(btc(2)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ark_testing::wait::wait_for_boards_synced(bark.barkd()).await;

	let invoice_info = bark.bolt11_invoice(btc(1)).await;

	let cloned_invoice = invoice_info.clone();
	tokio::spawn(async move {
		lightning.external.pay_bolt11(cloned_invoice.invoice).await;
	});

	// The claim will fail because the proxy drops claim_lightning_receive,
	// but set_preimage_revealed has already been called locally.
	let _ = bark.try_lightning_receive(&invoice_info.invoice).await;

	// Trying to cancel should fail because the preimage has been revealed
	let err = bark.try_cancel_lightning_receive(&invoice_info.invoice).await.unwrap_err();
	let err_str = format!("{:#}", err);
	assert!(err_str.contains("cannot cancel: preimage has already been revealed"),
		"expected preimage-revealed error, got: {}", err_str);
}

/// Test bolt11 receive over a 5-hop lightning route.
///
/// Topology: sender → hop1 → hop2 → ... → hop4 → receiver
/// (5 nodes total, 4 channels)
#[tokio::test]
async fn bark_can_receive_lightning_long_route() {
	let ctx = TestContext::new("lightningd/bark_can_receive_lightning_long_route").await;

	const NUM_HOPS: usize = 5;

	// Create all nodes. The receiver has offers disabled for bolt12.
	let receiver = ctx.lightningd("ln_node_0").create().await;
	let mut nodes: Vec<Arc<Lightningd>> = vec![Arc::new(receiver)];

	for i in 1..NUM_HOPS - 1 {
		let node = ctx.lightningd(format!("ln_node_{}", i)).create().await;
		nodes.push(Arc::new(node));
	}
	let sender = Arc::new(ctx.lightningd(format!("ln_node_{}", NUM_HOPS - 1)).create().await);
	nodes.push(sender.clone());

	// Fund all nodes except receiver (index 0)
	for node in &nodes[1..] {
		ctx.fund_lightning(node, btc(10)).await;
	}
	let height = ctx.generate_blocks(6).await;
	for node in &nodes {
		node.wait_for_block(height).await;
	}

	// Connect and fund channels: node[0] <-> node[1] <-> ... <-> node[N-1]
	for i in 0..NUM_HOPS - 1 {
		nodes[i + 1].connect(&nodes[i]).await;
		let funding_txid = nodes[i + 1].fund_channel(&nodes[i], btc(5)).await;
		ctx.await_transaction(funding_txid).await;
	}

	// Confirm all channel funding txs
	ctx.generate_blocks(6).await;

	// Wait for gossip to propagate the full route
	// The sender needs to see all channels to find the route
	sender.wait_for_gossip(NUM_HOPS - 1).await;

	// Server linked to receiver CLN
	let srv = ctx.captaind("server").lightningd(&nodes[0]).funded(btc(10)).create().await;

	let bark = Arc::new(ctx.bark("bark", &srv).funded(btc(10)).create().await);
	bark.board_and_confirm_and_register(&ctx, btc(8)).await;

	// ---- Bolt11 receive over the long route ----
	info!("=== Bolt11 receive over {}-hop route ===", NUM_HOPS);
	let bolt11_amount = sat(500_000);
	let invoice_info = bark.bolt11_invoice(bolt11_amount).await;

	let invoice_str = invoice_info.invoice.clone();
	let sender_clone = sender.clone();
	let bolt11_pay = tokio::spawn(async move {
		sender_clone.pay_bolt11(invoice_str).await
	});

	srv.wait_for_vtxopool(&ctx).await;

	bark.lightning_receive(&invoice_info.invoice).wait_millis(10_000).await;
	bolt11_pay.ready().await.unwrap();

	assert_eq!(bark.spendable_balance().await, btc(8) + bolt11_amount);
	info!("Bolt11 receive over long route succeeded");
}

/// Exhaust the Lightning receive claim retry budget and confirm we fall back
/// to exiting the HTLC-recv VTXOs on-chain.
#[tokio::test]
async fn bark_exits_lightning_receive_after_retry_budget_exhausted() {
	require_bark_version!(== "DIRTY");

	let ctx = TestContext::new("lightningd/exits_after_retry_budget_exhausted").await;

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
	let bark = ctx.bark("bark", &proxy.address).funded(btc(3)).cfg(move |cfg| {
		cfg.lightning_receive_claim_retries = retries;
	}).create().await;
	bark.board(btc(2)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	let invoice_info = bark.bolt11_invoice(btc(1)).await;

	let cloned_invoice = invoice_info.clone();
	tokio::spawn(async move {
		lightning.external.pay_bolt11(cloned_invoice.invoice).await;
	});

	// 1 initial attempt + 3 retries with 2s/4s/8s backoff = ~14s of waiting,
	// plus payment routing and the on-chain exit start. Allow generous slack.
	// We don't assert on the wrapper's return value: barkd's REST surface only
	// exposes `finished_at`, which is set both on successful claim AND on the
	// on-chain-exit fallback after retries exhaust. The real outcome to verify
	// is below — server saw retries+1 attempts and the VTXO is now exiting.
	let _ = bark.try_lightning_receive(&invoice_info.invoice).wait_millis(60_000).await;

	assert_eq!(attempts.load(Ordering::Relaxed), usize::from(retries) + 1,
		"server should see one claim per attempt (initial + each retry)");

	// The HTLC-recv VTXO must have been moved into an on-chain exit.
	let exits = bark.list_exits().await;
	assert_eq!(exits.len(), 1, "should have started an exit for the HTLC-recv VTXO");
	assert!(matches!(exits[0].state, ExitState::Start(_)),
		"exit should be in Start state, got: {:?}", exits[0].state);
}

/// A transient claim failure should be absorbed by the retry budget and the
/// receive should ultimately settle off-chain.
#[tokio::test]
async fn bark_completes_lightning_receive_after_transient_claim_failures() {
	require_bark_version!(== "DIRTY");

	let ctx = TestContext::new("lightningd/completes_after_transient_claim_failures").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	let srv = ctx.captaind("srv").lightningd(&lightning.internal).funded(btc(10)).create().await;

	/// Fails the first `remaining` calls, then forwards subsequent ones. Use
	/// AtomicI8 so the counter can go negative without wrapping concerns once
	/// we start forwarding.
	#[derive(Clone)]
	struct FailThenSucceed(Arc<AtomicI8>);
	#[async_trait::async_trait]
	impl captaind::proxy::ArkRpcProxy for FailThenSucceed {
		async fn claim_lightning_receive(
			&self,
			upstream: &mut ArkClient,
			req: protos::ClaimLightningReceiveRequest,
		) -> Result<protos::ArkoorPackageCosignResponse, tonic::Status> {
			let prev = self.0.fetch_sub(1, Ordering::Relaxed);
			if prev > 0 {
				Err(tonic::Status::internal("simulated transient claim failure"))
			} else {
				Ok(upstream.claim_lightning_receive(req).await?.into_inner())
			}
		}
	}

	// Fail the first two attempts so the third one (within a budget of 3
	// retries) succeeds. Backoff: 2s + 4s of sleeps.
	let counter = Arc::new(AtomicI8::new(2));
	let proxy = srv.start_proxy_no_mailbox(FailThenSucceed(counter.clone())).await;

	let bark = ctx.bark("bark", &proxy.address).funded(btc(3)).cfg(|cfg| {
		cfg.lightning_receive_claim_retries = 3;
	}).create().await;
	let board_amount = btc(2);
	bark.board_and_confirm_and_register(&ctx, board_amount).await;

	let pay_amount = btc(1);
	let invoice_info = bark.bolt11_invoice(pay_amount).await;

	let cloned_invoice = invoice_info.clone();
	tokio::spawn(async move {
		lightning.external.pay_bolt11(cloned_invoice.invoice).await;
	});

	bark.lightning_receive(&invoice_info.invoice).wait_millis(30_000).await;

	assert_eq!(bark.spendable_balance().await, board_amount + pay_amount);
	assert!(bark.list_exits().await.is_empty(),
		"no exit should have been triggered after a successful retry");
	assert!(counter.load(Ordering::Relaxed) <= 0,
		"proxy should have served at least the failure budget");
}
