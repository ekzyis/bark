//! Named locks backed by POSIX `fcntl(F_SETLK)` advisory locks.
//!
//! # Safety scope
//!
//! Prevents concurrent access by callers:
//!
//! - within the **current OS process** (via an embedded
//!   [`MemoryLockManager`](super::memory::MemoryLockManager));
//! - in **other processes** on the same host that lock the same file
//!   with `fcntl`;
//! - on **other machines** that share the lock directory over a
//!   POSIX-compliant networked filesystem (e.g. NFSv4 with locking
//!   enabled).
//!
//! # Platform support
//!
//! Linux, macOS, iOS, Android. Not available on Windows or `wasm32`.
//!
//! `fcntl` is the only file-locking primitive POSIX requires NFS
//! implementations to honor.
//!
//! # When to use
//!
//! - The lock directory may live on a networked filesystem (NFS or
//!   similar). The server must have locking enabled — `nolock` /
//!   `llock` mounts break the cross-machine guarantee.

use std::fs::File;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

use anyhow::Context;

use super::{LockGuard, LockManager, lock_path, validate_key};
use super::memory::MemoryLockManager;

pub struct FcntlLockManager {
	dir: PathBuf,
	in_process: MemoryLockManager,
}

impl FcntlLockManager {
	pub fn new(dir: impl Into<PathBuf>) -> anyhow::Result<Self> {
		let dir = dir.into();
		std::fs::create_dir_all(&dir)
			.with_context(|| format!("failed to create lock dir {}", dir.display()))?;
		Ok(Self { dir, in_process: MemoryLockManager::new() })
	}

	pub fn dir(&self) -> &Path {
		&self.dir
	}
}

impl std::fmt::Debug for FcntlLockManager {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("FcntlLockManager").field("dir", &self.dir).finish()
	}
}

#[async_trait::async_trait]
impl LockManager for FcntlLockManager {
	async fn try_lock(&self, key: &str) -> anyhow::Result<Option<Box<dyn LockGuard>>> {
		validate_key(key)?;
		let Some(mem) = self.in_process.try_lock(key).await? else {
			return Ok(None);
		};
		let path = lock_path(&self.dir, key);
		let file = open(&path)?;
		if try_fcntl_lock(&file)? {
			Ok(Some(Box::new(FcntlGuard { _file: file, _mem: mem })))
		} else {
			Ok(None)
		}
	}
}

/// Holds the file handle (which holds the fcntl lock) and the in-process
/// guard. Field order is significant: `_file` is dropped first so the OS
/// lock is released before another in-process waiter can grab `_mem`.
struct FcntlGuard {
	_file: File,
	_mem: Box<dyn LockGuard>,
}

impl LockGuard for FcntlGuard {}

impl std::fmt::Debug for FcntlGuard {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("FcntlGuard").finish()
	}
}

// Contributor invariant: this module must be the only opener of files
// under the lock directory. POSIX `fcntl` locks are released when *any*
// fd on the locked inode is closed in this process, so an unrelated
// open+close anywhere in the bark process would silently drop the lock.
pub(crate) fn open(path: &Path) -> anyhow::Result<File> {
	File::options()
		.read(true)
		.write(true)
		.create(true)
		.truncate(false)
		.open(path)
		.with_context(|| format!("failed to open lock file {}", path.display()))
}

/// Attempt a non-blocking POSIX write lock on the whole file.
pub(crate) fn try_fcntl_lock(file: &File) -> anyhow::Result<bool> {
	// l_start = 0, l_len = 0 means the whole file (including bytes written later).
	let mut lk: libc::flock = unsafe { std::mem::zeroed() };
	lk.l_type = libc::F_WRLCK as libc::c_short;
	lk.l_whence = libc::SEEK_SET as libc::c_short;
	lk.l_start = 0;
	lk.l_len = 0;

	let ret = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &lk) };
	if ret == 0 {
		return Ok(true);
	}
	let err = std::io::Error::last_os_error();
	match err.raw_os_error() {
		Some(libc::EAGAIN) | Some(libc::EACCES) => Ok(false),
		_ => Err(err).context("fcntl F_SETLK failed"),
	}
}
