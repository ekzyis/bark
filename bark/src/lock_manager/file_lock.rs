//! Named locks backed by `std::fs::File::try_lock` — `flock(2)` on Unix,
//! `LockFileEx` on Windows.
//!
//! # Safety scope
//!
//! Prevents concurrent access by callers:
//!
//! - within the **current OS process** — both `flock` (per-OFD on
//!   Linux) and `LockFileEx` (per-handle on Windows) contend correctly
//!   between threads of the same process, so no in-memory composition
//!   layer is needed.
//! - in **other processes** on the same host that lock the same file
//!   via the same primitive.
//!
//! Behavior over NFS / SMB / CIFS is implementation-defined and varies
//! by client and mount options. Do **not** rely on `FileLockManager`
//! for cross-machine exclusion — use
//! [`super::fcntl::FcntlLockManager`] when the lock directory may live
//! on networked storage.
//!
//! # Platform support
//!
//! Linux, macOS, Android, Windows. Not available on `wasm32`.
//!
//! # When to use
//!
//! - You target Windows. This is the only file-based backend that
//!   works there.
//! - You target Linux, macOS, or Android on a local filesystem.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

use anyhow::Context;

use super::{LockGuard, LockManager, lock_path, validate_key};

pub struct FileLockManager {
	dir: PathBuf,
}

impl FileLockManager {
	pub fn new(dir: impl Into<PathBuf>) -> anyhow::Result<Self> {
		let dir = dir.into();
		std::fs::create_dir_all(&dir)
			.with_context(|| format!("failed to create lock dir {}", dir.display()))?;
		Ok(Self { dir })
	}

	pub fn dir(&self) -> &Path {
		&self.dir
	}
}

impl std::fmt::Debug for FileLockManager {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("FileLockManager").field("dir", &self.dir).finish()
	}
}

#[async_trait::async_trait]
impl LockManager for FileLockManager {
	async fn try_lock(&self, key: &str) -> anyhow::Result<Option<Box<dyn LockGuard>>> {
		validate_key(key)?;
		let path = lock_path(&self.dir, key);
		let file = open(&path)?;
		if try_native_lock(&file)? {
			Ok(Some(Box::new(FileLockGuard { _file: file })))
		} else {
			Ok(None)
		}
	}
}

struct FileLockGuard {
	_file: File,
}

impl LockGuard for FileLockGuard {}

impl std::fmt::Debug for FileLockGuard {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("FileLockGuard").finish()
	}
}

pub(crate) fn open(path: &Path) -> anyhow::Result<File> {
	File::options()
		.read(true)
		.write(true)
		.create(true)
		.truncate(false)
		.open(path)
		.with_context(|| format!("failed to open lock file {}", path.display()))
}

fn try_native_lock(file: &File) -> anyhow::Result<bool> {
	match file.try_lock() {
		Ok(()) => Ok(true),
		Err(TryLockError::WouldBlock) => Ok(false),
		Err(TryLockError::Error(e)) => Err(e).context("File::try_lock failed"),
	}
}
