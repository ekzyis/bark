use serde::{Serialize, Deserialize};
use utoipa::ToSchema;

/// Ping response
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PingResponse {
    /// Message returned by ping endpoint
    pub message: String,
}

