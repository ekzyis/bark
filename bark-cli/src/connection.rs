//! The barkd single-instance guarantee: `barkd.lock`, exclusively locked
//! for the process lifetime. The wallet's `LOCK` can't serve here, since
//! it is only taken once a wallet is open.

use std::fs::{self, File, TryLockError};
use std::io::{Read, Write};
use std::path::Path;

use anyhow::{bail, Context};

/// File in the datadir exclusively locked for the lifetime of a barkd process.
pub const BARKD_LOCK_FILE: &str = "barkd.lock";

/// Log file of a barkd launched by `bark start`.
pub const BARKD_LOG_FILE: &str = "barkd.log";

/// File locked to serialize concurrent `bark start` invocations.
pub const SPAWN_LOCK_FILE: &str = "spawn.lock";

/// Remove everything in the datadir except the running daemon's own files,
/// so the held lock and auth token survive a wallet wipe.
pub fn wipe_datadir_except_daemon_files(datadir: &Path) -> anyhow::Result<()> {
	let daemon_files = [
		BARKD_LOCK_FILE,
		BARKD_LOG_FILE,
		SPAWN_LOCK_FILE,
		crate::wallet::AUTH_TOKEN_FILE,
	];
	for entry in fs::read_dir(datadir).context("failed to list datadir")? {
		let entry = entry?;
		if daemon_files.iter().any(|k| entry.file_name() == *k) {
			continue;
		}
		let path = entry.path();
		if entry.file_type()?.is_dir() {
			fs::remove_dir_all(&path)
		} else {
			fs::remove_file(&path)
		}.with_context(|| format!("failed to remove {}", path.display()))?;
	}
	Ok(())
}

/// The pid of the barkd holding the datadir lock, or `None` when no barkd
/// is running there. The flock, not the file's existence, is the liveness
/// signal: the OS releases it the instant the holder dies.
pub fn barkd_pid(datadir: &Path) -> anyhow::Result<Option<u32>> {
	let path = datadir.join(BARKD_LOCK_FILE);
	let mut file = match File::open(&path) {
		Ok(f) => f,
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
		Err(e) => return Err(e).with_context(|| {
			format!("failed to open lock file {}", path.display())
		}),
	};

	match file.try_lock() {
		// We got the lock, so no barkd holds it; ours releases with `file`.
		Ok(()) => Ok(None),
		Err(TryLockError::WouldBlock) => {
			let mut holder = String::new();
			file.read_to_string(&mut holder).context("failed to read barkd lock")?;
			let pid = holder.trim().parse::<u32>()
				.context("barkd is running but its lock file carries no pid")?;
			Ok(Some(pid))
		},
		Err(TryLockError::Error(e)) => {
			Err(anyhow::Error::from(e)).with_context(|| {
				format!("failed to probe barkd lock at {}", path.display())
			})
		},
	}
}

/// Holds the exclusive barkd-per-datadir lock. The OS releases the lock when
/// the value is dropped or the process exits, even on SIGKILL or a crash.
#[derive(Debug)]
pub struct BarkdLock {
	_file: File,
}

/// Take the exclusive barkd lock on the datadir, or fail fast when another
/// barkd already runs there.
pub fn acquire_barkd_lock(datadir: &Path) -> anyhow::Result<BarkdLock> {
	let path = datadir.join(BARKD_LOCK_FILE);
	let mut file = File::options()
		.read(true)
		.write(true)
		.create(true)
		.truncate(false)
		.open(&path)
		.with_context(|| format!("failed to open lock file {}", path.display()))?;

	match file.try_lock() {
		Ok(()) => {},
		Err(TryLockError::WouldBlock) => {
			let mut holder = String::new();
			let _ = file.read_to_string(&mut holder);
			match holder.trim().parse::<u32>() {
				Ok(pid) => bail!(
					"another barkd is already running on datadir {} (pid {})",
					datadir.display(), pid,
				),
				Err(_) => bail!(
					"another barkd is already running on datadir {}",
					datadir.display(),
				),
			}
		},
		Err(TryLockError::Error(e)) => {
			return Err(anyhow::Error::from(e)).with_context(|| {
				format!("failed to acquire barkd lock at {}", path.display())
			});
		},
	}

	// Stamp the holder PID for diagnostics, truncating any stale one.
	file.set_len(0).context("failed to truncate barkd lock")?;
	write!(file, "{}", std::process::id()).context("failed to write barkd lock")?;
	file.flush().context("failed to flush barkd lock")?;

	Ok(BarkdLock { _file: file })
}

#[cfg(test)]
mod test {
	use super::*;

	fn tmp_dir() -> std::path::PathBuf {
		let dir = std::env::temp_dir()
			.join(format!("bark-connection-{}", std::process::id()))
			.join(format!("{}", std::time::SystemTime::now()
				.duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
		fs::create_dir_all(&dir).unwrap();
		dir
	}

	#[test]
	fn wipe_keeps_daemon_files() {
		let dir = tmp_dir();
		let _lock = acquire_barkd_lock(&dir).unwrap();
		fs::write(dir.join(crate::wallet::AUTH_TOKEN_FILE), "tok").unwrap();
		fs::write(dir.join(BARKD_LOG_FILE), "log").unwrap();
		fs::write(dir.join(SPAWN_LOCK_FILE), "").unwrap();
		fs::write(dir.join("db.sqlite"), "x").unwrap();
		fs::create_dir(dir.join("sub")).unwrap();
		fs::write(dir.join("sub").join("f"), "y").unwrap();

		wipe_datadir_except_daemon_files(&dir).unwrap();

		assert!(dir.join(BARKD_LOCK_FILE).exists());
		assert!(dir.join(BARKD_LOG_FILE).exists());
		assert!(dir.join(SPAWN_LOCK_FILE).exists());
		assert!(dir.join(crate::wallet::AUTH_TOKEN_FILE).exists());
		assert!(!dir.join("db.sqlite").exists());
		assert!(!dir.join("sub").exists());

		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn barkd_pid_reflects_lock_state() {
		let dir = tmp_dir();
		assert_eq!(barkd_pid(&dir).unwrap(), None, "no lock file yet");

		let held = acquire_barkd_lock(&dir).unwrap();
		assert_eq!(barkd_pid(&dir).unwrap(), Some(std::process::id()));

		// The file outlives the holder; only the flock signals liveness.
		drop(held);
		assert_eq!(barkd_pid(&dir).unwrap(), None);

		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn barkd_lock_refuses_second_holder() {
		let dir = tmp_dir();
		let held = acquire_barkd_lock(&dir).unwrap();

		// flock is per open file description, so a second open in the same
		// process conflicts just like another process would.
		let err = acquire_barkd_lock(&dir).unwrap_err();
		assert!(
			err.to_string().contains("another barkd is already running"),
			"unexpected error: {}", err,
		);
		assert!(err.to_string().contains(&std::process::id().to_string()));

		drop(held);
		let _reacquired = acquire_barkd_lock(&dir).unwrap();

		let _ = fs::remove_dir_all(&dir);
	}
}
