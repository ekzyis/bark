pub mod api;
pub mod config;
pub mod models;

pub mod lightning;

use std::sync::Arc;

use anyhow;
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
	LightningPayRequest,
	LightningPayResponse,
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
		api::v1::wallet::ark_info,
		api::v1::wallet::address,
		api::v1::wallet::balance,
		api::v1::wallet::vtxos,
		api::v1::wallet::movements,
		api::v1::wallet::refresh,
		api::v1::board::board,
		api::v1::board::send,
		api::v1::board::send_onchain,
		api::v1::board::offboard,
		api::v1::lightning::lightning_invoice,
		api::v1::lightning::lightning_status,
		api::v1::lightning::lightning_invoices,
		api::v1::lightning::lightning_claim,
		api::v1::lightning::lightning_pay,
		api::v1::onchain::onchain_balance,
		api::v1::onchain::onchain_address,
		api::v1::onchain::onchain_send,
		api::v1::onchain::onchain_send_many,
		api::v1::onchain::onchain_drain,
		api::v1::onchain::onchain_utxos,
		api::v1::onchain::onchain_transactions,
		api::v1::exit::exit_status,
		api::v1::exit::exit_list,
		api::v1::exit::exit_start,
		api::v1::exit::exit_progress,
		api::v1::exit::exit_claim,
	),
    components(schemas(ArkInfo, ArkAddressResponse, Balance, WalletVtxoInfo, Movement, Refresh, RefreshRequest, BoardRequest, SendRequest, SendResponse, SendOnchainRequest, OffboardRequest, SendOnchain, Offboard, LightningInvoiceRequest, LightningStatusRequest, LightningClaimRequest, LightningPayRequest, LightningPayResponse, InvoiceInfo, OnchainBalanceRequest, OnchainSendRequest, OnchainSendManyRequest, OnchainDrainRequest, OnchainUtxosRequest, OnchainTransactionsRequest, ExitStatusRequest, ExitListRequest, ExitStartRequest, ExitProgressRequest, ExitClaimRequest)),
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
        .nest("/api/v1", api::v1::router())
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
