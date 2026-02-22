use std::env;
use std::path::PathBuf;
use std::time::Duration;

use log::{error, info, trace};
use tokio::process::Command;

use bark_rest_client::apis::{configuration::Configuration, default_api};

use crate::Bitcoind;
use crate::constants::env::{BARK_EXEC, BARKD_EXEC};
use crate::daemon::{Daemon, DaemonHelper};
use crate::util::resolve_path;

pub type Barkd = Daemon<BarkdHelper>;

pub struct BarkdHelper {
	name: String,
	exec: PathBuf,
	datadir: PathBuf,
	bark_config: bark::Config,
	state: BarkdState,
	// Keep the dedicated bitcoind alive for the lifetime of this daemon
	_bitcoind: Option<Bitcoind>,
}

struct BarkdState {
	rest_port: Option<u16>,
}

impl Barkd {
	fn barkd_exec() -> PathBuf {
		if let Ok(e) = env::var(BARKD_EXEC) {
			resolve_path(e).expect("failed to resolve BARKD_EXEC")
		} else if let Ok(e) = which::which("barkd") {
			e.into()
		} else {
			panic!("BARKD_EXEC env not set and barkd not found in PATH")
		}
	}

	fn bark_exec() -> PathBuf {
		let e = env::var(BARK_EXEC).expect("BARK_EXEC env not set");
		resolve_path(e).expect("failed to resolve BARK_EXEC")
	}

	pub fn new(
		name: impl AsRef<str>,
		datadir: PathBuf,
		bark_config: bark::Config,
		bitcoind: Option<Bitcoind>,
	) -> Self {
		let exec = Self::barkd_exec();
		let helper = BarkdHelper {
			name: name.as_ref().to_string(),
			exec,
			datadir,
			bark_config,
			state: BarkdState { rest_port: None },
			_bitcoind: bitcoind,
		};
		Daemon::wrap(helper)
	}

	pub fn rest_url(&self) -> String {
		let port = self.inner.state.rest_port.expect("barkd not started yet");
		format!("http://127.0.0.1:{}", port)
	}

	pub fn rest_config(&self) -> Configuration {
		let mut cfg = Configuration::new();
		cfg.base_path = self.rest_url();
		cfg
	}

	pub fn datadir(&self) -> PathBuf {
		self.inner.datadir.clone()
	}

	pub fn bitcoind(&self) -> Option<&Bitcoind> {
		self.inner._bitcoind.as_ref()
	}
}

#[async_trait]
impl DaemonHelper for BarkdHelper {
	fn name(&self) -> &str {
		&self.name
	}

	fn datadir(&self) -> PathBuf {
		self.datadir.clone()
	}

	async fn make_reservations(&mut self) -> anyhow::Result<()> {
		self.state.rest_port = Some(portpicker::pick_unused_port().expect("No ports free"));
		Ok(())
	}

	async fn prepare(&self) -> anyhow::Result<()> {
		// Create the datadir
		if !self.datadir.exists() {
			info!("Creating barkd datadir at {:?}", self.datadir);
			std::fs::create_dir_all(&self.datadir)?;
		}

		// Write config.toml — bark create allows this file in the datadir
		let config_path = self.datadir.join("config.toml");
		let config_str = toml::to_string_pretty(&self.bark_config)
			.expect("failed to serialize bark config");
		std::fs::write(&config_path, &config_str)?;
		info!("Wrote bark config to {}", config_path.display());

		// Run `bark create --datadir <path> --regtest` to initialize the wallet.
		// bark create rejects unexpected files in the datadir, so we write
		// log files only after the command completes.
		let bark_exec = Barkd::bark_exec();
		let mut cmd = Command::new(&bark_exec);
		cmd.arg("create")
			.arg("--regtest")
			.arg("--datadir")
			.arg(&self.datadir)
			.arg("--verbose");

		let output = cmd.output().await?;

		// Write logs to the datadir (safe now that bark create is done)
		let stdout_path = self.datadir.join("create_stdout.log");
		let stderr_path = self.datadir.join("create_stderr.log");
		std::fs::write(&stdout_path, &output.stdout)?;
		std::fs::write(&stderr_path, &output.stderr)?;

		if !output.status.success() {
			let stderr = String::from_utf8_lossy(&output.stderr);
			error!("bark create failed for '{}': {}", self.name, stderr);
			bail!("Failed to create bark wallet for '{}': {}", self.name, stderr);
		}

		info!("Created bark wallet for '{}'", self.name);
		Ok(())
	}

	async fn get_command(&self) -> anyhow::Result<Command> {
		let port = self.state.rest_port.expect("make_reservations not called");

		let mut cmd = Command::new(&self.exec);
		cmd.arg("--datadir").arg(&self.datadir)
			.arg("--port").arg(port.to_string())
			.arg("--host").arg("127.0.0.1")
			.arg("-v");

		trace!("barkd command: {:?}", cmd);
		Ok(cmd)
	}

	async fn wait_for_init(&self) -> anyhow::Result<()> {
		let port = self.state.rest_port.expect("make_reservations not called");
		let mut cfg = Configuration::new();
		cfg.base_path = format!("http://127.0.0.1:{}", port);

		loop {
			match default_api::ping(&cfg).await {
				Ok(()) => {
					info!("barkd '{}' is ready", self.name);
					return Ok(());
				}
				Err(_) => {
					tokio::time::sleep(Duration::from_millis(100)).await;
				}
			}
		}
	}
}
