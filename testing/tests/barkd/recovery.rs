
use ark_testing::{btc, TestContext};

/// Recover a vtxo that is created during a board
#[tokio::test]
async fn recover_board() {
	let ctx = TestContext::new("barkd/recover_barkd_from_mnemonic").await;
	let srv = ctx.captaind("server").create().await;

	// Create the original barkd
	let barkd = ctx.barkd("barkd", &srv).boarded(btc(1)).create().await;
	let mnemonic = barkd.mnemonic().await;
	let vtxos = barkd.vtxos(Some(true)).await;
	assert_eq!(vtxos.len(), 1, "The board vtxo should exist");
	barkd.stop().await.expect("barkd stopped");
	drop(barkd);

	// Recover the coins
	let barkd = ctx.barkd("barkd-recovered", &srv).mnemonic(mnemonic).create().await;
	let recovered_vtxos = barkd.vtxos(Some(true)).await;
	assert_eq!(vtxos, recovered_vtxos);
}
