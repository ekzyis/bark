//! Shared abstraction over the daemon-backed [`Bark`] wrapper and the
//! legacy CLI-exec [`BarkCli`].
//!
//! Test-orchestration helpers (`complete_exit`, `progress_exit_until_awaiting_delta`,
//! `TestContext::refresh_all`, …) operate on either backend. Implementing
//! `BarkLike` lets them be generic without duplicating the body for each
//! concrete type.

use bark_json::cli::{ExitProgressResponse, RoundStatus};

use crate::{Bark, BarkCli};

#[async_trait]
pub trait BarkLike: Send + Sync {
	fn name(&self) -> &str;
	async fn progress_exit(&self) -> ExitProgressResponse;
	async fn try_refresh_all_no_retry(&self) -> anyhow::Result<RoundStatus>;
	/// Wait for the daemon's autonomous board sync to clear pending boards.
	/// On `BarkCli` this is a no-op — the CLI syncs synchronously inside
	/// every command so there is nothing to observe.
	async fn wait_for_boards_synced(&self) {}
	/// Wait for the daemon's autonomous sync to clear all pending rounds
	/// after a round trigger. On `BarkCli` this is a no-op — the CLI's
	/// `bark refresh` blocks until the round completes.
	async fn wait_for_rounds_complete(&self, _ctx: &crate::TestContext) {}
}

#[async_trait]
impl BarkLike for Bark {
	fn name(&self) -> &str {
		Bark::name(self)
	}

	async fn progress_exit(&self) -> ExitProgressResponse {
		Bark::progress_exit(self).await
	}

	async fn try_refresh_all_no_retry(&self) -> anyhow::Result<RoundStatus> {
		Bark::try_refresh_all_no_retry(self).await
	}

	async fn wait_for_boards_synced(&self) {
		crate::wait::wait_for_boards_synced(self.barkd()).await
	}

	async fn wait_for_rounds_complete(&self, ctx: &crate::TestContext) {
		crate::wait::wait_for_rounds_complete(ctx, self.barkd()).await
	}
}

#[async_trait]
impl BarkLike for BarkCli {
	fn name(&self) -> &str {
		BarkCli::name(self)
	}

	async fn progress_exit(&self) -> ExitProgressResponse {
		BarkCli::progress_exit(self).await
	}

	async fn try_refresh_all_no_retry(&self) -> anyhow::Result<RoundStatus> {
		BarkCli::try_refresh_all_no_retry(self).await
	}
}

#[async_trait]
impl<T: BarkLike + ?Sized> BarkLike for std::sync::Arc<T> {
	fn name(&self) -> &str {
		(**self).name()
	}

	async fn progress_exit(&self) -> ExitProgressResponse {
		(**self).progress_exit().await
	}

	async fn try_refresh_all_no_retry(&self) -> anyhow::Result<RoundStatus> {
		(**self).try_refresh_all_no_retry().await
	}

	async fn wait_for_boards_synced(&self) {
		(**self).wait_for_boards_synced().await
	}

	async fn wait_for_rounds_complete(&self, ctx: &crate::TestContext) {
		(**self).wait_for_rounds_complete(ctx).await
	}
}
