use axum::{
    extract::{Query, State},
    routing::{get, post},
    Json, Router,
};
use axum::debug_handler;
use bark::{json::web::{
    OnchainBalanceRequest,
    OnchainDrainRequest,
    OnchainSendManyRequest,
    OnchainSendRequest,
    OnchainTransactionsRequest,
    OnchainUtxosRequest,
    TransactionInfo,
}, UtxoInfo};
use bark::json::{InputInfo, InputScriptInfo, OutputInfo, OutputScriptInfo};
use bitcoin::Amount;
use anyhow::Context;
use tracing::{info, warn};
use std::str::FromStr;

use crate::{BarkWebState};
use super::HandlerResult;

pub fn router() -> Router<BarkWebState> {
    Router::new()
        .route("/balance", get(onchain_balance))
        .route("/address", get(onchain_address))
        .route("/send", post(onchain_send))
        .route("/send-many", post(onchain_send_many))
        .route("/drain", post(onchain_drain))
        .route("/utxos", get(onchain_utxos))
        .route("/transactions", get(onchain_transactions))
}

#[utoipa::path(
    get,
    path = "/api/v1/onchain/balance",
    params(
        ("no_sync" = Option<bool>, Query, description = "Skip syncing before computing balance")
    ),
    responses(
        (status = 200, description = "Returns the onchain balance", body = bark::json::cli::onchain::OnchainBalance),
        (status = 500, description = "Internal server error")
    ),
    tag = "onchain"
)]
#[debug_handler]
pub async fn onchain_balance(
    State(state): State<BarkWebState>,
    Query(params): Query<OnchainBalanceRequest>,
) -> HandlerResult<Json<bark::json::cli::onchain::OnchainBalance>> {
    let wallet_lock = state.wallet.lock().await;
    let mut onchain_lock = state.onchain.lock().await;

    if !params.no_sync.unwrap_or(false) {
        info!("Syncing wallet...");
        if let Err(e) = onchain_lock.sync(&wallet_lock.chain).await {
            warn!("Onchain sync error: {}", e);
        }
    }

    let balance = onchain_lock.balance();
    let onchain_balance = bark::json::cli::onchain::OnchainBalance {
        total: balance.total(),
        trusted_spendable: balance.trusted_spendable(),
        immature: balance.immature,
        trusted_pending: balance.trusted_pending,
        untrusted_pending: balance.untrusted_pending,
        confirmed: balance.confirmed,
    };

    Ok(axum::Json(onchain_balance))
}

#[utoipa::path(
    get,
    path = "/api/v1/onchain/address",
    responses(
        (status = 200, description = "Returns the onchain address", body = bark::json::cli::onchain::Address),
        (status = 500, description = "Internal server error")
    ),
    tag = "onchain"
)]
#[debug_handler]
pub async fn onchain_address(
    State(state): State<BarkWebState>,
) -> HandlerResult<Json<bark::json::cli::onchain::Address>> {
    let mut onchain_lock = state.onchain.lock().await;

    let address = onchain_lock.address()
        .context("Wallet failed to generate address")?;

    Ok(axum::Json(bark::json::cli::onchain::Address {
        address: address.into_unchecked()
    }))
}

#[utoipa::path(
    post,
    path = "/api/v1/onchain/send",
    request_body = OnchainSendRequest,
    responses(
        (status = 200, description = "Returns the send result", body = bark::json::cli::onchain::Send),
        (status = 400, description = "Bad request - invalid destination or amount"),
        (status = 500, description = "Internal server error")
    ),
    tag = "onchain"
)]
#[debug_handler]
pub async fn onchain_send(
    State(state): State<BarkWebState>,
    Json(params): Json<OnchainSendRequest>,
) -> HandlerResult<Json<bark::json::cli::onchain::Send>> {
    let wallet_lock = state.wallet.lock().await;
    let mut onchain_lock = state.onchain.lock().await;

    let net = wallet_lock.properties()?.network;
    let addr = bitcoin::Address::from_str(&params.destination)
        .context("Invalid destination address")?
        .require_network(net)
        .context("Address is not valid for configured network")?;

    if !params.no_sync.unwrap_or(false) {
        info!("Syncing wallet...");
        if let Err(e) = onchain_lock.sync(&wallet_lock.chain).await {
            warn!("Sync error: {}", e);
        }
    }

    let fee_rate = wallet_lock.chain.fee_rates().await.regular;
    let amount = Amount::from_sat(params.amount_sat);
    let txid = onchain_lock.send(&wallet_lock.chain, addr, amount, fee_rate).await
        .context("Failed to send onchain payment")?;

    Ok(axum::Json(bark::json::cli::onchain::Send { txid }))
}

#[utoipa::path(
    post,
    path = "/api/v1/onchain/send-many",
    request_body = OnchainSendManyRequest,
    responses(
        (status = 200, description = "Returns the send result", body = bark::json::cli::onchain::Send),
        (status = 400, description = "Bad request - invalid destinations"),
        (status = 500, description = "Internal server error")
    ),
    tag = "onchain"
)]
#[debug_handler]
pub async fn onchain_send_many(
    State(state): State<BarkWebState>,
    Json(params): Json<OnchainSendManyRequest>,
) -> HandlerResult<Json<bark::json::cli::onchain::Send>> {
    let wallet_lock = state.wallet.lock().await;
    let mut onchain_lock = state.onchain.lock().await;

    let net = wallet_lock.properties()?.network;
    let outputs = params.destinations
        .iter()
        .map(|dest| -> anyhow::Result<(bitcoin::Address, Amount)> {
            let mut parts = dest.splitn(2, ':');
            let addr = {
                let s = parts.next()
                    .context("invalid destination format, expected address:amount")?;
                bitcoin::Address::from_str(s)?.require_network(net)
                    .context("invalid address")?
            };
            let amount = {
                let s = parts.next()
                    .context("invalid destination format, expected address:amount")?;
                Amount::from_str(s)
                    .context("invalid amount")?
            };
            Ok((addr, amount))
        })
        .collect::<Result<Vec<_>, _>>()
        .context("Failed to parse destinations")?;

    info!("Attempting to send the following:");
    for (address, amount) in &outputs {
        info!("{} to {}", amount, address);
    }

    if !params.immediate.unwrap_or(false) {
        info!("Will continue after 10 seconds...");
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
    }

    if !params.no_sync.unwrap_or(false) {
        info!("Syncing wallet...");
        if let Err(e) = onchain_lock.sync(&wallet_lock.chain).await {
            warn!("Sync error: {}", e);
        }
    }

    let fee_rate = wallet_lock.chain.fee_rates().await.regular;
    let txid = onchain_lock.send_many(&wallet_lock.chain, outputs, fee_rate).await
        .context("Failed to send many onchain payments")?;

    Ok(axum::Json(bark::json::cli::onchain::Send { txid }))
}

#[utoipa::path(
    post,
    path = "/api/v1/onchain/drain",
    request_body = OnchainDrainRequest,
    responses(
        (status = 200, description = "Returns the drain result", body = bark::json::cli::onchain::Send),
        (status = 400, description = "Bad request - invalid destination"),
        (status = 500, description = "Internal server error")
    ),
    tag = "onchain"
)]
#[debug_handler]
pub async fn onchain_drain(
    State(state): State<BarkWebState>,
    Json(params): Json<OnchainDrainRequest>,
) -> HandlerResult<Json<bark::json::cli::onchain::Send>> {
    let wallet_lock = state.wallet.lock().await;
    let mut onchain_lock = state.onchain.lock().await;

    let net = wallet_lock.properties()?.network;
    let addr = bitcoin::Address::from_str(&params.destination)
        .context("Invalid destination address")?
        .require_network(net)
        .context("Address is not valid for configured network")?;

    if !params.no_sync.unwrap_or(false) {
        info!("Syncing wallet...");
        if let Err(e) = onchain_lock.sync(&wallet_lock.chain).await {
            warn!("Sync error: {}", e);
        }
    }

    let fee_rate = wallet_lock.chain.fee_rates().await.regular;
    let txid = onchain_lock.drain(&wallet_lock.chain, addr, fee_rate).await
        .context("Failed to drain onchain wallet")?;

    Ok(axum::Json(bark::json::cli::onchain::Send { txid }))
}

#[utoipa::path(
    get,
    path = "/api/v1/onchain/utxos",
    params(
        ("no_sync" = Option<bool>, Query, description = "Skip syncing before fetching UTXOs")
    ),
    responses(
        (status = 200, description = "Returns the onchain UTXOs", body = Vec<bark::json::primitives::UtxoInfo>),
        (status = 500, description = "Internal server error")
    ),
    tag = "onchain"
)]
#[debug_handler]
pub async fn onchain_utxos(
    State(state): State<BarkWebState>,
    Query(params): Query<OnchainUtxosRequest>,
) -> HandlerResult<Json<Vec<bark::json::primitives::UtxoInfo>>> {
    let wallet_lock = state.wallet.lock().await;
    let mut onchain_lock = state.onchain.lock().await;

    if !params.no_sync.unwrap_or(false) {
        info!("Syncing wallet...");
        if let Err(e) = onchain_lock.sync(&wallet_lock.chain).await {
            warn!("Sync error: {}", e);
        }
    }

	let utxos = onchain_lock.utxos()
		.into_iter()
		.map(UtxoInfo::from)
		.collect::<Vec<_>>();

    Ok(axum::Json(utxos))
}

#[utoipa::path(
    get,
    path = "/api/v1/onchain/transactions",
    params(
        ("no_sync" = Option<bool>, Query, description = "Skip syncing before fetching transactions")
    ),
    responses(
        (status = 200, description = "Returns the onchain transactions"),
        (status = 500, description = "Internal server error")
    ),
    tag = "onchain"
)]
#[debug_handler]
pub async fn onchain_transactions(
    State(state): State<BarkWebState>,
    Query(params): Query<OnchainTransactionsRequest>,
    // TODO: hal's TransactionInfo does implement utoipa::ToSchema, replace it
) -> HandlerResult<Json<Vec<TransactionInfo>>> {
    let wallet_lock = state.wallet.lock().await;
    let mut onchain_lock = state.onchain.lock().await;

    if !params.no_sync.unwrap_or(false) {
        info!("Syncing wallet...");
        if let Err(e) = onchain_lock.sync(&wallet_lock.chain).await {
            warn!("Sync error: {}", e);
        }
    }

    let mut transactions = onchain_lock.list_transactions();
    // transactions are ordered from newest to oldest, so we reverse them so last terminal item is newest
    transactions.reverse();

    Ok(axum::Json(transactions.into_iter().map(|tx| TransactionInfo {
        txid: tx.txid,
        wtxid: tx.wtxid,
        size: tx.size,
        weight: tx.weight,
        vsize: tx.vsize,
        version: tx.version,
        locktime: tx.locktime,
        inputs: tx.inputs.map(|i| i.into_iter().map(|i| InputInfo {
            prevout: i.prevout,
            txid: i.txid,
            vout: i.vout,
            script_sig: i.script_sig.map(|s| InputScriptInfo {
                hex: s.hex.map(|h| h.bytes().to_vec()),
                asm: s.asm,
            }),
            sequence: i.sequence,
            witness: i.witness.map(|w| w.into_iter().map(|w| w.bytes().to_vec()).collect()),
        }).collect()),
        outputs: tx.outputs.map(|o| o.into_iter().map(|o| OutputInfo {
            value: o.value,
            script_pub_key: o.script_pub_key.map(|s| OutputScriptInfo {
                hex: s.hex.map(|h| h.bytes().to_vec()),
                asm: s.asm,
                type_: s.type_,
                address: s.address.map(|a| a.into_unchecked()),
            }),
        }).collect()),
        total_output_value: tx.total_output_value,
    }).collect()))
}
