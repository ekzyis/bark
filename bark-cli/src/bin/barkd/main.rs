use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use bark_web::serve;
use bark_web::config::Config;
use tokio::sync::Mutex;

use crate::wallet::open_wallet;

mod wallet;

#[tokio::main]
async fn main() -> anyhow::Result<()>{
	configure_tracing();

	let cfg = Config::default();

	let datadir = PathBuf::from_str("./test/barkd-sig").unwrap();

	let (mut wallet, mut onchain) = open_wallet(&datadir).await?;

	serve(&cfg, Arc::new(Mutex::new(wallet)), Arc::new(Mutex::new(onchain))).await?;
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