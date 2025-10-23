pub mod wallet;

use axum::Json;

use crate::models::PingResponse;

/// Ping handler to check API health
#[utoipa::path(
    get,
    path = "/api/v1/ping",
    responses(
        (status = 200, description = "API is healthy", body = PingResponse)
    ),
    tag = "health"
)]
pub async fn ping() -> Json<PingResponse> {
    axum::Json(PingResponse {
        message: "pong".to_string(),
    })
}
