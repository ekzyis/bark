//! The barkd lifecycle from the client side.
//!
//! The `barkd.lock` flock is the liveness signal — the OS releases it the
//! instant barkd dies, even on SIGKILL — and the pid stamped in it is the
//! handle for stopping barkd.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use log::{info, warn};

use bark_cli::connection;

/// Require a running barkd on the datadir, for a clear error before any
/// request is attempted.
pub fn require_up(datadir: &Path) -> anyhow::Result<u32> {
	connection::barkd_pid(datadir)?.with_context(|| format!(
		"no barkd is running for datadir {} — start one with barkd",
		datadir.display(),
	))
}

/// `bark status` implementation.
pub fn status(datadir: &Path) -> anyhow::Result<()> {
	match connection::barkd_pid(datadir)? {
		Some(pid) => println!("barkd running (pid {})", pid),
		None => println!("no barkd is running for datadir {}", datadir.display()),
	}
	Ok(())
}

/// `bark stop` implementation: terminate barkd and wait for the OS to
/// release its datadir lock.
pub async fn stop(datadir: &Path) -> anyhow::Result<()> {
	let pid = match connection::barkd_pid(datadir)? {
		Some(pid) => pid,
		None => {
			info!("no barkd is running for datadir {}", datadir.display());
			return Ok(());
		},
	};

	warn!("Stopping barkd (pid {}) — this affects every client of this barkd, \
		not just this CLI", pid);
	terminate(pid)?;

	let deadline = Instant::now() + Duration::from_secs(30);
	while connection::barkd_pid(datadir)?.is_some() {
		if Instant::now() >= deadline {
			bail!("barkd (pid {}) did not shut down within 30s", pid);
		}
		tokio::time::sleep(Duration::from_millis(200)).await;
	}
	info!("barkd stopped");
	Ok(())
}

#[cfg(unix)]
fn terminate(pid: u32) -> anyhow::Result<()> {
	let res = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
	if res != 0 {
		let err = std::io::Error::last_os_error();
		// The process exited between the pid lookup and the signal.
		if err.raw_os_error() == Some(libc::ESRCH) {
			return Ok(());
		}
		return Err(err)
			.with_context(|| format!("failed to send SIGTERM to pid {}", pid));
	}
	Ok(())
}
#[cfg(not(unix))]
fn terminate(pid: u32) -> anyhow::Result<()> {
	bail!("stopping barkd (pid {}) is not supported on this platform yet", pid)
}
