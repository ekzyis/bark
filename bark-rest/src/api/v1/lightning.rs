use std::str::FromStr;

use axum::extract::{Query, State};
use axum::routing::{get, post};
use axum::{debug_handler, Json, Router};
use bark::lightning_utils::{pay_invoice, pay_lnaddr, pay_offer};
use bitcoin::Amount;
use anyhow::Context;
use utoipa::OpenApi;

use ark::lightning::Offer;
use bark::lightning_invoice::Bolt11Invoice;
use bark::lnurllib::lightning_address::LightningAddress;

use crate::error::{self, HandlerResult, badarg, not_found};
use crate::RestServer;

#[derive(OpenApi)]
#[openapi(
	paths(
		generate_lightning_invoice,
		get_lightning_invoice,
		lightning_invoices,
		lightning_pay,
	),
	components(schemas(
		bark_json::web::LightningInvoiceRequest,
		bark_json::cli::InvoiceInfo,
		bark_json::web::LightningStatusRequest,
		bark_json::web::LightningStatusResponse,
		bark_json::cli::LightningReceiveInfo,
		bark_json::web::LightningPayRequest,
		bark_json::web::LightningPayResponse,
	)),
	tags((name = "lightning", description = "Lightning-related endpoints"))
)]
pub struct LightningApiDoc;

pub fn router() -> Router<RestServer> {
	Router::new()
		.route("/receives/invoice", post(generate_lightning_invoice))
		.route("/receives/invoice", get(get_lightning_invoice))
		.route("/receives/invoices", get(lightning_invoices))
		.route("/pay", post(lightning_pay))
}

#[utoipa::path(
	post,
	path = "/receives/invoice",
	request_body = bark_json::web::LightningInvoiceRequest,
	responses(
		(status = 200, description = "Returns the created invoice", body = bark_json::cli::InvoiceInfo),
		(status = 500, description = "Internal server error", body = error::InternalServerError)
	),
	description = "Generates a new lightning invoice with the given amount",
	tag = "lightning"
)]
#[debug_handler]
pub async fn generate_lightning_invoice(
	State(state): State<RestServer>,
	Json(params): Json<bark_json::web::LightningInvoiceRequest>,
) -> HandlerResult<Json<bark_json::cli::InvoiceInfo>> {
	let amount = Amount::from_sat(params.amount_sat);
	let invoice = state.wallet.bolt11_invoice(amount).await
		.context("Failed to create invoice")?;

	Ok(axum::Json(bark_json::cli::InvoiceInfo {
		invoice: invoice.to_string(),
	}))
}

#[utoipa::path(
	get,
	path = "/receives/invoice",
	params(
		("filter" = Option<String>, Query, description = "Payment hash or invoice string"),
		("preimage" = Option<String>, Query, description = "Filter by preimage")
	),
	responses(
		(status = 200, description = "Returns the lightning receive status", body = bark_json::web::LightningStatusResponse),
		(status = 500, description = "Internal server error", body = error::InternalServerError)
	),
	description = "Returns the status of a lightning receive for the provided filter",
	tag = "lightning"
)]
#[debug_handler]
pub async fn get_lightning_invoice(
	State(state): State<RestServer>,
	Query(params): Query<bark_json::web::LightningStatusRequest>,
) -> HandlerResult<Json<bark_json::web::LightningStatusResponse>> {
	let payment_hash = match (params.filter, params.preimage) {
		(Some(filter), None) => {
			if let Ok(h) = ark::lightning::PaymentHash::from_str(&filter) {
				h
			} else if let Ok(i) = Bolt11Invoice::from_str(&filter) {
				i.into()
			} else {
				badarg!("filter is not valid payment hash nor invoice");
			}
		},
		(None, Some(p)) => {
			ark::lightning::PaymentHash::from_str(&p)
				.context("Invalid preimage")?
		},
		(None, None) => badarg!("need to provide a filter"),
		(Some(_), Some(_)) => badarg!("cannot provide both filter and preimage"),
	};

	if let Some(status) = state.wallet.lightning_receive_status(payment_hash)
		.context("Failed to get lightning receive status")? {

		Ok(axum::Json(bark_json::web::LightningStatusResponse {
			payment_hash: status.payment_hash,
			payment_preimage: status.payment_preimage,
			invoice: status.invoice,
			preimage_revealed_at: status.preimage_revealed_at.map(|t| {
				chrono::DateTime::from_timestamp_secs(t as i64)
					.expect("timestamp is valid")
			}),
		}))
	} else {
		not_found!([payment_hash], "No invoice found");
	}
}

#[utoipa::path(
	get,
	path = "/receives/invoices",
	responses(
		(status = 200, description = "Returns all lightning invoices", body = Vec<bark_json::cli::LightningReceiveInfo>),
		(status = 500, description = "Internal server error", body = error::InternalServerError)
	),
	description = "Returns all the current pending lightning invoices",
	tag = "lightning"
)]
#[debug_handler]
pub async fn lightning_invoices(
	State(state): State<RestServer>,
) -> HandlerResult<Json<Vec<bark_json::cli::LightningReceiveInfo>>> {
	let mut receives = state.wallet.pending_lightning_receives()
		.context("Failed to get lightning receives")?;
	// receives are ordered from newest to oldest, so we reverse them so last terminal item is newest
	receives.reverse();

	let receives = receives.into_iter()
		.map(bark_json::cli::LightningReceiveInfo::from).collect::<Vec<_>>();

	Ok(axum::Json(receives))
}

#[utoipa::path(
	post,
	path = "/pay",
	request_body = bark_json::web::LightningPayRequest,
	responses(
		(status = 200, description = "Returns payment result", body = bark_json::web::LightningPayResponse),
		(status = 400, description = "The provided destination is not a valid \
			bolt11 invoice, bolt12 offer or lightning address", body = error::BadRequestError),
		(status = 500, description = "Internal server error", body = error::InternalServerError)
	),
	description = "Sends a payment to the given lightning destination",
	tag = "lightning"
)]
#[debug_handler]
pub async fn lightning_pay(
	State(state): State<RestServer>,
	Json(params): Json<bark_json::web::LightningPayRequest>,
) -> HandlerResult<Json<bark_json::web::LightningPayResponse>> {
	let amount = params.amount_sat.map(|a| Amount::from_sat(a));
	let no_sync = true;

	let preimage = if let Ok(invoice) = Bolt11Invoice::from_str(&params.destination) {
		pay_invoice(invoice, amount, params.comment, no_sync, &state.wallet).await?
	} else if let Ok(offer) = Offer::from_str(&params.destination) {
		pay_offer(offer, amount, params.comment, no_sync, &state.wallet).await?
	} else if let Ok(lnaddr) = LightningAddress::from_str(&params.destination) {
		pay_lnaddr(lnaddr, amount, params.comment, no_sync, &state.wallet).await?
	} else {
		badarg!("argument is not a valid bolt11 invoice, bolt12 offer or lightning address");
	};

	Ok(axum::Json(bark_json::web::LightningPayResponse {
		message: "Payment sent successfully".to_string(),
		preimage: Some(preimage),
	}))
}
