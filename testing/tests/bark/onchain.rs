use bitcoin::Amount;
use bitcoincore_rpc::RpcApi;

use bark_json::cli::onchain::Send;
use bitcoin_ext::FeeRateExt;
use bitcoin_ext::rpc::BitcoinRpcExt;

use ark_testing::{btc, require_bark_version, sat, TestContext};
use ark_testing::constants::{BOARD_CONFIRMATIONS, ROUND_CONFIRMATIONS};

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
	ctx.refresh_all(&srv, &[&bark]).await;
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;

	let addr = bark.get_onchain_address().await;
	let (_, _offb) = tokio::join!(
		srv.trigger_round(),
		bark.offboard_all(&addr),
	);
	ctx.generate_blocks(2).await;

	let utxos = bark.utxos().await;

	let offboard_fee = 938;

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

	let recipient_balance = recipient.onchain_balance().await;
	assert_eq!(recipient_balance, sat(200_000));

	sender.onchain_send(recipient.get_onchain_address().await, sat(300_000)).await;
	ctx.generate_blocks(1).await;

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
async fn onchain_send_with_explicit_fee_rate() {
	require_bark_version!(> "0.4.0");
	let ctx = TestContext::new("bark/onchain_send_with_explicit_fee_rate").await;
	let srv = ctx.captaind("server").funded(btc(1)).create().await;
	let sender = ctx.bark("bark_sender", &srv).funded(sat(1_000_000)).create().await;

	// double the 5 sat/vB fallback estimate, so it can't be mistaken for it
	let fee_rate = 10_000; // sat/kvB
	let addr = ctx.bitcoind().get_new_address().to_string();
	let amount = sat(200_000).to_string();
	let res: Send = sender.run_json([
		"onchain", "send", &addr, &amount, "--fee-rate", &fee_rate.to_string(),
	]).await;

	let paid = ctx.bitcoind().sync_client()
		.estimate_mempool_feerate(res.txid)
		.expect("mempool entry lookup failed")
		.expect("send tx not in mempool")
		.to_sat_per_kvb();
	assert!(paid >= fee_rate && paid <= fee_rate + 1_000, "paid {} sat/kvB", paid);
}

#[tokio::test]
async fn onchain_drain() {
	let ctx = TestContext::new("bark/onchain_drain").await;
	let srv = ctx.captaind("server").funded(btc(1)).create().await;
	let sender = ctx.bark("bark_sender", &srv).funded(sat(1_000_000)).create().await;
	let recipient = ctx.bark("bark_recipient", &srv).create().await;

	sender.onchain_drain(recipient.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;

	let sender_balance = sender.onchain_balance().await;
	assert_eq!(sender_balance, Amount::ZERO);

	let recipient_balance = recipient.onchain_balance().await;
	assert_eq!(recipient_balance, sat(999_443));
}
