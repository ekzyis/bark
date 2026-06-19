use bitcoin::{Address, Amount, FeeRate, OutPoint};
use bitcoin::params::Params;
use futures::FutureExt;
use rand::random;


use ark::VtxoPolicy;
use bark_json::movements::{MovementDestination, MovementStatus, PaymentMethod};
use bark_json::exit::ExitState;
use bitcoin_ext::TaprootSpendInfoExt;
use bitcoin_ext::rpc::BitcoinRpcExt;
use server_rpc::protos;

use ark_testing::{btc, require_bark_version, sat, TestContext};
use ark_testing::constants::{BOARD_CONFIRMATIONS, BOARD_DRAIN_FEE, ROUND_CONFIRMATIONS};
use ark_testing::daemon::captaind::{self, ArkClient};
use ark_testing::exit::complete_exit;

#[tokio::test]
async fn exit_round() {
	require_bark_version!(> "0.2.0");

	// Initialize the test
	let ctx = TestContext::new("exit/exit_round").await;
	let srv = ctx.captaind("server").create().await;

	// Fund the server
	ctx.fund_captaind(&srv, btc(10)).await;

	// Create a few clients
	let create_bark = |name: &str| ctx.bark(name, &srv).cfg(|cfg| {
		cfg.fallback_fee_rate = Some(FeeRate::from_sat_per_kwu(250 + random::<u64>() % 24_750)); // 1 to 100 sats/vB
	}).try_create();
	let bark1 = create_bark("bark1").await.unwrap();
	let bark2 = create_bark("bark2").await.unwrap();
	let bark3 = create_bark("bark3").await.unwrap();
	let bark4 = create_bark("bark4").await.unwrap();
	let bark5 = create_bark("bark5").await.unwrap();
	let bark6 = create_bark("bark6").await.unwrap();
	let bark7 = create_bark("bark7").await.unwrap();
	let bark8 = create_bark("bark8").await.unwrap();

	tokio::join!(
		ctx.fund_bark(&bark1, sat(1_000_000)),
		ctx.fund_bark(&bark2, sat(1_000_000)),
		ctx.fund_bark(&bark3, sat(1_000_000)),
		ctx.fund_bark(&bark4, sat(1_000_000)),
		ctx.fund_bark(&bark5, sat(1_000_000)),
		ctx.fund_bark(&bark6, sat(1_000_000)),
		ctx.fund_bark(&bark7, sat(1_000_000)),
		ctx.fund_bark(&bark8, sat(1_000_000)),
	);
	ctx.generate_blocks(1).await;

	tokio::join!(
		bark1.board(sat(500_000)),
		bark2.board(sat(500_000)),
		bark3.board(sat(500_000)),
		bark4.board(sat(500_000)),
		bark5.board(sat(500_000)),
		bark6.board(sat(500_000)),
		bark7.board(sat(500_000)),
		bark8.board(sat(500_000)),
	);
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	// Put all eight barks into the same round. First wait for each daemon to
	// ingest its confirmed board, otherwise a refresh could be submitted
	// before the spendable VTXO is registered.
	let barks = [&bark1, &bark2, &bark3, &bark4, &bark5, &bark6, &bark7, &bark8];
	for b in &barks {
		ark_testing::wait::wait_for_boards_synced(b.barkd()).await;
	}
	// `POST /wallet/refresh/all` stores the round participation locally and
	// returns *without* waiting for a round (the daemon drives the round in
	// the background via its round-event subscription), and the test server's
	// `round_interval` is an hour so no round starts until we trigger. So we
	// submit all eight participations up-front, then trigger once: every
	// daemon is already registered and joins the same round within the submit
	// window. This is deterministic — no fixed sleep racing the trigger
	// against in-flight refreshes, which could otherwise start a round with
	// only the first few barks and push the rest into the next round.
	let refresh_futs = barks.iter().map(|b| b.try_refresh_all_no_retry());
	let results = futures::future::join_all(refresh_futs).await;
	for r in results { r.expect("refresh failed"); }
	srv.trigger_round().await;
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;
	// `try_refresh_all_no_retry` returns when participation is submitted;
	// the daemon's autonomous round-sync settles the new VTXOs after
	// confirmation. Wait for that on each bark before reading vtxos.
	for b in &barks {
		ark_testing::wait::wait_for_rounds_complete(&ctx, b.barkd()).await;
	}

	let bark1_round_vtxo = &bark1.vtxos().await[0];
	let bark2_round_vtxo = &bark2.vtxos().await[0];
	let bark3_round_vtxo = &bark3.vtxos().await[0];
	let bark4_round_vtxo = &bark4.vtxos().await[0];
	let bark5_round_vtxo = &bark5.vtxos().await[0];
	let bark6_round_vtxo = &bark6.vtxos().await[0];
	let bark7_round_vtxo = &bark7.vtxos().await[0];
	let bark8_round_vtxo = &bark8.vtxos().await[0];

	// Verify all clients participated in the same batched round
	assert!(
		[bark1_round_vtxo, bark2_round_vtxo, bark3_round_vtxo, bark4_round_vtxo,
		 bark5_round_vtxo, bark6_round_vtxo, bark7_round_vtxo, bark8_round_vtxo]
			.windows(2).all(|w| w[0].chain_anchor.txid == w[1].chain_anchor.txid),
		"all clients should participate in the same round"
	);

	// We don't need server for exits.
	srv.stop().await.unwrap();

	tokio::join!(
		bark1.start_exit_all().then(|_| async { complete_exit(&ctx, &bark1).await }),
		bark2.start_exit_all().then(|_| async { complete_exit(&ctx, &bark2).await }),
		bark3.start_exit_all().then(|_| async { complete_exit(&ctx, &bark3).await }),
		bark4.start_exit_all().then(|_| async { complete_exit(&ctx, &bark4).await }),
		bark5.start_exit_all().then(|_| async { complete_exit(&ctx, &bark5).await }),
		bark6.start_exit_all().then(|_| async { complete_exit(&ctx, &bark6).await }),
		bark7.start_exit_all().then(|_| async { complete_exit(&ctx, &bark7).await }),
		bark8.start_exit_all().then(|_| async { complete_exit(&ctx, &bark8).await }),
	);

	tokio::join!(
		bark1.claim_all_exits(bark1.get_onchain_address().await),
		bark2.claim_all_exits(bark2.get_onchain_address().await),
		bark3.claim_all_exits(bark3.get_onchain_address().await),
		bark4.claim_all_exits(bark4.get_onchain_address().await),
		bark5.claim_all_exits(bark5.get_onchain_address().await),
		bark6.claim_all_exits(bark6.get_onchain_address().await),
		bark7.claim_all_exits(bark7.get_onchain_address().await),
		bark8.claim_all_exits(bark8.get_onchain_address().await),
	);
	ctx.generate_blocks(1).await;

	// All wallets have 1_000_000 sats of funds minus fees
	//
	// However, what fees are paid by which client is not fully predictable
	// This depends on the shape of the tree and the order of the exit
	//
	// We can't control the shape of the tree in the test.
	// The order of the exit is also somewhat random
	assert!(bark1.onchain_balance().await >= bark1_round_vtxo.amount + Amount::ONE_SAT);
	assert!(bark2.onchain_balance().await >= bark2_round_vtxo.amount + Amount::ONE_SAT);
	assert!(bark3.onchain_balance().await >= bark3_round_vtxo.amount + Amount::ONE_SAT);
	assert!(bark4.onchain_balance().await >= bark4_round_vtxo.amount + Amount::ONE_SAT);
	assert!(bark5.onchain_balance().await >= bark5_round_vtxo.amount + Amount::ONE_SAT);
	assert!(bark6.onchain_balance().await >= bark6_round_vtxo.amount + Amount::ONE_SAT);
	assert!(bark7.onchain_balance().await >= bark7_round_vtxo.amount + Amount::ONE_SAT);
	assert!(bark8.onchain_balance().await >= bark8_round_vtxo.amount + Amount::ONE_SAT);
}

#[tokio::test]
async fn exit_vtxo() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("exit/exit_vtxo").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;

	let bark = ctx.bark("bark", &srv)
		.funded(sat(1_000_000) - sat(900_000) - BOARD_DRAIN_FEE)
		.boarded(sat(900_000) + BOARD_DRAIN_FEE)
		.create().await;

	ctx.refresh_all(&srv, &[&bark]).await;
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;

	// By calling bark vtxos we ensure the wallet is synced
	// This ensures bark knows the vtxo exists
	let vtxos = bark.vtxos().await;
	assert_eq!(vtxos.len(), 1, "We have refreshed one vtxo");
	let vtxo = &vtxos[0];

	// We stop the server
	srv.stop().await.unwrap();

	// Make bark exit and check the balance
	bark.start_exit_vtxos([vtxo.id]).await;
	complete_exit(&ctx, &bark).await;

	bark.claim_all_exits(bark.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;
	assert_eq!(bark.onchain_balance().await, sat(995_623));
}

#[tokio::test]
async fn exit_and_send_vtxo() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("exit/exit_and_send_vtxo").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;

	let bark = ctx.bark("bark", &srv)
		.funded(sat(1_000_000) - sat(900_000) - BOARD_DRAIN_FEE)
		.boarded(sat(900_000) + BOARD_DRAIN_FEE)
		.create().await;

	ctx.refresh_all(&srv, &[&bark]).await;
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;

	// By calling bark vtxos we ensure the wallet is synced
	// This ensures bark knows the vtxo exists
	let vtxos = bark.vtxos().await;
	assert_eq!(vtxos.len(), 1, "We have refreshed one vtxo");
	let vtxo = &vtxos[0];

	// We stop the server
	srv.stop().await.unwrap();

	// Make bark exit and check the balance
	bark.start_exit_vtxos([vtxo.id]).await;
	complete_exit(&ctx, &bark).await;

	let exits = bark.list_exits().await;
	assert_eq!(exits.len(), 1, "We have one exit");
	let exit = &exits[0];

	assert!(matches!(exit.state, ExitState::Claimable(_)), "Exit should be spendable");

	bark.claim_exits([exit.vtxo_id], bark.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;

	assert_eq!(bark.onchain_balance().await, sat(995_623));
}

#[tokio::test]
async fn exit_after_board() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("exit/exit_after_board").await;
	let srv = ctx.captaind("server").create().await;

	// Fund the bark instance
	let bark = ctx.bark("bark", &srv)
		.funded(sat(1_000_000) - sat(900_000) - BOARD_DRAIN_FEE)
		.boarded(sat(900_000) + BOARD_DRAIN_FEE)
		.create().await;

	// Exit unilaterally
	srv.stop().await.unwrap();
	bark.start_exit_all().await;
	complete_exit(&ctx, &bark).await;

	bark.claim_all_exits(bark.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;

	let balance = bark.onchain_balance().await;
	assert!(balance > sat(900_000), "balance: {balance}");
}

#[tokio::test]
async fn exit_oor() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("exit/exit_oor").await;
	let srv = ctx.captaind("server").create().await;

	// Bark1 will pay bark2 oor.
	// Bark2 will attempt an exit
	let bark1 = ctx.bark("bark1", &srv)
		.funded(sat(1_000_000) - sat(900_000) - BOARD_DRAIN_FEE)
		.boarded(sat(900_000) + BOARD_DRAIN_FEE)
		.create().await;
	let bark2 = ctx.bark("bark2", &srv).funded(sat(1_000_000)).create().await;

	// Bark1 sends some part to bark2

	let bark2_addr = bark2.address().await;
	bark1.send_oor(bark2_addr, sat(100_000)).await;

	// Wait for bark2's autonomous mailbox sync to ingest the arkoor.
	ark_testing::wait::wait_for_vtxos_count(bark2.barkd(), 1).await;
	let vtxos = bark2.vtxos().await;
	assert_eq!(vtxos.len(), 1, "We have received one vtxo");

	// We stop the server
	srv.stop().await.unwrap();

	// Make bark2 exit and check the balance
	// It should be FUND_AMOUNT + VTXO_AMOUNT - fees
	bark2.start_exit_all().await;
	complete_exit(&ctx, &bark2).await;

	bark2.claim_all_exits(bark2.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;
	assert_eq!(bark2.onchain_balance().await, sat(1_094_994));
}

#[tokio::test]
async fn double_exit_call() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("exit/double_exit_call").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let bark1 = ctx.bark("bark1", &srv).funded(sat(1_000_000)).create().await;
	let bark2 = ctx.bark("bark2", &srv).funded(sat(1_000_000)).create().await;
	let bark3 = ctx.bark("bark3", &srv).funded(sat(1_000_000)).create().await;

	bark1.board(sat(200_000)).await;
	bark2.board(sat(500_000)).await;
	bark3.board(sat(500_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	// refresh vtxo
	ctx.refresh_all(&srv, &[&bark1]).await;
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;

	// board vtxo
	bark1.board(sat(300_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	// oor vtxo. change will be ~170 000 sats
	bark2.send_oor(&bark1.address().await, sat(330_000)).await;
	// Wait for bark1's daemon to ingest the arkoor receive both as a VTXO
	// and as a movement record. The two are written by separate code paths
	// (mailbox VTXO ingestion vs. movement registration) and the test
	// downstream slices `movements[4..]` expecting [board, refresh, board,
	// arkoor-receive] before the exit movements — so the receive movement
	// must land before `start_exit_all`. (Bug-shaped behaviour: VTXO
	// becomes spendable in the wallet view before the corresponding
	// MovementCreated record is inserted.)
	ark_testing::wait::wait_for_vtxos_count(bark1.barkd(), 3).await;
	ark_testing::wait::wait_for_history_count(bark1.barkd(), 4).await;

	let vtxos = bark1.vtxos().await;

	bark1.start_exit_all().await;
	complete_exit(&ctx, &bark1).await;

	// TODO: Drain exit outputs then check balance in onchain wallet

	// Wait for the three exit-start movements to land and for the daemon to
	// mark the spent VTXOs.
	ark_testing::wait::wait_for_history_count(bark1.barkd(), 7).await;
	ark_testing::wait::wait_for_vtxos_at_most(bark1.barkd(), 0).await;
	let movements = bark1.history().await;
	assert_eq!(movements.len(), 7);

	let last_moves = &movements[4..];
	assert!(
		vtxos.iter().all(|v| last_moves.iter().any(|m| {
				let exit_spk = VtxoPolicy::new_pubkey(v.user_pubkey)
					.taproot(v.server_pubkey, v.exit_delta, v.expiry_height).script_pubkey();
				let address = Address::from_script(&exit_spk, Params::REGTEST)
					.unwrap().to_string();
				*m.input_vtxos.first().unwrap() == v.id &&
					m.sent_to[0].destination == PaymentMethod::Bitcoin(address)
			})
		),
		"each exited vtxo should be linked to a movement with exit_spk as destination"
	);
	assert_eq!(bark1.vtxos().await.len(), 0, "all vtxos should be marked as spent");

	// create a new vtxo to exit
	bark3.send_oor(bark1.address().await, sat(145_000)).await;
	// Wait for both the VTXO and its corresponding "arkoor receive"
	// movement (movement #8) to land before we exit it; otherwise the
	// later assertions can pick up the receive movement instead of the
	// exit-start movement as the last entry.
	ark_testing::wait::wait_for_vtxos_count(bark1.barkd(), 1).await;
	ark_testing::wait::wait_for_history_count(bark1.barkd(), 8).await;
	let vtxos = bark1.vtxos().await;
	assert_eq!(vtxos.len(), 1);
	let vtxo = vtxos.first().unwrap();

	bark1.start_exit_all().await;
	complete_exit(&ctx, &bark1).await;

	ark_testing::wait::wait_for_history_count(bark1.barkd(), 9).await;
	let movements = bark1.history().await;
	assert_eq!(movements.len(), 9);

	// check we only exited last vtxo
	let last_move = movements.last().unwrap();
	assert_eq!(last_move.input_vtxos.len(), 1, "we should only exit last spendable vtxo");
	assert_eq!(*last_move.input_vtxos.first().unwrap(), vtxo.id);
	assert_eq!(bark1.vtxos().await.len(), 0, "vtxo should be marked as spent");

	let exit_spk = VtxoPolicy::new_pubkey(vtxo.user_pubkey)
		.taproot(vtxo.server_pubkey, vtxo.exit_delta, vtxo.expiry_height).script_pubkey();
	let address = Address::from_script(&exit_spk, Params::REGTEST).unwrap().to_string();
	assert_eq!(last_move.sent_to[0].destination, PaymentMethod::Bitcoin(address), "movement destination should be exit_spk");

	assert_eq!(bark1.vtxos().await.len(), 0, "vtxo should be marked as spent");

	bark1.start_exit_all().await;
	complete_exit(&ctx, &bark1).await;
	assert_eq!(bark1.history().await.len(), 9, "should not create new movement when no new vtxo to exit");
}

#[tokio::test]
async fn exit_bolt11_change() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("exit/exit_bolt11_change").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).create().await;

	// Start a bark and create a VTXO
	let board_amount = btc(5);
	let bark_1 = ctx.bark("bark-1", &srv)
		.funded(btc(7) - board_amount - BOARD_DRAIN_FEE)
		.boarded(board_amount + BOARD_DRAIN_FEE)
		.create().await;

	let invoice_amount = btc(2);
	let invoice = lightning.external.invoice(Some(invoice_amount), "test_payment", "A test payment").await;

	// Ensure receive node is synced
	lightning.sync().await;

	assert_eq!(bark_1.spendable_balance().await, board_amount);
	bark_1.pay_lightning_wait(invoice, None).await;
	assert_eq!(bark_1.spendable_balance().await, btc(3));

	// We try to perform an exit for ln payment change
	let vtxo = &bark_1.vtxos().await[0];

	srv.stop().await.unwrap();
	bark_1.start_exit_all().await;
	complete_exit(&ctx, &bark_1).await;

	bark_1.claim_all_exits(bark_1.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;

	assert_eq!(bark_1.spendable_balance().await, Amount::ZERO);
	assert!(bark_1.onchain_balance().await >= vtxo.amount + Amount::ONE_SAT);
}

#[tokio::test]
async fn exit_revoked_lightning_payment() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("exit/exit_revoked_lightning_payment").await;

	let lightning = ctx.new_lightning_setup_no_channel("lightningd").await;
	// No channels are created so that payment will fail

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).create().await;

	// Start a bark and create a VTXO
	let onchain_amount = btc(3);
	let board_amount = btc(2);
	let bark_1 = ctx.bark("bark-1", &srv)
		.funded(onchain_amount - board_amount - BOARD_DRAIN_FEE)
		.boarded(board_amount + BOARD_DRAIN_FEE)
		.create().await;

	// Create a payable invoice
	let invoice_amount = btc(1);
	let invoice = lightning.external.invoice(Some(invoice_amount), "test_payment", "A test payment").await;

	// Try send coins through lightning
	assert_eq!(bark_1.spendable_balance().await, board_amount);
	bark_1.pay_lightning_wait(invoice, None).await;

	srv.stop().await.unwrap();
	bark_1.start_exit_all().await;
	complete_exit(&ctx, &bark_1).await;

	bark_1.claim_all_exits(bark_1.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;

	assert_eq!(bark_1.spendable_balance().await, Amount::ZERO);

	// TODO: Drain exit outputs then check balance in onchain wallet
}

#[tokio::test]
async fn bark_should_exit_a_pending_board() {
	require_bark_version!(> "0.2.5");

	let ctx = TestContext::new("exit/bark_should_exit_a_pending_board").await;

	#[derive(Clone)]
	struct InvalidSigProxy;

	#[async_trait::async_trait]
	impl captaind::proxy::ArkRpcProxy for InvalidSigProxy {
		async fn register_board_vtxo(
			&self,
			_upstream: &mut ArkClient,
			_req: protos::BoardVtxoRequest,
		) -> Result<protos::Empty, tonic::Status> {
			Err(tonic::Status::invalid_argument("Invalid signature"))
		}
	}

	let srv = ctx.captaind("server").create().await;
	let proxy = srv.start_proxy_no_mailbox(InvalidSigProxy).await;
	let bark = ctx.bark("bark1", &proxy.address).funded(sat(1_000_000)).create().await;
	let board_amount = sat(500_000);
	let res = bark.try_board(board_amount).await;
	assert!(res.is_ok(), "board should succeed");

	// Nothing should happen until the board is almost expired
	assert_eq!(bark.list_exits().await.len(), 0, "no exit should be triggered");
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ark_testing::wait::wait_for_chain_tip_synced(&ctx, bark.barkd()).await;
	assert_eq!(bark.list_exits().await.len(), 0, "no exit should be triggered");
	assert_eq!(bark.pending_board_balance().await, board_amount, "board should still be pending because the server is refusing to register");

	let board_mvt = bark.history().await.last().cloned().unwrap();
	assert_eq!(board_mvt.status, MovementStatus::Pending);
	assert_eq!(board_mvt.subsystem.name, "bark.board");
	assert_eq!(board_mvt.subsystem.kind, "board");
	assert_eq!(board_mvt.intended_balance, board_amount.to_signed().unwrap());
	assert_eq!(board_mvt.effective_balance, board_amount.to_signed().unwrap());
	assert_eq!(board_mvt.offchain_fee, sat(0));
	assert_eq!(board_mvt.sent_to.len(), 0);
	assert_eq!(board_mvt.received_on.len(), 0);
	assert_eq!(board_mvt.input_vtxos.len(), 0);
	assert_eq!(board_mvt.output_vtxos.len(), 1);
	assert_eq!(board_mvt.exited_vtxos.len(), 0);
	assert_eq!(board_mvt.time.completed_at.is_some(), false);

	// Bring the board near to its expiry
	let board_vtxo = bark.vtxos().await.first().cloned().unwrap();
	let board_expiry = board_vtxo.expiry_height;
	let tip = ctx.bitcoind().sync_client().tip().unwrap().height;
	ctx.generate_blocks(board_expiry - tip - 2).await;
	// The daemon's autonomous loop should detect expiry-imminent boards
	// and trigger a unilateral exit. Wait for that exit entry to land.
	ark_testing::wait::wait_for_exit_count(bark.barkd(), 1).await;

	// An exit has kicked off but the pending_board entry stays alive so registration
	// will keep retrying if the server becomes available. The funds therefore stay in
	// `pending_board`; they only move to `pending_exit` once the exit commits past
	// Start/Processing (i.e. reaches `AwaitingDelta`). Since we generate no confirming
	// blocks here, the autonomous daemon keeps the exit in this abortable window.
	assert_eq!(bark.list_exits().await.len(), 1, "exit should be triggered");
	assert_eq!(bark.pending_board_balance().await, board_amount,
		"board entry should still be retried until the exit commits on-chain");
	assert_eq!(bark.offchain_balance().await.pending_exit, Some(Amount::ZERO),
		"pending_exit is empty while the exit is still in its abortable window");

	let movements = bark.history().await;
	let board_mvt = movements.iter().find(|m| m.subsystem.name == "bark.board")
		.expect("board movement should exist");
	assert_eq!(board_mvt.status, MovementStatus::Pending);
	assert_eq!(board_mvt.subsystem.name, "bark.board");
	assert_eq!(board_mvt.subsystem.kind, "board");
	assert_eq!(board_mvt.intended_balance, board_amount.to_signed().unwrap());
	assert_eq!(board_mvt.effective_balance, board_amount.to_signed().unwrap());
	assert_eq!(board_mvt.offchain_fee, sat(0));
	assert_eq!(board_mvt.sent_to.len(), 0);
	assert_eq!(board_mvt.received_on.len(), 0);
	assert_eq!(board_mvt.input_vtxos.len(), 0);
	assert_eq!(board_mvt.output_vtxos.len(), 1);
	assert_eq!(*board_mvt.output_vtxos.first().unwrap(), board_vtxo.id);
	assert_eq!(board_mvt.exited_vtxos.len(), 1);
	assert_eq!(*board_mvt.exited_vtxos.first().unwrap(), board_vtxo.id);
	assert_eq!(board_mvt.time.completed_at.is_some(), false);
	let metadata = board_mvt.metadata.as_ref().unwrap();
	let chain_anchor = metadata.get("chain_anchor").map(|ca| serde_json::from_value::<OutPoint>(ca.clone()).unwrap());
	assert!(chain_anchor.is_some(), "chain anchor should be present");
	let onchain_fee = metadata.get("onchain_fee_sat").map(|of| Amount::from_sat(serde_json::from_value::<u64>(of.clone()).unwrap()));
	assert_eq!(onchain_fee, Some(sat(772)));

	// Now verify that the exit can complete.
	complete_exit(&ctx, &bark).await;
	bark.claim_all_exits(bark.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;
	// One more progress pass so the exit state advances from Claimable → Claimed
	// now that the drain tx has confirmed — that's what flips the movement to Successful.
	bark.progress_exit().await;
	assert_eq!(bark.onchain_balance().await, sat(997_201));

	// The board entry finally gives up once the daemon's autonomous board loop
	// observes its vtxo has Exited and marks the movement Failed. That happens
	// asynchronously to the exit progress above, so poll for it rather than
	// racing the loop with a one-shot history fetch.
	let board_mvt = ark_testing::wait::wait_for_movement_status(
		bark.barkd(), "bark.board", MovementStatus::Failed,
	).await;
	assert_eq!(board_mvt.time.completed_at.is_some(), true);

	// The exit movement becomes Successful, set synchronously by the final
	// progress pass above.
	let movements = bark.history().await;
	let exit_mvt = movements.iter().find(|m| m.subsystem.name == "bark.exit")
		.expect("exit movement should exist");
	assert_eq!(exit_mvt.status, MovementStatus::Successful);
	assert_eq!(exit_mvt.subsystem.name, "bark.exit");
	assert_eq!(exit_mvt.subsystem.kind, "start");
	assert_eq!(exit_mvt.intended_balance, -board_amount.to_signed().unwrap());
	assert_eq!(exit_mvt.effective_balance, -board_amount.to_signed().unwrap());
	assert_eq!(exit_mvt.offchain_fee, sat(0));
	assert_eq!(exit_mvt.sent_to.len(), 1);
	assert_eq!(exit_mvt.sent_to.first().unwrap(), &MovementDestination {
		destination: PaymentMethod::Bitcoin({
			let exit_spk = VtxoPolicy::new_pubkey(board_vtxo.user_pubkey)
				.taproot(board_vtxo.server_pubkey, board_vtxo.exit_delta, board_vtxo.expiry_height)
				.script_pubkey();
			Address::from_script(&exit_spk, Params::REGTEST).unwrap().to_string()
		}),
		amount: board_amount,
	});
	assert_eq!(exit_mvt.received_on.len(), 0);
	assert_eq!(exit_mvt.input_vtxos.len(), 1);
	assert_eq!(*exit_mvt.input_vtxos.first().unwrap(), board_vtxo.id);
	assert_eq!(exit_mvt.output_vtxos.len(), 0);
	assert_eq!(exit_mvt.exited_vtxos.len(), 0);
	assert!(exit_mvt.time.completed_at.is_some());
}

#[tokio::test]
async fn bark_claim_specific_exit_in_low_fee_market() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("exit/bark_claim_specific_exit_in_low_fee_market").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let bark = ctx.bark("bark", &srv).cfg(|cfg| {
		cfg.fallback_fee_rate = Some(FeeRate::from_sat_per_vb(1).unwrap());
	}).try_create().await.unwrap();
	ctx.fund_bark(&bark, sat(10_000_000)).await;

	// Create multiple VTXOs
	bark.board(sat(100_000)).await;
	bark.board(sat(50_000)).await;
	bark.board(sat(200_000)).await;
	bark.board(sat(1_000_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ark_testing::wait::wait_for_boards_synced(bark.barkd()).await;

	let vtxos = bark.vtxos().await;
	assert_eq!(vtxos.len(), 4);
	let exits = vtxos.into_iter()
		.filter(|v| v.amount == sat(100_000) || v.amount == sat(50_000)).collect::<Vec<_>>();
	assert_eq!(exits.len(), 2);

	// Complete the exit process
	srv.stop().await.unwrap();
	bark.start_exit_vtxos(exits.iter().map(|v| v.id)).await;
	complete_exit(&ctx, &bark).await;

	let onchain_address = bark.get_onchain_address().await;
	bark.claim_exits(exits.iter().map(|v| v.id), onchain_address).await;
	assert_eq!(bark.onchain_balance().await, sat(8_798_621));
	assert_eq!(bark.utxos().await.len(), 2);
	assert_eq!(bark.vtxos().await.len(), 2);
}

#[tokio::test]
async fn bark_claim_all_exits_in_low_fee_market() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("exit/bark_claim_all_exits_in_low_fee_market").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let bark = ctx.bark("bark", &srv).cfg(|cfg| {
		cfg.fallback_fee_rate = Some(FeeRate::from_sat_per_vb(1).unwrap());
	}).try_create().await.unwrap();
	ctx.fund_bark(&bark, sat(10_000_000)).await;

	// Create multiple VTXOs
	bark.board(sat(100_000)).await;
	bark.board(sat(50_000)).await;
	bark.board(sat(200_000)).await;
	bark.board(sat(1_000_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ark_testing::wait::wait_for_boards_synced(bark.barkd()).await;

	let vtxos = bark.vtxos().await;
	assert_eq!(vtxos.len(), 4);

	// Complete the exit process
	srv.stop().await.unwrap();
	bark.start_exit_all().await;
	complete_exit(&ctx, &bark).await;

	let onchain_address = bark.get_onchain_address().await;
	bark.claim_all_exits(onchain_address).await;
	ctx.generate_blocks(1).await;

	assert_eq!(bark.onchain_balance().await, sat(9_997_916));
	assert_eq!(bark.utxos().await.len(), 2);
	assert_eq!(bark.vtxos().await.len(), 0);
}

#[tokio::test]
async fn exit_spend_anchor_single_utxo_required() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("exit/exit_spend_anchor_single_utxo_required").await;
	let srv = ctx.captaind("server").create().await;

	// We need to complete an exit whilst only using one UTXO to spend the anchor output
	let bark = ctx.bark("bark", &srv)
		.funded(sat(1_000_000) - sat(500_000) - BOARD_DRAIN_FEE)
		.boarded(sat(500_000) + BOARD_DRAIN_FEE)
		.create().await;

	bark.start_exit_all().await;
	complete_exit(&ctx, &bark).await;

	// Verify that 1 UTXO + the P2A output are used
	let list = bark.list_exits_with_details().await;
	assert_eq!(list.len(), 1);
	let transactions = &list[0].transactions;
	assert_eq!(transactions.len(), 1);
	assert_eq!(transactions[0].child.as_ref().unwrap().info.tx.input.len(), 2);

	// Verify the final balance
	bark.claim_all_exits(bark.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;

	assert_eq!(bark.onchain_balance().await, sat(997_416));
}

#[tokio::test]
async fn exit_spend_anchor_multiple_utxos_required() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("exit/exit_spend_anchor_multiple_utxos_required").await;
	let srv = ctx.captaind("server").create().await;

	// We need to complete an exit whilst using multiple UTXOs to spend the anchor output
	let bark = ctx.bark("bark", &srv).boarded(sat(1_000_000)).create().await;
	ctx.fund_bark(&bark, sat(777)).await;
	ctx.fund_bark(&bark, sat(562)).await;
	ctx.fund_bark(&bark, sat(988)).await;

	bark.start_exit_all().await;
	complete_exit(&ctx, &bark).await;

	// Verify that 3 UTXOs + the P2A output are used
	let list = bark.list_exits_with_details().await;
	assert_eq!(list.len(), 1);
	let transactions = &list[0].transactions;
	assert_eq!(transactions.len(), 1);
	assert_eq!(transactions[0].child.as_ref().unwrap().info.tx.input.len(), 4);

	// Verify the final balance
	bark.claim_all_exits(bark.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;
	assert_eq!(bark.onchain_balance().await, sat(999_168));
}
