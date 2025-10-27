use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use bitcoin::bip32;

use anyhow::bail;
use anyhow::Context;
use clap::Parser;
use log::info;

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
	info!("Using cosigner datadir at {}", datadir.display());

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
		info!("Loading mnemonic from {}", &mnemonic_path.display());
		bip39::Mnemonic::from_str(&mnemonic_str).unwrap()
	} else {
		info!("No mnemonic file found at {}, creating new cosignerd mnemonic", &mnemonic_path.display());
		let mnemonic = bip39::Mnemonic::generate(12).unwrap();
		fs::write(mnemonic_path, mnemonic.to_string()).unwrap();
		mnemonic
	};

	let seed = mnemonic.to_seed("");
	let master_xpriv = bip32::Xpriv::new_master(config.network, &seed).unwrap();

	let cosigner = Cosigner::new(master_xpriv, server);

	Ok((cosigner, mnemonic))
}

struct SplitLogger {
	log1: env_logger::Logger,
	log2: env_logger::Logger,
}

impl SplitLogger {
	fn init(log1: env_logger::Logger, log2: env_logger::Logger) {
		log::set_boxed_logger(Box::new(SplitLogger {
			log1: log1,
			log2: log2,
		})).expect("error initializing split logger");
	}
}

impl log::Log for SplitLogger {
	fn enabled(&self, m: &log::Metadata) -> bool {
	    self.log1.enabled(m) || self.log2.enabled(m)
	}

	fn flush(&self) {
	    self.log1.flush();
		self.log2.flush();
	}

	fn log(&self, rec: &log::Record) {
		self.log1.log(rec);
		self.log2.log(rec);
	}
}

fn init_logging(datadir: &Path) {
	let env = env_logger::Env::new().filter("BARK_LOG");

	let terminal = {
		let mut logger = env_logger::Builder::new();

		// We first set the default and then let the env_logger
		// env overwrite it.
		logger.filter_level(log::LevelFilter::Info);

		logger.parse_env(env)
			.format(move |out, rec| {
				let now = chrono::Local::now();
				let ts = now.format("%Y-%m-%d %H:%M:%S.%3f");
				let lvl = rec.level();
				let msg = rec.args();
				writeln!(out, "[{ts} {lvl: >5}] {msg}")
			})
			.target(env_logger::Target::Stderr);
		Some(logger)
	};

	let logfile = if datadir.exists() {
		let path = datadir.join("debug.log");
		if let Ok(mut file) = std::fs::File::options().append(true).open(path) {
			// try write a newline into the file to separate commands
			let _ = file.write_all("\n\n".as_bytes());
			let mut logger = env_logger::Builder::new();
			logger
				.filter_level(log::LevelFilter::Trace)
				.format_timestamp_millis()
				.format_module_path(true)
				.format_file(true)
				.format_line_number(true)
				.target(env_logger::Target::Pipe(Box::new(file)));
			Some(logger)
		} else {
			None
		}
	} else {
		None
	};

	match (terminal, logfile) {
		(Some(mut l1), Some(mut l2)) => SplitLogger::init(l1.build(), l2.build()),
		(Some(mut l), None) => l.init(),
		(None, Some(mut l)) => l.init(),
		(None, None) => {},
	}
}


#[tokio::main]
pub async fn main() -> anyhow::Result<()> {
	let cli = Cli::parse();

	let datadir = PathBuf::from_str(&cli.datadir).unwrap();
	init_logging(&datadir);

	let (cosigner, mnemonic) = create_or_load_cosigner(&datadir, &cli.config).await?;

	match cli.command {
		Command::Start => {
			todo!("start cosigning rounds");
		}
		Command::PrintPubkey => {
			info!("{}", cosigner.auth_pubkey());
		}
		Command::PrintMnemonic => {
			info!("{}", mnemonic);
		}
	};

	Ok(())
}
