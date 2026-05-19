use std::iter;
use std::str::FromStr;
use std::time::Duration;

use bitcoin::FeeRate;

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
use ark_testing::exit::complete_exit;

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
	require_bark_version!(> "0.2.0");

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
