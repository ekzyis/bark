pub mod wallet;

use axum::http::StatusCode;
use axum::{extract::State, Json};
use axum::debug_handler;
use bark::json::cli::ArkInfo;

use crate::models::PingResponse;
use crate::BarkWebState;

#[utoipa::path(
    get,
    path = "/api/v1/ark-info",
    responses(
        (status = 200, description = "Returns the Ark info", body = ArkInfo),
        (status = 404, description = "No ark info found")
    ),
    tag = "ark"
)]
#[debug_handler]
pub async fn ark_info(State(state): State<BarkWebState>) -> Result<Json<ArkInfo>, (StatusCode, String)> {
    let wallet_lock = state.wallet.lock().await;
    match wallet_lock.ark_info() {
        Some(ark_info) => Ok(axum::Json(ark_info.into())),
        None => Err((
            StatusCode::NOT_FOUND,
            "No ark info found".to_string(),
        )),
    }
}
