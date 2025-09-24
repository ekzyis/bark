use std::env;
use std::fs;
use std::path::PathBuf;
use std::str::FromStr;

use bitcoin::bip32;

use anyhow::bail;
use anyhow::Context;
use clap::Parser;

use server_rpc::ServerConnection;
use cosigner::{Cosigner, CosignerConfig};

fn default_datadir() -> String {
	home::home_dir().or_else(|| {
		env::current_dir().ok()
	}).unwrap_or_else(|| {
		"./".into()
	}).join(".cosigner").display().to_string()
}

/// File name of the mnemonic file.
const MNEMONIC_FILE: &str = "mnemonic";

/// File name of the config file.
const CONFIG_FILE: &str = "config";

/// The full version string we show in our binary.
/// (GIT_HASH is set in build.rs)
const FULL_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("GIT_HASH"), ")");

#[derive(Debug, clap::Args)]
pub struct ConfigOpts {
	/// The address of the Ark server.
	#[arg(long, global = true)]
	ark: Option<String>,

	/// The network of the Ark server.
	#[arg(long, global = true)]
	network: Option<bitcoin::Network>,
}

#[derive(Parser)]
#[command(name = "cosignerd", author = "Team Second <hello@second.tech>", version = FULL_VERSION, about)]
struct Cli {
	/// The datadir of the cosigner wallet
	#[arg(long, env = "COSIGNER_DATADIR", global = true, default_value_t = default_datadir())]
	datadir: String,

	#[command(subcommand)]
	command: Command,

	#[command(flatten)]
	config: ConfigOpts,
}

#[derive(clap::Subcommand)]
enum Command {
	#[command()]
	Start,

	#[command()]
	PrintPubkey,

	#[command()]
	PrintMnemonic,
}

async fn create_or_load_cosigner(datadir: &PathBuf, cfg: &ConfigOpts) -> anyhow::Result<(Cosigner, bip39::Mnemonic)> {
	let config_path = datadir.join(CONFIG_FILE);
	let (config, server) = if let Some(config_str) = fs::read_to_string(&config_path).ok() {
		if cfg.ark.is_some() { bail!("ark address is already set"); }
		if cfg.network.is_some() { bail!("network is already set"); }

		let config = toml::from_str::<CosignerConfig>(&config_str)
			.context(format!("Failed to parse config file at {}", config_path.display()))?;

		let server = ServerConnection::connect(&config.ark, config.network).await?;

		(config, server)
	} else {
		let ark_address = cfg.ark.clone().context("ark address is required for cosignerd init")?;
		let network = cfg.network.context("network is required for cosignerd init")?;

		let server = ServerConnection::connect(&ark_address, network).await?;

		let config = CosignerConfig {
			ark: ark_address,
			network: network,
		};

		let toml_string = toml::to_string_pretty(&config).expect("config serialization error");

		fs::write(config_path, &toml_string).unwrap();

		(config, server)
	};

	let mnemonic_path = datadir.join(MNEMONIC_FILE);
	let mnemonic = if let Some(mnemonic_str) = fs::read_to_string(&mnemonic_path).ok() {
		bip39::Mnemonic::from_str(&mnemonic_str).unwrap()
	} else {
		let mnemonic = bip39::Mnemonic::generate(12).unwrap();
		fs::write(mnemonic_path, mnemonic.to_string()).unwrap();
		mnemonic
	};

	let seed = mnemonic.to_seed("");
	let master_xpriv = bip32::Xpriv::new_master(config.network, &seed).unwrap();

	let cosigner = Cosigner::new(master_xpriv, server);

	Ok((cosigner, mnemonic))
}


#[tokio::main]
pub async fn main() -> anyhow::Result<()> {
	let cli = Cli::parse();

	let datadir = PathBuf::from_str(&cli.datadir).unwrap();

	let (cosigner, mnemonic) = create_or_load_cosigner(&datadir, &cli.config).await?;

	match cli.command {
		Command::Start => {
			todo!("start cosigning rounds");
		}
		Command::PrintPubkey => {
			println!("{}", cosigner.auth_pubkey());
		}
		Command::PrintMnemonic => {
			println!("{}", mnemonic);
		}
	};

	Ok(())
}
