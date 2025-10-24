pub mod wallet;

use axum::http::StatusCode;
use axum::{extract::{Query, State}, Json, response::IntoResponse};
use axum::debug_handler;
use bark::json::cli::{ArkInfo, Balance, Movement};
use bark::json::primitives::{WalletVtxoInfo, RecipientInfo};
use serde::Deserialize;
use anyhow::Context;

use crate::BarkWebState;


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

// 404 handler for unmatched routes
pub async fn not_found() -> (axum::http::StatusCode, Json<ErrorResponse>) {
    let error_response = ErrorResponse {
        error: "Route not found".to_string(),
    };
    (axum::http::StatusCode::NOT_FOUND, Json(error_response))
}

