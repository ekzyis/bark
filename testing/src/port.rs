//! Cross-process port reservation. Records reservations in a shared
//! `flock`-protected file keyed by PID, and reaps entries from dead
//! PIDs on each call.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::io::AsRawFd;
use std::time::{SystemTime, UNIX_EPOCH};

use rand::RngExt;

const RESERVATIONS_FILE: &str = "/tmp/ark-testing-ports.lock";
const PORT_MIN: u16 = 15000;
const PORT_MAX: u16 = 25000;
const MAX_PICK_TRIES: usize = 1000;

struct Reservation {
	port: u16,
	pid: u32,
	ts_secs: u64,
}

/// Reserve a free TCP port. Released implicitly when the process exits.
pub fn reserve_port() -> u16 {
	let mut file = OpenOptions::new()
		.read(true)
		.write(true)
		.create(true)
		.truncate(false)
		.open(RESERVATIONS_FILE)
		.expect("failed to open port reservation file");

	flock_exclusive(&file).expect("flock LOCK_EX failed");

	let mut content = String::new();
	file.read_to_string(&mut content).expect("read reservations failed");

	let mut reservations: Vec<Reservation> = content
		.lines()
		.filter_map(parse_line)
		.filter(|r| pid_alive(r.pid))
		.collect();

	let used: HashSet<u16> = reservations.iter().map(|r| r.port).collect();
	let my_pid = std::process::id();
	let now = now_secs();
	let mut rng = rand::rng();

	for _ in 0..MAX_PICK_TRIES {
		let port = rng.random_range(PORT_MIN..PORT_MAX);
		if used.contains(&port) {
			continue;
		}
		if !os_port_free(port) {
			continue;
		}
		reservations.push(Reservation { port, pid: my_pid, ts_secs: now });
		write_reservations(&mut file, &reservations);
		// flock auto-releases on drop
		return port;
	}

	panic!("could not reserve a free port in {} tries", MAX_PICK_TRIES);
}

fn parse_line(line: &str) -> Option<Reservation> {
	let mut parts = line.split(':');
	let port = parts.next()?.parse::<u16>().ok()?;
	let pid = parts.next()?.parse::<u32>().ok()?;
	let ts_secs = parts.next()?.parse::<u64>().ok()?;
	Some(Reservation { port, pid, ts_secs })
}

fn write_reservations(file: &mut File, reservations: &[Reservation]) {
	file.set_len(0).expect("truncate reservations failed");
	file.seek(SeekFrom::Start(0)).expect("seek to start failed");
	for r in reservations {
		writeln!(file, "{}:{}:{}", r.port, r.pid, r.ts_secs)
			.expect("write reservation line failed");
	}
	file.flush().expect("flush reservations failed");
}

fn flock_exclusive(file: &File) -> std::io::Result<()> {
	// SAFETY: file is owned and stays alive for the duration of the call.
	let r = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
	if r == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

fn pid_alive(pid: u32) -> bool {
	// `kill(pid, 0)` doesn't deliver a signal; it returns 0 if the PID
	// exists and we have permission, ESRCH if it doesn't.
	let r = unsafe { libc::kill(pid as i32, 0) };
	if r == 0 {
		true
	} else {
		std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
	}
}

fn os_port_free(port: u16) -> bool {
	std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

fn now_secs() -> u64 {
	SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}
