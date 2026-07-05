
use std::time::Duration;

use log::info;
use serde_json::json;

use bitcoin_ext::rpc::RpcApi;
use server_log::{NurseryTxConfirmed, NurseryTxMissedDeadline, RoundFinished};

use ark_testing::{btc, sat, TestContext};
use ark_testing::constants::BOARD_CONFIRMATIONS;
use ark_testing::util::FutureExt;

#[tokio::test]
async fn nursery_confirms_round_funding_tx() {
	let ctx = TestContext::new("server/nursery_confirms_round_funding_tx").await;
	let srv = ctx.captaind("server").funded(btc(10)).cfg(|cfg| {
		cfg.round_interval = Duration::from_secs(3600);
	}).create().await;

	let bark = ctx.bark("bark", &srv).funded(sat(1_000_000)).create().await;
	bark.board(sat(800_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	bark.sync().await;

	let mut log_round_finished = srv.subscribe_log::<RoundFinished>();
	let mut log_confirmed = srv.subscribe_log::<NurseryTxConfirmed>();

	ctx.refresh_all(&srv, &[&bark]).await;
	let funding_txid = log_round_finished.recv().wait(Duration::from_secs(30)).await
		.expect("timed out waiting for round to finish").txid;
	info!("Round finished with funding txid: {}", funding_txid);

	srv.bitcoind().await_transaction(funding_txid).await;
	ctx.generate_blocks(1).await;

	// The nursery should register the confirmation of the funding tx.
	loop {
		let confirmed = log_confirmed.recv().wait(Duration::from_secs(30)).await
			.expect("timed out waiting for nursery to confirm the funding tx");
		if confirmed.txid == funding_txid {
			break;
		}
	}
}

#[tokio::test]
async fn nursery_warns_until_defeat_is_admitted() {
	let ctx = TestContext::new("server/nursery_warns_until_defeat_is_admitted").await;
	let srv = ctx.captaind("server").funded(btc(10)).cfg(|cfg| {
		cfg.round_interval = Duration::from_secs(3600);
		// warn quickly after the round tx fails to confirm
		cfg.nursery_confirm_deadline_blocks = 2;
		// Don't top up the watchman wallet after the round: the top-up tx
		// spends the round tx's change, so it would get stuck alongside it
		// and emit missed-deadline warnings of its own.
		cfg.watchman_min_balance = sat(0);
	}).create().await;

	let bark = ctx.bark("bark", &srv).funded(sat(1_000_000)).create().await;
	bark.board(sat(800_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	bark.sync().await;

	let mut log_round_finished = srv.subscribe_log::<RoundFinished>();
	let mut log_missed = srv.subscribe_log::<NurseryTxMissedDeadline>();

	ctx.refresh_all(&srv, &[&bark]).await;
	let funding_txid = log_round_finished.recv().wait(Duration::from_secs(30)).await
		.expect("timed out waiting for round to finish").txid;
	info!("Round finished with funding txid: {}", funding_txid);

	// Keep the funding tx out of new blocks so it misses its deadline.
	// Blocks are mined by the central bitcoind and prioritisetransaction
	// is node-local, so the tx must be deprioritized on that node.
	ctx.bitcoind().await_transaction(funding_txid).await;
	ctx.bitcoind().sync_client().call::<bool>("prioritisetransaction", &[
		json!(funding_txid.to_string()), json!(0), json!(-10_000_000_000i64),
	]).expect("prioritisetransaction failed");

	// The deadline is two blocks after broadcast, so with three new blocks
	// the tx is overdue on the last two: the operator is warned once per
	// block until they intervene.
	ctx.generate_blocks(3).await;
	for _ in 0..2 {
		let missed = log_missed.recv().wait(Duration::from_secs(30)).await
			.expect("timed out waiting for missed-deadline warning");
		assert_eq!(missed.txid, funding_txid);
		assert!(missed.current_height >= missed.must_confirm_before_height);
	}

	// The operator admits defeat, which silences the warning.
	srv.admit_defeat(funding_txid).await.expect("admit_defeat failed");

	// Doing so twice fails: the tx is no longer active in the nursery.
	let err = srv.admit_defeat(funding_txid).await.expect_err("second admit_defeat should fail");
	assert_eq!(err.code(), tonic::Code::NotFound);

	// New blocks no longer trigger warnings for the abandoned tx.
	ctx.generate_blocks(2).await;
	let res = log_missed.recv().try_wait(Duration::from_secs(3)).await;
	assert!(res.is_err(), "got missed-deadline warning after defeat was admitted");
}
