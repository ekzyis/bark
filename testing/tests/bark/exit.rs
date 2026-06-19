use std::iter;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use bitcoin::{Amount, FeeRate};

use ark::lightning::{Invoice, PaymentHash};
use ark::vtxo::{VtxoId, VtxoPolicyKind};
use bark_json::movements::{MovementDestination, MovementStatus, PaymentMethod};
use bark_json::exit::ExitState;
use bark_json::primitives::VtxoStateInfo;
use bitcoin_ext::rpc::BitcoinRpcExt;
use server_rpc::protos::{self, lightning_payment_status};

use ark_testing::{BarkCli, TestContext, btc, require_bark_version, sat, signed_sat};
use ark_testing::constants::{BOARD_CONFIRMATIONS, ROUND_CONFIRMATIONS};
use ark_testing::daemon::captaind::{self, ArkClient};
use ark_testing::exit::{complete_exit, progress_exit_until_awaiting_delta};

// Stays on `bark_cli`: the daemon broadcasts one CPFP per exit-tx level
// (round root + leaf), spending more onchain fees than the CLI's single
// CPFP. Until the per-level CPFP strategy is reconciled with the CLI's,
// the historical balance assertion only holds for the CLI binary.
#[tokio::test]
async fn simple_exit() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("exit/simple_exit").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let bark = ctx.bark_cli("bark1", &srv).funded(sat(1_000_000)).create().await;
	ctx.generate_blocks(1).await;

	bark.board(sat(500_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	ctx.refresh_all(&srv, &[&bark]).await;
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;

	srv.stop().await.unwrap();
	bark.start_exit_all().await;
	complete_exit(&ctx, &bark).await;

	bark.claim_all_exits(bark.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;

	// Wallet has 1_000_000 sats of funds minus fees
	assert_eq!(bark.onchain_balance().await, sat(997_201));
}

// Stays on `bark_cli`: the daemon's autonomous onchain sync loop sees the
// RBF replacement on chain and rewrites the wallet's record of the
// self-broadcast exit before the test's assertions land. The CLI has no
// background sync, so the wallet keeps its broadcast txid.
#[tokio::test]
async fn exit_oor_ping_pong_then_rbf_tx() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("exit/exit_oor_ping_pong_then_rbf_tx").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;

	let mut bark1 = ctx.bark_cli("bark1", &srv).cfg(|cfg| {
		cfg.fallback_fee_rate = Some(FeeRate::from_sat_per_vb_u32(1));
	}).try_create().await.unwrap();
	let mut bark2 = ctx.bark_cli("bark2", &srv).cfg(|cfg| {
		cfg.fallback_fee_rate = Some(FeeRate::from_sat_per_vb_u32(100));
	}).try_create().await.unwrap();
	bark1.set_timeout(Duration::from_secs(2 * 60));
	bark2.set_timeout(Duration::from_secs(2 * 60));

	ctx.fund_bark_cli(&bark1, sat(1_000_000)).await;
	ctx.fund_bark_cli(&bark2, sat(1_000_000)).await;
	bark1.board(sat(900_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	// Bounce the same VTXO between the two barks
	bark1.send_oor(bark2.address().await, sat(550_000)).await;
	bark2.send_oor(bark1.address().await, sat(150_000)).await;
	bark1.send_oor(bark2.address().await, sat(500_000)).await;
	bark2.send_oor(bark1.address().await, sat(400_000)).await;

	// Force a sync
	bark1.sync().await;
	bark2.sync().await;

	ctx.refresh_all(&srv, &[&bark1, &bark2]).await;
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;

	// Exit the funds
	srv.stop().await.unwrap();
	bark1.start_exit_all().await;
	bark2.start_exit_all().await;

	// Progress once so we have transactions stuck in the mempool
	async fn await_propagation(ctx: &TestContext, primary: &BarkCli, secondary: &BarkCli) {
		// We have to use the no-sync variant until we track the fee-rate of packages built
		// from the onchain wallet and those broadcast by a third party. Else the syncing process
		// will download a lower fee-rate package from the mempool until esplora syncs the higher
		// fee-rate package.
		let child_txs = primary.list_exits_with_txs_no_sync().await.into_iter().flat_map(|s| {
			s.transactions.into_iter().filter_map(|package| package.child)
		});
		ctx.await_transactions_across_nodes(
			child_txs.into_iter().map(|child_tx| child_tx.info.txid),
			iter::once(secondary).filter_map(|b| b.bitcoind()),
		).await;
	}

	bark1.progress_exit().await;
	await_propagation(&ctx, &bark1, &bark2).await;
	bark2.progress_exit().await;

	await_propagation(&ctx, &bark2, &bark1).await;
	assert_eq!(bark1.list_exits().await.len(), 1, "We should have one exit");
	assert_eq!(bark2.list_exits().await.len(), 2, "We have two exits");

	complete_exit(&ctx, &bark1).await;
	complete_exit(&ctx, &bark2).await;

	// Claim the funds and check we have the correct funds
	bark1.list_exits().await;
	bark2.list_exits().await;
	bark1.claim_all_exits(bark1.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;

	bark2.claim_all_exits(bark2.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;

	assert_eq!(bark1.onchain_balance().await, sat(497_968));
	assert_eq!(bark1.onchain_utxos().await.len(), 2, "We should have board change and a claim UTXO");
	assert_eq!(bark2.onchain_balance().await, sat(1_286_175));
	assert_eq!(bark2.onchain_utxos().await.len(), 2, "We should have the funding and a claim UTXO");
}

// Stays on `bark_cli`: the daemon's autonomous maintenance loop schedules
// a refresh on the change VTXO once it's near expiry, which leaves it in
// the `Locked` state long after `complete_exit` returns. The test's final
// "no locked vtxos" assertion is therefore not satisfiable against the
// daemon without rewriting it to tolerate ongoing maintenance, which would
// weaken what it actually checks. The CLI has no autonomous maintenance
// loop, so the assertion holds there.
#[tokio::test]
async fn bark_should_exit_a_pending_htlc_out_that_server_refuse_to_revoke() {
	require_bark_version!(> "0.2.5");

	let ctx = TestContext::new("exit/bark_should_exit_a_pending_htlc_out_that_server_refuse_to_revoke").await;

	let lightning = ctx.new_lightning_setup_no_channel("lightningd").await;
	// No channels are created so that payment will fail

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).funded(btc(10)).create().await;

	/// This proxy will refuse to revoke the htlc out.
	#[derive(Clone)]
	struct Proxy;

	#[async_trait::async_trait]
	impl captaind::proxy::ArkRpcProxy for Proxy {
		async fn initiate_lightning_payment(
			&self, _upstream: &mut ArkClient, _req: protos::InitiateLightningPaymentRequest,
		) -> Result<protos::Empty, tonic::Status> {
			Ok(protos::Empty {})
		}

		async fn check_lightning_payment(
			&self, _upstream: &mut ArkClient,
			_req: protos::CheckLightningPaymentRequest,
		) -> Result<protos::LightningPaymentStatus, tonic::Status> {
			Ok(protos::LightningPaymentStatus {
				payment_status: Some(lightning_payment_status::PaymentStatus::Pending(protos::Empty {})),
			})
		}

		async fn request_lightning_pay_htlc_revocation(
			&self, _upstream: &mut ArkClient,
			_req: protos::ArkoorPackageCosignRequest,
		) -> Result<protos::ArkoorPackageCosignResponse, tonic::Status> {
			Err(tonic::Status::internal("Refused to revoke htlc out"))
		}
	}

	let proxy = srv.start_proxy_no_mailbox(Proxy).await;

	// Start a bark and create a VTXO
	let onchain_amount = btc(3);
	let board_amount = btc(2);
	let bark_1 = ctx.bark_cli("bark-1", &proxy.address).funded(onchain_amount).create().await;

	// Board funds into the Ark
	bark_1.board(board_amount).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	// Create a payable invoice
	let invoice_amount = btc(1);
	let invoice = Invoice::from_str(
		&lightning.external.invoice(Some(invoice_amount), "test_payment", "A test payment").await,
	).unwrap();

	// Try send coins through lightning
	assert_eq!(bark_1.spendable_balance().await, board_amount);
	bark_1.pay_lightning(invoice.to_string(), None).await;

	// We need to ensure the HTLC expires so an exit will be triggered.
	let tip = ctx.bitcoind().sync_client().tip().unwrap();
	let desired_height = {
		let bark = bark_1.client().await;
		let htlc = bark.vtxos().await.unwrap().into_iter().find(
			|v| v.policy_type() == VtxoPolicyKind::ServerHtlcSend
		).unwrap();
		htlc.expiry_height() - bark.config().vtxo_refresh_expiry_threshold + 1
	};
	ctx.generate_blocks(desired_height - tip.height).await;

	// Without `allow_lightning_send_to_exit`, the sync moves the action
	// through `RevocableHtlcs` → `RevocationFailed` and parks, but does
	// not start any exit. The send must be reported as stuck.
	bark_1.sync().await;
	assert!(
		bark_1.list_exits().await.is_empty(),
		"exit must not start without `allow_lightning_send_to_exit`",
	);
	assert_eq!(
		bark_1.client().await.stuck_failed_lightning_sends().await.unwrap().len(), 1,
		"send should be reported as stuck",
	);

	// Opt in and sync again: the on_retry branch picks up the flag and
	// the action exits its HTLCs.
	bark_1.client().await.allow_lightning_send_to_exit(invoice.payment_hash()).await.unwrap();
	bark_1.sync().await;

	// Should start an exit. sync() may already advance it from Start to
	// Processing, so accept either state, but still pin the height it recorded.
	let exit_state = &bark_1.list_exits().await[0].state;
	let tip_height = match exit_state {
		ExitState::Start(s) => s.tip_height,
		ExitState::Processing(s) => s.tip_height,
		other => panic!("expected exit to be starting/processing, got {:?}", other),
	};
	assert_eq!(tip_height, desired_height);
	complete_exit(&ctx, &bark_1).await;

	bark_1.claim_all_exits(bark_1.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;
	// Drive the exit past Claimable → Claimed now that the drain has confirmed.
	bark_1.progress_exit().await;
	assert_eq!(bark_1.onchain_balance().await, sat(199_994_174));

	assert_eq!(bark_1.offchain_balance().await.pending_lightning_send, btc(0));
	let vtxos = bark_1.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");

	// Check that we have a lightning send -> exit movement chain. Locate
	// each movement by subsystem rather than positionally — barkd's
	// autonomous loop may insert a `bark.round/refresh (pending)` entry
	// when an HTLC VTXO is approaching its expiry threshold, which the
	// CLI never produced.
	let movements = bark_1.history().await;
	let send_movement = movements.iter()
		.find(|m| m.subsystem.name == "bark.lightning_send")
		.expect("expected a lightning_send movement");
	let exit_movement = movements.iter()
		.find(|m| m.subsystem.name == "bark.exit")
		.expect("expected an exit movement");

	// Verify send movement
	assert_eq!(send_movement.status, MovementStatus::Failed);
	assert_eq!(send_movement.subsystem.name, "bark.lightning_send");
	assert_eq!(send_movement.subsystem.kind, "send");
	assert_eq!(send_movement.intended_balance, -invoice_amount.to_signed().unwrap());
	assert_eq!(send_movement.effective_balance, signed_sat(0));
	assert_eq!(send_movement.offchain_fee, sat(0));
	assert_eq!(send_movement.sent_to.len(), 1);
	assert_eq!(send_movement.sent_to.first().unwrap(), &MovementDestination {
		destination: PaymentMethod::Invoice(invoice.to_string()),
		amount: invoice_amount,
	});
	assert_eq!(send_movement.received_on.len(), 0);
	assert_eq!(send_movement.input_vtxos.len(), 1);
	assert_eq!(send_movement.output_vtxos.len(), 1); // HTLC VTXOs aren't included here
	assert_eq!(send_movement.exited_vtxos.len(), 1); // HTLC VTXO is included here
	assert_eq!(send_movement.time.completed_at.is_some(), true);

	assert_eq!(send_movement.metadata.is_some(), true);
	let metadata = send_movement.metadata.as_ref().unwrap();
	let payment_hash = metadata.get("payment_hash").map(|ph| serde_json::from_value::<PaymentHash>(ph.clone()).unwrap());
	let htlc_vtxos = metadata.get("htlc_vtxos").map(|v| serde_json::from_value::<Vec<VtxoId>>(v.clone()).unwrap()).unwrap();
	assert_eq!(payment_hash, Some(invoice.payment_hash()));
	assert_eq!(htlc_vtxos.len(), 1);
	assert_eq!(send_movement.exited_vtxos, htlc_vtxos);

	// Verify exit movement
	assert_eq!(exit_movement.status, MovementStatus::Successful);
	assert_eq!(exit_movement.subsystem.name, "bark.exit");
	assert_eq!(exit_movement.subsystem.kind, "start");
	assert_eq!(exit_movement.intended_balance, -invoice_amount.to_signed().unwrap());
	assert_eq!(exit_movement.effective_balance, -invoice_amount.to_signed().unwrap());
	assert_eq!(exit_movement.offchain_fee, sat(0));
	assert_eq!(exit_movement.sent_to.len(), 1);
	let sent_to = exit_movement.sent_to.first().unwrap();
	assert!(matches!(sent_to.destination, PaymentMethod::Bitcoin(_))); // TODO: Can we rebuild the output address with VtxoInfo?
	assert_eq!(exit_movement.received_on.len(), 0);
	assert_eq!(exit_movement.input_vtxos.len(), 1);
	assert_eq!(exit_movement.input_vtxos, htlc_vtxos);
	assert_eq!(exit_movement.output_vtxos.len(), 0);
	assert_eq!(exit_movement.exited_vtxos.len(), 0);
	assert_eq!(exit_movement.time.completed_at.is_some(), true);
	assert_eq!(exit_movement.metadata.is_none(), true);
}

// Stays on `bark_cli`: this drives lightning send exit/revocation wallet
// operations that have no barkd REST endpoint, so it must run against the
// in-process `bark::Wallet` via the CLI binary.
#[tokio::test]
async fn bark_should_exit_a_failed_htlc_out_that_server_refuse_to_revoke() {
	require_bark_version!(> "0.2.5");

	let ctx = TestContext::new("exit/bark_should_exit_a_failed_htlc_out_that_server_refuse_to_revoke").await;

	let lightning = ctx.new_lightning_setup_no_channel("lightningd").await;
	// No channels are created so that payment will fail

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).funded(btc(10)).create().await;

	/// This proxy will refuse to revoke the htlc out.
	#[derive(Clone)]
	struct Proxy;

	#[async_trait::async_trait]
	impl captaind::proxy::ArkRpcProxy for Proxy {
		async fn initiate_lightning_payment(
			&self, _upstream: &mut ArkClient, _req: protos::InitiateLightningPaymentRequest,
		) -> Result<protos::Empty, tonic::Status> {
			Err(tonic::Status::invalid_argument("Refused to finish bolt11 payment"))
		}

		async fn request_lightning_pay_htlc_revocation(
			&self, _upstream: &mut ArkClient, _req: protos::ArkoorPackageCosignRequest,
		) -> Result<protos::ArkoorPackageCosignResponse, tonic::Status> {
			Err(tonic::Status::invalid_argument("Refused to revoke htlc out"))
		}
	}

	let proxy = srv.start_proxy_no_mailbox(Proxy).await;

	// Start a bark and create a VTXO
	let onchain_amount = btc(3);
	let board_amount = btc(2);
	let bark_1 = ctx.bark_cli("bark-1", &proxy.address).funded(onchain_amount).create().await;

	// Board funds into the Ark
	bark_1.board(board_amount).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	// Create a payable invoice
	let invoice_amount = btc(1);
	let invoice = Invoice::from_str(
		&lightning.external.invoice(Some(invoice_amount), "test_payment", "A test payment").await,
	).unwrap();

	// Tip at lightning send attempt time
	let tip = ctx.bitcoind().sync_client().tip().unwrap();

	// Try to send coins through lightning
	assert_eq!(bark_1.spendable_balance().await, board_amount);
	bark_1.try_pay_lightning(invoice.to_string(), None, false).await
		.expect_err("The payment fails");

	// The send is now parked in `RevocationFailed`. Advance past the
	// refresh window so the on_rejection exit branch becomes reachable.
	let bark1_client = bark_1.client().await;
	let htlc_expiry_height = bark1_client.all_vtxos().await.unwrap().into_iter().find_map(
		|v| v.policy().as_server_htlc_send().map(|h| h.htlc_expiry)
	).unwrap();
	ctx.generate_blocks(htlc_expiry_height - tip.height).await;

	// Without `allow_lightning_send_to_exit`, even at expiry the action
	// must keep parking - no exit may be started, and the send must be
	// reported as stuck.
	let _ = bark1_client.check_lightning_payment(invoice.payment_hash(), false).await;
	assert!(
		bark_1.list_exits().await.is_empty(),
		"exit must not start without `allow_lightning_send_to_exit`",
	);
	assert_eq!(
		bark1_client.stuck_failed_lightning_sends().await.unwrap().len(), 1,
		"send should be reported as stuck",
	);

	// Opting in and re-driving must register the exit.
	bark1_client.allow_lightning_send_to_exit(invoice.payment_hash()).await.unwrap();
	let _ = bark1_client.check_lightning_payment(invoice.payment_hash(), true).await;

	// Should start an exit
	let exit_state = &bark_1.list_exits().await[0].state;
	assert!(
		matches!(exit_state, ExitState::Start(_) | ExitState::Processing(_)),
		"Expected exit to be starting, got {:?}", exit_state,
	);
	complete_exit(&ctx, &bark_1).await;

	bark_1.claim_all_exits(bark_1.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;
	// Drive the exit past Claimable → Claimed now that the drain has confirmed.
	bark_1.progress_exit().await;

	assert_eq!(bark_1.onchain_balance().await, sat(199_994_174));

	// Check that we have a lightning send -> exit movement chain.
	let movements = bark_1.history().await;
	let send_movement = movements.iter()
		.find(|m| m.subsystem.name == "bark.lightning_send")
		.expect("expected a lightning_send movement");
	let exit_movement = movements.iter()
		.find(|m| m.subsystem.name == "bark.exit")
		.expect("expected an exit movement");

	// Verify send movement
	assert_eq!(send_movement.status, MovementStatus::Failed);
	assert_eq!(send_movement.subsystem.name, "bark.lightning_send");
	assert_eq!(send_movement.subsystem.kind, "send");
	assert_eq!(send_movement.intended_balance, -invoice_amount.to_signed().unwrap());
	assert_eq!(send_movement.effective_balance, signed_sat(0));
	assert_eq!(send_movement.offchain_fee, sat(0));
	assert_eq!(send_movement.sent_to.len(), 1);
	assert_eq!(send_movement.sent_to.first().unwrap(), &MovementDestination {
		destination: PaymentMethod::Invoice(invoice.to_string()),
		amount: invoice_amount,
	});
	assert_eq!(send_movement.received_on.len(), 0);
	assert_eq!(send_movement.input_vtxos.len(), 1);
	assert_eq!(send_movement.output_vtxos.len(), 1); // HTLC VTXOs aren't included here
	assert_eq!(send_movement.exited_vtxos.len(), 1); // HTLC VTXO is included here
	assert_eq!(send_movement.time.completed_at.is_some(), true);

	assert_eq!(send_movement.metadata.is_some(), true);
	let metadata = send_movement.metadata.as_ref().unwrap();
	let payment_hash = metadata.get("payment_hash").map(|ph| serde_json::from_value::<PaymentHash>(ph.clone()).unwrap());
	let htlc_vtxos = metadata.get("htlc_vtxos").map(|v| serde_json::from_value::<Vec<VtxoId>>(v.clone()).unwrap()).unwrap();
	assert_eq!(payment_hash, Some(invoice.payment_hash()));
	assert_eq!(htlc_vtxos.len(), 1);
	assert_eq!(send_movement.exited_vtxos, htlc_vtxos);

	// Verify exit movement
	assert_eq!(exit_movement.status, MovementStatus::Successful);
	assert_eq!(exit_movement.subsystem.name, "bark.exit");
	assert_eq!(exit_movement.subsystem.kind, "start");
	assert_eq!(exit_movement.intended_balance, -invoice_amount.to_signed().unwrap());
	assert_eq!(exit_movement.effective_balance, -invoice_amount.to_signed().unwrap());
	assert_eq!(exit_movement.offchain_fee, sat(0));
	assert_eq!(exit_movement.sent_to.len(), 1);
	let sent_to = exit_movement.sent_to.first().unwrap();
	assert!(matches!(sent_to.destination, PaymentMethod::Bitcoin(_))); // TODO: Can we rebuild the output address with VtxoInfo?
	assert_eq!(sent_to.amount, invoice_amount);
	assert_eq!(exit_movement.received_on.len(), 0);
	assert_eq!(exit_movement.input_vtxos.len(), 1);
	assert_eq!(exit_movement.input_vtxos, htlc_vtxos);
	assert_eq!(exit_movement.output_vtxos.len(), 0);
	assert_eq!(exit_movement.exited_vtxos.len(), 0);
	assert_eq!(exit_movement.time.completed_at.is_some(), true);
	assert_eq!(exit_movement.metadata.is_none(), true);
}

// Stays on `bark_cli`: this drives lightning receive exit/cosign wallet
// operations (`attempt_lightning_receive_exit`, `lightning_receive_status`)
// that have no barkd REST endpoint, so it must run against the in-process
// `bark::Wallet` via the CLI binary.
#[tokio::test]
async fn bark_should_exit_a_htlc_recv_that_server_refuse_to_cosign() {
	require_bark_version!(> "0.2.5");

	let ctx = TestContext::new("exit/bark_should_exit_a_htlc_recv_that_server_refuse_to_cosign").await;
	let ctx = Arc::new(ctx);

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("srv").lightningd(&lightning.internal).funded(btc(10)).create().await;

	/// This proxy will refuse to revoke the htlc out.
	#[derive(Clone)]
	struct Proxy;
	#[async_trait::async_trait]
	impl captaind::proxy::ArkRpcProxy for Proxy {
		async fn claim_lightning_receive(
			&self,
			upstream: &mut ArkClient,
			req: server_rpc::protos::ClaimLightningReceiveRequest,
		) -> Result<server_rpc::protos::ArkoorPackageCosignResponse, tonic::Status> {
			upstream.claim_lightning_receive(req).await?;
			Err(tonic::Status::internal("Refused to finish bolt11 board"))
		}
	}

	let proxy = srv.start_proxy_no_mailbox(Proxy).await;

	// Start a bark and create a VTXO to be able to board. The claim retry
	// budget is not under test here, so drop it to fail fast.
	let bark = ctx.bark_cli("bark", &proxy.address).funded(btc(2.1)).cfg(|cfg| {
		cfg.lightning_receive_claim_retries = 0;
	}).create().await;
	bark.board(btc(2)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	let lightning_board_amount = btc(1);
	let invoice_info = bark.bolt11_invoice(lightning_board_amount).await;

	let cloned_invoice_info = invoice_info.clone();
	let res1 = tokio::spawn(async move {
		lightning.external.pay_bolt11(cloned_invoice_info.invoice).await;
	});

	let _ = bark.try_lightning_receive(&invoice_info.invoice).await;

	res1.await.unwrap();

	// The server refused to cosign the claim, but we no longer exit
	// automatically: the receive must stay pending so the claim can be
	// retried later.
	bark.sync().await;
	assert!(bark.list_exits().await.is_empty(),
		"no exit should start without an explicit exit attempt");

	let invoice = Invoice::from_str(&invoice_info.invoice).unwrap();
	let client = bark.client().await;
	let receive = client.lightning_receive_status(invoice.payment_hash()).await.unwrap()
		.expect("the lightning receive should still be pending");
	assert!(receive.preimage_revealed_at.is_some(),
		"preimage should have been revealed before the claim failed");
	assert!(receive.finished_at.is_none(), "the receive should not be finished");

	// Explicitly fall back to exiting the HTLC VTXOs on-chain.
	client.attempt_lightning_receive_exit(invoice.payment_hash()).await.unwrap();

	assert!(!bark.list_exits().await.is_empty(), "Expected exit to be started");
	complete_exit(&ctx, &bark).await;

	bark.claim_all_exits(bark.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;
	// Drive the exit past Claimable → Claimed now that the drain has confirmed.
	bark.progress_exit().await;

	assert_eq!(bark.onchain_balance().await, sat(109_993_699));

	// Check that we have a lightning receive -> exit movement chain
	let movements = bark.history().await;
	let [.., ln_movement, exit_movement] = movements.as_slice() else {
		panic!("Should have at least two movements");
	};

	// Verify receive movement
	assert_eq!(ln_movement.status, MovementStatus::Failed);
	assert_eq!(ln_movement.subsystem.name, "bark.lightning_receive");
	assert_eq!(ln_movement.subsystem.kind, "receive");
	assert_eq!(ln_movement.intended_balance, lightning_board_amount.to_signed().unwrap());
	assert_eq!(ln_movement.effective_balance, lightning_board_amount.to_signed().unwrap());
	assert_eq!(ln_movement.offchain_fee, sat(0));
	assert_eq!(ln_movement.sent_to.len(), 0);
	assert_eq!(ln_movement.received_on.len(), 1);
	assert_eq!(ln_movement.received_on.first().unwrap(), &MovementDestination {
		destination: PaymentMethod::Invoice(invoice.to_string()),
		amount: lightning_board_amount,
	});
	assert_eq!(ln_movement.input_vtxos.len(), 0);
	assert_eq!(ln_movement.output_vtxos.len(), 0); // HTLC VTXOs aren't included here
	assert_eq!(ln_movement.exited_vtxos.len(), 1); // HTLC VTXOs are included here
	assert_eq!(ln_movement.time.completed_at.is_some(), true);

	assert_eq!(ln_movement.metadata.is_some(), true);
	let metadata = ln_movement.metadata.as_ref().unwrap();
	let payment_hash = metadata.get("payment_hash").map(|ph| serde_json::from_value::<PaymentHash>(ph.clone()).unwrap());
	let htlc_vtxos = metadata.get("htlc_vtxos").map(|v| serde_json::from_value::<Vec<VtxoId>>(v.clone()).unwrap()).unwrap();
	assert_eq!(payment_hash, Some(invoice.payment_hash()));
	assert_eq!(htlc_vtxos.len(), 1);
	assert_eq!(ln_movement.exited_vtxos, htlc_vtxos);

	// Verify exit movement
	assert_eq!(exit_movement.status, MovementStatus::Successful);
	assert_eq!(exit_movement.subsystem.name, "bark.exit");
	assert_eq!(exit_movement.subsystem.kind, "start");
	assert_eq!(exit_movement.intended_balance, -lightning_board_amount.to_signed().unwrap());
	assert_eq!(exit_movement.effective_balance, -lightning_board_amount.to_signed().unwrap());
	assert_eq!(exit_movement.offchain_fee, sat(0));
	assert_eq!(exit_movement.sent_to.len(), 1);
	let sent_to = exit_movement.sent_to.first().unwrap();
	assert!(matches!(sent_to.destination, PaymentMethod::Bitcoin(_)));
	assert_eq!(sent_to.amount, lightning_board_amount);
	assert_eq!(exit_movement.received_on.len(), 0);
	assert_eq!(exit_movement.input_vtxos.len(), 1);
	assert_eq!(exit_movement.input_vtxos, htlc_vtxos);
	assert_eq!(exit_movement.output_vtxos.len(), 0);
	assert_eq!(exit_movement.exited_vtxos.len(), 0);
	assert_eq!(exit_movement.time.completed_at.is_some(), true);
	assert_eq!(exit_movement.metadata.is_none(), true);
}

// Stays on `bark_cli`: this test pins the exit at a precise intermediate state
// (the vtxo must remain `Spendable` between `start_exit` and the on-chain
// broadcast). barkd's autonomous exit-progress loop would race that window and
// broadcast the exit before the refresh could spend the vtxo, so it needs the
// CLI's manual, single-shot exit progression.
//
/// Once a VTXO is queued for exit but before the chain has broadcast, the wallet should
/// still let the user spend it via the normal Ark protocol — refresh, OOR send, etc. If
/// that happens, the exit progress code notices the VTXO is gone and transitions to the
/// terminal `VtxoAlreadySpent` state with the exit movement Canceled.
#[tokio::test]
async fn vtxo_remains_spendable_while_exit_pending() {
	require_bark_version!(> "0.2.5");

	let ctx = TestContext::new("exit/vtxo_remains_spendable_while_exit_pending").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let bark = ctx.bark_cli("bark", &srv).funded(sat(1_000_000)).create().await;

	bark.board_and_confirm_and_register(&ctx, sat(500_000)).await;
	let board_vtxos = bark.vtxos().await;
	assert_eq!(board_vtxos.len(), 1);
	let original_id = board_vtxos[0].id;

	// Queue the VTXO for exit but don't progress it yet — it should remain Spendable
	// and visible to coin selection.
	bark.start_exit_all().await;
	let after_start = bark.vtxos().await;
	assert_eq!(after_start.len(), 1, "vtxo should remain in spendable set");
	assert!(matches!(after_start[0].state, VtxoStateInfo::Spendable),
		"vtxo state should still be Spendable, got {:?}", after_start[0].state);

	// Refresh through a round — this consumes the original VTXO and produces a new one.
	ctx.refresh_all(&srv, &[&bark]).await;
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;

	let after_refresh = bark.vtxos().await;
	assert_eq!(after_refresh.len(), 1, "refresh should produce a new vtxo");
	assert_ne!(after_refresh[0].id, original_id,
		"the original vtxo should have been replaced by the round output");

	// Now progress the exit — it should detect the original VTXO has been spent and
	// abort to the VtxoAlreadySpent terminal state.
	bark.progress_exit().await;

	let exits = bark.list_exits().await;
	assert_eq!(exits.len(), 1);
	assert_eq!(exits[0].vtxo_id, original_id);
	assert!(matches!(exits[0].state, ExitState::VtxoAlreadySpent(_)),
		"exit should be in VtxoAlreadySpent, got {:?}", exits[0].state);

	// And the exit movement should now be Canceled.
	let exit_movement = bark.history().await.into_iter()
		.find(|m| m.subsystem.name == "bark.exit")
		.expect("exit movement should exist");
	assert_eq!(exit_movement.status, MovementStatus::Canceled);
	assert!(exit_movement.time.completed_at.is_some());
}

// Stays on `bark_cli`: the assertions snapshot the exit at `AwaitingDelta`
// (vtxo just turned `Exited`, drain not yet done) and require the exit movement
// to still be `Pending` at that instant. barkd's autonomous loop would keep
// progressing/claiming the exit and race those intermediate checks, so this
// needs the CLI's manual exit progression.
//
/// Walks the exit through its two visible milestones and pins down what the wallet
/// shows at each.
///
/// At `AwaitingDelta` the exit chain has confirmed on-chain. The VTXO must flip to
/// `Exited` (so the wallet — and by extension the server — agrees the VTXO is gone
/// from the protocol's view), drop out of the spendable set, and start contributing
/// to the `pending_exit` balance. The exit movement is still `Pending` because the
/// drain hasn't happened.
///
/// At `Claimed` the drain has confirmed too. The VTXO stays `Exited` (terminal),
/// `pending_exit` drops to zero (it's now in the onchain balance, not pending), and
/// the exit movement flips to `Successful`.
#[tokio::test]
async fn exited_vtxo_is_not_spendable() {
	require_bark_version!(> "0.2.5");

	let ctx = TestContext::new("exit/exited_vtxo_is_not_spendable").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let bark = ctx.bark_cli("bark", &srv).funded(sat(1_000_000)).create().await;

	let exit_amount = sat(500_000);
	bark.board_and_confirm_and_register(&ctx, exit_amount).await;
	let vtxos = bark.vtxos().await;
	assert_eq!(vtxos.len(), 1);
	let exited_id = vtxos[0].id;

	// Drive the exit until every exit transaction has confirmed onchain.
	bark.start_exit_all().await;
	progress_exit_until_awaiting_delta(&ctx, &bark).await;

	// At this point the chain has accepted the exit chain. The VTXO must be Exited.
	let exits = bark.list_exits().await;
	assert_eq!(exits.len(), 1);
	assert_eq!(exits[0].vtxo_id, exited_id);
	assert!(matches!(exits[0].state, ExitState::AwaitingDelta(_)),
		"exit should be in AwaitingDelta, got {:?}", exits[0].state);

	// The wallet stops surfacing the VTXO as spendable …
	assert_eq!(bark.vtxos().await.len(), 0,
		"exited vtxo should drop out of the spendable list once its chain confirms");
	let balance = bark.offchain_balance().await;
	assert_eq!(balance.spendable, Amount::ZERO,
		"offchain spendable balance should be zero once the vtxo has exited");
	// … and the amount surfaces under `pending_exit` instead.
	assert_eq!(balance.pending_exit, Some(exit_amount),
		"pending_exit should reflect the exited (but not yet drained) vtxo");

	// The exit movement is still in flight — drain hasn't happened.
	let exit_movement = bark.history().await.into_iter()
		.find(|m| m.subsystem.name == "bark.exit")
		.expect("exit movement should exist");
	assert_eq!(exit_movement.status, MovementStatus::Pending);
	assert!(exit_movement.time.completed_at.is_none());

	// Walk past the CSV delta, drain, confirm, and let progress notice.
	complete_exit(&ctx, &bark).await;
	bark.claim_all_exits(bark.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;
	bark.progress_exit().await;

	let exits = bark.list_exits().await;
	assert_eq!(exits.len(), 1);
	assert_eq!(exits[0].vtxo_id, exited_id);
	assert!(matches!(exits[0].state, ExitState::Claimed(_)),
		"exit should be in Claimed, got {:?}", exits[0].state);

	// VTXO is still out of the spendable set (Exited is terminal). `pending_exit`
	// drops to zero because the funds are now onchain via the drain.
	let balance = bark.offchain_balance().await;
	assert_eq!(bark.vtxos().await.len(), 0,
		"exited vtxo should still be out of the spendable list after claim");
	assert_eq!(balance.spendable, Amount::ZERO);
	assert_eq!(balance.pending_exit, Some(Amount::ZERO),
		"pending_exit should drop to zero once the drain has confirmed");

	let exit_movement = bark.history().await.into_iter()
		.find(|m| m.subsystem.name == "bark.exit")
		.expect("exit movement should exist");
	assert_eq!(exit_movement.status, MovementStatus::Successful);
}
