
use std::collections::HashSet;

use bitcoin::Txid;

use ark_testing::{btc, require_bark_version, sat, TestContext};
use ark_testing::constants::BOARD_CONFIRMATIONS;

use super::helpers::{
	wait_for_boards_synced, wait_for_exits_claimable, wait_for_exits_claimed,
	wait_for_onchain_balance, wait_for_remaining_exit_transactions, wait_for_rounds_complete,
};

/// Verify `POST /exits/start/all` registers all VTXOs for exit and
/// the daemon auto-progresses them to claimable.
#[tokio::test]
async fn exit_start_all_and_progress_barkd() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("barkd/exit_start_all_and_progress_barkd").await;

	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	// Board into a VTXO, then refresh into a round so it's fully in-round.
	let barkd = ctx.barkd("barkd1", &srv).boarded(sat(500_000)).create().await;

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

	// The CPFP children recorded against each exit package are the ground truth.
	let statuses = barkd.get_all_exit_status(None, Some(true)).await;
	let expected_cpfp_txids: HashSet<Txid> = statuses.iter()
		.flat_map(|s| s.transactions.iter())
		.filter_map(|pkg| pkg.child.as_ref().map(|c| c.info.txid))
		.collect();
	assert!(
		!expected_cpfp_txids.is_empty(),
		"exit progression should have produced at least one CPFP child",
	);

	// Make sure the on-chain wallet has seen everything before we read its tx list.
	barkd.onchain_sync().await;
	let txs = barkd.onchain_transactions().await;
	let labeled_cpfp_txids: HashSet<Txid> = txs.iter()
		.filter(|t| t.is_cpfp)
		.map(|t| t.txid)
		.collect();
	assert_eq!(
		labeled_cpfp_txids, expected_cpfp_txids,
		"onchain_transactions `is_cpfp` set must match the exit-package child set",
	);
}

/// Verify `POST /exits/claim/all` sweeps claimable exits to an on-chain address.
#[tokio::test]
async fn exit_claim_all_barkd() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("barkd/exit_claim_all_barkd").await;

	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let barkd = ctx.barkd("barkd1", &srv).boarded(sat(500_000)).create().await;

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
	require_bark_version!(> "0.2.0");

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
	require_bark_version!(> "0.2.0");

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

/// Verify that the daemon's background `run_exits` auto-progresses exits
/// even when disconnected from the Ark server.
#[tokio::test]
async fn exit_auto_progress_disconnected_barkd() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("barkd/exit_auto_progress_disconnected_barkd").await;

	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	// Setup: board and refresh into round.
	let barkd = ctx.barkd("barkd1", &srv).boarded(sat(500_000)).create().await;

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

#[tokio::test]
async fn remaining_exit_transactions_barkd() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("barkd/remaining_exit_transactions_barkd").await;

	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let barkd = ctx.barkd("barkd1", &srv)
		.funded(sat(500_000))
		.boarded(sat(500_000))
		.create().await;

	tokio::join!(barkd.refresh_all(), srv.trigger_round());
	wait_for_rounds_complete(&ctx, &barkd).await;
	barkd.board_all().await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	barkd.sync().await;

	let exiting_ids = barkd.vtxos(None).await.into_iter()
		.map(|v| v.id.to_string())
		.collect::<HashSet<String>>();
	assert_eq!(exiting_ids.len(), 2, "expected exactly two VTXOs to exit");

	srv.stop().await.unwrap();
	barkd.exit_start_all().await;
	ctx.fund_barkd(&barkd, sat(100_000)).await;

	// Milestone 1: pending work. Poll without generating blocks so we don't
	// race past the broadcast window.
	let remaining = wait_for_remaining_exit_transactions(&barkd).await;
	let observed_ids = remaining.iter()
		.map(|r| r.vtxo_id.to_string())
		.collect::<HashSet<String>>();
	assert_eq!(observed_ids, exiting_ids,
		"the remaining list should cover every exiting VTXO");
	assert!(remaining.iter().all(|r| !r.transactions.is_empty()),
		"each entry should list at least one pending exit transaction");

	// Give the daemon's next sync tick a chance to populate ancestor fee info for
	// the broadcast CPFP children, then expect at least one entry to carry RBF info.
	tokio::time::sleep(std::time::Duration::from_secs(3)).await;
	let remaining = barkd.remaining_exit_transactions().await;
	assert!(remaining.iter().any(|r| r.rbf_requirement.is_some()),
		"at least one entry should report rbf_requirement once the CPFP child is in mempool: {:?}",
		remaining,
	);

	// Milestone 2: confirm a transaction and watch the list advance. The lib API
	// slices forward through a fixed `txids` array as `first_pending_tx_index`
	// moves on, so a confirmation can only remove leading txids — never add new
	// ones. Generate one block per poll until the response changes (block
	// propagation + daemon sync can lag a few cycles, so a single block isn't
	// always enough; stop as soon as the API observes the advance).
	let baseline_txids = remaining.iter()
		.flat_map(|r| r.transactions.iter().map(|t| t.txid))
		.collect::<HashSet<Txid>>();
	let advanced = {
		let timeout = std::time::Duration::from_secs(60);
		let start = std::time::Instant::now();
		loop {
			ctx.generate_blocks(1).await;
			tokio::time::sleep(std::time::Duration::from_secs(3)).await;
			let current = barkd.remaining_exit_transactions().await;
			let current_txids: HashSet<Txid> = current.iter()
				.flat_map(|r| r.transactions.iter().map(|t| t.txid))
				.collect();
			if current_txids != baseline_txids {
				break current;
			}
			if start.elapsed() > timeout {
				panic!(
					"remaining list did not advance within {:?}. \
					 baseline: {:?}, current: {:?}",
					timeout, baseline_txids, current_txids,
				);
			}
		}
	};
	let advanced_txids = advanced.iter()
		.flat_map(|r| r.transactions.iter().map(|t| t.txid))
		.collect::<HashSet<Txid>>();
	assert!(advanced_txids.is_subset(&baseline_txids),
		"the remaining list should only ever shrink as blocks confirm: \
		 baseline={:?} advanced={:?}", baseline_txids, advanced_txids,
	);
	assert!(advanced_txids.len() < baseline_txids.len(),
		"at least one transaction should have confirmed and dropped off: \
		 baseline={:?} advanced={:?}", baseline_txids, advanced_txids,
	);

	// Milestone 3: chain confirmed past Processing.
	wait_for_exits_claimable(&ctx, &barkd).await;
	let remaining = barkd.remaining_exit_transactions().await;
	assert!(remaining.is_empty(),
		"no transactions should remain once every exit chain has confirmed: {:?}", remaining,
	);

	// Milestone 4: drain claimed.
	let address = barkd.onchain_address().await.to_string();
	barkd.exit_claim_all(&address).await;
	wait_for_exits_claimed(&ctx, &barkd).await;
	let remaining = barkd.remaining_exit_transactions().await;
	assert!(remaining.is_empty(), "remaining list should stay empty after claim: {:?}", remaining);
}

#[tokio::test]
async fn remaining_exit_transactions_for_vtxo_barkd() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("barkd/remaining_exit_transactions_for_vtxo_barkd").await;

	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let barkd = ctx.barkd("barkd1", &srv)
		.funded(sat(500_000))
		.boarded(sat(500_000))
		.create().await;

	tokio::join!(barkd.refresh_all(), srv.trigger_round());
	wait_for_rounds_complete(&ctx, &barkd).await;
	barkd.board_all().await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	barkd.sync().await;

	let vtxo_id = barkd.vtxos(None).await
		.first().expect("a VTXO to exit").id.to_string();

	srv.stop().await.unwrap();
	barkd.exit_start_all().await;
	ctx.fund_barkd(&barkd, sat(100_000)).await;

	// Milestone 1: pending work. Cross-check against the list endpoint.
	let list = wait_for_remaining_exit_transactions(&barkd).await;
	let from_list = list.into_iter().find(|r| r.vtxo_id.to_string() == vtxo_id)
		.expect("our VTXO must be in the list response");
	let single = barkd.remaining_exit_transactions_for_vtxo(&vtxo_id).await;
	assert_eq!(single, from_list,
		"single-endpoint response must match the corresponding list-endpoint entry");

	// 404 for a VTXO that isn't being exited (we send a syntactically valid id that's
	// not tracked).
	let unknown_id = "0000000000000000000000000000000000000000000000000000000000000000:0";
	let err = barkd.try_remaining_exit_transactions_for_vtxo(unknown_id).await
		.expect_err("an unknown VTXO id should not return a body");
	match err {
		bark_rest_client::apis::Error::ResponseError(resp) => {
			assert_eq!(resp.status, reqwest::StatusCode::NOT_FOUND,
				"expected 404 for unknown VTXO id, got {} ({})", resp.status, resp.content);
		},
		other => panic!("expected ResponseError(404), got {:?}", other),
	}

	// Milestone 2: confirm one block per poll until the per-VTXO response
	// advances. The transactions list can only shrink (leading txid drops once
	// it confirms), so the new set must be a strict subset of the baseline.
	let baseline_txids: HashSet<Txid> = single.transactions.iter().map(|t| t.txid).collect();
	let advanced = {
		let timeout = std::time::Duration::from_secs(60);
		let start = std::time::Instant::now();
		loop {
			ctx.generate_blocks(1).await;
			tokio::time::sleep(std::time::Duration::from_secs(3)).await;
			let current = barkd.remaining_exit_transactions_for_vtxo(&vtxo_id).await;
			let current_txids: HashSet<Txid> = current.transactions.iter().map(|t| t.txid).collect();
			if current_txids != baseline_txids {
				break current;
			}
			if start.elapsed() > timeout {
				panic!(
					"single endpoint did not advance within {:?}. \
					 baseline: {:?}, current: {:?}",
					timeout, baseline_txids, current_txids,
				);
			}
		}
	};
	let advanced_txids: HashSet<Txid> = advanced.transactions.iter().map(|t| t.txid).collect();
	assert!(advanced_txids.is_subset(&baseline_txids),
		"the per-VTXO transactions list should only ever shrink: \
		 baseline={:?} advanced={:?}", baseline_txids, advanced_txids,
	);
	assert!(advanced_txids.len() < baseline_txids.len(),
		"at least one transaction should have confirmed and dropped off: \
		 baseline={:?} advanced={:?}", baseline_txids, advanced_txids,
	);

	// Milestone 3: chain confirmed past Processing — still 200 with an empty body.
	wait_for_exits_claimable(&ctx, &barkd).await;
	let after_confirmed = barkd.remaining_exit_transactions_for_vtxo(&vtxo_id).await;
	assert!(after_confirmed.transactions.is_empty(),
		"transactions should be empty once the exit chain has confirmed");
	assert!(after_confirmed.rbf_requirement.is_none(),
		"no rbf_requirement when nothing is in mempool");

	// Milestone 4: drain claimed — exit still tracked, response still 200 with empty body.
	let address = barkd.onchain_address().await.to_string();
	barkd.exit_claim_all(&address).await;
	wait_for_exits_claimed(&ctx, &barkd).await;
	let after_claimed = barkd.remaining_exit_transactions_for_vtxo(&vtxo_id).await;
	assert!(after_claimed.transactions.is_empty());
	assert!(after_claimed.rbf_requirement.is_none());
}
