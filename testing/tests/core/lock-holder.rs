//! Child binary used by `tests/core/{pid_lock,key_lock}.rs` to hold a
//! lock from another OS process.
//!
//! The parent test selects a backend via `LOCK_TEST_KIND` and a target
//! directory via `LOCK_TEST_DIR`; per-key backends additionally need
//! `LOCK_TEST_KEY`. On success the binary prints `LOCKED\n` (flushed)
//! and then sleeps until killed. Any failure to acquire exits non-zero
//! *before* printing the sentinel, so the parent's readline either sees
//! `LOCKED` or sees EOF.

use std::io::Write;
use std::path::Path;

use bark::lock_manager::LockManager;
use bark::lock_manager::fcntl::FcntlLockManager;
use bark::lock_manager::file_lock::FileLockManager;
use bark::lock_manager::pid_fcntl::FcntlPidLockManager;
use bark::lock_manager::pid_flock::FlockPidLockManager;

#[tokio::main(flavor = "current_thread")]
async fn main() {
	let kind = std::env::var("LOCK_TEST_KIND").expect("LOCK_TEST_KIND must be set");
	let dir = std::env::var("LOCK_TEST_DIR").expect("LOCK_TEST_DIR must be set");
	let dir = Path::new(&dir);

	// Box the holder as `dyn Any` so all backends share one binding that
	// keeps the lock alive until the process is killed.
	let _hold: Box<dyn std::any::Any> = match kind.as_str() {
		"pid-flock" => Box::new(
			FlockPidLockManager::new(dir).expect("failed to acquire flock pid lock"),
		),
		"pid-fcntl" => Box::new(
			FcntlPidLockManager::new(dir).expect("failed to acquire fcntl pid lock"),
		),
		"key-flock" => {
			let key = std::env::var("LOCK_TEST_KEY").expect("LOCK_TEST_KEY must be set");
			let mgr = FileLockManager::new(dir).expect("failed to construct FileLockManager");
			let guard = mgr.try_lock(&key).await
				.expect("try_lock errored")
				.expect("key-flock lock should be free");
			Box::new((mgr, guard))
		}
		"key-fcntl" => {
			let key = std::env::var("LOCK_TEST_KEY").expect("LOCK_TEST_KEY must be set");
			let mgr = FcntlLockManager::new(dir).expect("failed to construct FcntlLockManager");
			let guard = mgr.try_lock(&key).await
				.expect("try_lock errored")
				.expect("key-fcntl lock should be free");
			Box::new((mgr, guard))
		}
		other => panic!("unknown LOCK_TEST_KIND: {}", other),
	};

	println!("LOCKED");
	std::io::stdout().flush().unwrap();

	std::thread::sleep(std::time::Duration::from_secs(3600));
	drop(_hold);
}
