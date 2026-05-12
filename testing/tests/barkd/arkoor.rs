use ark_testing::{btc, sat, TestContext};
use ark_testing::constants::BOARD_CONFIRMATIONS;
use ark_testing::util::ToAltString;
use ark_testing::wait::{wait_for_boards_synced, wait_for_vtxos_count};

#[tokio::test]
async fn send_full_arkoor() {
	let ctx = TestContext::new("bark/send_full_arkoor").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let bark1 = ctx.bark("bark1", &srv).funded(sat(90_000)).create().await;
	let bark2 = ctx.bark("bark2", &srv).funded(sat(5_000)).create().await;
	bark1.board(sat(80_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	wait_for_boards_synced(bark1.barkd()).await;

	let addr2 = bark2.address().await;
	bark1.send_oor(addr2, sat(80_000)).await;
	wait_for_vtxos_count(bark2.barkd(), 1).await;

	assert_eq!(0, bark1.spendable_balance().await.to_sat());
	assert_eq!(80_000, bark2.spendable_balance().await.to_sat());
}

#[tokio::test]
async fn send_arkoor_package() {
	let ctx = TestContext::new("bark/send_arkoor_package").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let bark1 = ctx.bark("bark1", &srv).funded(sat(90_000)).create().await;
	let bark2 = ctx.bark("bark2", &srv).funded(sat(5_000)).create().await;
	bark1.board(sat(20_000)).await;
	bark1.board(sat(20_000)).await;
	bark1.board(sat(20_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	wait_for_boards_synced(bark1.barkd()).await;

	let addr2 = bark2.address().await;
	bark1.send_oor(addr2, sat(50_000)).await;
	wait_for_vtxos_count(bark2.barkd(), 3).await;

	let [vtxo] = bark1.vtxos().await.try_into().expect("should only remain change vtxo");
	assert_eq!(vtxo.amount, sat(10_000));

	let mut vtxos = bark2.vtxos().await;
	vtxos.sort_by_key(|v| v.amount);
	let [vtxo1, vtxo2, vtxo3] = vtxos.try_into().expect("should have 3 vtxos");
	assert_eq!(vtxo1.amount, sat(10_000));
	assert_eq!(vtxo2.amount, sat(20_000));
	assert_eq!(vtxo3.amount, sat(20_000));
}

#[tokio::test]
async fn test_ark_address_other_ark() {
	let ctx = TestContext::new("bark/test_ark_address_other_ark").await;

	let srv1 = ctx.captaind("server1").funded(btc(1)).create().await;
	let srv2 = ctx.captaind("server2").funded(btc(1)).create().await;

	let bark1 = ctx.bark("bark1", &srv1).funded(sat(1_000_000)).create().await;
	let bark2 = ctx.bark("bark2", &srv2).funded(sat(1_000_000)).create().await;

	bark1.board(sat(800_000)).await;
	bark2.board(sat(800_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	wait_for_boards_synced(bark2.barkd()).await;

	let addr1 = bark1.address().await;
	let err = bark2.try_send_oor(addr1, sat(10_000), false).await.unwrap_err().to_alt_string();
	assert!(err.contains("Ark address is for different server"), "err: {err:#}");
}
