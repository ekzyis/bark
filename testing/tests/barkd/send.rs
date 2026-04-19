
use ark_testing::{btc, sat, TestContext};
use ark_testing::constants::BOARD_CONFIRMATIONS;

/// Verify that `POST /wallet/send` transfers ark funds between two barkd wallets.
#[tokio::test]
async fn send_arkoor_barkd() {
	let ctx = TestContext::new("barkd/send_arkoor_barkd").await;

	let srv = ctx.new_captaind_with_funds("server", None, btc(10)).await;
	let sender = ctx.new_barkd("sender", &srv).await;
	let receiver = ctx.new_barkd("receiver", &srv).await;

	// Fund sender, board, confirm.
	ctx.fund_barkd(&sender, sat(200_000)).await;
	let board = sender.board_all().await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	let sender_balance_before = sender.bark_balance().await;
	assert_eq!(sender_balance_before.spendable, board.amount);

	// Get receiver's Ark address and send.
	let recv_addr = receiver.address().await;
	let send_amount = sat(50_000);
	sender.send(&recv_addr.address, send_amount).await;

	// Receiver should see the funds after sync.
	let recv_balance = receiver.bark_balance().await;
	assert_eq!(recv_balance.spendable, send_amount, "receiver should have received the sent amount");

	// Sender balance should have decreased.
	let sender_balance_after = sender.bark_balance().await;
	assert_eq!(
		sender_balance_after.spendable,
		sender_balance_before.spendable - send_amount,
		"sender balance should decrease by the sent amount",
	);

	// Both wallets should have history entries.
	let sender_history = sender.history().await;
	assert_eq!(sender_history.len(), 2, "sender should have exactly board + send movements");

	let receiver_history = receiver.history().await;
	assert_eq!(receiver_history.len(), 1, "receiver should have exactly one receive movement");
}
