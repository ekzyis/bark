pub mod wallet;

use ark::lightning::Offer;
use axum::http::StatusCode;
use axum::{extract::{Query, State}, Json, response::IntoResponse};
use axum::debug_handler;
use bark::json::cli::{ArkInfo, Balance, Board, ExitTransactionStatus, Movement, Offboard, Refresh, SendOnchain};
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
	LightningStatusResponse,
	LightningClaimResponse,
	TransactionInfo,
	RefreshRequest,
	ExitStatusRequest,
	ExitListRequest,
	ExitStartRequest,
	ExitProgressRequest,
	ExitClaimRequest
};
use bark::json::primitives::{WalletVtxoInfo, RecipientInfo, InvoiceInfo};
use bark::json::{ExitClaimResponse, ExitStartResponse, InputInfo, InputScriptInfo, OutputInfo, OutputScriptInfo};
use bark::lightning_invoice::Bolt11Invoice;
use bark::lnurllib::lightning_address::LightningAddress;
use bark::UtxoInfo;
use bitcoin::Amount;
use bitcoin_ext::FeeRateExt;
use serde::{Deserialize};
use anyhow::Context;
use tracing::{info, warn};
use std::str::FromStr;

use crate::{lightning, BarkWebState};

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

#[utoipa::path(
    post,
    path = "/api/v1/lightning/invoice",
    request_body = LightningInvoiceRequest,
    responses(
        (status = 200, description = "Returns the created invoice", body = InvoiceInfo),
        (status = 400, description = "Bad request - invalid parameters"),
        (status = 500, description = "Internal server error")
    ),
    tag = "lightning"
)]
#[debug_handler]
pub async fn lightning_invoice(
    State(state): State<BarkWebState>,
    Json(params): Json<LightningInvoiceRequest>,
) -> HandlerResult<Json<InvoiceInfo>> {
    let wallet_lock = state.wallet.lock().await;

    let amount = Amount::from_sat(params.amount_sat);
    let invoice = wallet_lock.bolt11_invoice(amount).await
        .context("Failed to create invoice")?;

    Ok(axum::Json(InvoiceInfo {
        invoice: invoice.to_string(),
    }))
}

#[utoipa::path(
    post,
    path = "/api/v1/lightning/status",
    request_body = LightningStatusRequest,
    responses(
        (status = 200, description = "Returns the lightning receive status"),
        (status = 400, description = "Bad request - invalid parameters"),
        (status = 500, description = "Internal server error")
    ),
    tag = "lightning"
)]
#[debug_handler]
pub async fn lightning_status(
    State(state): State<BarkWebState>,
    Json(params): Json<LightningStatusRequest>,
) -> HandlerResult<Json<LightningStatusResponse>> {
    let wallet_lock = state.wallet.lock().await;

    wallet_lock.sync().await;

    let payment_hash = match (params.filter, params.preimage) {
        (Some(filter), None) => {
            if let Ok(h) = ark::lightning::PaymentHash::from_str(&filter) {
                h
            } else if let Ok(i) = Bolt11Invoice::from_str(&filter) {
                i.into()
            } else {
                return Err(anyhow::anyhow!("filter is not valid payment hash nor invoice").into());
            }
        },
        (None, Some(p)) => {
            ark::lightning::PaymentHash::from_str(&p)
                .context("Invalid preimage")?
        },
        (None, None) => return Err(anyhow::anyhow!("need to provide a filter").into()),
        (Some(_), Some(_)) => return Err(anyhow::anyhow!("cannot provide both filter and preimage").into()),
    };

    if let Some(status) = wallet_lock.lightning_receive_status(payment_hash)
        .context("Failed to get lightning receive status")? {

        Ok(axum::Json(LightningStatusResponse {
            payment_hash: status.payment_hash,
            payment_preimage: status.payment_preimage,
            invoice: status.invoice,
            preimage_revealed_at: status.preimage_revealed_at,
        }))
    } else {
		return Err(anyhow::anyhow!("No invoice found").into());
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/lightning/invoices",
    responses(
        (status = 200, description = "Returns all lightning invoices"),
        (status = 500, description = "Internal server error")
    ),
    tag = "lightning"
)]
#[debug_handler]
pub async fn lightning_invoices(
    State(state): State<BarkWebState>,
) -> HandlerResult<Json<serde_json::Value>> {
    let wallet_lock = state.wallet.lock().await;

    let mut receives = wallet_lock.lightning_receives()
        .context("Failed to get lightning receives")?;
    // receives are ordered from newest to oldest, so we reverse them so last terminal item is newest
    receives.reverse();

    let result = serde_json::to_value(receives)
        .context("Failed to serialize lightning receives")?;

    Ok(axum::Json(result))
}

#[utoipa::path(
    post,
    path = "/api/v1/lightning/claim",
    request_body = LightningClaimRequest,
    responses(
        (status = 200, description = "Returns claim result"),
        (status = 400, description = "Bad request - invalid parameters"),
        (status = 500, description = "Internal server error")
    ),
    tag = "lightning"
)]
#[debug_handler]
pub async fn lightning_claim(
    State(state): State<BarkWebState>,
    Json(params): Json<LightningClaimRequest>,
) -> HandlerResult<Json<LightningClaimResponse>> {
    let wallet_lock = state.wallet.lock().await;

    wallet_lock.sync().await;

    if let Some(payment) = params.payment {
        let payment_hash = match ark::lightning::PaymentHash::from_str(&payment) {
            Ok(h) => h,
            Err(_) => match Bolt11Invoice::from_str(&payment) {
                Ok(i) => i.into(),
                Err(_) => return Err(anyhow::anyhow!("invalid invoice or payment hash").into()),
            }
        };

        wallet_lock.check_and_claim_ln_receive(payment_hash, params.wait.unwrap_or(false)).await
            .context("Failed to claim payment")?;
    } else {
        info!("no invoice provided, trying to claim all open invoices");
        wallet_lock.check_and_claim_all_open_ln_receives(params.wait.unwrap_or(false)).await
            .context("Failed to claim all open invoices")?;
    }

	Ok(axum::Json(LightningClaimResponse {
		message: "Claim successful".to_string(),
	}))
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
        (status = 200, description = "Returns the onchain UTXOs", body = bark::json::cli::onchain::Utxos),
        (status = 500, description = "Internal server error")
    ),
    tag = "onchain"
)]
#[debug_handler]
pub async fn onchain_utxos(
    State(state): State<BarkWebState>,
    Query(params): Query<OnchainUtxosRequest>,
) -> HandlerResult<Json<bark::json::cli::onchain::Utxos>> {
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
		.collect::<bark::json::cli::onchain::Utxos>();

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

    let fee_rate = params.fee_rate.map(bitcoin::FeeRate::from_sat_per_kvb_ceil);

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

// 404 handler for unmatched routes
pub async fn not_found() -> (axum::http::StatusCode, Json<ErrorResponse>) {
    let error_response = ErrorResponse {
        error: "Route not found".to_string(),
    };
    (axum::http::StatusCode::NOT_FOUND, Json(error_response))
}

