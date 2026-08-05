//! The barkd lifecycle from the client side.
//!
//! The `barkd.lock` flock tells whether a daemon is alive — the OS releases
//! it the instant the daemon dies, even on SIGKILL — and the pid stamped in
//! it is the handle for stopping the daemon. `bark start` launches a
//! detached barkd on the datadir, logging to `barkd.log`; concurrent starts
//! are serialized through a lock on `spawn.lock`, so only one of them
//! spawns and the others report the winner's daemon as already running.

use std::fs::File;
use std::io::{BufRead, Read, Seek};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use log::{info, warn};

use bark_cli::connection;
use bark_rest_client::apis::default_api;

use crate::connect;

/// How long to wait for a started barkd to serve requests.
const SPAWN_DEADLINE: Duration = Duration::from_secs(20);
const SPAWN_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Require a running barkd on the datadir, for a clear error before any
/// request is attempted.
pub fn require_up(datadir: &Path) -> anyhow::Result<u32> {
	connection::barkd_pid(datadir)?.with_context(|| format!(
		"no barkd is running for datadir {} — run `bark start`",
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

/// `bark stop` implementation: terminate the daemon and wait for the OS to
/// release its datadir lock.
pub async fn stop(datadir: &Path) -> anyhow::Result<()> {
	let pid = match connection::barkd_pid(datadir)? {
		Some(pid) => pid,
		None => {
			info!("no barkd is running for datadir {}", datadir.display());
			return Ok(());
		},
	};

	warn!("Stopping barkd (pid {}) — this affects every client of the daemon, \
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

/// The address `bark start` launches barkd on: the default listen address,
/// or an explicit --url as long as it stays on this machine.
fn spawn_addr(url: Option<&str>) -> anyhow::Result<SocketAddr> {
	let url = match url {
		None => return Ok(bark_rest::Config::default().socket_addr()),
		Some(url) => reqwest::Url::parse(url).context("invalid --url")?,
	};
	let host = url.host_str().context("--url carries no host")?;
	let ip: std::net::IpAddr = match host {
		"localhost" => std::net::Ipv4Addr::LOCALHOST.into(),
		other => other.parse().ok().filter(|ip: &std::net::IpAddr| ip.is_loopback())
			.with_context(|| format!(
				"cannot start barkd on {} — `bark start` only launches a \
				daemon on this machine (loopback)", host,
			))?,
	};
	let port = url.port().context("--url carries no port")?;
	Ok(SocketAddr::new(ip, port))
}

/// Locate the barkd executable: explicit override, then the binary shipped
/// next to this one, then PATH.
fn find_barkd() -> anyhow::Result<PathBuf> {
	if let Ok(exec) = std::env::var("BARKD_EXEC") {
		return Ok(PathBuf::from(exec));
	}
	if let Ok(me) = std::env::current_exe() {
		let sibling = me.with_file_name(if cfg!(windows) { "barkd.exe" } else { "barkd" });
		if sibling.exists() {
			return Ok(sibling);
		}
	}
	Ok(PathBuf::from("barkd"))
}

/// Spawn a detached barkd on the datadir, logging to `barkd.log`.
///
/// Explicit `--datadir`, `--port` and `--host` arguments beat any `BARKD_*`
/// environment the child inherits (clap prefers arguments), so the daemon
/// always lands on the address this client will probe.
fn spawn_barkd(datadir: &Path, addr: SocketAddr) -> anyhow::Result<std::process::Child> {
	let barkd = find_barkd()?;
	let log_path = datadir.join(connection::BARKD_LOG_FILE);
	let open_log = || -> anyhow::Result<File> {
		let mut opts = std::fs::OpenOptions::new();
		opts.create(true).append(true);
		#[cfg(unix)]
		{
			use std::os::unix::fs::OpenOptionsExt;
			opts.mode(0o600);
		}
		opts.open(&log_path)
			.with_context(|| format!("failed to open {}", log_path.display()))
	};

	let mut cmd = std::process::Command::new(&barkd);
	cmd.args([
			"--datadir", datadir.to_str().context("non-UTF-8 datadir")?,
			"--port", &addr.port().to_string(),
			"--host", &addr.ip().to_string(),
		])
		.stdin(std::process::Stdio::null())
		.stdout(open_log()?)
		.stderr(open_log()?);
	// Detach from our process group so shell job control and Ctrl+C never
	// reach the daemon; it runs until `bark stop`.
	#[cfg(unix)]
	{
		use std::os::unix::process::CommandExt;
		cmd.process_group(0);
	}

	info!("Starting barkd ({}) in the background, logs at {}",
		barkd.display(), log_path.display());
	cmd.spawn().with_context(|| format!("failed to start barkd at {}", barkd.display()))
}

fn tail_of_log(datadir: &Path, lines: usize) -> String {
	let path = datadir.join(connection::BARKD_LOG_FILE);
	match std::fs::read_to_string(&path) {
		Ok(content) => {
			let all = content.lines().collect::<Vec<_>>();
			let start = all.len().saturating_sub(lines);
			all[start..].join("\n")
		},
		Err(e) => format!("(could not read {}: {})", path.display(), e),
	}
}

/// Wait for a started barkd to hold the datadir lock and serve requests.
async fn await_ready(
	datadir: &Path,
	child: &mut std::process::Child,
	base_url: &str,
) -> anyhow::Result<()> {
	let deadline = Instant::now() + SPAWN_DEADLINE;
	loop {
		if let Some(status) = child.try_wait().context("failed to check barkd status")? {
			bail!(
				"barkd exited during startup with {}; last log lines:\n{}",
				status, tail_of_log(datadir, 20),
			);
		}

		if connection::barkd_pid(datadir)?.is_some() {
			// The token is written before the server binds, so reload it
			// every attempt until the ping goes through.
			let token = connect::load_token(datadir)?;
			let config = connect::configuration(base_url, token)?;
			if default_api::ping(&config).await.is_ok() {
				return Ok(());
			}
		}

		if Instant::now() >= deadline {
			bail!(
				"barkd did not become ready within {:?}; last log lines:\n{}",
				SPAWN_DEADLINE, tail_of_log(datadir, 20),
			);
		}
		tokio::time::sleep(SPAWN_POLL_INTERVAL).await;
	}
}

/// `bark start` implementation: launch a detached barkd on the datadir and
/// wait until it serves requests.
pub async fn start(datadir: &Path, url: Option<&str>) -> anyhow::Result<()> {
	let addr = spawn_addr(url)?;
	if let Some(pid) = connection::barkd_pid(datadir)? {
		bail!("barkd is already running (pid {})", pid);
	}

	if !datadir.exists() {
		std::fs::create_dir_all(datadir)
			.with_context(|| format!("failed to create datadir {}", datadir.display()))?;
		bark::fs_perms::harden(datadir, 0o700)?;
	}

	// Serialize spawning across concurrent bark invocations: whoever wins
	// spawns, everyone else blocks here and then finds the winner's daemon.
	let spawn_lock_path = datadir.join(connection::SPAWN_LOCK_FILE);
	let spawn_lock = File::options()
		.read(true).write(true).create(true).truncate(false)
		.open(&spawn_lock_path)
		.with_context(|| format!("failed to open {}", spawn_lock_path.display()))?;
	spawn_lock.lock().context("failed to take the spawn lock")?;

	if let Some(pid) = connection::barkd_pid(datadir)? {
		bail!("barkd is already running (pid {})", pid);
	}

	let base_url = format!("http://{}", addr);
	let mut child = spawn_barkd(datadir, addr)?;
	await_ready(datadir, &mut child, &base_url).await?;
	println!("barkd running (pid {}) on {}", child.id(), base_url);
	Ok(())
}

/// `bark logs` implementation: print the log of a barkd started with
/// `bark start`, optionally following it.
pub async fn logs(datadir: &Path, follow: bool) -> anyhow::Result<()> {
	let path = datadir.join(connection::BARKD_LOG_FILE);
	let mut file = File::open(&path)
		.with_context(|| format!("no daemon log at {} — `bark start` writes it", path.display()))?;
	let mut content = String::new();
	file.read_to_string(&mut content)?;
	print!("{}", content);
	while follow {
		tokio::time::sleep(Duration::from_millis(500)).await;
		let mut reader = std::io::BufReader::new(&file);
		let mut line = String::new();
		while reader.read_line(&mut line)? > 0 {
			print!("{}", line);
			line.clear();
		}
		// Handle truncation or rotation by reopening from the start.
		let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
		if len < file.stream_position()? {
			file = File::open(&path)?;
		}
	}
	Ok(())
}

#[cfg(unix)]
fn terminate(pid: u32) -> anyhow::Result<()> {
	let res = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
	if res != 0 {
		return Err(std::io::Error::last_os_error())
			.with_context(|| format!("failed to send SIGTERM to pid {}", pid));
	}
	Ok(())
}
#[cfg(not(unix))]
fn terminate(pid: u32) -> anyhow::Result<()> {
	bail!("stopping barkd (pid {}) is not supported on this platform yet", pid)
}
