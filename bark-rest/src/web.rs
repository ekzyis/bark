use std::path::PathBuf;

use axum::Json;
use axum::extract::State;
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use rust_embed::RustEmbed;
use serde::Serialize;

use crate::ServerState;
use crate::api;
use crate::auth::authed_router;

#[derive(RustEmbed)]
#[folder = "web-dist/"]
struct WebAssets;

const TOKEN_MARKER: &str = "<!--barkd-token-->";

const LOG_DOWNLOAD_NAME: &str = "barkd-debug.log";

#[derive(Clone)]
pub struct WebConfig {
	pub ark_server: String,
	pub chain_source: String,
	pub network: String,
	pub wallet_data_path: String,
	pub datadir: PathBuf,
}

#[derive(Serialize)]
struct WebRuntimeConfig {
	#[serde(rename = "arkServer")]
	ark_server: String,
	#[serde(rename = "chainSource")]
	chain_source: String,
	network: String,
	#[serde(rename = "walletDataPath")]
	wallet_data_path: String,
}

pub(crate) fn attach_web_routes(
	router: axum::Router<ServerState>,
	state: &ServerState,
) -> axum::Router<ServerState> {
	let authed = authed_router(
		state,
		axum::Router::new()
			.route("/api/config", get(config_handler))
			.route("/api/logs", get(logs_handler)),
	);

	router
		.merge(authed)
		.nest("/api/barkd/api/v1", api::v1::router(state))
		.nest("/barkd-ws/api/v1", api::v1::router(state))
		.fallback(spa_fallback)
}

async fn config_handler(State(state): State<ServerState>) -> Response {
	match state.web.as_ref() {
		Some(web) => Json(WebRuntimeConfig {
			ark_server: web.ark_server.clone(),
			chain_source: web.chain_source.clone(),
			network: web.network.clone(),
			wallet_data_path: web.wallet_data_path.clone(),
		})
		.into_response(),
		None => (StatusCode::NOT_FOUND, "web ui not configured").into_response(),
	}
}

async fn logs_handler(State(state): State<ServerState>) -> Response {
	let Some(web) = state.web.as_ref() else {
		return (StatusCode::NOT_FOUND, "web ui not configured").into_response();
	};

	let path = web.datadir.join("debug.log");
	match tokio::fs::File::open(&path).await {
		Ok(file) => {
			let stream = tokio_util::io::ReaderStream::new(file);
			(
				[
					(header::CONTENT_TYPE, "text/plain; charset=utf-8".to_string()),
					(
						header::CONTENT_DISPOSITION,
						format!("attachment; filename=\"{}\"", LOG_DOWNLOAD_NAME),
					),
				],
				axum::body::Body::from_stream(stream),
			)
				.into_response()
		},
		Err(_) => (StatusCode::NOT_FOUND, "log_unavailable").into_response(),
	}
}

async fn spa_fallback(State(state): State<ServerState>, uri: Uri) -> Response {
	let path = uri.path().trim_start_matches('/');

	if path.starts_with("api/") || path.starts_with("barkd-ws/") || path == "ping" {
		return (StatusCode::NOT_FOUND, "not found").into_response();
	}

	serve_asset(&state, path)
}

fn serve_asset(state: &ServerState, path: &str) -> Response {
	let path = if path.is_empty() { "index.html" } else { path };

	if path == "index.html" {
		return index_response(state);
	}

	match WebAssets::get(path) {
		Some(file) => {
			let mime = file.metadata.mimetype().to_string();
			let cache = if path.starts_with("assets/") {
				"public, max-age=31536000, immutable"
			} else {
				"no-cache"
			};
			(
				[
					(header::CONTENT_TYPE, mime),
					(header::CACHE_CONTROL, cache.to_string()),
				],
				file.data.into_owned(),
			)
				.into_response()
		},
		None if path.starts_with("assets/") => {
			(StatusCode::NOT_FOUND, "not found").into_response()
		},
		None => index_response(state),
	}
}

fn index_response(state: &ServerState) -> Response {
	let Some(file) = WebAssets::get("index.html") else {
		return (StatusCode::INTERNAL_SERVER_ERROR, "web ui not embedded").into_response();
	};

	let html = String::from_utf8_lossy(&file.data);
	let html = match state.auth_token() {
		Some(token) => html.replace(
			TOKEN_MARKER,
			&format!("<script>window.__BARKD__={{token:\"{}\"}}</script>", token.encode()),
		),
		None => html.into_owned(),
	};

	(
		[
			(header::CONTENT_TYPE, "text/html; charset=utf-8"),
			(header::CACHE_CONTROL, "no-store"),
		],
		html,
	)
		.into_response()
}
