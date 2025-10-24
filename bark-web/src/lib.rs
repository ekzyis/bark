pub mod api;
pub mod config;
pub mod models;

pub mod lightning;

use std::sync::Arc;

use anyhow;
use axum::routing::{get, post};
use axum::Router;
use bark::{onchain::OnchainWallet, Wallet};
use tokio::sync::Mutex;
use tower_http::cors::CorsLayer;
use utoipa_swagger_ui::SwaggerUi;
use utoipa::OpenApi;

use crate::config::Config;
use bark::json::cli::{
	ArkInfo,
	Balance,
	Movement,
	Refresh,
	SendOnchain,
	Offboard
};
use bark::json::web::{
	ArkAddressResponse,
	BoardRequest,
	SendRequest,
	SendResponse,
	SendOnchainRequest,
	OffboardRequest,
	LightningInvoiceRequest,
	LightningStatusRequest,
	LightningClaimRequest,
	OnchainBalanceRequest,
	OnchainSendRequest,
	OnchainSendManyRequest,
	OnchainDrainRequest,
	OnchainUtxosRequest,
	OnchainTransactionsRequest,
	RefreshRequest,
	ExitStatusRequest,
	ExitListRequest,
	ExitStartRequest,
	ExitProgressRequest,
	ExitClaimRequest,
};
use bark::json::primitives::{WalletVtxoInfo, InvoiceInfo};

const CRATE_VERSION : &'static str = env!("CARGO_PKG_VERSION");

#[derive(OpenApi)]
#[openapi(
    paths(
		api::v1::ark_info,
		api::v1::address,
		api::v1::balance,
		api::v1::vtxos,
		api::v1::movements,
		api::v1::refresh,
		api::v1::board,
		api::v1::send,
		api::v1::send_onchain,
		api::v1::offboard,
		api::v1::lightning_invoice,
		api::v1::lightning_status,
		api::v1::lightning_invoices,
		api::v1::lightning_claim,
		api::v1::onchain_balance,
		api::v1::onchain_address,
		api::v1::onchain_send,
		api::v1::onchain_send_many,
		api::v1::onchain_drain,
		api::v1::onchain_utxos,
		api::v1::onchain_transactions,
		api::v1::exit_status,
		api::v1::exit_list,
		api::v1::exit_start,
		api::v1::exit_progress,
		api::v1::exit_claim,
	),
    components(schemas(ArkInfo, ArkAddressResponse, Balance, WalletVtxoInfo, Movement, Refresh, RefreshRequest, BoardRequest, SendRequest, SendResponse, SendOnchainRequest, OffboardRequest, SendOnchain, Offboard, LightningInvoiceRequest, LightningStatusRequest, LightningClaimRequest, InvoiceInfo, OnchainBalanceRequest, OnchainSendRequest, OnchainSendManyRequest, OnchainDrainRequest, OnchainUtxosRequest, OnchainTransactionsRequest, ExitStatusRequest, ExitListRequest, ExitStartRequest, ExitProgressRequest, ExitClaimRequest)),
    tags(
        (name = "barkd", description = "Barkd API endpoints")
    ),
    info(
        title = "Barkd API",
        version = CRATE_VERSION,
        description = "A simple REST API for Barkd"
    )
)]

pub struct ApiDoc;

#[derive(Clone)]
pub struct BarkWebState {
    wallet: Arc<Mutex<Wallet>>,
    onchain: Arc<Mutex<OnchainWallet>>,
}

pub async fn serve(cfg: &Config, wallet: Arc<Mutex<Wallet>>, onchain: Arc<Mutex<OnchainWallet>>) -> anyhow::Result<()> {
	let state = BarkWebState { wallet, onchain };

    // Build our application with routes
    let app = Router::new()
		.route("/api/v1/ark-info", get(api::v1::ark_info))
		.route("/api/v1/address", get(api::v1::address))
		.route("/api/v1/balance", get(api::v1::balance))
		.route("/api/v1/vtxos", get(api::v1::vtxos))
		.route("/api/v1/movements", get(api::v1::movements))
		.route("/api/v1/refresh", post(api::v1::refresh))
		.route("/api/v1/board", post(api::v1::board))
		.route("/api/v1/send", post(api::v1::send))
		.route("/api/v1/send-onchain", post(api::v1::send_onchain))
		.route("/api/v1/offboard", post(api::v1::offboard))
		.route("/api/v1/lightning/invoice", post(api::v1::lightning_invoice))
		.route("/api/v1/lightning/status", post(api::v1::lightning_status))
		.route("/api/v1/lightning/invoices", get(api::v1::lightning_invoices))
		.route("/api/v1/lightning/claim", post(api::v1::lightning_claim))
		.route("/api/v1/onchain/balance", get(api::v1::onchain_balance))
		.route("/api/v1/onchain/address", get(api::v1::onchain_address))
		.route("/api/v1/onchain/send", post(api::v1::onchain_send))
		.route("/api/v1/onchain/send-many", post(api::v1::onchain_send_many))
		.route("/api/v1/onchain/drain", post(api::v1::onchain_drain))
		.route("/api/v1/onchain/utxos", get(api::v1::onchain_utxos))
		.route("/api/v1/onchain/transactions", get(api::v1::onchain_transactions))
		.route("/api/v1/exit/status", get(api::v1::exit_status))
		.route("/api/v1/exit/list", get(api::v1::exit_list))
		.route("/api/v1/exit/start", post(api::v1::exit_start))
		.route("/api/v1/exit/progress", post(api::v1::exit_progress))
		.route("/api/v1/exit/claim", post(api::v1::exit_claim))
        .merge(SwaggerUi::new("/swagger-ui").url("/api-docs/openapi.json", ApiDoc::openapi()))
        .layer(CorsLayer::permissive())
        .with_state(state)
        .fallback(api::v1::not_found);

	// Run the server
	let socket_addr = cfg.socket_addr();
	tracing::info!("Server running on http://{}", socket_addr);


	let listener = tokio::net::TcpListener::bind(socket_addr).await.expect("Failed to bind to address");
	axum::serve(listener, app).await.expect("Failed to serve");
	Ok(())
}
