//! Structured log definitions emitted by `bark-cosignerd`.
//!
//! Mirrors the `server-log` crate: defines a `LogMsg` trait, `slog!` / `impl_slog!`
//! macros, and a `ParsedRecord` reader used by the integration test harness to
//! assert on specific daemon events without cross-crate dependencies.

#[macro_use] extern crate serde;

#[macro_use]
mod macros;
mod msgs;

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use serde::de::DeserializeOwned;
use serde::Serialize;

pub use crate::msgs::*;


/// Trait implemented by all bark-cosignerd structured log messages.
pub trait LogMsg: Sized + Send + fmt::Debug + Serialize + DeserializeOwned + 'static {
	const LOGID: &'static str;
	const LEVEL: tracing::Level;
	const MSG: &'static str;
}

#[derive(Debug)]
pub enum RecordParseError {
	WrongType,
	Json(serde_json::Error),
}

pub fn parse_record(record: &str) -> Result<ParsedRecord<'_>, RecordParseError> {
	Ok(serde_json::from_str(record).map_err(RecordParseError::Json)?)
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ParsedRecord<'a> {
	pub timestamp: chrono::DateTime<chrono::Local>,
	pub message: Cow<'a, str>,
	pub level: Cow<'a, str>,
	pub target: Option<&'a str>,
	pub filename: Option<&'a str>,
	pub line_number: Option<u32>,
	pub slog_id: Option<&'a str>,
	pub slog_data_json: Option<String>,
	pub span: Option<HashMap<String, serde_json::Value>>,
	#[serde(flatten)]
	pub extra: HashMap<String, serde_json::Value>,
}

impl ParsedRecord<'_> {
	/// Whether this is a structured log message
	pub fn is_slog(&self) -> bool {
		self.slog_id.is_some()
	}

	/// Check whether this log message if of the given structure log type.
	pub fn is<T: LogMsg>(&self) -> bool {
		self.slog_id.as_ref().unwrap_or(&"").to_string() == T::LOGID
	}

	/// Try to parse the log message into the given structured log type.
	pub fn try_as<T: LogMsg>(&self) -> Result<T, RecordParseError> {
		if !self.is::<T>() {
			return Err(RecordParseError::WrongType);
		}

		let json = self.slog_data_json.clone().unwrap_or("{}".to_string());
		Ok(serde_json::from_str(&json).map_err(RecordParseError::Json)?)
	}
}
