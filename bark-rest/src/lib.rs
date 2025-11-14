pub mod api;
pub mod config;
pub mod error;
mod websocket;

pub use crate::config::Config;


use std::sync::Arc;

use anyhow;
use axum::routing::get;
use bark::daemon::DaemonNotification;
use log::warn;
use tokio::sync::RwLock;
use tower_http::cors::CorsLayer;
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;
use utoipa_swagger_ui::SwaggerUi;

use bark::Wallet;
use bark::onchain::OnchainWallet;



const CRATE_VERSION : &'static str = env!("CARGO_PKG_VERSION");

#[derive(OpenApi)]
#[openapi(
	paths(
		ping,
	),
	nest(
		(path = "/api/v1/board", api = api::v1::board::BoardApiDoc),
		(path = "/api/v1/exit", api = api::v1::exit::ExitApiDoc),
		(path = "/api/v1/lightning", api = api::v1::lightning::LightningApiDoc),
		(path = "/api/v1/onchain", api = api::v1::onchain::OnchainApiDoc),
		(path = "/api/v1/wallet", api = api::v1::wallet::WalletApiDoc),
		(path = "/api/v1/bitcoin", api = api::v1::bitcoin::BitcoinApiDoc),
	),
	info(
		title = "Barkd API",
		version = CRATE_VERSION,
		description = "A simple REST API for Barkd"
	)
)]
pub struct ApiDoc;

/// A server that serves a REST API for the bark [Wallet]
pub struct RestServer {
	shutdown_rx: tokio::sync::watch::Receiver<()>,
	notification_rx: tokio::sync::broadcast::Receiver<DaemonNotification>,

	config: Config,
	wallet: Arc<Wallet>,
	onchain: Arc<RwLock<OnchainWallet>>,
}

impl Clone for RestServer {
	fn clone(&self) -> Self {
		Self {
			shutdown_rx: self.shutdown_rx.clone(),
			notification_rx: self.notification_rx.resubscribe(),
			config: self.config.clone(),
			wallet: self.wallet.clone(),
			onchain: self.onchain.clone(),
		}
	}
}

impl RestServer {
	/// Create a new [RestServer] for the given bark [Wallet] and [OnchainWallet]
	pub fn new(
		shutdown_rx: tokio::sync::watch::Receiver<()>,
		notification_rx: tokio::sync::broadcast::Receiver<DaemonNotification>,
		config: Config,
		wallet: Arc<Wallet>,
		onchain: Arc<RwLock<OnchainWallet>>,
	) -> Self {
		Self { shutdown_rx, notification_rx, config, wallet, onchain }
	}

	/// Serve the REST server
	///
	/// This function blocks while the API is being served.
	pub async fn serve(self: RestServer) -> anyhow::Result<()> {
		let mut shutdown_rx = self.shutdown_rx.clone();
		let (router, api) = OpenApiRouter::with_openapi(ApiDoc::openapi())
			.split_for_parts();

		let socket_addr = self.config.socket_addr();

		// Build our application with routes
		let router = router
			.route("/ping", get(ping))
			.route("/ws", get(websocket::handler))
			.nest("/api/v1", api::v1::router())
			.merge(SwaggerUi::new("/swagger-ui").url("/api-docs/openapi.json", api.clone()))
			.layer(CorsLayer::permissive())
			.with_state(self)
			.fallback(error::not_found);

		// Run the server
		tracing::info!("Server running on http://{}", socket_addr);
		log::info!("Server running on http://{}", socket_addr);

		let listener = tokio::net::TcpListener::bind(socket_addr).await.expect("Failed to bind to address");
		tokio::select! {
			res = axum::serve(listener, router.into_make_service()) => {
				return Err(anyhow::anyhow!("Unexpected server finish: {:?}", res))
			},
			_ = shutdown_rx.changed() => {
				warn!("Shutdown signal received! Shutting down server...");
				return Ok(());
			},
		}
	}
}

#[utoipa::path(
	get,
	path = "/ping",
	responses(
		(status = 200, description = "Returns pong")
	)
)]
pub async fn ping() -> &'static str { "pong" }