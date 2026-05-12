#![cfg(unix)]

//! Cross-process tests for the per-key file-based lock managers.
//!
//! The unit tests in `bark/src/lock_manager/{file_lock,fcntl}.rs` cover
//! same-process semantics via the embedded `MemoryLockManager`. These
//! tests instead spawn a second OS process holding the OS-level lock
//! on `<dir>/<key>.lock` and assert that the parent's manager — which
//! has no in-process state shared with the child — observes the lock
//! correctly.

use ark_testing::TestContext;
use bark::lock_manager::LockManager;
use bark::lock_manager::fcntl::FcntlLockManager;
use bark::lock_manager::file_lock::FileLockManager;

use nix::sys::signal::Signal;

use super::lock_helpers::{kill_and_wait, spawn_holder};

/// Erased constructor so a single test body can drive either backend.
type MakeManager = fn(&std::path::Path) -> Box<dyn LockManager>;

struct KeyBackend {
	name: &'static str,
	kind: &'static str,
	make: MakeManager,
}

fn make_flock(dir: &std::path::Path) -> Box<dyn LockManager> {
	Box::new(FileLockManager::new(dir).expect("FileLockManager::new"))
}

fn make_fcntl(dir: &std::path::Path) -> Box<dyn LockManager> {
	Box::new(FcntlLockManager::new(dir).expect("FcntlLockManager::new"))
}

fn key_backends() -> [KeyBackend; 2] {
	[
		KeyBackend { name: "flock", kind: "key-flock", make: make_flock },
		KeyBackend { name: "fcntl", kind: "key-fcntl", make: make_fcntl },
	]
}

#[tokio::test]
async fn second_process_blocked_on_same_key() {
	for b in key_backends() {
		let ctx = TestContext::new_minimal(&format!("key/{}/same_key", b.name)).await;
		let child = spawn_holder(b.kind, &ctx.datadir, Some("contested"));

		let parent = (b.make)(&ctx.datadir);
		let busy = parent.try_lock("contested").await.unwrap();
		assert!(busy.is_none(),
			"{}: parent should not acquire while child holds the same key", b.name);

		kill_and_wait(child, Signal::SIGKILL);

		// After the OS releases the child's lock, the parent — using the
		// same manager instance — must be able to acquire the key.
		let free = parent.try_lock("contested").await.unwrap();
		assert!(free.is_some(),
			"{}: parent should acquire after child SIGKILL", b.name);
	}
}

#[tokio::test]
async fn second_process_can_acquire_different_key() {
	for b in key_backends() {
		let ctx = TestContext::new_minimal(&format!("key/{}/distinct", b.name)).await;
		let child = spawn_holder(b.kind, &ctx.datadir, Some("alpha"));

		let parent = (b.make)(&ctx.datadir);
		let guard = parent.try_lock("beta").await.unwrap();
		assert!(guard.is_some(),
			"{}: a distinct key should be free while child holds `alpha`", b.name);

		kill_and_wait(child, Signal::SIGKILL);
	}
}

#[tokio::test]
async fn per_key_lock_released_after_sigkill() {
	for b in key_backends() {
		let ctx = TestContext::new_minimal(&format!("key/{}/sigkill", b.name)).await;
		let child = spawn_holder(b.kind, &ctx.datadir, Some("k"));

		let parent = (b.make)(&ctx.datadir);
		assert!(parent.try_lock("k").await.unwrap().is_none(),
			"{}: parent should be blocked while child holds the lock", b.name);

		kill_and_wait(child, Signal::SIGKILL);

		assert!(parent.try_lock("k").await.unwrap().is_some(),
			"{}: parent should acquire after SIGKILL releases child's lock", b.name);
	}
}
