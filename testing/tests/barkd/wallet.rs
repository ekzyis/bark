
use bitcoin::Amount;

use ark_testing::{sat, TestContext};
use ark_testing::constants::BOARD_CONFIRMATIONS;

/// Verify that calling `POST /wallet/addresses/next` twice returns distinct addresses,
/// and that `GET /wallet/addresses/index/{i}` returns the corresponding ones.
#[tokio::test]
async fn ark_address_barkd() {
	let ctx = TestContext::new("barkd/ark_address_barkd").await;

	let srv = ctx.new_captaind("server", None).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	let addr0 = barkd.address().await;
	let addr1 = barkd.address().await;
	assert_ne!(addr0.address, addr1.address, "two successive addresses should be distinct");

	let peek0 = barkd.peek_address(0).await;
	let peek1 = barkd.peek_address(1).await;
	assert_eq!(peek0.address, addr0.address, "peek at index 0 should match first address");
	assert_eq!(peek1.address, addr1.address, "peek at index 1 should match second address");
}

/// Verify that `GET /wallet/vtxos` and `GET /wallet/balance` are consistent after boarding.
#[tokio::test]
async fn vtxos_and_balance_barkd() {
	let ctx = TestContext::new("barkd/vtxos_and_balance_barkd").await;

	let srv = ctx.new_captaind("server", None).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	ctx.fund_barkd(&barkd, sat(100_000)).await;
	let board = barkd.board_all().await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	barkd.sync().await;
	let vtxos = barkd.vtxos(None).await;
	assert_eq!(vtxos.len(), 1, "should have one spendable VTXO after boarding");
	assert_eq!(vtxos[0].amount, board.amount, "VTXO amount should match boarded amount");

	// With all=true we should get the same result (no spent VTXOs yet).
	let vtxos_all = barkd.vtxos(Some(true)).await;
	assert_eq!(vtxos_all.len(), 1, "all=true should also show one VTXO");

	let balance = barkd.bark_balance().await;
	assert_eq!(balance.spendable, board.amount, "spendable balance should match VTXO amount");
}

/// Verify that `POST /wallet/sync` makes boarded funds visible.
#[tokio::test]
async fn wallet_sync_barkd() {
	let ctx = TestContext::new("barkd/wallet_sync_barkd").await;

	let srv = ctx.new_captaind("server", None).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	ctx.fund_barkd(&barkd, sat(100_000)).await;
	barkd.board_all().await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	// Explicitly sync, then check balance (bark_balance also syncs internally,
	// so this is a smoke test that the sync endpoint doesn't error out).
	barkd.sync().await;
	let balance = barkd.bark_balance().await;
	assert!(balance.spendable > Amount::ZERO, "balance should be positive after sync");
}

/// Verify that `GET /wallet/history` starts empty and gains an entry after boarding.
#[tokio::test]
async fn history_empty_then_nonempty_barkd() {
	let ctx = TestContext::new("barkd/history_empty_then_nonempty_barkd").await;

	let srv = ctx.new_captaind("server", None).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	let history_before = barkd.history().await;
	assert!(history_before.is_empty(), "history should be empty before any activity");

	ctx.fund_barkd(&barkd, sat(100_000)).await;
	barkd.board_all().await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	barkd.sync().await;

	let history_after = barkd.history().await;
	assert!(!history_after.is_empty(), "history should have entries after boarding");
}
