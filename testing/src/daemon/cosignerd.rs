
use std::env;
use std::fs;
use std::fs::File;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use bitcoin::secp256k1::PublicKey;
use cosignerd_log::{parse_record, LogMsg, ParsedRecord};
use log::{error, info, trace, warn};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::sync::{self, mpsc};
use tokio::process::Command;

use bark_cosignerd::Config;

use crate::{Daemon, DaemonHelper};
use crate::daemon::{LogHandler, STDOUT_LOGFILE};
use crate::constants::env::COSIGNERD_EXEC;
use crate::util::resolve_path;

pub type Cosignerd = Daemon<CosignerdHelper>;

pub const COSIGNERD_CONFIG_FILE: &str = "config.toml";
pub const COSIGNERD_MNEMONIC_FILE: &str = "cosigner-mnemonic";
pub const HUMAN_READABLE_LOGFILE: &str = "stdout.hr.log";


pub trait SlogHandler: Send + Sync + 'static {
	/// Process a log line. Return true when you're done.
	fn process_slog(&mut self, log: &ParsedRecord) -> bool;
}

impl<F> SlogHandler for F
where
	F: FnMut(&ParsedRecord) -> bool + Send + Sync + 'static,
{
	fn process_slog(&mut self, log: &ParsedRecord) -> bool {
		self(log)
	}
}


pub struct CosignerdHelper {
	name: String,
	cfg: Config,
	mnemonic: String,
	pubkey: PublicKey,
	slog_handler_tx: parking_lot::Mutex<Option<mpsc::Sender<Box<dyn SlogHandler>>>>,
}

impl Cosignerd {
	pub fn base_cmd() -> Command {
		let e = env::var(COSIGNERD_EXEC).expect("COSIGNERD_EXEC env not set");
		let exec = resolve_path(e).expect("failed to resolve COSIGNERD_EXEC");
		Command::new(exec)
	}

	pub fn new(name: impl AsRef<str>, cfg: Config, mnemonic: String, pubkey: PublicKey) -> Self {
		let helper = CosignerdHelper {
			name: name.as_ref().to_string(),
			cfg,
			mnemonic,
			pubkey,
			slog_handler_tx: parking_lot::Mutex::new(None),
		};

		Daemon::wrap(helper)
	}

	pub fn config(&self) -> &Config {
		&self.inner.cfg
	}

	pub fn pubkey(&self) -> &PublicKey {
		&self.inner.pubkey
	}

	pub fn add_slog_handler<L: SlogHandler>(&self, handler: L) {
		self.inner.slog_handler_tx.lock().as_ref().expect("not started yet")
			.try_send(Box::new(handler)).expect("too many slog handlers pending");
	}

	/// Wait for the first occurrence of the given log message type and return it.
	pub async fn wait_for_log<L: LogMsg>(&self) -> L {
		info!("Waiting for log {}", L::LOGID);
		let (tx, mut rx) = sync::mpsc::channel(1);
		self.add_slog_handler(move |log: &ParsedRecord| {
			if log.is::<L>() {
				let _ = tx.try_send(log.try_as::<L>().unwrap());
				return true;
			}
			false
		});
		let ret = rx.recv().await.expect("log wait channel closed");
		info!("Got {} log!", L::LOGID);
		ret
	}

	/// Scan the stdout log file for the first past occurrence of the given log message type.
	/// Returns `None` if no matching entry is found.
	pub fn scan_log<L: LogMsg>(&self) -> Option<L> {
		let path = self.inner.datadir().join(STDOUT_LOGFILE);
		let contents = fs::read_to_string(&path).ok()?;
		for line in contents.lines() {
			if let Ok(record) = parse_record(line) {
				if let Ok(msg) = record.try_as::<L>() {
					return Some(msg);
				}
			}
		}
		None
	}

	/// Wait for an occurrence of the given log type that fulfills the predicate
	pub async fn wait_for_log_and<L, F>(&self, mut predicate: F) -> L
	where
		L: LogMsg,
		F: FnMut(&L) -> bool + Send + Sync + 'static,
	{
		info!("Waiting for log {} with predicate", L::LOGID);
		let (tx, mut rx) = sync::mpsc::channel(1);
		self.add_slog_handler(move |log: &ParsedRecord| {
			if let Ok(m) = log.try_as::<L>() {
				if predicate(&m) {
					let _ = tx.try_send(log.try_as::<L>().unwrap());
					return true;
				}
			}
			false
		});
		let ret = rx.recv().await.expect("log wait channel closed");
		info!("Got {} log matching predicate!", L::LOGID);
		ret
	}
}

#[async_trait]
impl DaemonHelper for CosignerdHelper {
	fn name(&self) -> &str {
		&self.name
	}

	fn datadir(&self) -> PathBuf {
		self.cfg.mnemonic_file.parent()
			.expect("mnemonic_file must have a parent directory")
			.to_path_buf()
	}

	async fn get_command(&self) -> anyhow::Result<Command> {
		let config_file = self.get_config_file();

		let mut cmd = Cosignerd::base_cmd();
		let args = vec![
			"start",
			"--config",
			config_file.to_str().unwrap(),
		];
		trace!("base_cmd={:?}; args={:?}", cmd, args);
		cmd.args(args);

		Ok(cmd)
	}

	async fn make_reservations(&mut self) -> anyhow::Result<()> {
		// cosignerd only makes outbound connections.
		Ok(())
	}

	async fn prepare(&self) -> anyhow::Result<()> {
		let data_dir = self.datadir();
		if !data_dir.exists() {
			info!("Data directory {:?} does not exist. Creating...", data_dir);
			std::fs::create_dir_all(&data_dir)?;
		}

		// Write mnemonic file at the configured path.
		fs::write(&self.cfg.mnemonic_file, &self.mnemonic)
			.with_context(|| format!(
				"error writing cosignerd mnemonic file to '{}'",
				self.cfg.mnemonic_file.display(),
			))?;

		let config_path = self.get_config_file();
		info!("Preparing to create cosignerd config file at: {}", config_path.display());
		let mut config_file = File::create(&config_path).unwrap();
		self.cfg.write_into(&mut config_file)
			.with_context(|| format!("error writing cosignerd config to '{}'", config_path.display()))?;

		Ok(())
	}

	async fn wait_for_init(&self) -> anyhow::Result<()> {
		// cosignerd has no RPC endpoint of its own; readiness is signalled by
		// the CosignerRegistered slog after a successful registration round-trip
		// with the server. post_start installs a slog handler that resolves
		// once that log arrives.
		Ok(())
	}

	async fn post_start(
		&mut self,
		log_handler_tx: &mpsc::Sender<Box<dyn LogHandler>>,
	) -> anyhow::Result<()> {
		log_handler_tx.send(self.init_slog_handler()).await.unwrap();

		// Block until the daemon signals registration success or failure.
		enum RegOutcome {
			Ok,
			Failed(String),
		}
		let (tx, mut rx) = sync::mpsc::channel::<RegOutcome>(1);
		self.slog_handler_tx.lock().as_ref().expect("slog handler not installed")
			.try_send(Box::new(move |log: &ParsedRecord| {
				if log.is::<cosignerd_log::CosignerRegistered>() {
					let _ = tx.try_send(RegOutcome::Ok);
					return true;
				}
				if let Ok(failed) = log.try_as::<cosignerd_log::CosignerRegistrationFailed>() {
					let _ = tx.try_send(RegOutcome::Failed(failed.reason));
					return true;
				}
				false
			}))
			.expect("too many slog handlers pending");

		let outcome = tokio::time::timeout(Duration::from_secs(15), rx.recv());
		match outcome.await {
			Ok(Some(RegOutcome::Ok)) => {
				// Only start the detached `slf` pretty-printer subprocess once
				// registration has succeeded — otherwise a failed-registration
				// spawn leaves a detached task running `slf` that nextest flags
				// as LEAK when the test returns.
				spawn_slf_pipe(self.datadir()).await;
				Ok(())
			}
			Ok(Some(RegOutcome::Failed(reason))) => {
				bail!("cosignerd registration failed: {}", reason)
			}
			Ok(None) => bail!("cosignerd slog channel closed before registration outcome"),
			Err(_) => bail!("timed out waiting for cosignerd to register"),
		}
	}
}

impl CosignerdHelper {
	fn get_config_file(&self) -> PathBuf {
		self.datadir().join(COSIGNERD_CONFIG_FILE)
	}

	fn init_slog_handler(&mut self) -> Box<dyn LogHandler> {
		struct Handler {
			handlers: Vec<Box<dyn SlogHandler>>,
			handler_rx: mpsc::Receiver<Box<dyn SlogHandler>>,
		}

		impl LogHandler for Handler {
			fn process_log(&mut self, line: &str) -> bool {
				loop {
					match self.handler_rx.try_recv() {
						Ok(h) => self.handlers.push(h),
						Err(mpsc::error::TryRecvError::Empty) => break,
						Err(mpsc::error::TryRecvError::Disconnected) => return true,
					}
				}

				if !self.handlers.is_empty() {
					let log = parse_record(line)
						.expect("error parsing slog line");
					if log.is_slog() {
						self.handlers.retain_mut(|h| !h.process_slog(&log));
					}
				}

				false
			}
		}

		let (tx, rx) = mpsc::channel(8);
		*self.slog_handler_tx.lock() = Some(tx);
		Box::new(Handler {
			handlers: Vec::new(),
			handler_rx: rx,
		})
	}
}

async fn is_slf_available() -> bool {
	tokio::process::Command::new("which")
		.arg("slf")
		.output()
		.await
		.map(|output| output.status.success())
		.unwrap_or(false)
}

async fn spawn_slf_pipe(datadir: PathBuf) {
	if !is_slf_available().await {
		trace!("slf not available, skipping formatted log output");
		return;
	}

	tokio::spawn(async move {
		let stdout_path = datadir.join(STDOUT_LOGFILE);
		let out_path = datadir.join(HUMAN_READABLE_LOGFILE);

		let out_file = match std::fs::File::options()
			.create(true)
			.append(true)
			.open(&out_path)
		{
			Ok(f) => f,
			Err(e) => {
				warn!("Failed to create slf log file: {}", e);
				return;
			}
		};

		let mut cmd = tokio::process::Command::new("slf");
		cmd.stdin(std::process::Stdio::piped());
		cmd.stdout(out_file);
		cmd.stderr(std::process::Stdio::null());
		cmd.kill_on_drop(true);

		let mut child = match cmd.spawn() {
			Ok(c) => {
				info!("slf process spawned, human-readable output will be written to {}",
					out_path.display(),
				);
				c
			},
			Err(e) => {
				warn!("Failed to spawn slf: {}", e);
				return;
			}
		};

		let mut stdin = child.stdin.take().expect("slf stdin was piped");

		let in_file = match tokio::fs::File::open(&stdout_path).await {
			Ok(f) => f,
			Err(e) => {
				error!("Failed to open stdout.log for slf reader: {}", e);
				return;
			}
		};

		let mut reader = tokio::io::BufReader::new(in_file);
		let mut line = String::new();
		loop {
			line.clear();
			match reader.read_line(&mut line).await {
				Ok(0) => {
					tokio::time::sleep(Duration::from_millis(100)).await;
				}
				Ok(_) => {
					if let Err(e) = stdin.write_all(line.as_bytes()).await {
						warn!("slf pipe closed or error occurred: {}", e);
						break;
					}
				}
				Err(e) => {
					warn!("Error reading stdout.log for slf: {}", e);
					break;
				}
			}
		}

		let _ = stdin.flush().await;
		drop(stdin);
		let _ = child.wait().await;
	});
}
