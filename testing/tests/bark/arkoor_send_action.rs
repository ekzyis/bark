use ark_testing::{btc, sat, TestContext};

#[tokio::test]
async fn arkoor_send_action_leaves_no_pending_actions() {
	// Smoke-tests that a happy-path ark-send drives its action through to
	// `Completed`, i.e. no pending action rows linger after the send returns.
	let ctx = TestContext::new("bark/arkoor_send_action_leaves_no_pending_actions").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let bark1 = ctx.bark("bark1", &srv).funded(sat(90_000)).create().await;
	let bark2 = ctx.bark("bark2", &srv).funded(sat(5_000)).create().await;

	bark1.board_and_confirm_and_register(&ctx, sat(80_000)).await;

	let bark2_wallet = bark2.client().await;
	let addr2 = bark2_wallet.new_address().await.unwrap();

	bark1.send_oor(&addr2, sat(20_000)).await;

	// Inspect bark1's pending actions: must be empty.
	let bark1_wallet = bark1.client().await;
	let pending = bark1_wallet.pending_arkoor_send_actions().await.unwrap();
	assert!(
		pending.is_empty(),
		"expected no pending arkoor send actions after a happy-path send, got {:?}",
		pending.iter().map(|a| (a.movement_id, a.state.kind())).collect::<Vec<_>>(),
	);

	// Calling resume on an empty pending set must be a no-op.
	bark1_wallet.resume_pending_arkoor_sends().await
		.expect("resume_pending_arkoor_sends should be a no-op when nothing is pending");
}
