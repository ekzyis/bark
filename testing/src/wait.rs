//! Polling helpers that exercise barkd's autonomous background sync.
//!
//! These intentionally do NOT call `barkd.sync()` (or any other forced sync
//! REST endpoint) — they observe the daemon's own behaviour by polling
//! read-only state until the expected condition is reached. Use them in
//! place of fixed-interval `tokio::time::sleep` to avoid timing flakes and
//! to surface real bugs in the daemon's sync path.

use std::time::Duration;

use bitcoin::Amount;

use bark_json::exit::ExitState;

use crate::TestContext;
use crate::daemon::barkd::Barkd;

/// Poll until the on-chain balance reaches the expected amount. Relies on
/// the daemon's background `run_onchain_sync` to detect new transactions.
pub async fn wait_for_onchain_balance(barkd: &Barkd, expected: Amount) {
	let timeout = Duration::from_secs(15);
	let poll_interval = Duration::from_secs(1);
	let start = std::time::Instant::now();

	loop {
		let balance = barkd.onchain_balance().await;
		if balance >= expected {
			return;
		}
		if start.elapsed() > timeout {
			panic!(
				"onchain balance did not reach {} within {:?} (current: {})",
				expected, timeout, balance,
			);
		}
		tokio::time::sleep(poll_interval).await;
	}
}

/// Wait for the daemon's background sync to register all confirmed boards
/// as spendable VTXOs. Polls `get_pending_boards()` (read-only)
/// so the daemon does the work, not an explicit sync call.
pub async fn wait_for_boards_synced(barkd: &Barkd) {
	let timeout = Duration::from_secs(15);
	let poll_interval = Duration::from_secs(1);
	let start = std::time::Instant::now();

	loop {
		let pending = barkd.get_pending_boards().await;
		if pending.is_empty() {
			return;
		}
		if start.elapsed() > timeout {
			panic!(
				"board auto-sync did not clear pending boards within {:?}",
				timeout,
			);
		}
		tokio::time::sleep(poll_interval).await;
	}
}

/// Wait for the barkd daemon to finish processing all pending rounds.
///
/// Blocks are generated on each iteration because `trigger_round` returns
/// before the round completes (fire-and-forget). The round tx may not have
/// been broadcast when the caller's `generate_blocks` ran, so we keep mining
/// here until the tx is confirmed with enough depth.
///
/// Uses `pending_rounds()` which internally syncs round state via the REST
/// endpoint — no explicit `wallet.sync()` call needed.
pub async fn wait_for_rounds_complete(ctx: &TestContext, barkd: &Barkd) {
	let timeout = Duration::from_secs(60);
	let poll_interval = Duration::from_secs(1);
	let start = std::time::Instant::now();

	loop {
		ctx.generate_blocks(1).await;
		tokio::time::sleep(poll_interval).await;

		let pending = barkd.pending_rounds().await;
		if pending.is_empty() {
			return;
		}
		if start.elapsed() > timeout {
			panic!(
				"barkd pending rounds did not complete within {:?}",
				timeout,
			);
		}
	}
}

/// Poll until the wallet's VTXO count reaches `expected`. Use this after
/// receiving an arkoor send (or any flow that adds VTXOs through the
/// daemon's autonomous mailbox / sync loop) — explicit `bark.sync()` would
/// force an on-demand sync and paper over the daemon's background
/// behaviour, which is exactly what we want to *exercise* with these tests.
pub async fn wait_for_vtxos_count(barkd: &Barkd, expected: usize) {
	let timeout = Duration::from_secs(30);
	let poll_interval = Duration::from_secs(1);
	let start = std::time::Instant::now();

	loop {
		let count = barkd.vtxos(None).await.len();
		if count >= expected {
			return;
		}
		if start.elapsed() > timeout {
			panic!(
				"vtxos count did not reach {} within {:?} (current: {})",
				expected, timeout, count,
			);
		}
		tokio::time::sleep(poll_interval).await;
	}
}

/// Wait until the wallet's VTXO count drops to (or below) `expected`. Use
/// after exit, drain, or refresh-consolidation flows where the test asserts
/// on a smaller VTXO set after the daemon has updated its view.
pub async fn wait_for_vtxos_at_most(barkd: &Barkd, expected: usize) {
	let timeout = Duration::from_secs(30);
	let poll_interval = Duration::from_secs(1);
	let start = std::time::Instant::now();

	loop {
		let count = barkd.vtxos(None).await.len();
		if count <= expected {
			return;
		}
		if start.elapsed() > timeout {
			panic!(
				"vtxos count did not drop to {} within {:?} (current: {})",
				expected, timeout, count,
			);
		}
		tokio::time::sleep(poll_interval).await;
	}
}

/// Wait for the wallet's spendable balance to reach `expected`. Like
/// [`wait_for_vtxos_count`] but for tests that assert on balance rather
/// than VTXO count.
pub async fn wait_for_spendable_balance(barkd: &Barkd, expected: Amount) {
	let timeout = Duration::from_secs(30);
	let poll_interval = Duration::from_secs(1);
	let start = std::time::Instant::now();

	loop {
		let balance = barkd.bark_balance().await.spendable;
		if balance >= expected {
			return;
		}
		if start.elapsed() > timeout {
			panic!(
				"spendable balance did not reach {} within {:?} (current: {})",
				expected, timeout, balance,
			);
		}
		tokio::time::sleep(poll_interval).await;
	}
}

/// Wait for the wallet's history (movement) count to reach `expected`. Use
/// this in tests that assert on movement records appearing after
/// asynchronous events (e.g. arkoor receive, round refresh).
pub async fn wait_for_history_count(barkd: &Barkd, expected: usize) {
	let timeout = Duration::from_secs(30);
	let poll_interval = Duration::from_secs(1);
	let start = std::time::Instant::now();

	loop {
		let count = barkd.history().await.len();
		if count >= expected {
			return;
		}
		if start.elapsed() > timeout {
			panic!(
				"history count did not reach {} within {:?} (current: {})",
				expected, timeout, count,
			);
		}
		tokio::time::sleep(poll_interval).await;
	}
}

/// Wait for a single Lightning receive identified by `identifier` (BOLT11
/// invoice or payment hash) to reach a finished state. The daemon's
/// `run_lightning_sync` loop autonomously calls
/// `try_claim_all_lightning_receives`, so this helper just observes
/// `finished_at` flipping from `None` to `Some`.
pub async fn wait_for_lightning_receive_finished(barkd: &Barkd, identifier: &str) {
	let timeout = Duration::from_secs(60);
	let poll_interval = Duration::from_millis(500);
	let start = std::time::Instant::now();

	loop {
		match barkd.try_lightning_receive_status(identifier).await {
			Ok(info) if info.finished_at.is_some() => return,
			Ok(_) => {}
			Err(e) => panic!(
				"lightning receive status lookup failed for {}: {:#}",
				identifier, e,
			),
		}
		if start.elapsed() > timeout {
			panic!(
				"lightning receive {} did not finish within {:?}",
				identifier, timeout,
			);
		}
		tokio::time::sleep(poll_interval).await;
	}
}

/// Wait for the daemon's `run_lightning_sync` loop to clear `pending_lightning_send`
/// from the balance aggregation. Use after a successful Lightning pay before
/// asserting on `offchain_balance().pending_lightning_send` — the REST
/// `/lightning/pay` call returns when the payment is off the wire, but the
/// daemon settles the locked-VTXO accounting on its
/// `daemon_fast_sync_interval` cadence.
pub async fn wait_for_pending_lightning_send_cleared(barkd: &Barkd) {
	let timeout = Duration::from_secs(15);
	let poll_interval = Duration::from_millis(250);
	let start = std::time::Instant::now();

	loop {
		let balance = barkd.bark_balance().await;
		if balance.pending_lightning_send == Amount::ZERO {
			return;
		}
		if start.elapsed() > timeout {
			panic!(
				"pending_lightning_send did not clear within {:?} (current: {})",
				timeout, balance.pending_lightning_send,
			);
		}
		tokio::time::sleep(poll_interval).await;
	}
}

/// Wait until `pending_lightning_receives()` reports no in-flight receives.
/// Counterpart to [`wait_for_lightning_receive_finished`] for the
/// `lightning_receive_all` flow that has no specific identifier.
pub async fn wait_for_lightning_receives_drained(barkd: &Barkd) {
	let timeout = Duration::from_secs(60);
	let poll_interval = Duration::from_millis(500);
	let start = std::time::Instant::now();

	loop {
		let pending = barkd.pending_lightning_receives().await;
		let unfinished: Vec<_> = pending.iter()
			.filter(|r| r.finished_at.is_none())
			.collect();
		if unfinished.is_empty() {
			return;
		}
		if start.elapsed() > timeout {
			panic!(
				"{} pending lightning receive(s) did not finish within {:?}",
				unfinished.len(), timeout,
			);
		}
		tokio::time::sleep(poll_interval).await;
	}
}

/// Poll until the wallet reports `expected` registered exit entries via
/// `get_all_exit_status`. Use after a flow that should have triggered (or
/// not triggered) an exit on the daemon side.
pub async fn wait_for_exit_count(barkd: &Barkd, expected: usize) {
	let timeout = Duration::from_secs(30);
	let poll_interval = Duration::from_millis(500);
	let start = std::time::Instant::now();

	loop {
		let count = barkd.get_all_exit_status(None, None).await.len();
		if count == expected {
			return;
		}
		if start.elapsed() > timeout {
			panic!(
				"exit count did not reach {} within {:?} (current: {})",
				expected, timeout, count,
			);
		}
		tokio::time::sleep(poll_interval).await;
	}
}

/// Poll until the daemon's onchain wallet reports a chain tip at or above
/// the bitcoind tip. Use after `ctx.generate_blocks` when subsequent
/// assertions depend on the daemon having ingested the new blocks.
pub async fn wait_for_chain_tip_synced(ctx: &TestContext, barkd: &Barkd) {
	use bitcoincore_rpc::RpcApi;
	let target = ctx.bitcoind().sync_client().get_block_count().unwrap();
	let timeout = Duration::from_secs(30);
	let poll_interval = Duration::from_millis(500);
	let start = std::time::Instant::now();
	loop {
		let tip = barkd.tip().await;
		if tip.tip_height as u64 >= target {
			return;
		}
		if start.elapsed() > timeout {
			panic!(
				"barkd chain tip did not reach {} within {:?} (current: {})",
				target, timeout, tip.tip_height,
			);
		}
		tokio::time::sleep(poll_interval).await;
	}
}

/// Wait for all in-progress exits to reach the Claimable (or Claimed) state.
///
/// Generates blocks and polls the exit status endpoint, letting the daemon's
/// background `run_exits()` do all the actual work. Does NOT call
/// `exit_progress()` — that would manually drive exits and hide daemon bugs.
pub async fn wait_for_exits_claimable(ctx: &TestContext, barkd: &Barkd) {
	let timeout = Duration::from_secs(120);
	let poll_interval = Duration::from_secs(3);
	let start = std::time::Instant::now();

	loop {
		ctx.generate_blocks(1).await;

		let statuses = barkd.get_all_exit_status(None, None).await;
		let all_claimable = !statuses.is_empty() && statuses.iter().all(|s|
			matches!(s.state, ExitState::Claimable(_) | ExitState::Claimed(_))
		);
		if all_claimable {
			return;
		}

		if start.elapsed() > timeout {
			panic!(
				"exit auto-progress did not complete within {:?} — \
				 daemon background run_exits() may not be running. \
				 Current states: {:?}",
				timeout,
				statuses.iter().map(|s| &s.state).collect::<Vec<_>>(),
			);
		}

		tokio::time::sleep(poll_interval).await;
	}
}
