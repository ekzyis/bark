
use ark_testing::{sat, TestContext};

/// Verify that `POST /onchain/addresses/next` and `GET /onchain/balance` work end-to-end.
#[tokio::test]
async fn onchain_address_and_balance_barkd() {
	let ctx = TestContext::new("barkd/onchain_address_and_balance_barkd").await;

	let srv = ctx.new_captaind("server", None).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	let funded = sat(100_000);

	// onchain_address() calls POST /onchain/addresses/next
	let address = barkd.onchain_address().await;
	ctx.bitcoind().fund_addr(address, funded).await;
	ctx.generate_blocks(1).await;

	// onchain_balance() calls POST /onchain/sync then GET /onchain/balance
	let balance = barkd.onchain_balance().await;
	assert_eq!(balance, funded, "on-chain balance should equal funded amount");
}

/// Verify that `GET /onchain/utxos` and `GET /onchain/transactions` reflect funded state.
#[tokio::test]
async fn onchain_utxos_and_transactions_barkd() {
	let ctx = TestContext::new("barkd/onchain_utxos_and_transactions_barkd").await;

	let srv = ctx.new_captaind("server", None).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	let funded = sat(50_000);

	// Fund via the helper (which calls POST /onchain/addresses/next internally).
	ctx.fund_barkd(&barkd, funded).await;

	// Sync so the subsequent reads see the funded UTXO.
	barkd.onchain_sync().await;

	let utxos = barkd.onchain_utxos().await;
	assert_eq!(utxos.len(), 1, "should have exactly one UTXO after funding");
	assert_eq!(utxos[0].amount, funded, "UTXO amount should match funded amount");

	let txns = barkd.onchain_transactions().await;
	assert_eq!(txns.len(), 1, "should have exactly one on-chain transaction after funding");
}

/// Verify that `POST /onchain/send` transfers funds to another barkd wallet.
#[tokio::test]
async fn onchain_send_barkd() {
	let ctx = TestContext::new("barkd/onchain_send_barkd").await;

	let srv = ctx.new_captaind("server", None).await;
	let sender = ctx.new_barkd("sender", &srv).await;
	let receiver = ctx.new_barkd("receiver", &srv).await;

	ctx.fund_barkd(&sender, sat(200_000)).await;

	let recv_addr = receiver.onchain_address().await;
	sender.onchain_sync().await;
	sender.onchain_send(&recv_addr.to_string(), sat(100_000)).await;

	ctx.generate_blocks(1).await;

	let recv_balance = receiver.onchain_balance().await;
	assert_eq!(recv_balance, sat(100_000), "recipient should have received 100k sat");
}

/// Verify that `POST /onchain/send-many` sends to multiple recipients.
#[tokio::test]
async fn onchain_send_many_barkd() {
	let ctx = TestContext::new("barkd/onchain_send_many_barkd").await;

	let srv = ctx.new_captaind("server", None).await;
	let sender = ctx.new_barkd("sender", &srv).await;
	let recv1 = ctx.new_barkd("recv1", &srv).await;
	let recv2 = ctx.new_barkd("recv2", &srv).await;

	ctx.fund_barkd(&sender, sat(300_000)).await;

	let addr1 = recv1.onchain_address().await;
	let addr2 = recv2.onchain_address().await;

	sender.onchain_sync().await;
	sender.onchain_send_many(vec![
		format!("{}:{} sat", addr1, 50_000),
		format!("{}:{} sat", addr2, 80_000),
	]).await;

	ctx.generate_blocks(1).await;

	assert_eq!(recv1.onchain_balance().await, sat(50_000), "recv1 should have 50k");
	assert_eq!(recv2.onchain_balance().await, sat(80_000), "recv2 should have 80k");
}

/// Verify that `POST /onchain/drain` sends all on-chain funds minus fees.
#[tokio::test]
async fn onchain_drain_barkd() {
	let ctx = TestContext::new("barkd/onchain_drain_barkd").await;

	let srv = ctx.new_captaind("server", None).await;
	let sender = ctx.new_barkd("sender", &srv).await;
	let receiver = ctx.new_barkd("receiver", &srv).await;

	ctx.fund_barkd(&sender, sat(200_000)).await;

	let recv_addr = receiver.onchain_address().await;
	sender.onchain_sync().await;
	sender.onchain_drain(&recv_addr.to_string()).await;

	ctx.generate_blocks(1).await;

	assert_eq!(sender.onchain_balance().await, sat(0), "sender should be drained");
	let recv_balance = receiver.onchain_balance().await;
	assert!(recv_balance > sat(0), "receiver should have received funds");
	assert!(recv_balance < sat(200_000), "receiver balance should be less than funded amount due to fees");
}
