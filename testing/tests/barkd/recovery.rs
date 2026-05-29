
use std::time::Duration;

use ark_testing::{btc, TestContext};
use ark_testing::constants::BOARD_CONFIRMATIONS;

use super::helpers::{wait_for_boards_synced, wait_for_onchain_balance};

/// Verify that a barkd wallet recreated from the original mnemonic
/// rediscovers its boarded VTXOs via the recovery mailbox.
///
/// Currently ignored: the wallet posts recovery VTXO IDs to the server
/// on board but `mailbox::process_mailbox_message` discards
/// `RecoveryVtxoIds` messages on receipt (see bark/src/mailbox.rs).
/// Unignore once mnemonic-only VTXO recovery is implemented.
#[ignore]
#[tokio::test]
async fn recover_barkd_from_mnemonic() {
	let ctx = TestContext::new("barkd/recover_barkd_from_mnemonic").await;

	let srv = ctx.captaind("server").create().await;
	let original = ctx.barkd("original", &srv).funded(btc(1)).create().await;

	wait_for_onchain_balance(&original, btc(1)).await;
	original.board_all().await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	wait_for_boards_synced(&original).await;

	let mut original_vtxos = original.vtxos(None).await;
	assert!(!original_vtxos.is_empty(), "original should have boarded VTXOs");
	original_vtxos.sort_by_key(|v| v.vtxo.id);
	let original_balance = original.bark_balance().await;

	let mnemonic = original.mnemonic().await;
	original.stop().await.expect("failed to stop original barkd");

	let recovered = ctx.barkd("recovered", &srv).mnemonic(mnemonic).create().await;

	// VTXO recovery flows through the server's recovery mailbox. Poll
	// sync_mailbox until the spendable balance matches — the daemon's
	// background subscription would eventually pick it up too, but
	// driving it explicitly keeps the test fast and deterministic.
	let mut recovered_vtxos = Vec::new();
	for _ in 0..30 {
		recovered.sync_mailbox().await;
		recovered_vtxos = recovered.vtxos(None).await;
		if recovered.bark_balance().await.spendable == original_balance.spendable {
			break;
		}
		tokio::time::sleep(Duration::from_millis(500)).await;
	}
	recovered_vtxos.sort_by_key(|v| v.vtxo.id);

	let original_ids: Vec<_> = original_vtxos.iter().map(|v| v.vtxo.id).collect();
	let recovered_ids: Vec<_> = recovered_vtxos.iter().map(|v| v.vtxo.id).collect();
	assert_eq!(recovered_ids, original_ids, "recovered VTXOs should match the original set");

	let recovered_balance = recovered.bark_balance().await;
	assert_eq!(
		recovered_balance.spendable, original_balance.spendable,
		"recovered spendable balance should match the original",
	);
}
