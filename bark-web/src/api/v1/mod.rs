pub mod wallet;

use ark::lightning::Offer;
use axum::http::StatusCode;
use axum::{extract::{Query, State}, Json, response::IntoResponse};
use axum::debug_handler;
use bark::json::cli::{ArkInfo, Balance, Movement, Refresh, Board, SendOnchain, Offboard};
use bark::json::primitives::{WalletVtxoInfo, RecipientInfo};
use bark::lightning_invoice::Bolt11Invoice;
use bark::lnurllib::lightning_address::LightningAddress;
use bitcoin::Amount;
use serde::Deserialize;
use anyhow::Context;
use tracing::info;
use std::str::FromStr;

use crate::{lightning, BarkWebState};


/// ----------------------------------- TO move to bark json

#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct ArkAddressResponse {
    #[schema(value_type = String)]
    pub address: String,
}

/// -----------------------------------

// Custom error response type
#[derive(serde::Serialize)]
pub struct ErrorResponse {
    pub error: String,
}

// Custom error type that wraps anyhow::Error
#[derive(Debug)]
pub struct AnyhowError(anyhow::Error);

impl From<anyhow::Error> for AnyhowError {
    fn from(err: anyhow::Error) -> Self {
        AnyhowError(err)
    }
}

impl IntoResponse for AnyhowError {
    fn into_response(self) -> axum::response::Response {
        let error_response = ErrorResponse {
            error: self.0.to_string(),
        };
        (StatusCode::INTERNAL_SERVER_ERROR, Json(error_response)).into_response()
    }
}

// Convenience type alias for handlers that return anyhow::Result
pub type HandlerResult<T> = Result<T, AnyhowError>;

#[utoipa::path(
    get,
    path = "/api/v1/ark-info",
    responses(
        (status = 200, description = "Returns the Ark info", body = ArkInfo),
        (status = 404, description = "No ark info found"),
        (status = 500, description = "Internal server error")
    ),
    tag = "ark"
)]
#[debug_handler]
pub async fn ark_info(State(state): State<BarkWebState>) -> HandlerResult<Json<ArkInfo>> {
    let wallet_lock = state.wallet.lock().await;
    let ark_info = wallet_lock.ark_info()
        .ok_or_else(|| anyhow::anyhow!("No ark info found"))?;

    Ok(axum::Json(ark_info.into()))
}

#[derive(Deserialize)]
pub struct AddressQuery {
    index: Option<u32>,
}

#[utoipa::path(
    get,
    path = "/api/v1/address",
    params(
        ("index" = Option<u32>, Query, description = "Optional index for the address. If not provided, generates a new address.")
    ),
    responses(
        (status = 200, description = "Returns the Ark address", body = ArkAddressResponse),
        (status = 500, description = "Internal server error")
    ),
    tag = "address"
)]
#[debug_handler]
pub async fn address(
    State(state): State<BarkWebState>,
    Query(params): Query<AddressQuery>,
) -> HandlerResult<Json<ArkAddressResponse>> {
    let wallet_lock = state.wallet.lock().await;

    let ark_address = match params.index {
        Some(index) => {
            wallet_lock.peak_address(index)
                .with_context(|| format!("Failed to get address at index {}", index))?
        },
        None => {
            wallet_lock.new_address()
                .context("Failed to generate new address")?
        }
    };

    Ok(axum::Json(ArkAddressResponse {
        address: ark_address.to_string(),
    }))
}

#[utoipa::path(
    get,
    path = "/api/v1/balance",
    responses(
        (status = 200, description = "Returns the wallet balance", body = Balance),
        (status = 500, description = "Internal server error")
    ),
    tag = "balance"
)]
#[debug_handler]
pub async fn balance(State(state): State<BarkWebState>) -> HandlerResult<Json<Balance>> {
    let wallet_lock = state.wallet.lock().await;
    let balance = wallet_lock.balance()
        .context("Failed to get wallet balance")?;

    Ok(axum::Json(Balance {
        spendable: balance.spendable,
        pending_in_round: balance.pending_in_round,
        pending_lightning_send: balance.pending_lightning_send,
        pending_exit: balance.pending_exit,
        pending_board: balance.pending_board,
    }))
}

#[derive(Deserialize)]
pub struct VtxosQuery {
    /// Return all VTXOs regardless of their state (including spent ones)
    all: Option<bool>,
}

#[utoipa::path(
    get,
    path = "/api/v1/vtxos",
    params(
        ("all" = Option<bool>, Query, description = "Return all VTXOs regardless of their state. If not provided, returns only non-spent VTXOs.")
    ),
    responses(
        (status = 200, description = "Returns the wallet VTXOs", body = Vec<WalletVtxoInfo>),
        (status = 500, description = "Internal server error")
    ),
    tag = "vtxos"
)]
#[debug_handler]
pub async fn vtxos(
    State(state): State<BarkWebState>,
    Query(params): Query<VtxosQuery>,
) -> HandlerResult<Json<Vec<WalletVtxoInfo>>> {
    let wallet_lock = state.wallet.lock().await;

    let wallet_vtxos = if params.all.unwrap_or(false) {
        wallet_lock.all_vtxos()
            .context("Failed to get all VTXOs")?
    } else {
        wallet_lock.vtxos()
            .context("Failed to get VTXOs")?
    };

    let vtxo_infos = wallet_vtxos.iter().map(|vtxo| {
        WalletVtxoInfo {
            vtxo: vtxo.vtxo.clone().into(),
            state: vtxo.state.as_kind().as_str().to_string(),
        }
    }).collect::<Vec<_>>();

    Ok(axum::Json(vtxo_infos))
}

#[utoipa::path(
    get,
    path = "/api/v1/movements",
    responses(
        (status = 200, description = "Returns the wallet movements", body = Vec<Movement>),
        (status = 500, description = "Internal server error")
    ),
    tag = "movements"
)]
#[debug_handler]
pub async fn movements(State(state): State<BarkWebState>) -> HandlerResult<Json<Vec<Movement>>> {
    let wallet_lock = state.wallet.lock().await;

    let movements = wallet_lock.movements()
        .context("Failed to get movements")?;

    let json_movements: Vec<Movement> = movements.iter().map(|movement| {
        Movement {
            id: movement.id,
            fees: movement.fees,
            spends: movement.spends.clone().into_iter().map(|v| v.into()).collect(),
            receives: movement.receives.clone().into_iter().map(|v| v.into()).collect(),
            recipients: movement.recipients.iter().map(|r| RecipientInfo {
                recipient: r.recipient.clone(),
                amount: r.amount,
            }).collect(),
            created_at: movement.created_at.to_string(),
        }
    }).collect::<Vec<_>>();

    Ok(axum::Json(json_movements))
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct RefreshRequest {
    /// List of VTXO IDs to refresh
    vtxos: Option<Vec<String>>,
    /// Refresh VTXOs that expire within this amount of blocks
    threshold_blocks: Option<u32>,
    /// Refresh VTXOs that expire within this number of hours
    threshold_hours: Option<u32>,
    /// Force refresh all VTXOs regardless of expiry height
    all: Option<bool>,
}

#[utoipa::path(
    post,
    path = "/api/v1/refresh",
    request_body = RefreshRequest,
    responses(
        (status = 200, description = "Returns the refresh result", body = Refresh),
        (status = 400, description = "Bad request - exactly one parameter must be provided"),
        (status = 500, description = "Internal server error")
    ),
    tag = "refresh"
)]
#[debug_handler]
pub async fn refresh(
    State(state): State<BarkWebState>,
    Json(params): Json<RefreshRequest>,
) -> HandlerResult<Json<Refresh>> {
    let wallet_lock = state.wallet.lock().await;

    // Determine which VTXOs to refresh (same logic as CLI)
    let vtxos = if let Some(vtxo_ids) = params.vtxos {
		if vtxo_ids.is_empty() {
			return Err(anyhow::anyhow!("No VTXO IDs provided").into());
		}

        // Specific VTXO IDs
        let vtxos = vtxo_ids.iter()
            .map(|s| {
                let id = ark::VtxoId::from_str(s)?;
                Ok(wallet_lock.get_vtxo_by_id(id)?)
            })
            .collect::<anyhow::Result<Vec<_>>>()
            .context("Invalid vtxo_id")?;
        vtxos
    } else if let Some(threshold_blocks) = params.threshold_blocks {
        // Threshold in blocks
        wallet_lock.get_expiring_vtxos(threshold_blocks).await
            .context("Failed to get expiring VTXOs")?
    } else if let Some(threshold_hours) = params.threshold_hours {
        // Threshold in hours (convert to blocks: 1 hour = 6 blocks)
        wallet_lock.get_expiring_vtxos(threshold_hours * 6).await
            .context("Failed to get expiring VTXOs")?
    } else if params.all.unwrap_or(false) {
        // All spendable VTXOs
        wallet_lock.spendable_vtxos()
            .context("Failed to get spendable VTXOs")?
    } else {
		return Err(anyhow::anyhow!("Exactly one parameter must be provided: vtxos, threshold_blocks, threshold_hours, or all").into());
    };

    let vtxo_ids = vtxos.into_iter().map(|v| v.id()).collect::<Vec<_>>();

    // Refresh the VTXOs
    let round_id = wallet_lock.refresh_vtxos(vtxo_ids).await
        .context("Failed to refresh VTXOs")?;

    let refresh_output = Refresh {
        participate_round: round_id.is_some(),
        round: round_id,
    };

    Ok(axum::Json(refresh_output))
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct BoardRequest {
    /// Amount of on-chain funds to board (in satoshis)
    amount_sat: Option<u64>,
    /// Whether to board all funds in the on-chain wallet
    all: Option<bool>,
}

#[utoipa::path(
    post,
    path = "/api/v1/board",
    request_body = BoardRequest,
    responses(
        (status = 200, description = "Returns the board result", body = Board),
        (status = 400, description = "Bad request - exactly one parameter must be provided"),
        (status = 501, description = "Not implemented - board requires onchain wallet integration"),
        (status = 500, description = "Internal server error")
    ),
    tag = "board"
)]
#[debug_handler]
pub async fn board(
    State(state): State<BarkWebState>,
    Json(params): Json<BoardRequest>,
) -> HandlerResult<Json<Board>> {
	let wallet_lock = state.wallet.lock().await;
	let mut onchain_lock = state.onchain.lock().await;

	let board = match (params.amount_sat, params.all) {
		(Some(a), None) => {
			wallet_lock.board_amount(&mut *onchain_lock, Amount::from_sat(a)).await?
		},
		(None, Some(true)) => {
			wallet_lock.board_all(&mut *onchain_lock).await?
		},
		_ => return Err(anyhow::anyhow!("please provide either an amount or --all").into()),
	};

	Ok(axum::Json(board))
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct SendRequest {
    /// The destination can be an Ark address, a BOLT11-invoice, LNURL or a lightning address
    destination: String,
    /// The amount to send (in satoshis). Optional for bolt11 invoices
    amount_sat: Option<u64>,
	/// An optional comment, only supported when paying to lightning addresses
	comment: Option<String>,
}

#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct SendResponse {
    /// Success message
    message: String,
}

#[utoipa::path(
    post,
    path = "/api/v1/send",
    request_body = SendRequest,
    responses(
        (status = 200, description = "Returns the send result", body = SendResponse),
        (status = 400, description = "Bad request - invalid destination or missing amount"),
        (status = 500, description = "Internal server error")
    ),
    tag = "send"
)]
#[debug_handler]
pub async fn send(
    State(state): State<BarkWebState>,
    Json(params): Json<SendRequest>,
) -> HandlerResult<Json<SendResponse>> {
	let mut wallet_lock = state.wallet.lock().await;

	let amount = params.amount_sat.map(|a| Amount::from_sat(a));

	if let Ok(addr) = ark::Address::from_str(&params.destination) {
		let amount = amount.context("amount missing")?;

		info!("Sending arkoor payment of {} to address {}", amount, addr);
		wallet_lock.send_arkoor_payment(&addr, amount).await?;
	} else if let Ok(inv) = Bolt11Invoice::from_str(&params.destination) {
		lightning::pay_invoice(inv, amount, &mut *wallet_lock).await?;
	} else if let Ok(offer) = Offer::from_str(&params.destination) {
		lightning::pay_offer(offer, amount, &mut *wallet_lock).await?;
	} else if let Ok(addr) = LightningAddress::from_str(&params.destination) {
		lightning::pay_lnaddr(addr, amount, params.comment.as_ref().map(|c| c.as_str()), &mut *wallet_lock).await?;
	} else {
		return Err(anyhow::anyhow!("Argument is not a valid destination. Supported are: \
			VTXO pubkeys, bolt11 invoices, bolt12 offers and lightning addresses",
		).into());
	}

	Ok(axum::Json(SendResponse {
		message: "Payment sent successfully".to_string(),
	}))
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct SendOnchainRequest {
    /// The destination Bitcoin address
    destination: String,
    /// The amount to send (in satoshis)
    amount_sat: u64,
}

#[utoipa::path(
    post,
    path = "/api/v1/send-onchain",
    request_body = SendOnchainRequest,
    responses(
        (status = 200, description = "Returns the send onchain result", body = SendOnchain),
        (status = 400, description = "Bad request - invalid destination or amount"),
        (status = 500, description = "Internal server error")
    ),
    tag = "send-onchain"
)]
#[debug_handler]
pub async fn send_onchain(
    State(state): State<BarkWebState>,
    Json(params): Json<SendOnchainRequest>,
) -> HandlerResult<Json<SendOnchain>> {
    let wallet_lock = state.wallet.lock().await;
	wallet_lock.sync().await;

    let addr = bitcoin::Address::from_str(&params.destination)
        .context("Invalid destination address")?
        .require_network(wallet_lock.properties()?.network)
        .context("Address is not valid for configured network")?;

    let amount = Amount::from_sat(params.amount_sat);

    info!("Sending on-chain payment of {} to {} through round...", amount, addr);
    let result = wallet_lock.send_round_onchain_payment(addr, amount).await
        .context("Failed to send onchain payment")?;

    Ok(axum::Json(result))
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct OffboardRequest {
    /// Optional Bitcoin address to send to. If not provided, uses the onchain wallet's address
    address: Option<String>,
    /// List of VTXO IDs to offboard
    vtxos: Option<Vec<String>>,
    /// Whether to offboard all funds
    all: Option<bool>,
}

#[utoipa::path(
    post,
    path = "/api/v1/offboard",
    request_body = OffboardRequest,
    responses(
        (status = 200, description = "Returns the offboard result", body = Offboard),
        (status = 400, description = "Bad request - exactly one of vtxos or all must be provided"),
        (status = 500, description = "Internal server error")
    ),
    tag = "offboard"
)]
#[debug_handler]
pub async fn offboard(
    State(state): State<BarkWebState>,
    Json(params): Json<OffboardRequest>,
) -> HandlerResult<Json<Offboard>> {
    let mut wallet_lock = state.wallet.lock().await;
    let mut onchain_lock = state.onchain.lock().await;
	wallet_lock.sync().await;

    // Determine destination address
    let address = if let Some(addr_str) = params.address {
        bitcoin::Address::from_str(&addr_str)
            .context("Invalid address")?
            .require_network(wallet_lock.properties()?.network)
            .context("Address is not valid for configured network")?
    } else {
        onchain_lock.address()
            .context("Failed to get onchain wallet address")?
    };

	let result = match (params.vtxos, params.all) {
		(Some(vtxo_ids), None) => {
			if vtxo_ids.is_empty() {
				return Err(anyhow::anyhow!("No VTXO IDs provided").into());
			}

			let vtxos = vtxo_ids.iter()
				.map(|s| {
					let id = ark::VtxoId::from_str(s)?;
					Ok(id)
				})
				.collect::<anyhow::Result<Vec<_>>>()
				.context("Invalid vtxo_id")?;

			info!("Offboarding {} vtxos...", vtxos.len());
			wallet_lock.offboard_vtxos(vtxos, address).await
				.context("Failed to offboard VTXOs")?
		},
		(None, Some(true)) => {
        	info!("Offboarding all off-chain funds...");
			wallet_lock.offboard_all(address).await
				.context("Failed to offboard all funds")?
		},
		_ => return Err(anyhow::anyhow!("Either vtxos or all argument must be provided to offboard").into()),
	};

    Ok(axum::Json(result))
}

// 404 handler for unmatched routes
pub async fn not_found() -> (axum::http::StatusCode, Json<ErrorResponse>) {
    let error_response = ErrorResponse {
        error: "Route not found".to_string(),
    };
    (axum::http::StatusCode::NOT_FOUND, Json(error_response))
}

