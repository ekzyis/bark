
#[macro_use] extern crate serde;

#[macro_use]
mod macros;
mod msgs;
mod serde_utils;

pub use crate::msgs::*;
pub use opentelemetry::trace::TraceId;

use std::fmt;
use std::fmt::Debug;
use std::fs::File;
use std::path::PathBuf;
use serde::de::{Deserialize, DeserializeOwned};
use serde::ser::Serialize;
use tracing_log::LogTracer;
use tracing_opentelemetry::OpenTelemetryLayer;
use tracing_subscriber::{prelude::*,  EnvFilter};
use tracing_subscriber::fmt::format::FmtSpan;
use tracing_subscriber::layer::SubscriberExt;

/// The "target" field used for structured logging.
pub const SLOG_TARGET: &str = "aspd-slog";

pub const LOGID_FIELD: &str = "slog_id";
pub const DATA_FIELD: &str = "slog_data";

pub const SLOG_FILENAME: &str = "structured.log";

/// Trait implemented by all our slog structured log messages.
pub trait LogMsg: Sized + Send + fmt::Debug + Serialize + DeserializeOwned + 'static {
	const LOGID: &'static str;
	const LEVEL: log::Level;
	const MSG: &'static str;
}

/// Initialize structured logging.
///
/// MUST be called before any log is emitted.
pub fn init_logging(
	tracer: Option<opentelemetry_sdk::trace::Tracer>,
	log_format: Option<String>,
	log_path: Option<PathBuf>,
) {
	LogTracer::init().expect("Failed to initialize logger");

	let default_filters = "rustls=warn,bitcoincore_rpc=warn,tokio_postgres=info,h2=info,tokio_util=info,hyper=info,tonic=info,tower=info,trace";

	let structured_file = if let Some(logging_path) = log_path {
		File::create(logging_path.join(SLOG_FILENAME))
	} else {
		File::create(SLOG_FILENAME)
	}.expect("failed to create structured.log");
	let structured_json_layer = tracing_subscriber::fmt::layer()
		.json()
		.with_span_events(FmtSpan::FULL)
		.with_current_span(true)
		.with_file(true)
		.with_line_number(true)
		.with_target(true)
		.with_writer(structured_file)
		.with_filter(EnvFilter::new("aspd-slog=trace"));

	let stdout_layer = if log_format.as_deref() != Some("json") {
		tracing_subscriber::fmt::layer()
			.compact()
			.with_span_events(FmtSpan::FULL)
			.with_file(true)
			.with_line_number(true)
			.with_target(true)
			.with_writer(std::io::stdout)
			.with_filter(EnvFilter::try_from_default_env()
				.unwrap_or_else(|_| EnvFilter::new(default_filters)))
			.boxed()
	} else {
		tracing_subscriber::fmt::layer()
			.json()
			.with_span_events(FmtSpan::FULL)
			.with_current_span(true)
			.with_file(true)
			.with_line_number(true)
			.with_target(true)
			.with_writer(std::io::stdout)
			.with_filter(EnvFilter::try_from_default_env()
				.unwrap_or_else(|_| EnvFilter::new(default_filters)))
			.boxed()
	};

	let registry = tracing_subscriber::Registry::default()
		.with(stdout_layer)
		.with(structured_json_layer);

	if let Some(tracer) = tracer {
		let otel_layer = OpenTelemetryLayer::new(tracer)
			.with_filter(EnvFilter::try_from_default_env()
				.unwrap_or_else(|_| EnvFilter::new(default_filters)));
		match registry.with(otel_layer).try_init() {
			Ok(_) => println!("Logger initialized successfully."),
			Err(e) => {
				eprintln!("Logger already initialized: {e:?}");
				eprintln!("Backtrace:\n{}", std::backtrace::Backtrace::capture());
			}
		}
	} else {
		match registry.try_init() {
			Ok(_) => println!("Logger initialized successfully."),
			Err(e) => {
				eprintln!("Logger already initialized: {e:?}");
				eprintln!("Backtrace:\n{}", std::backtrace::Backtrace::capture());
			}
		}
	}
}

#[derive(Debug)]
pub enum RecordParseError {
	WrongType,
	Json(serde_json::Error),
}

#[derive(Debug, Deserialize)]
pub struct ParsedRecordFields<'a> {
	#[serde(rename = "message")]
	pub msg: &'a str,
	pub module: Option<&'a str>,
	#[serde(rename = "slog_id")]
	pub id: &'a str,
	#[serde(rename = "slog_data")]
	pub data: &'a serde_json::value::RawValue,
}

// Custom deserializer for the `fields` field.
fn deserialize_fields<'de, D>(d: D) -> Result<Option<ParsedRecordFields<'de>>, D::Error>
where
	D: serde::Deserializer<'de>,
{
	// Attempt to deserialize `ParsedRecordFields`, returning `None` if deserialization fails due to missing fields.
	Ok(ParsedRecordFields::<'de>::deserialize(d).ok())
}

#[derive(Debug, Deserialize)]
pub struct ParsedRecord<'a> {
	pub level: log::Level,
	pub target: &'a str,
	#[serde(deserialize_with = "deserialize_fields")]
	pub fields: Option<ParsedRecordFields<'a>>,
}

impl<'a> ParsedRecord<'a> {
	/// Check whether this log message if of the given structure log type.
	pub fn is<T: LogMsg>(&self) -> bool {
		if let Some(ref kv) = self.fields {
			kv.id == T::LOGID
		} else {
			false
		}
	}

	/// Try to parse the log message into the given structured log type.
	pub fn try_as<T: LogMsg>(&self) -> Result<T, RecordParseError> {
		if !self.is::<T>() {
			return Err(RecordParseError::WrongType);
		}

		let json_str = self.fields.as_ref().map(|v| v.data.get()).filter(|s| !s.is_empty()).unwrap_or("");
		let inner = serde_json::from_str::<String>(json_str).map_err(|e| RecordParseError::Json(e))?;
		serde_json::from_str(&inner).map_err(RecordParseError::Json)
	}
}

#[cfg(test)]
mod test {
	use crate::*;

	#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
	struct TestLog {
		nb: usize,
	}
	impl_slog!(TestLog, Info, "testlog");

	#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
	struct TestLogNoAttributes {}
	impl_slog!(TestLogNoAttributes, Info, "testlog");

	#[test]
	fn json_parse_raw() {
		let m = TestLog { nb: 42 };
		let json_str = r#"{
			"timestamp": "2020-01-01T01:01:01.000001Z",
			"level": "TRACE",
			"fields": {
				"slog_id": "TestLog",
				"slog_data": "{\"nb\":42}",
				"module": "aspd::system",
				"message": "a worker thread started"
			},
			"target": "aspd-slog",
			"filename": "aspd/src/system.rs",
			"line_number": 115
		}"#;

		let parsed = serde_json::from_str::<ParsedRecord>(&json_str).unwrap();
		assert!(parsed.is::<TestLog>());
		let inner = parsed.try_as::<TestLog>().unwrap();
		assert_eq!(inner, m);
	}

	#[test]
	fn json_parse_raw_no_attributes() {
		let m = TestLogNoAttributes { };
		let json_str = r#"{
			"timestamp": "2020-01-01T01:01:01.000001Z",
			"level": "TRACE",
			"fields": {
				"slog_id": "TestLogNoAttributes",
				"slog_data": "{}",
				"module": "aspd::system",
				"message": "a worker thread started"
			},
			"target": "aspd-slog",
			"filename": "aspd/src/system.rs",
			"line_number": 115
		}"#;

		let parsed = serde_json::from_str::<ParsedRecord>(&json_str).unwrap();
		assert!(parsed.is::<TestLogNoAttributes>());
		let inner = parsed.try_as::<TestLogNoAttributes>().unwrap();
		assert_eq!(inner, m);
	}

	#[test]
	fn json_parse() {
		// Check that we can parse messages with extra values.
		let json = serde_json::to_string(&serde_json::json!({
			"target": SLOG_TARGET,
			"level": "INFO",
			"fields": {
				"slog_id": "TestLog",
				"slog_data": "{\"nb\":35}",
				"message": "test",
				"extra": {"extra": 3},
			},
		})).unwrap();
		let parsed = serde_json::from_str::<ParsedRecord>(&json).unwrap();
		assert!(parsed.is::<TestLog>());
		let _ = parsed.try_as::<TestLog>().unwrap();

		// And without slog stuff
		let json = serde_json::to_string(&serde_json::json!({
			"target": "random",
			"level": "INFO",
			"fields": {
				"message": "test",
				"extra": {"extra": 3},
			},
		})).unwrap();
		let parsed = serde_json::from_str::<ParsedRecord>(&json).unwrap();
		assert!(!parsed.is::<TestLog>());
	}
}
