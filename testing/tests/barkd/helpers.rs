
use ark_testing::TestContext;
use ark_testing::daemon::barkd::Barkd;

/// Wait for the barkd daemon to finish processing all pending rounds.
///
/// The barkd REST refresh endpoints return immediately after registering for
/// the round. The daemon processes the round protocol asynchronously, so we
/// need to poll until all pending rounds are resolved.
///
/// Blocks are generated on each iteration because `trigger_round` returns
/// before the round completes (fire-and-forget). The round tx may not have
/// been broadcast when the caller's `generate_blocks` ran, so we keep mining
/// here until the tx is confirmed with enough depth.
pub async fn wait_for_rounds_complete(ctx: &TestContext, barkd: &Barkd) {
	for _ in 0..30 {
		barkd.sync().await;
		let pending = barkd.pending_rounds().await;
		if pending.is_empty() {
			return;
		}
		ctx.generate_blocks(1).await;
	}
	panic!("barkd pending rounds did not complete within timeout");
}
