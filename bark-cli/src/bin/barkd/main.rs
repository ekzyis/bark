use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use bark::daemon::run_daemon;
use clap::Parser;
use clap::builder::BoolishValueParser;
use tokio::sync::RwLock;

use bark_cli::log::init_logging;
use bark_cli::wallet::open_wallet;

use bark_rest::{Config, RestServer};


fn default_datadir() -> String {
	home::home_dir().or_else(|| {
		std::env::current_dir().ok()
	}).unwrap_or_else(|| {
		"./".into()
	}).join(".bark").display().to_string()
}

#[derive(Parser)]
#[command(name = "barkd", about = "Bark web daemon")]
struct Cli {
	/// Enable verbose logging
	#[arg(
		long,
		short = 'v',
		env = "BARK_VERBOSE",
		global = true,
		value_parser = BoolishValueParser::new(),
	)]
	verbose: bool,
	/// Disable all terminal logging
	#[arg(
		long,
		short = 'q',
		env = "BARK_QUIET",
		global = true,
		value_parser = BoolishValueParser::new(),
	)]
	quiet: bool,

	/// The datadir of the bark wallet
	#[arg(long, env = "BARKD_DATADIR", default_value_t = default_datadir())]
	datadir: String,
	/// The port to listen on
	#[arg(long, env = "BARKD_PORT")]
	port: Option<u16>,
	/// The host to listen on
	#[arg(long, env = "BARKD_HOST")]
	host: Option<String>,
}

impl Cli {
	fn to_config(&self) -> Config {
		let mut cfg = Config::default();
		if let Some(port) = &self.port {
			cfg.port = *port;
		}
		if let Some(host) = &self.host {
			cfg.host = host.parse().unwrap();
		}
		cfg
	}
}

#[tokio::main]
async fn main() -> anyhow::Result<()>{
	let cli = Cli::parse();

	let datadir = PathBuf::from_str(&cli.datadir).unwrap();

	configure_tracing();
	init_logging(cli.verbose, cli.quiet, &datadir);

	let (wallet, onchain) = open_wallet(&datadir).await?;
	let wallet = Arc::new(wallet);
	let onchain = Arc::new(RwLock::new(onchain));

	run_daemon(wallet.clone(), onchain.clone()).await?;

	let server = RestServer::new(cli.to_config(), wallet, onchain);

	server.serve().await?;

	Ok(())
}

/// Configures the tracing for the applicatoin
pub fn configure_tracing() {
	// Ensures all logs of trace or higher are printed to the console
	let subscriber = tracing_subscriber::fmt::Subscriber::builder()
		.with_env_filter("trace,h2=info,tower=info,tonic=info,hyper_util=info")
		.finish();
	tracing::subscriber::set_global_default(subscriber).expect("Failed to set tracing subscriber");
}
