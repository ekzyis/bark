use ark_testing::{btc, require_bark_version, sat, signed_sat, TestContext};
use ark_testing::util::FutureExt;
use bark::movement::{MovementDestination, PaymentMethod};
use futures::StreamExt;

#[tokio::test]
async fn send_simple_arkoor() {
	// Bucket B — uses bark2.client() to subscribe to in-process notifications
	// and history_by_arkoor_addr (no REST endpoint). Stays on BarkCli.
	require_bark_version!(> "0.1.4");


	let ctx = TestContext::new("bark/send_simple_arkoor").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let bark1 = ctx.bark_cli("bark1", &srv).funded(sat(90_000)).create().await;
	let bark2 = ctx.bark_cli("bark2", &srv).funded(sat(5_000)).create().await;

	bark1.board_and_confirm_and_register(&ctx, sat(80_000)).await;

	// Open a wallet client for bark2 and subscribe to notifications before the send
	let bark2_wallet = bark2.client().await;
	// NB: only use `bark2_wallet` from now since we can't have 2 wallets on same persistence yet

	let notifications = bark2_wallet.subscribe_notifications();

	let addr2 = bark2_wallet.new_address().await.unwrap();
	bark1.send_oor(&addr2, sat(20_000)).await;

	// Sync bark2 via the wallet client and receive the notification that the arkoor payment was received
	bark2_wallet.sync().await;
	let movement = notifications.movements().next().ready().await.unwrap();
	assert_eq!(movement.received_on[0], MovementDestination {
		destination: PaymentMethod::Ark(addr2.clone()),
		amount: sat(20_000),
	});

	assert_eq!(60_000, bark1.spendable_balance().await.to_sat());
	assert_eq!(20_000, bark2_wallet.balance().await.unwrap().spendable.to_sat());

	// Address lookup is only supported in beta.9 and later
	require_bark_version!(>= "0.1.0-beta.9");

	// send a second payment to the same address
	bark1.send_oor(&addr2, sat(30_000)).await;

	// Look up receives for the address that received a payment. The
	// in-process wallet picks up the second send through its own sync —
	// `wait_for_vtxos_count` is daemon-only and not applicable here.
	bark2_wallet.sync().await;
	let movements = bark2.history_by_arkoor_addr(&addr2).await;
	assert_eq!(movements.len(), 2);
	assert_eq!(movements[0].intended_balance, signed_sat(20_000));
	assert_eq!(movements[0].received_on[0].destination, PaymentMethod::Ark(addr2.clone()).into());
	assert_eq!(movements[1].intended_balance, signed_sat(30_000));
	assert_eq!(movements[1].received_on[0].destination, PaymentMethod::Ark(addr2.clone()).into());

	// Look up receives for a bark2 address that has no payments
	let addr2_unused = bark2.address().await;
	let movements = bark2.history_by_arkoor_addr(&addr2_unused).await;
	assert!(movements.is_empty());
}
