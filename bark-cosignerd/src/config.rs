use std::io;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context};
use bitcoin::Network;
use config::{Environment, File};
use serde::{Deserialize, Serialize};


#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
	/// The URL of the Ark server to connect to (e.g. "https://ark.signet.2nd.dev")
	pub server_url: String,
	/// The Bitcoin network (must match the server's network)
	pub network: Network,
	/// Path to a file containing the BIP39 mnemonic for key derivation
	pub mnemonic_file: PathBuf,
	/// Interval in seconds between health check calls to the server
	pub health_check_interval_secs: u64,
}

impl Config {
	pub fn load(config_file: impl AsRef<Path>) -> anyhow::Result<Self> {
		let builder = config::Config::builder()
			.add_source(File::from(config_file.as_ref()))
			.add_source(Environment::with_prefix("BARK_COSIGNERD").separator("__"));

		let raw_cfg = builder.build().context("error building config")?;
		raw_cfg.try_deserialize::<Config>().context("error parsing config")
	}

	pub fn validate(&self) -> anyhow::Result<()> {
		if self.server_url.is_empty() {
			bail!("server_url must not be empty");
		}
		if !self.mnemonic_file.exists() {
			bail!("mnemonic_file does not exist: {}", self.mnemonic_file.display());
		}
		if self.health_check_interval_secs == 0 {
			bail!("health_check_interval_secs must be greater than 0");
		}
		Ok(())
	}

	pub fn write_into(&self, writer: &mut dyn io::Write) -> anyhow::Result<()> {
		let s = toml::to_string_pretty(self).expect("config serialization error");
		writer.write_all(s.as_bytes()).context("error writing config to writer")?;
		Ok(())
	}
}
