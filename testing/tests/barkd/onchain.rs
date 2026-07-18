
use bark_rest_client::apis::onchain_api;
use bark_rest_client::models::OnchainSendRequest;
use bitcoin_ext::FeeRateExt;
use bitcoin_ext::rpc::BitcoinRpcExt;

use ark_testing::{require_bark_version, sat, TestContext};

use super::helpers::wait_for_onchain_balance;

/// Verify that `POST /onchain/addresses/next` and `GET /onchain/balance` work end-to-end.
#[tokio::test]
async fn onchain_address_and_balance_barkd() {
	let ctx = TestContext::new("barkd/onchain_address_and_balance_barkd").await;

	let srv = ctx.captaind("server").create().await;
	let funded = sat(100_000);
	let barkd = ctx.barkd("barkd1", &srv).funded(funded).create().await;

	wait_for_onchain_balance(&barkd, funded).await;
	let balance = barkd.onchain_balance().await;
	assert_eq!(balance, funded, "on-chain balance should equal funded amount");
}

/// Verify that `GET /onchain/utxos` and `GET /onchain/transactions` reflect funded state.
#[tokio::test]
async fn onchain_utxos_and_transactions_barkd() {
	let ctx = TestContext::new("barkd/onchain_utxos_and_transactions_barkd").await;

	let srv = ctx.captaind("server").create().await;
	let funded = sat(50_000);
	let barkd = ctx.barkd("barkd1", &srv).funded(funded).create().await;

	wait_for_onchain_balance(&barkd, funded).await;

	let utxos = barkd.onchain_utxos().await;
	assert_eq!(utxos.len(), 1, "should have exactly one UTXO after funding");
	assert_eq!(utxos[0].amount, funded, "UTXO amount should match funded amount");

	let txns = barkd.onchain_transactions().await;
	assert_eq!(txns.len(), 1, "should have exactly one on-chain transaction after funding");
}

/// Verify that `POST /onchain/send` honors an explicit `fee_rate`.
#[tokio::test]
async fn onchain_send_with_explicit_fee_rate_barkd() {
	require_bark_version!(> "0.4.0");
	let ctx = TestContext::new("barkd/onchain_send_with_explicit_fee_rate_barkd").await;

	let srv = ctx.captaind("server").create().await;
	let funded = sat(1_000_000);
	let barkd = ctx.barkd("barkd1", &srv).funded(funded).create().await;
	wait_for_onchain_balance(&barkd, funded).await;

	// double the 5 sat/vB fallback estimate, so it can't be mistaken for it
	let fee_rate = 10_000; // sat/kvB
	let req = OnchainSendRequest {
		destination: ctx.bitcoind().get_new_address().to_string(),
		amount_sat: 200_000,
		fee_rate: Some(fee_rate),
	};
	let res = onchain_api::onchain_send(&barkd.client_config(), req).await
		.expect("onchain send with explicit fee rate failed");

	ctx.await_transaction(res.txid).await;

	let paid = ctx.bitcoind().sync_client()
		.estimate_mempool_feerate(res.txid)
		.expect("mempool entry lookup failed")
		.expect("send tx not in mempool")
		.to_sat_per_kvb();
	assert!(paid >= fee_rate && paid <= fee_rate + 1_000, "paid {} sat/kvB", paid);
}
