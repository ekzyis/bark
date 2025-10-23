pub mod api;
pub mod config;
pub mod models;

use std::sync::Arc;

use anyhow;
use axum::{routing::get, Router};
use bark::Wallet;
use tokio::sync::Mutex;
use tower_http::cors::CorsLayer;
use utoipa_swagger_ui::SwaggerUi;
use utoipa::OpenApi;

use crate::config::Config;
use bark::json::cli::ArkInfo;

#[derive(OpenApi)]
#[openapi(
    paths(
		api::v1::ark_info,
	),
    components(schemas(ArkInfo)),
    tags(
        (name = "barkd", description = "Barkd API endpoints")
    ),
    info(
        title = "Barkd API",
        version = "1.0.0",
        description = "A simple REST API for Barkd"
    )
)]

pub struct ApiDoc;

#[derive(Clone)]
pub struct BarkWebState {
    wallet: Arc<Mutex<Wallet>>,
}

pub async fn serve(cfg: &Config, wallet: Arc<Mutex<Wallet>>) -> anyhow::Result<()> {
	let state = BarkWebState { wallet };

    // Build our application with routes
    let app = Router::new()
		.route("/api/v1/ark-info", get(api::v1::ark_info))
        .merge(SwaggerUi::new("/swagger-ui").url("/api-docs/openapi.json", ApiDoc::openapi()))
        .layer(CorsLayer::permissive())
        .with_state(state);

    // Run the server
	let socket_addr = cfg.socket_addr();
    tracing::info!("Server running on http://{}", socket_addr);


    let listener = tokio::net::TcpListener::bind(socket_addr).await.expect("Failed to bind to address");
    axum::serve(listener, app).await.expect("Failed to serve");
	Ok(())
}