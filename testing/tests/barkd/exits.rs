
use std::time::Duration;

use bark_json::exit::ExitState;

use server_log::ClaimBroadcast;

use ark_testing::{btc, sat, TestContext};
use ark_testing::constants::{BOARD_CONFIRMATIONS, ROUND_CONFIRMATIONS};
use ark_testing::util::FutureExt as TestingFutureExt;

use super::helpers::{
	wait_for_boards_synced, wait_for_exits_claimable, wait_for_exits_onchain_conflict,
	wait_for_onchain_balance, wait_for_rounds_complete,
};

/// Verify `POST /exits/start/all` registers all VTXOs for exit and
/// the daemon auto-progresses them to claimable.
#[tokio::test]
async fn exit_start_all_and_progress_barkd() {
	let ctx = TestContext::new("barkd/exit_start_all_and_progress_barkd").await;

	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let barkd = ctx.barkd("barkd1", &srv).funded(sat(500_000)).create().await;

	// Board, confirm, then refresh into a round so the VTXO is fully in-round.
	wait_for_onchain_balance(&barkd, sat(500_000)).await;
	barkd.board_all().await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	wait_for_boards_synced(&barkd).await;

	tokio::join!(barkd.refresh_all(), srv.trigger_round());
	wait_for_rounds_complete(&ctx, &barkd).await;

	let balance_before = barkd.bark_balance().await;
	assert!(balance_before.spendable > sat(0));

	// Stop the server so we need an emergency exit.
	srv.stop().await.unwrap();

	// Start exit for all VTXOs.
	barkd.exit_start_all().await;

	// Status should show at least one exit entry.
	let statuses = barkd.get_all_exit_status(None, None).await;
	assert!(!statuses.is_empty(), "should have at least one exit in progress");

	// Fund the on-chain wallet for CPFP fees, then let the daemon drive to completion.
	ctx.fund_barkd(&barkd, sat(100_000)).await;
	wait_for_exits_claimable(&ctx, &barkd).await;
}

/// Verify `POST /exits/claim/all` sweeps claimable exits to an on-chain address.
#[tokio::test]
async fn exit_claim_all_barkd() {
	let ctx = TestContext::new("barkd/exit_claim_all_barkd").await;

	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let barkd = ctx.barkd("barkd1", &srv).funded(sat(500_000)).create().await;

	wait_for_onchain_balance(&barkd, sat(500_000)).await;
	barkd.board_all().await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	wait_for_boards_synced(&barkd).await;

	tokio::join!(barkd.refresh_all(), srv.trigger_round());
	wait_for_rounds_complete(&ctx, &barkd).await;

	srv.stop().await.unwrap();

	barkd.exit_start_all().await;
	ctx.fund_barkd(&barkd, sat(100_000)).await;
	wait_for_exits_claimable(&ctx, &barkd).await;

	// Claim all exits to a fresh on-chain address.
	let addr = barkd.onchain_address().await;
	barkd.exit_claim_all(&addr.to_string()).await;
	ctx.generate_blocks(1).await;

	let onchain = barkd.onchain_balance().await;
	// On-chain balance includes CPFP funding (100k) plus claimed exit funds.
	// The original board was ~500k, so the total should exceed the CPFP funding alone.
	assert!(
		onchain > sat(100_000),
		"on-chain balance {} should exceed CPFP funding, confirming exit funds were claimed",
		onchain,
	);
}

/// Verify `POST /exits/start/vtxos` exits only the specified VTXO.
#[tokio::test]
async fn exit_start_vtxos_barkd() {
	let ctx = TestContext::new("barkd/exit_start_vtxos_barkd").await;

	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let barkd = ctx.barkd("barkd1", &srv).funded(sat(300_000)).create().await;

	// Create two VTXOs.
	wait_for_onchain_balance(&barkd, sat(300_000)).await;
	barkd.board_amount(sat(100_000)).await;
	barkd.board_amount(sat(100_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	wait_for_boards_synced(&barkd).await;

	let vtxos = barkd.vtxos(None).await;
	assert_eq!(vtxos.len(), 2, "should have exactly two board VTXOs");

	let target_id = vtxos[0].id.to_string();
	let other_id = vtxos[1].id.to_string();

	srv.stop().await.unwrap();

	// Exit only one VTXO.
	barkd.exit_start_vtxos(vec![target_id.clone()]).await;

	let statuses = barkd.get_all_exit_status(None, None).await;
	assert_eq!(statuses.len(), 1, "only one VTXO should be exiting");
	assert_eq!(statuses[0].vtxo_id.to_string(), target_id);
	assert_ne!(statuses[0].vtxo_id.to_string(), other_id, "the other VTXO should not be exiting");
}

/// Verify `POST /exits/claim/vtxos` claims only the specified exit.
#[tokio::test]
async fn exit_claim_vtxos_barkd() {
	let ctx = TestContext::new("barkd/exit_claim_vtxos_barkd").await;

	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let barkd = ctx.barkd("barkd1", &srv).funded(sat(300_000)).create().await;

	wait_for_onchain_balance(&barkd, sat(300_000)).await;
	barkd.board_amount(sat(100_000)).await;
	barkd.board_amount(sat(100_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	wait_for_boards_synced(&barkd).await;

	let vtxos = barkd.vtxos(None).await;
	assert_eq!(vtxos.len(), 2, "should have exactly two board VTXOs");

	let target_id = vtxos[0].id.to_string();
	let other_id = vtxos[1].id.to_string();

	srv.stop().await.unwrap();

	// Exit only the target VTXO, then let the daemon drive to completion.
	barkd.exit_start_vtxos(vec![target_id.clone()]).await;

	let exit_statuses = barkd.get_all_exit_status(None, None).await;
	assert_eq!(exit_statuses.len(), 1, "only the target VTXO should be exiting");
	assert_eq!(exit_statuses[0].vtxo_id.to_string(), target_id);

	ctx.fund_barkd(&barkd, sat(100_000)).await;
	wait_for_exits_claimable(&ctx, &barkd).await;

	// Claim only the target VTXO.
	let addr = barkd.onchain_address().await;
	barkd.exit_claim_vtxos(&addr.to_string(), vec![target_id]).await;
	ctx.generate_blocks(1).await;

	let onchain = barkd.onchain_balance().await;
	assert!(onchain > sat(0), "should have received claimed exit funds on-chain");

	// The other VTXO should remain in the wallet, unclaimed.
	let remaining = barkd.vtxos(None).await;
	assert_eq!(remaining.len(), 1, "the other VTXO should still be in the wallet");
	assert_eq!(remaining[0].id.to_string(), other_id, "the remaining VTXO should be the one we did not exit");
}

/// When captaind's built-in watchman sweeps an expired VTXO before
/// barkd broadcasts its exit chain, barkd must detect the broadcast rejection
/// (`bad-txns-inputs-missingorspent`) and persist OnchainConflict for the
/// specific VTXO to avoid an infinite loop trying to exit the vtxos.
#[tokio::test]
async fn exit_handles_swept_vtxos_barkd() {
	let ctx = TestContext::new("barkd/exit_reaches_onchain_conflict_on_foreign_spent_input_barkd").await;

	// Captaind's built-in watchman stays enabled, but the auto-tick is pushed
	// out so the sweep only fires when we trigger it explicitly.
	let srv = ctx.captaind("server").funded(btc(10)).cfg(|cfg| {
		cfg.vtxo_lifetime = 144;
		cfg.vtxopool.vtxo_targets = vec![];
		cfg.watchman.enabled_mut().expect("captaind watchman should default to enabled")
			.process_interval = Duration::from_secs(15 * 60);
	}).create().await;

	let mut claim_broadcasts = srv.subscribe_log::<ClaimBroadcast>();

	let barkd = ctx.barkd("barkd1", &srv).funded(sat(1_000_000)).create().await;

	// Board, confirm, refresh into a round so the exit chain's root spends
	// the round commitment output.
	wait_for_onchain_balance(&barkd, sat(1_000_000)).await;
	barkd.board_amount(sat(500_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	wait_for_boards_synced(&barkd).await;

	tokio::join!(barkd.refresh_all(), srv.trigger_round());
	wait_for_rounds_complete(&ctx, &barkd).await;
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;
	barkd.sync().await;

	let vtxos = barkd.vtxos(None).await;
	assert_eq!(vtxos.len(), 1, "should have exactly one vtxo after refresh");
	let target_vtxo_id = vtxos[0].id;
	let target_chain_anchor = vtxos[0].vtxo.chain_anchor;

	// Expire the VTXO and trigger captaind's built-in sweep.
	let tip = ctx.generate_blocks(srv.config().vtxo_lifetime as u32 + 6).await;
	srv.wait_for_sync_height(tip).await;
	srv.trigger_sweep().await;

	// Captaind must have broadcast a claim that consumed the round anchor.
	let sweep = claim_broadcasts.recv().wait_millis(15_000).await
		.expect("captaind did not broadcast a claim within the timeout");
	ctx.generate_blocks(1).await;

	let sweep_tx = ctx.bitcoind().await_transaction(sweep.txid).await;
	let sweep_inputs: Vec<_> = sweep_tx.input.iter().map(|i| i.previous_output).collect();
	assert!(
		sweep_inputs.contains(&target_chain_anchor),
		"captaind sweep {} must spend chain anchor {} — inputs: {:?}",
		sweep.txid, target_chain_anchor, sweep_inputs,
	);

	// Start the exit. broadcast_package hits bad-txns-inputs-missingorspent,
	// the matcher records into pending_conflicts, and the daemon's next
	// progress tick drains it into OnchainConflict.
	barkd.exit_start_all().await;
	wait_for_exits_onchain_conflict(&ctx, &barkd).await;

	// Pull the persisted exit status WITH history and transactions for the
	// specific VTXO. No soft matches: every assertion below is an equality
	// check tied to identifiers we captured before the sweep.
	let statuses = barkd.get_all_exit_status(Some(true), Some(true)).await;
	assert_eq!(statuses.len(), 1, "exactly one vtxo should be in exit");
	let target_status = statuses.into_iter()
		.find(|s| s.vtxo_id == target_vtxo_id)
		.expect("target vtxo must appear in barkd's exit status list");
	assert_eq!(target_status.vtxo_id, target_vtxo_id);

	let conflict_state = match &target_status.state {
		ExitState::OnchainConflict(s) => s,
		other => panic!("expected OnchainConflict for {}, got: {:?}", target_vtxo_id, other),
	};

	let root_exit_txid = target_status.transactions
		.first()
		.expect("exit chain must have at least one tx")
		.exit.txid;
	assert_eq!(
		conflict_state.exit_txid, root_exit_txid,
		"OnchainConflict.exit_txid must point at the root exit chain tx",
	);

	let history = target_status.history
		.expect("history must be present when requested with history=true");
	assert!(
		matches!(history.first(), Some(ExitState::Start(_))),
		"history must start with Start, got: {:?}", history.first(),
	);
	assert!(
		history.iter().any(|s| matches!(s, ExitState::Processing(_))),
		"history must include at least one Processing state before OnchainConflict — got: {:?}",
		history,
	);
}

/// Verify that the daemon's background `run_exits` auto-progresses exits
/// even when disconnected from the Ark server.
#[tokio::test]
async fn exit_auto_progress_disconnected_barkd() {
	let ctx = TestContext::new("barkd/exit_auto_progress_disconnected_barkd").await;

	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let barkd = ctx.barkd("barkd1", &srv).funded(sat(500_000)).create().await;

	// Setup: board, confirm, refresh into round.
	wait_for_onchain_balance(&barkd, sat(500_000)).await;
	barkd.board_all().await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	wait_for_boards_synced(&barkd).await;

	tokio::join!(barkd.refresh_all(), srv.trigger_round());
	wait_for_rounds_complete(&ctx, &barkd).await;

	// Stop server — barkd becomes disconnected.
	srv.stop().await.unwrap();

	// Start exit + fund on-chain wallet for CPFP fees.
	barkd.exit_start_all().await;
	ctx.fund_barkd(&barkd, sat(100_000)).await;

	// Let the daemon auto-progress. No exit_progress() call — the daemon does it.
	wait_for_exits_claimable(&ctx, &barkd).await;
}
