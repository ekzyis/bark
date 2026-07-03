
use ark_testing::{btc, sat, TestContext};

/// The offboard tx is broadcast by the client, on a node that might not
/// know the server's unconfirmed txs, so the server must fund it with
/// confirmed outputs only. The recursive trust model would otherwise
/// happily fund it with brand new change of the server's own txs, and
/// the client's broadcast would bounce with missing inputs whenever the
/// change's parent hasn't propagated to the client's node yet.
#[tokio::test]
async fn offboard_tx_only_spends_confirmed_wallet_outputs() {
	let ctx = TestContext::new("server/offboard_tx_only_spends_confirmed_wallet_outputs").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;

	let wallet = ctx.bark_sdk("bark", &srv)
		.boarded(sat(200_000))
		.boarded(sat(200_000))
		.create().await;

	let [vtxo1, vtxo2] = wallet.spendable_vtxos().await.expect("list vtxos")
		.try_into().expect("should have two boarded vtxos");

	// The first offboard spends the server wallet's confirmed coin,
	// leaving the wallet with nothing but the unconfirmed change of the
	// offboard tx itself.
	let address = ctx.bitcoind().get_new_address();
	wallet.offboard_vtxos([vtxo1.id()], address.clone()).await
		.expect("first offboard should succeed");

	// The server must refuse to fund a second offboard with that
	// unconfirmed change.
	let err = wallet.offboard_vtxos([vtxo2.id()], address.clone()).await
		.expect_err("offboard must not be funded with unconfirmed wallet outputs");
	let err = format!("{err:#}");
	assert!(err.contains("confirmed funds"), "unexpected error: {err}");

	// Once the first offboard tx confirms, its change is confirmed and
	// the same offboard is accepted.
	ctx.generate_blocks(1).await;
	wallet.offboard_vtxos([vtxo2.id()], address).await
		.expect("offboard should succeed once the wallet change is confirmed");
}
