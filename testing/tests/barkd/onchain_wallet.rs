use bitcoin::Amount;
use bitcoincore_rpc::RpcApi;

use ark_testing::{btc, sat, TestContext};
use ark_testing::constants::{BOARD_CONFIRMATIONS, ROUND_CONFIRMATIONS};
use ark_testing::wait::{
	wait_for_boards_synced, wait_for_onchain_balance, wait_for_rounds_complete,
};

#[tokio::test]
async fn bark_address_changes() {
	let ctx = TestContext::new("bark/bark_address_changes").await;
	let srv = ctx.captaind("server").create().await;
	let bark1 = ctx.bark("bark1", &srv).create().await;

	let addr1 = bark1.address().await;
	let addr2 = bark1.address().await;

	assert_ne!(addr1, addr2);
	assert_eq!(addr1, bark1.address_at_idx(0).await);
	assert_eq!(addr2, bark1.address_at_idx(1).await);
}

#[tokio::test]
async fn list_utxos() {
	let ctx = TestContext::new("bark/list_utxos").await;

	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let bark = ctx.bark("bark", &srv).funded(sat(1_000_000)).create().await;

	bark.board(sat(200_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	wait_for_boards_synced(bark.barkd()).await;
	// `ctx.refresh_all` already waits for the round to complete.
	ctx.refresh_all(&srv, &[&bark]).await;
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;
	wait_for_rounds_complete(&ctx, bark.barkd()).await;

	let addr = bark.get_onchain_address().await;
	let (_, _offb) = tokio::join!(
		srv.trigger_round(),
		bark.offboard_all(&addr),
	);
	ctx.generate_blocks(2).await;

	// Wait for the daemon's onchain sync to register both the original board
	// change UTXO (799_228) and the offboard output (200_000 - 938 = 199_062).
	let offboard_fee = 938;
	let expected_total = sat(799_228 + 200_000 - offboard_fee);
	wait_for_onchain_balance(bark.barkd(), expected_total).await;

	let utxos = bark.utxos().await;

	assert_eq!(2, utxos.len());
	// board change utxo
	assert!(utxos.iter().any(|u| u.amount.to_sat() == 799_228));
	// offboard utxo
	assert!(utxos.iter().any(|u| u.amount.to_sat() == 200_000 - offboard_fee));
}

#[tokio::test]
async fn onchain_send() {
	let ctx = TestContext::new("bark/onchain_send").await;
	let srv = ctx.captaind("server").funded(btc(1)).create().await;
	let sender = ctx.bark("bark_sender", &srv).funded(sat(1_000_000)).create().await;
	let recipient = ctx.bark("bark_recipient", &srv).create().await;

	sender.onchain_send(recipient.get_onchain_address().await, sat(200_000)).await;
	ctx.generate_blocks(1).await;

	wait_for_onchain_balance(recipient.barkd(), sat(200_000)).await;
	let recipient_balance = recipient.onchain_balance().await;
	assert_eq!(recipient_balance, sat(200_000));

	sender.onchain_send(recipient.get_onchain_address().await, sat(300_000)).await;
	ctx.generate_blocks(1).await;

	wait_for_onchain_balance(recipient.barkd(), sat(500_000)).await;
	let sender_balance = sender.onchain_balance().await;
	let recipient_balance = recipient.onchain_balance().await;
	assert_eq!(recipient_balance, sat(500_000));
	assert!(sender_balance < sat(500_0000));
}

#[tokio::test]
async fn onchain_send_many() {
	let ctx = TestContext::new("bark/onchain_send_many").await;
	let srv = ctx.captaind("server").funded(btc(1)).create().await;
	let sender = ctx.bark("bark_sender", &srv).funded(sat(10_000_000)).create().await;
	let recipient = ctx.bark("bark_recipient", &srv).create().await;
	let addresses = [
		recipient.get_onchain_address().await,
		recipient.get_onchain_address().await,
		recipient.get_onchain_address().await,
		recipient.get_onchain_address().await,
		recipient.get_onchain_address().await,
	];
	let amounts = [
		sat(100_000),
		sat(200_000),
		sat(300_000),
		sat(400_000),
		sat(500_000),
	];

	// Send the transaction assuming each address gets mapped to amounts sequentially
	sender.onchain_send_many(addresses, amounts).await;
	ctx.generate_blocks(1).await;

	wait_for_onchain_balance(recipient.barkd(), sat(1_500_000)).await;
	let utxos = recipient.utxos().await;
	let client = ctx.bitcoind().sync_client();

	// Every utxo should be in the same transaction and the vout should correspond to the amount array
	let tx = client.get_raw_transaction(&utxos[0].outpoint.txid, None).unwrap();
	for utxo in utxos {
		let vout = utxo.outpoint.vout as usize;
		assert_eq!(tx.output[vout].value, amounts[vout]);
	}

	// Finally verify our balances
	assert_eq!(recipient.onchain_balance().await, sat(1_500_000));
	assert!(sender.onchain_balance().await < sat(8_500_000));
}

#[tokio::test]
async fn onchain_drain() {
	let ctx = TestContext::new("bark/onchain_drain").await;
	let srv = ctx.captaind("server").funded(btc(1)).create().await;
	let sender = ctx.bark("bark_sender", &srv).funded(sat(1_000_000)).create().await;
	let recipient = ctx.bark("bark_recipient", &srv).create().await;

	sender.onchain_drain(recipient.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;

	wait_for_onchain_balance(recipient.barkd(), sat(999_443)).await;
	let recipient_balance = recipient.onchain_balance().await;
	assert_eq!(recipient_balance, sat(999_443));

	let sender_balance = sender.onchain_balance().await;
	assert_eq!(sender_balance, Amount::ZERO);
}
