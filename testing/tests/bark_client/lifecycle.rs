//! Tests for the thin `bark` REST client: driving wallet commands over a
//! running barkd and the lock-based daemon lifecycle commands. Wallet
//! behavior itself is covered by the barkd suite — these tests exercise
//! the client's plumbing.

use std::time::{Duration, Instant};

use ark_testing::{BarkClient, TestContext, require_bark_version};
use ark_testing::ports::pick_port;

/// Poll `status` until the daemon reads as down; SIGKILL delivery and the
/// OS lock release are asynchronous.
async fn wait_until_down(bark: &BarkClient) -> String {
	let deadline = Instant::now() + Duration::from_secs(10);
	loop {
		let out = bark.run(["status"]).await;
		if !out.contains("barkd running") {
			return out;
		}
		assert!(Instant::now() < deadline, "barkd did not die: {}", out);
		tokio::time::sleep(Duration::from_millis(100)).await;
	}
}

/// The client drives wallet commands over a running barkd, and `status`
/// reports the pid stamped in the datadir lock.
#[tokio::test]
async fn drives_running_barkd() {
	require_bark_version!(> "0.5.0");

	let ctx = TestContext::new("bark_client/drives_running_barkd").await;

	let srv = ctx.captaind("server").create().await;
	let barkd = ctx.barkd("barkd1", &srv).create().await;
	let bark = BarkClient::new("bark", barkd.datadir(), Some(barkd.base_url()));

	let balance = bark.run(["balance"]).await;
	assert!(balance.contains("spendable_sat"), "unexpected balance output: {}", balance);

	let pid = bark.barkd_pid().expect("the datadir lock should carry the barkd pid");
	let status = bark.run(["status"]).await;
	assert!(status.contains(&format!("barkd running (pid {})", pid)),
		"unexpected status output: {}", status);
}

/// After the daemon is killed hard, the OS releases the datadir lock:
/// `status` reads as down and wallet commands refuse to run.
#[tokio::test]
async fn killed_daemon_reads_as_down() {
	require_bark_version!(> "0.5.0");

	let ctx = TestContext::new("bark_client/killed_daemon_reads_as_down").await;

	let srv = ctx.captaind("server").create().await;
	let barkd = ctx.barkd("barkd1", &srv).create().await;
	let bark = BarkClient::new("bark", barkd.datadir(), Some(barkd.base_url()));

	let pid = bark.barkd_pid().expect("the datadir lock should carry the barkd pid");
	nix::sys::signal::kill(
		nix::unistd::Pid::from_raw(pid as i32),
		nix::sys::signal::Signal::SIGKILL,
	).expect("failed to kill barkd");

	// SIGKILL termination is asynchronous; poll until the OS releases the lock.
	let deadline = Instant::now() + Duration::from_secs(10);
	let status = loop {
		let out = bark.run(["status"]).await;
		if !out.contains("barkd running") {
			break out;
		}
		assert!(Instant::now() < deadline, "barkd (pid {}) did not die: {}", pid, out);
		tokio::time::sleep(Duration::from_millis(100)).await;
	};
	assert!(status.contains("no barkd is running"), "unexpected status output: {}", status);

	// Wallet commands on the datadir refuse to run without a daemon.
	let no_url = BarkClient::new("bark2", barkd.datadir(), None);
	let err = no_url.try_run(["balance"]).await
		.expect_err("wallet commands must fail without a daemon");
	assert!(err.to_string().contains("no barkd is running"), "unexpected error: {}", err);
}

/// `bark stop` terminates the daemon and the OS releases the datadir lock.
#[tokio::test]
async fn stop_stops_the_daemon() {
	require_bark_version!(> "0.5.0");

	let ctx = TestContext::new("bark_client/stop_stops_the_daemon").await;

	let srv = ctx.captaind("server").create().await;
	let barkd = ctx.barkd("barkd1", &srv).create().await;
	let bark = BarkClient::new("bark", barkd.datadir(), Some(barkd.base_url()));

	bark.run(["stop"]).await;

	let status = bark.run(["status"]).await;
	assert!(status.contains("no barkd is running"), "unexpected status output: {}", status);
	assert!(barkd.datadir().join("auth_token").exists(),
		"the auth token outlives the daemon run");

	bark.try_run(["balance"]).await
		.expect_err("wallet commands must fail after stop");
}

/// `bark start` launches a barkd in the background on the address the CLI
/// is configured for, and the lifecycle commands drive it end to end.
#[tokio::test]
async fn start_launches_barkd() {
	require_bark_version!(> "0.5.0");

	let ctx = TestContext::new("bark_client/start_launches_barkd").await;

	let datadir = ctx.datadir.join("barkd1");
	let url = format!("http://127.0.0.1:{}", pick_port());
	let bark = BarkClient::new("bark", datadir.clone(), Some(url.clone())).owning_daemon();

	let out = bark.run(["start"]).await;
	let pid = bark.barkd_pid().expect("the datadir lock should carry the barkd pid");
	assert!(out.contains(&format!("barkd running (pid {}) on {}", pid, url)),
		"unexpected start output: {}", out);

	let status = bark.run(["status"]).await;
	assert!(status.contains(&format!("barkd running (pid {})", pid)),
		"unexpected status output: {}", status);

	let logs = bark.run(["logs"]).await;
	assert!(!logs.is_empty(), "the started daemon should have logged something");

	// A second start on a running daemon is refused.
	let err = bark.try_run(["start"]).await
		.expect_err("start must fail when a daemon is already running");
	assert!(err.to_string().contains(&format!("already running (pid {})", pid)),
		"unexpected error: {}", err);

	bark.run(["stop"]).await;
	let status = bark.run(["status"]).await;
	assert!(status.contains("no barkd is running"), "unexpected status output: {}", status);
}

/// Concurrent starts race for the spawn lock: exactly one daemon comes up
/// and the losers report it instead of racing barkd's own datadir lock.
#[tokio::test]
async fn concurrent_starts_launch_one_daemon() {
	require_bark_version!(> "0.5.0");

	let ctx = TestContext::new("bark_client/concurrent_starts_launch_one_daemon").await;

	let datadir = ctx.datadir.join("barkd1");
	let url = format!("http://127.0.0.1:{}", pick_port());
	let bark = BarkClient::new("bark", datadir.clone(), Some(url)).owning_daemon();

	let results = futures::future::join_all(
		(0..4).map(|_| bark.try_run(["start"])),
	).await;

	let succeeded = results.iter().filter(|r| r.is_ok()).count();
	assert_eq!(succeeded, 1, "exactly one start should spawn: {:?}", results);
	for err in results.iter().filter_map(|r| r.as_ref().err()) {
		assert!(err.to_string().contains("already running"), "unexpected error: {}", err);
	}

	// The spawn lock kept the losers from ever launching a barkd that
	// would then lose the race for the daemon's own lock.
	let log = std::fs::read_to_string(datadir.join("barkd.log")).unwrap();
	assert!(!log.contains("another barkd is already running"),
		"a losing start launched a barkd: {}", log);

	bark.run(["stop"]).await;
}

/// A crashed daemon holds nothing: `bark start` replaces it.
#[tokio::test]
async fn start_replaces_crashed_daemon() {
	require_bark_version!(> "0.5.0");

	let ctx = TestContext::new("bark_client/start_replaces_crashed_daemon").await;

	let datadir = ctx.datadir.join("barkd1");
	let url = format!("http://127.0.0.1:{}", pick_port());
	let bark = BarkClient::new("bark", datadir.clone(), Some(url)).owning_daemon();

	bark.run(["start"]).await;
	let old_pid = bark.barkd_pid().expect("the datadir lock should carry the barkd pid");

	nix::sys::signal::kill(
		nix::unistd::Pid::from_raw(old_pid as i32),
		nix::sys::signal::Signal::SIGKILL,
	).expect("failed to kill barkd");
	wait_until_down(&bark).await;

	bark.run(["start"]).await;
	let new_pid = bark.barkd_pid().expect("the datadir lock should carry the barkd pid");
	assert_ne!(new_pid, old_pid, "the replacement daemon must be a new process");

	let status = bark.run(["status"]).await;
	assert!(status.contains(&format!("barkd running (pid {})", new_pid)),
		"unexpected status output: {}", status);

	bark.run(["stop"]).await;
}
