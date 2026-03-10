use ark_testing::{TestContext, require_version};

/// Test the require_version! macro by gating on the version that introduced
/// `bark history`. If the macro works correctly, this test is skipped on
/// older binaries and runs (calling history successfully) on newer ones.
#[tokio::test]
async fn bark_versions_using_history() {
	require_version!(bark = ">=0.1.0-beta.5");

	let ctx = TestContext::new("bark_versions/bark_history").await;
	let srv = ctx.new_captaind("server", None).await;
	let bark = ctx.new_bark("bark", &srv).await;
	let history = bark.history().await;
	assert!(history.is_empty());
}
