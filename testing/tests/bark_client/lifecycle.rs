//! Tests for the thin `bark` REST client: driving wallet commands over a
//! running barkd and the lock-based daemon lifecycle commands. Wallet
//! behavior itself is covered by the barkd suite — these tests exercise
//! the client's plumbing.

use std::time::{Duration, Instant};

use ark_testing::{BarkClient, TestContext, require_bark_version};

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
