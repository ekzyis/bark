
use chrono::{DateTime, Local};
use log::trace;
use tokio_postgres::Row;

use ark::integration::{TokenStatus, TokenType};
use crate::filters;


#[derive(Debug, Clone)]
pub struct Integration {
	pub integration_id: i64,
	pub name: String,
	pub created_at: DateTime<Local>,
	pub updated_at: DateTime<Local>,
	pub deleted_at: Option<DateTime<Local>>,
}

impl From<Row> for Integration {
	fn from(row: Row) -> Self {
		Integration {
			integration_id: row.get("integration_id"),
			name: row.get("name"),
			created_at: row.get("created_at"),
			updated_at: row.get("updated_at"),
			deleted_at: row.get("deleted_at"),
		}
	}
}

#[derive(Debug, Clone)]
pub struct IntegrationApiKey {
	pub integration_api_key_id: i64,
	pub name: String,
	pub api_key: uuid::Uuid,
	pub filters: Option<filters::Filters>,
	pub integration_id: i64,
	pub created_at: DateTime<Local>,
	pub expires_at: DateTime<Local>,
	pub updated_at: DateTime<Local>,
	pub deleted_at: Option<DateTime<Local>>,
}

impl IntegrationApiKey {
	pub fn is_expired(&self) -> bool {
		self.expires_at < Local::now()
	}
}

impl From<Row> for IntegrationApiKey {
	fn from(row: Row) -> Self {
		let filters_str: Option<String> = row.get("filters");
		trace!("Integration API Key Filters: {:?}", filters_str);
		let filters: Option<filters::Filters> = filters_str
			.and_then(|s| serde_json::from_str(&s).ok());

		IntegrationApiKey {
			integration_api_key_id: row.get("integration_api_key_id"),
			name: row.get("name"),
			api_key: uuid::Uuid::try_from(row.get::<_, &str>("api_key")).unwrap(),
			filters,
			integration_id: row.get("integration_id"),
			created_at: row.get("created_at"),
			expires_at: row.get("expires_at"),
			updated_at: row.get("updated_at"),
			deleted_at: row.get("deleted_at"),
		}
	}
}

#[derive(Debug, Clone)]
pub struct IntegrationTokenConfig {
	pub integration_token_config_id: i64,
	pub token_type: TokenType,
	pub maximum_open_tokens: u32,
	pub active_seconds: Option<u32>,
	pub active_rounds: Option<u32>,
	pub integration_id: i64,
	pub created_at: DateTime<Local>,
	pub updated_at: DateTime<Local>,
	pub deleted_at: Option<DateTime<Local>>,
}

impl From<Row> for IntegrationTokenConfig {
	fn from(row: Row) -> Self {
		IntegrationTokenConfig {
			integration_token_config_id: row.get("integration_token_config_id"),
			token_type: row.get::<_, &str>("type").parse::<TokenType>().unwrap(),
			maximum_open_tokens: u32::try_from(row.get::<_, i32>("maximum_open_tokens")).unwrap(),
			active_seconds: row.get::<_, Option<i32>>("active_seconds").map(|s| s as u32),
			active_rounds: row.get::<_, Option<i32>>("active_rounds").map(|s| s as u32),
			integration_id: row.get("integration_id"),
			created_at: row.get("created_at"),
			updated_at: row.get("updated_at"),
			deleted_at: row.get("deleted_at"),
		}
	}
}

#[derive(Debug, Clone)]
pub struct IntegrationToken {
	pub integration_token_id: i64,
	pub token: String,
	pub token_type: TokenType,
	pub status: TokenStatus,
	pub filters: Option<filters::Filters>,
	pub integration_id: i64,
	pub created_at: DateTime<Local>,
	pub created_by_api_key_id: i64,
	pub expires_at: Option<DateTime<Local>>,
	pub expires_after_round: Option<i64>,
	pub updated_at: DateTime<Local>,
	pub updated_by_api_key_id: i64,
}

impl IntegrationToken {
	pub fn got_expired(&self, round_lifecyle_id: i64) -> bool {
		if self.status != TokenStatus::Unused {
			return false;
		}

		if let Some(expires_at) = self.expires_at {
			expires_at < Local::now()
		} else if let Some(expires_after) = self.expires_after_round {
			expires_after < round_lifecyle_id
		} else {
			false
		}
	}
}

impl From<Row> for IntegrationToken {
	fn from(row: Row) -> Self {
		let filters_str: Option<String> = row.get("filters");
		let filters: Option<filters::Filters> = filters_str
			.and_then(|s| serde_json::from_str(&s).ok());

		IntegrationToken {
			integration_token_id: row.get("integration_token_id"),
			token: row.get("token"),
			token_type: row.get::<_, &str>("type").parse::<TokenType>().unwrap(),
			status: row.get::<_, &str>("status").parse::<TokenStatus>().unwrap(),
			filters,
			integration_id: row.get("integration_id"),
			created_at: row.get("created_at"),
			created_by_api_key_id: row.get("created_by_api_key_id"),
			expires_at: row.get("expires_at"),
			expires_after_round: row.get("expires_after_round"),
			updated_at: row.get("updated_at"),
			updated_by_api_key_id: row.get("updated_by_api_key_id"),
		}
	}
}
