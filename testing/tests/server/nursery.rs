
use std::str::FromStr;
use std::time::Duration;

use bitcoin::{FeeRate, Txid};
use log::info;
use serde_json::json;

use bitcoin_ext::rpc::RpcApi;
use server_log::{NurseryTxConfirmed, NurseryTxCpfp, NurseryTxMissedDeadline, RoundFinished};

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

/// A round funding tx whose feerate falls behind the market gets a CPFP
/// child from the nursery. Fee estimates rise after the broadcast (here
/// via a captaind restart with higher fallback rates, which also proves
/// the follow-up resumes from the database) and the tx stops being
/// mined; the nursery notices it underpays and lifts it.
#[tokio::test]
async fn nursery_cpfp_bumps_underpaying_round_tx() {
	let ctx = TestContext::new("server/nursery_cpfp_bumps_underpaying_round_tx").await;
	let srv = ctx.captaind("server").funded(btc(10)).cfg(|cfg| {
		cfg.round_interval = Duration::from_secs(3600);
		// Bump as soon as the tx is stuck instead of waiting for the
		// deadline to come close.
		cfg.nursery_cpfp.deadline_lead_blocks = cfg.nursery_confirm_deadline_blocks;
		// Don't top up the watchman wallet after the round; the top-up
		// would chain on the round change and stick alongside it.
		cfg.watchman_min_balance = sat(0);
	}).create().await;

	let bark = ctx.bark("bark", &srv).funded(sat(1_000_000)).create().await;
	bark.board(sat(800_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	bark.sync().await;

	let mut log_round_finished = srv.subscribe_log::<RoundFinished>();
	ctx.refresh_all(&srv, &[&bark]).await;
	let funding_txid = log_round_finished.recv().wait(Duration::from_secs(30)).await
		.expect("timed out waiting for round to finish").txid;
	info!("Round finished with funding txid: {}", funding_txid);

	// Keep the funding tx out of new blocks, like a mempool that has
	// moved on to paying transactions.
	ctx.await_transaction(funding_txid).await;
	ctx.bitcoind().sync_client().call::<bool>("prioritisetransaction", &[
		json!(funding_txid.to_string()), json!(0), json!(-10_000_000_000i64),
	]).expect("prioritisetransaction failed");

	// Fee estimates rise well past the rate the round tx was built at.
	srv.stop().await.expect("stopping captaind");
	srv.config_mut().fee_estimator.fallback_fee_rate_fast =
		FeeRate::from_sat_per_vb(100).unwrap();
	srv.start().await.expect("restarting captaind");

	let mut log_cpfp = srv.subscribe_log::<NurseryTxCpfp>();
	let mut log_confirmed = srv.subscribe_log::<NurseryTxConfirmed>();

	// A new block makes the nursery notice the tx is stuck underpaying.
	ctx.generate_blocks(1).await;

	let bump = log_cpfp.recv().wait(Duration::from_secs(60)).await
		.expect("timed out waiting for the nursery to fee bump the round tx");
	assert_eq!(bump.txid, funding_txid);
	assert_eq!(bump.kind, "round");

	// The child reaches the mining node on its own steam.
	srv.bitcoind().await_transaction(bump.child_txid).await;
	ctx.await_transaction(bump.child_txid).await;

	// With the artificial block on the parent lifted, the whole package
	// gets mined and the nursery records the confirmation.
	ctx.bitcoind().sync_client().call::<bool>("prioritisetransaction", &[
		json!(funding_txid.to_string()), json!(0), json!(10_000_000_000i64),
	]).expect("prioritisetransaction failed");
	ctx.generate_blocks(1).await;
	loop {
		let confirmed = log_confirmed.recv().wait(Duration::from_secs(30)).await
			.expect("timed out waiting for nursery confirmation");
		if confirmed.txid == funding_txid {
			break;
		}
	}
}

/// The operator can inspect the nursery through ListNurseryTxs and force
/// fee bumps through BumpNurseryTx; a second bump RBFs the first child.
#[tokio::test]
async fn nursery_manual_bump_replaces_and_reports() {
	let ctx = TestContext::new("server/nursery_manual_bump_replaces_and_reports").await;
	let srv = ctx.captaind("server").funded(btc(10)).cfg(|cfg| {
		cfg.round_interval = Duration::from_secs(3600);
		// Only the operator bumps in this test.
		cfg.nursery_cpfp.enabled = false;
		cfg.watchman_min_balance = sat(0);
	}).create().await;

	let bark = ctx.bark("bark", &srv).funded(sat(1_000_000)).create().await;
	bark.board(sat(800_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	bark.sync().await;

	let mut log_round_finished = srv.subscribe_log::<RoundFinished>();
	ctx.refresh_all(&srv, &[&bark]).await;
	let funding_txid = log_round_finished.recv().wait(Duration::from_secs(30)).await
		.expect("timed out waiting for round to finish").txid;
	srv.bitcoind().await_transaction(funding_txid).await;

	// The report shows the unconfirmed round tx.
	let txs = srv.list_nursery_txs(false, false).await;
	let entry = txs.iter().find(|t| t.txid == funding_txid.to_string())
		.expect("round tx missing from nursery report");
	assert_eq!(entry.kind, "round");
	assert!(entry.in_mempool);
	assert_eq!(entry.bump_count, 0);

	// Bumping an unknown txid fails cleanly.
	let unknown = "0000000000000000000000000000000000000000000000000000000000000001"
		.parse::<Txid>().unwrap();
	let err = srv.bump_nursery_tx(unknown, None).await
		.expect_err("bump of unknown txid should fail");
	assert_eq!(err.code(), tonic::Code::NotFound);

	// A manual bump attaches a CPFP child.
	srv.bump_nursery_tx(funding_txid, Some(50_000)).await.expect("first bump failed");
	let txs = srv.list_nursery_txs(false, false).await;
	let entry = txs.iter().find(|t| t.txid == funding_txid.to_string()).unwrap();
	assert_eq!(entry.bump_count, 1);
	let child1 = Txid::from_str(entry.last_bump_txid.as_ref().expect("no bump child"))
		.unwrap();
	srv.bitcoind().await_transaction(child1).await;

	// A second bump at a higher feerate replaces the first child.
	srv.bump_nursery_tx(funding_txid, Some(100_000)).await.expect("second bump failed");
	let txs = srv.list_nursery_txs(false, false).await;
	let entry = txs.iter().find(|t| t.txid == funding_txid.to_string()).unwrap();
	assert_eq!(entry.bump_count, 2);
	let child2 = Txid::from_str(entry.last_bump_txid.as_ref().unwrap()).unwrap();
	assert_ne!(child1, child2);
	srv.bitcoind().await_transaction(child2).await;
	let mempool = srv.bitcoind().sync_client().get_raw_mempool()
		.expect("getrawmempool failed");
	assert!(!mempool.contains(&child1), "replaced bump child still in mempool");

	// Everything confirms; the report reflects it.
	let mut log_confirmed = srv.subscribe_log::<NurseryTxConfirmed>();
	ctx.await_transaction(funding_txid).await;
	ctx.generate_blocks(1).await;
	loop {
		let confirmed = log_confirmed.recv().wait(Duration::from_secs(30)).await
			.expect("timed out waiting for nursery confirmation");
		if confirmed.txid == funding_txid {
			break;
		}
	}
	let txs = srv.list_nursery_txs(false, false).await;
	assert!(!txs.iter().any(|t| t.txid == funding_txid.to_string()),
		"confirmed tx still in the default report");
	let txs = srv.list_nursery_txs(true, false).await;
	let entry = txs.iter().find(|t| t.txid == funding_txid.to_string())
		.expect("confirmed tx missing from full report");
	assert!(entry.confirmed_at_height.is_some());

	// Bumping a confirmed tx fails cleanly.
	let err = srv.bump_nursery_tx(funding_txid, None).await
		.expect_err("bump of confirmed tx should fail");
	assert_eq!(err.code(), tonic::Code::FailedPrecondition);
}
