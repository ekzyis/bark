
use std::backtrace::Backtrace;
use std::path::PathBuf;
use std::process;

use anyhow::Context;
use bark_cosignerd::{Config, Daemon};
use clap::Parser;
use tracing::error;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// The full semver version to set, which includes the git commit hash
/// as the build suffix.
const FULL_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("GIT_HASH"));

#[derive(Parser)]
#[command(
	name = "bark-cosignerd",
	author = "Team Second <hello@second.tech>",
	version = FULL_VERSION,
	about = "Cosigner daemon for Ark rounds",
)]
struct Cli {
	/// Path to the configuration file
	#[arg(global = true, short = 'C', long)]
	config: Option<PathBuf>,

	#[command(subcommand)]
	command: Command,
}

#[derive(clap::Subcommand)]
enum Command {
	/// Start the cosigner daemon
	#[command()]
	Start,
}

#[tokio::main]
async fn main() {
	std::panic::set_hook(Box::new(|panic_info| {
		let backtrace = Backtrace::force_capture();
		eprintln!("Panic occurred: {}\n\nBacktrace:\n{}", panic_info, backtrace);
		error!(
			panic_info = %panic_info,
			backtrace = %backtrace,
			"Panic occurred"
		);
	}));

	if let Err(e) = inner_main().await {
		eprintln!("An error occurred: {}", e);
		eprintln!();
		eprintln!("{:#}", e);

		error!(
			error = %e,
			error_debug = ?e,
			"An error occurred"
		);

		process::exit(1);
	}
}

async fn inner_main() -> anyhow::Result<()> {
	init_tracing();

	let cli = Cli::parse();
	let cfg = Config::load(cli.config.as_ref().context("no config file path provided")?)
		.context("error loading config file")?;
	cfg.validate()?;

	match cli.command {
		Command::Start => {
			let mut daemon = Daemon::init(cfg).await?;
			daemon.run().await?;
		},
	}

	Ok(())
}

fn init_tracing() {
	let filter = EnvFilter::try_from_env("BARK_COSIGNERD_LOG")
		.unwrap_or_else(|_| EnvFilter::new("info,bark_cosignerd=debug,cosignerd_log=debug"));

	let _ = tracing_subscriber::registry()
		.with(filter)
		.with(
			json_subscriber::layer()
				.with_writer(std::io::stdout)
				.with_target(true)
				.with_file(true)
				.with_line_number(true)
				.flatten_event(true)
				.with_current_span(true)
				.with_span_list(true))
		.try_init();
}