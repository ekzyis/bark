use axum::{
    extract::State,
    routing::{get, post},
    Json, Router,
};
use axum::debug_handler;
use bark::json::web::{
    LightningInvoiceRequest,
    LightningStatusRequest,
    LightningClaimRequest,
    LightningPayRequest,
    LightningStatusResponse,
    LightningClaimResponse,
    LightningPayResponse,
};
use bark::json::primitives::InvoiceInfo;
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
        .route("/invoices", get(lightning_invoices))
        .route("/invoice", post(lightning_invoice))
        .route("/status", post(lightning_status))
        .route("/claim", post(lightning_claim))
        .route("/pay", post(lightning_pay))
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
    post,
    path = "/api/v1/lightning/pay",
    request_body = LightningPayRequest,
    responses(
        (status = 200, description = "Returns payment result"),
        (status = 400, description = "Bad request - invalid destination or amount"),
        (status = 500, description = "Internal server error")
    ),
    tag = "lightning"
)]
#[debug_handler]
pub async fn lightning_pay(
    State(state): State<BarkWebState>,
    Json(params): Json<LightningPayRequest>,
) -> HandlerResult<Json<LightningPayResponse>> {
    let mut wallet_lock = state.wallet.lock().await;

    let amount = params.amount_sat.map(|a| Amount::from_sat(a));

    if !params.no_sync.unwrap_or(false) {
        info!("Syncing wallet...");
        wallet_lock.sync().await;
    }

	let preimage = if let Ok(invoice) = Bolt11Invoice::from_str(&params.destination) {
		lightning::pay_invoice(invoice, amount, &mut *wallet_lock).await?
	} else if let Ok(offer) = Offer::from_str(&params.destination) {
		lightning::pay_offer(offer, amount, &mut *wallet_lock).await?
	} else if let Ok(lnaddr) = LightningAddress::from_str(&params.destination) {
		lightning::pay_lnaddr(lnaddr, amount, params.comment.as_ref().map(|c| c.as_str()), &mut *wallet_lock).await?
	} else {
		return Err(anyhow::anyhow!("argument is not a valid bolt11 invoice, bolt12 offer or lightning address").into());
	};

    Ok(axum::Json(LightningPayResponse {
        message: "Payment sent successfully".to_string(),
		preimage: Some(preimage),
    }))
}
