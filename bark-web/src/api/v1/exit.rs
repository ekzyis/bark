use axum::{
    extract::{Query, State},
    routing::{get, post},
    Json, Router,
};
use axum::debug_handler;
use bark::json::web::{
    ExitStatusRequest,
    ExitListRequest,
    ExitStartRequest,
    ExitProgressRequest,
    ExitClaimRequest,
};
use bark::json::cli::{ExitTransactionStatus};
use bark::json::{ExitStartResponse, ExitClaimResponse};
use bitcoin_ext::FeeRateExt;
use anyhow::Context;
use tracing::{info, warn};
use std::str::FromStr;

use crate::{BarkWebState};
use super::HandlerResult;

pub fn router() -> Router<BarkWebState> {
    Router::new()
        .route("/status", get(exit_status))
        .route("/list", get(exit_list))
        .route("/start", post(exit_start))
        .route("/progress", post(exit_progress))
        .route("/claim", post(exit_claim))
}

#[utoipa::path(
    get,
    path = "/api/v1/exit/status",
    params(
        ("vtxo" = String, Query, description = "The VTXO to check the exit status of"),
        ("history" = Option<bool>, Query, description = "Whether to include the detailed history of the exit process"),
        ("transactions" = Option<bool>, Query, description = "Whether to include the exit transactions and their CPFP children")
    ),
    responses(
        (status = 200, description = "Returns the exit status"),
        (status = 404, description = "VTXO not found"),
        (status = 500, description = "Internal server error")
    ),
    tag = "exit"
)]
#[debug_handler]
pub async fn exit_status(
    State(state): State<BarkWebState>,
    Query(params): Query<ExitStatusRequest>,
) -> HandlerResult<Json<ExitTransactionStatus>> {
    let mut wallet_lock = state.wallet.lock().await;

    let vtxo_id = ark::VtxoId::from_str(&params.vtxo)
        .context("Invalid VTXO ID")?;

    let status = wallet_lock.exit.get_mut().get_exit_status(
        vtxo_id,
        params.history.unwrap_or(false),
        params.transactions.unwrap_or(false)
    ).await.context("Failed to get exit status")?;

    match status {
        None => Err(anyhow::anyhow!("VTXO not found: {}", vtxo_id).into()),
        Some(status) => Ok(axum::Json(status)),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/exit/list",
    params(
        ("history" = Option<bool>, Query, description = "Whether to include the detailed history of the exit process"),
        ("transactions" = Option<bool>, Query, description = "Whether to include the exit transactions and their CPFP children")
    ),
    responses(
        (status = 200, description = "Returns all exit statuses"),
        (status = 500, description = "Internal server error")
    ),
    tag = "exit"
)]
#[debug_handler]
pub async fn exit_list(
    State(state): State<BarkWebState>,
    Query(params): Query<ExitListRequest>,
) -> HandlerResult<Json<Vec<ExitTransactionStatus>>> {
    let mut wallet_lock = state.wallet.lock().await;

    let exit = wallet_lock.exit.get_mut();
    let mut statuses = Vec::with_capacity(exit.get_exit_vtxos().len());

    for e in exit.get_exit_vtxos() {
        statuses.push(exit.get_exit_status(
            e.id(),
            params.history.unwrap_or(false),
            params.transactions.unwrap_or(false)
        ).await.context("Failed to get exit status")?.unwrap());
    }

    Ok(axum::Json(statuses))
}

#[utoipa::path(
    post,
    path = "/api/v1/exit/start",
    request_body = ExitStartRequest,
    responses(
        (status = 200, description = "Exit started successfully"),
        (status = 400, description = "Bad request - no VTXOs specified"),
        (status = 500, description = "Internal server error")
    ),
    tag = "exit"
)]
#[debug_handler]
pub async fn exit_start(
    State(state): State<BarkWebState>,
    Json(params): Json<ExitStartRequest>,
) -> HandlerResult<Json<ExitStartResponse>> {
    let mut wallet_lock = state.wallet.lock().await;
    let mut onchain_lock = state.onchain.lock().await;

    if !params.all.unwrap_or(false) && params.vtxos.as_ref().map_or(true, |v| v.is_empty()) {
        return Err(anyhow::anyhow!("No exit to start. Use either the vtxos or all flag.").into());
    }

    info!("Starting onchain sync");
    if let Err(err) = onchain_lock.sync(&wallet_lock.chain).await {
        warn!("Failed to perform onchain sync: {}", err.to_string());
    }

    info!("Starting offchain sync");
    wallet_lock.sync().await;
    info!("Starting exit");

    if params.all.unwrap_or(false) {
        wallet_lock.exit.get_mut().start_exit_for_entire_wallet(&mut *onchain_lock).await
            .context("Failed to start exit for entire wallet")?;
    } else {
        let vtxo_ids = params.vtxos.unwrap_or_default()
            .into_iter()
            .map(|s| ark::VtxoId::from_str(&s).context("Invalid VTXO ID"))
            .collect::<anyhow::Result<Vec<_>>>()?;

        let filter = bark::vtxo_selection::VtxoFilter::new(&wallet_lock).include_many(vtxo_ids);

        let spendable = wallet_lock.spendable_vtxos_with(&filter)
            .context("Error parsing vtxos")?;
        let inround = wallet_lock.inround_vtxos_with(&filter)
            .context("Error parsing vtxos")?;

        let vtxos = spendable.into_iter().chain(inround)
            .map(|v| v.vtxo).collect::<Vec<_>>();

        wallet_lock.exit.get_mut().start_exit_for_vtxos(&vtxos, &mut *onchain_lock).await
            .context("Failed to start exit for VTXOs")?;
    }

    Ok(axum::Json(ExitStartResponse {
        message: "Exit started successfully".to_string(),
    }))
}

#[utoipa::path(
    post,
    path = "/api/v1/exit/progress",
    request_body = ExitProgressRequest,
    responses(
        (status = 200, description = "Returns the exit progress", body = bark::json::cli::ExitProgressResponse),
        (status = 500, description = "Internal server error")
    ),
    tag = "exit"
)]
#[debug_handler]
pub async fn exit_progress(
    State(state): State<BarkWebState>,
    Json(params): Json<ExitProgressRequest>,
) -> HandlerResult<Json<bark::json::cli::ExitProgressResponse>> {
    let mut wallet_lock = state.wallet.lock().await;
    let mut onchain_lock = state.onchain.lock().await;

    let fee_rate = params.fee_rate.map(|rate| bitcoin::FeeRate::from_sat_per_kvb_ceil(rate));

    let exit_status = if params.wait.unwrap_or(false) {
        loop {
            let exit_status = progress_exit_once(&mut wallet_lock, &mut onchain_lock, fee_rate).await?;
            if exit_status.done {
                break exit_status
            } else {
                info!("Sleeping for a minute, then will continue...");
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            }
        }
    } else {
        progress_exit_once(&mut wallet_lock, &mut onchain_lock, fee_rate).await?
    };

    Ok(axum::Json(exit_status))
}

async fn progress_exit_once(
    wallet: &mut bark::Wallet,
    onchain: &mut bark::onchain::OnchainWallet,
    fee_rate: Option<bitcoin::FeeRate>,
) -> anyhow::Result<bark::json::cli::ExitProgressResponse> {
    info!("Starting onchain sync");
    if let Err(error) = onchain.sync(&wallet.chain).await {
        warn!("Failed to perform onchain sync: {}", error)
    }
    info!("Wallet sync completed");
    info!("Start progressing exit");

    let exit = wallet.exit.get_mut();
    let result = exit.progress_exits(onchain, fee_rate).await
        .context("error making progress on exit process")?;

    let done = !exit.has_pending_exits();
    let claimable_height = exit.all_claimable_at_height().await;
    let exits = result.unwrap_or_default();

    Ok(bark::json::cli::ExitProgressResponse { done, claimable_height, exits })
}

#[utoipa::path(
    post,
    path = "/api/v1/exit/claim",
    request_body = ExitClaimRequest,
    responses(
        (status = 200, description = "Exit claimed successfully"),
        (status = 400, description = "Bad request - invalid parameters"),
        (status = 500, description = "Internal server error")
    ),
    tag = "exit"
)]
#[debug_handler]
pub async fn exit_claim(
    State(state): State<BarkWebState>,
    Json(params): Json<ExitClaimRequest>,
) -> HandlerResult<Json<ExitClaimResponse>> {
    let wallet_lock = state.wallet.lock().await;
    let mut onchain_lock = state.onchain.lock().await;

    if !params.no_sync.unwrap_or(false) {
        info!("Syncing wallet...");
        wallet_lock.sync().await;
        if let Err(e) = onchain_lock.sync(&wallet_lock.chain).await {
            warn!("Sync error: {}", e)
        }
    }

    let network = wallet_lock.properties()?.network;
    let address = bitcoin::Address::from_str(&params.destination)
        .context("Invalid destination address")?
        .require_network(network)
        .context("Address is not valid for configured network")?;

    let exit = wallet_lock.exit.read().await;
    let vtxos = match (params.vtxos, params.all.unwrap_or(false)) {
        (Some(vtxo_ids), false) => {
            let mut vtxo_ids = vtxo_ids.iter().map(|s| {
                ark::VtxoId::from_str(s).context("invalid vtxo id")
            }).collect::<anyhow::Result<std::collections::HashSet<_>>>()?;
            let vtxos = exit.list_claimable().into_iter()
                .filter(|v| vtxo_ids.remove(&v.id()))
                .collect::<Vec<_>>();
            for id in vtxo_ids {
                return Err(anyhow::anyhow!("Unspendable VTXO provided: {}", id).into());
            }
            vtxos
        },
        (None, true) => exit.list_claimable(),
        (None, false) => return Err(anyhow::anyhow!("Either vtxos or all must be specified").into()),
        (Some(_), true) => return Err(anyhow::anyhow!("Cannot specify both vtxos and all").into()),
    };

    let address_spk = address.script_pubkey();
    let psbt = exit.drain_exits(&vtxos, &wallet_lock, address, None).await
        .context("Failed to drain exits")?;
    let tx = psbt.extract_tx()
        .context("Failed to extract transaction")?;
    wallet_lock.chain.broadcast_tx(&tx).await
        .context("Failed to broadcast transaction")?;
    info!("Drain transaction broadcasted: {}", tx.compute_txid());

    // Commit the transaction to the wallet if the claim destination is ours
    if onchain_lock.is_mine(address_spk) {
        info!("Adding claim transaction to wallet: {}", tx.compute_txid());
        let timestamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .context("Failed to get current timestamp")?.as_secs();
        onchain_lock.apply_unconfirmed_txs([(tx, timestamp)]);
    }

    Ok(axum::Json(ExitClaimResponse {
        message: "Exit claimed successfully".to_string(),
    }))
}
