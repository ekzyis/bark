use bark_web::serve;
use bark_web::config::Config;

#[tokio::main]
async fn main() -> anyhow::Result<()>{
	configure_tracing();

	let cfg = Config::default();
	serve(&cfg).await?;
	Ok(())
}

/// Configures the tracing for the applicatoin
pub fn configure_tracing() {
	// Ensures all logs of trace or higher are printed to the console
	let subscriber = tracing_subscriber::fmt::Subscriber::builder()
		.with_max_level(tracing::Level::TRACE)
		.finish();
	tracing::subscriber::set_global_default(subscriber).expect("Failed to set tracing subscriber");
}