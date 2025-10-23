pub mod api;
pub mod config;
pub mod models;

use anyhow;
use axum::{
    routing::{get, post, put, delete},
    Router,
};
use tower_http::cors::CorsLayer;
use utoipa_swagger_ui::SwaggerUi;
use utoipa::OpenApi;

use crate::config::Config;
use crate::models::PingResponse;

#[derive(OpenApi)]
#[openapi(
    paths(
		api::v1::ping,
	),
    components(schemas(PingResponse)),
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


pub async fn serve(cfg: &Config) -> anyhow::Result<()> {
    // Build our application with routes
    let app = Router::new()
		.route("/api/v1/ping", get(api::v1::ping))
        .merge(SwaggerUi::new("/swagger-ui").url("/api-docs/openapi.json", ApiDoc::openapi()))
        .layer(CorsLayer::permissive());

    // Run the server
	let socket_addr = cfg.socket_addr();
    tracing::info!("Server running on http://{}", socket_addr);
    

    let listener = tokio::net::TcpListener::bind(socket_addr).await.expect("Failed to bind to address");
    axum::serve(listener, app).await.expect("Failed to serve");
	Ok(())
}