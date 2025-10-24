use axum::{
    extract::State,
    routing::post,
    Json, Router,
};
use axum::debug_handler;
use bark::json::web::{
    BoardRequest,
    SendRequest,
    SendResponse,
    SendOnchainRequest,
    OffboardRequest,
};
use bark::json::cli::{Board, SendOnchain, Offboard};
use bark::lightning_invoice::Bolt11Invoice;
use bark::lnurllib::lightning_address::LightningAddress;
use ark::lightning::Offer;
use bitcoin::Amount;
use anyhow::Context;
use tracing::info;
use std::str::FromStr;

use crate::{lightning, BarkWebState};
use super::HandlerResult;

pub fn router() -> Router<BarkWebState> {
    Router::new()
        .route("/board", post(board))
        .route("/send", post(send))
        .route("/send-onchain", post(send_onchain))
        .route("/offboard", post(offboard))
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
