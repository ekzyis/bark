
#[macro_use] extern crate serde;

#[macro_use]
mod macros;
mod msgs;
mod serde_utils;

pub use crate::msgs::*;
pub use opentelemetry::trace::TraceId;

use std::fmt;

use opentelemetry as otel;
use opentelemetry::logs as otlogs;
use opentelemetry_sdk as otsdk;

use opentelemetry::trace::TraceContextExt;
use opentelemetry_otlp::WithExportConfig;
use serde::de::{Deserialize, DeserializeOwned};
use serde::ser::{Serialize, Serializer, SerializeMap};
use tracing_opentelemetry::OpenTelemetrySpanExt;

/// The "target" field used for structured logging.
pub const SLOG_TARGET: &str = "aspd-slog";

pub const LOGID_FIELD: &str = "slog_id";
pub const TRACEID_FIELD: &str = "slog_trace_id";
pub const DATA_FIELD: &str = "slog_data";

pub const SLOG_FILENAME: &str = "structured.log";

/// Retrieves the current trace ID from OpenTelemetry
pub fn get_trace_id() -> Option<TraceId> {
	let context = tracing::Span::current().context();
	let span = context.span();
	let span_context = span.span_context();
	span_context.is_valid().then(|| span_context.trace_id())
}

/// Trait implemented by all our slog structured log messages.
pub trait LogMsg: Sized + Send + fmt::Debug + Serialize + DeserializeOwned + 'static {
	const LOGID: &'static str;
	const LEVEL: log::Level;
	const MSG: &'static str;
}


/// The global log context used to dispatch log messages.
struct GlobalContext {
	log_crate: bool,
	ot_logger: Option<otsdk::logs::SdkLogger>,
}

/// The global instance of the logging context.
static mut GLOBAL_CONTEXT: Option<GlobalContext> = None;

/// Get access to the global log context.
fn global_context() -> Option<&'static GlobalContext> {
	unsafe {
		GLOBAL_CONTEXT.as_ref()
	}
}

/// Initialize structured logging.
///
/// MUST be called before any log is emited.
pub fn init_logging(log_crate: bool, otel_endpoint: Option<impl AsRef<str>>) {
	let ot_logger = if let Some(endpoint) = otel_endpoint {
		let exp = opentelemetry_otlp::LogExporter::builder()
			.with_tonic()
			.with_endpoint(endpoint.as_ref())
			.build()
			.expect("error building otlp LogExporter");
		let provider = otsdk::logs::SdkLoggerProvider::builder()
			.with_log_processor(otsdk::logs::BatchLogProcessor::builder(exp).build())
			.build();
		Some(otlogs::LoggerProvider::logger(&provider, ""))
	} else {
		None
	};
	let ctx = GlobalContext {
		log_crate, ot_logger,
	};
	unsafe {
		GLOBAL_CONTEXT = Some(ctx);
	}
}

#[inline]
fn log_log_crate<T: LogMsg>(
	obj: &T,
	module: &str,
	file: &str,
	line: u32,
	trace_id: Option<TraceId>,
) {
	let logger = log::logger();

	let metadata = log::Metadata::builder()
		.target(SLOG_TARGET)
		.level(T::LEVEL)
		.build();

	if !logger.enabled(&metadata) {
		return;
	}

	logger.log(&log::Record::builder()
		.args(format_args!("{}", T::MSG))
		.metadata(metadata)
		.module_path(Some(module))
		.file(Some(file))
		.line(Some(line))
		.key_values(&LogMsgSourceWrapper {
			log_msg: obj,
			trace_id: trace_id,
		})
		.build());
}

#[inline]
fn log_otel<T: LogMsg, L: otlogs::Logger>(
	logger: &L,
	obj: &T,
	_module: &str,
	_file: &str,
	_line: u32,
	trace_id: Option<TraceId>,
) {
	use otlogs::LogRecord;

	if !logger.event_enabled(otel_severity_of_level(T::LEVEL), SLOG_TARGET, None) {
		return;
	}

	let mut rec = logger.create_log_record();
	rec.set_severity_number(otel_severity_of_level(T::LEVEL));
	rec.set_severity_text(T::LEVEL.as_str());
	rec.set_body(otlogs::AnyValue::from(T::MSG));

	rec.add_attributes(otel_log_attributes(&LogMsgSourceWrapper {
		log_msg: obj,
		trace_id: trace_id,
	}));
	// rec.set_target(record.metadata().target().to_string());

	logger.emit(rec);
}

pub fn log<T: LogMsg>(
	obj: &T,
	module: &str,
	file: &str,
	line: u32,
	trace_id: Option<TraceId>,
) {
	if let Some(ctx) = global_context() {
		if ctx.log_crate {
			log_log_crate(obj, module, file, line, trace_id);
		}
		if let Some(ref logger) = ctx.ot_logger {
			log_otel(logger, obj, module, file, line, trace_id);
		}
	}
}


/// A wrapper around our [LogMsg] structs that implements [log::kv::Source]
/// so that we can pass them into the kv structure of a log record.
struct LogMsgSourceWrapper<'a, T: LogMsg> {
	log_msg: &'a T,
	trace_id: Option<TraceId>,
}

impl<'a, T: LogMsg> log::kv::Source for LogMsgSourceWrapper<'a, T> {
	fn visit<'k>(
		&'k self,
		visitor: &mut dyn log::kv::VisitSource<'k>,
	) -> Result<(), log::kv::Error> {
		visitor.visit_pair(
			LOGID_FIELD.into(),
			T::LOGID.into(),
		)?;
		visitor.visit_pair(
			DATA_FIELD.into(),
			log::kv::Value::from_serde(self.log_msg),
		)?;
		if let Some(ref trace_id) = self.trace_id {
			visitor.visit_pair(
				TRACEID_FIELD.into(),
				log::kv::Value::from_display(trace_id),
			)?;
		}
		Ok(())
	}
}

#[derive(Debug)]
pub enum RecordParseError {
	WrongType,
	Json(serde_json::Error),
}

#[derive(Debug, Deserialize)]
pub struct ParsedRecordKv<'a> {
	#[serde(rename = "slog_id")]
	pub id: &'a str,
	#[serde(default, rename = "slog_trace_id", with = "serde_utils::trace_id::opt")]
	pub trace_id: Option<TraceId>,
	#[serde(rename = "slog_data")]
	pub data: &'a serde_json::value::RawValue,
}

// Custom deserializer for the `kv` field.
fn deserialize_kv<'de, D>(d: D) -> Result<Option<ParsedRecordKv<'de>>, D::Error>
where
	D: serde::Deserializer<'de>,
{
	// Attempt to deserialize `ParsedRecordKv`, returning `None` if deserialization fails due to missing fields.
	Ok(ParsedRecordKv::<'de>::deserialize(d).ok())
}

#[derive(Debug, Deserialize)]
pub struct ParsedRecord<'a> {
	#[serde(rename = "message")]
	pub msg: &'a str,
	pub level: log::Level,
	pub target: &'a str,
	pub module: Option<&'a str>,
	pub file: Option<&'a str>,
	pub line: Option<u32>,
	#[serde(deserialize_with = "deserialize_kv")]
	pub kv: Option<ParsedRecordKv<'a>>,
}

impl<'a> ParsedRecord<'a> {
	/// Check whether this log message if of the given structure log type.
	pub fn is<T: LogMsg>(&self) -> bool {
		if let Some(ref kv) = self.kv {
			kv.id == T::LOGID
		} else {
			false
		}
	}

	pub fn trace_id<T: LogMsg>(&self) -> Option<TraceId> {
		if let Some(ref kv) = self.kv {
			kv.trace_id
		} else {
			None
		}
	}

	/// Try to parse the log message into the given structured log type.
	pub fn try_as<T: LogMsg>(&self) -> Result<T, RecordParseError> {
		if !self.is::<T>() {
			return Err(RecordParseError::WrongType);
		}

		Ok(serde_json::from_str(self.kv.as_ref().map(|v| v.data.get()).unwrap_or(""))
			.map_err(RecordParseError::Json)?)
	}
}

/// A wrapper around a [log::kv::Source] that implements [serde::Serialize].
pub struct SourceSerializeWrapper<'a>(pub &'a dyn log::kv::Source);

impl<'a> Serialize for SourceSerializeWrapper<'a> {
	fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
		use serde::ser::Error;

		struct Visitor<'a, S: Serializer>(&'a mut <S as Serializer>::SerializeMap);
		impl<'a, S: Serializer> log::kv::VisitSource<'a> for Visitor<'a, S> {
			fn visit_pair(
				&mut self, key: log::kv::Key<'a>, value: log::kv::Value<'a>,
			) -> Result<(), log::kv::Error> {
				self.0.serialize_entry(&key, &value).map_err(|e| {
					log::kv::Error::boxed(format!("serialize error: {:?}", e))
				})?;
				Ok(())
			}
		}

		let mut m = s.serialize_map(None)?;
		let mut v = Visitor::<S>(&mut m);
		self.0.visit(&mut v).map_err(S::Error::custom)?;
		m.end()
	}
}

/// A wrapper around a [log::Record] that implements [serde::Serialize].
pub struct RecordSerializeWrapper<'a>(pub &'a log::Record<'a>);

impl<'a> Serialize for RecordSerializeWrapper<'a> {
	fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
		let mut m = s.serialize_map(None)?;
		m.serialize_entry("message", self.0.args())?;
		m.serialize_entry("level", &self.0.level())?;
		m.serialize_entry("target", self.0.target())?;
		if let Some(module) = self.0.module_path() {
			m.serialize_entry("module", module)?;
		}
		if let Some(file) = self.0.file() {
			m.serialize_entry("file", file)?;
		}
		if let Some(line) = self.0.line() {
			m.serialize_entry("line", &line)?;
		}
		let kv = self.0.key_values();
		if kv.count() > 0 {
			m.serialize_entry("kv", &SourceSerializeWrapper(kv))?;
		}
		m.end()
	}
}

/// Convert a [log::Level] to an [opentelemetry::logs::Severity].
const fn otel_severity_of_level(level: log::Level) -> otlogs::Severity {
	match level {
		log::Level::Error => otlogs::Severity::Error,
		log::Level::Warn => otlogs::Severity::Warn,
		log::Level::Info => otlogs::Severity::Info,
		log::Level::Debug => otlogs::Severity::Debug,
		log::Level::Trace => otlogs::Severity::Trace,
	}
}

fn otel_log_attributes(kvs: impl log::kv::Source) -> Vec<(otel::Key, otlogs::AnyValue)> {
	struct AttributeVisitor(Vec<(otel::Key, otlogs::AnyValue)>);

	impl<'kvs> log::kv::VisitSource<'kvs> for AttributeVisitor {
		fn visit_pair(
			&mut self,
			key: log::kv::Key<'kvs>,
			value: log::kv::Value<'kvs>,
		) -> Result<(), log::kv::Error> {
			let key = otel::Key::from(String::from(key.as_str()));

			if let Some(value) = otel_any_value::serialize(value) {
				self.0.push((key, value));
			}

			Ok(())
		}
	}

	let mut visitor = AttributeVisitor(Vec::new());

	let _ = kvs.visit(&mut visitor);

	visitor.0
}

mod otel_any_value {
	//! Copied from example code in the otel repo:
	//! https://github.com/open-telemetry/opentelemetry-rust/blob/1d9bd25ec8974296b86770a016725ccce64a39b2/opentelemetry-appender-log/src/lib.rs#L311
	//!
	//! See docs on [serialize] method for more info.

	use std::{collections::HashMap, fmt};

	use opentelemetry::{logs::AnyValue, Key, StringValue};
	use serde::ser::{
		Error, Serialize, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant,
		SerializeTuple, SerializeTupleStruct, SerializeTupleVariant, Serializer, StdError,
	};

	/// Serialize an arbitrary `serde::Serialize` into an `AnyValue`.
	///
	/// This method performs the following translations when converting between `serde`'s data model and OpenTelemetry's:
	///
	/// - Integers that don't fit in a `i64` are converted into strings.
	/// - Unit types and nones are discarded (effectively treated as undefined).
	/// - Struct and tuple variants are converted into an internally tagged map.
	/// - Unit variants are converted into strings.
	pub(crate) fn serialize(value: impl serde::Serialize) -> Option<AnyValue> {
		value.serialize(ValueSerializer).ok()?
	}

	struct ValueSerializer;

	struct ValueSerializeSeq {
		value: Vec<AnyValue>,
	}

	struct ValueSerializeTuple {
		value: Vec<AnyValue>,
	}

	struct ValueSerializeTupleStruct {
		value: Vec<AnyValue>,
	}

	struct ValueSerializeMap {
		key: Option<Key>,
		value: HashMap<Key, AnyValue>,
	}

	struct ValueSerializeStruct {
		value: HashMap<Key, AnyValue>,
	}

	struct ValueSerializeTupleVariant {
		variant: &'static str,
		value: Vec<AnyValue>,
	}

	struct ValueSerializeStructVariant {
		variant: &'static str,
		value: HashMap<Key, AnyValue>,
	}

	#[derive(Debug)]
	struct ValueError(String);

	impl fmt::Display for ValueError {
		fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
			fmt::Display::fmt(&self.0, f)
		}
	}

	impl Error for ValueError {
		fn custom<T>(msg: T) -> Self
		where
			T: fmt::Display,
		{
			ValueError(msg.to_string())
		}
	}

	impl StdError for ValueError {}

	impl Serializer for ValueSerializer {
		type Ok = Option<AnyValue>;

		type Error = ValueError;

		type SerializeSeq = ValueSerializeSeq;

		type SerializeTuple = ValueSerializeTuple;

		type SerializeTupleStruct = ValueSerializeTupleStruct;

		type SerializeTupleVariant = ValueSerializeTupleVariant;

		type SerializeMap = ValueSerializeMap;

		type SerializeStruct = ValueSerializeStruct;

		type SerializeStructVariant = ValueSerializeStructVariant;

		fn serialize_bool(self, v: bool) -> Result<Self::Ok, Self::Error> {
			Ok(Some(AnyValue::Boolean(v)))
		}

		fn serialize_i8(self, v: i8) -> Result<Self::Ok, Self::Error> {
			self.serialize_i64(v as i64)
		}

		fn serialize_i16(self, v: i16) -> Result<Self::Ok, Self::Error> {
			self.serialize_i64(v as i64)
		}

		fn serialize_i32(self, v: i32) -> Result<Self::Ok, Self::Error> {
			self.serialize_i64(v as i64)
		}

		fn serialize_i64(self, v: i64) -> Result<Self::Ok, Self::Error> {
			Ok(Some(AnyValue::Int(v)))
		}

		fn serialize_i128(self, v: i128) -> Result<Self::Ok, Self::Error> {
			if let Ok(v) = v.try_into() {
				self.serialize_i64(v)
			} else {
				self.collect_str(&v)
			}
		}

		fn serialize_u8(self, v: u8) -> Result<Self::Ok, Self::Error> {
			self.serialize_i64(v as i64)
		}

		fn serialize_u16(self, v: u16) -> Result<Self::Ok, Self::Error> {
			self.serialize_i64(v as i64)
		}

		fn serialize_u32(self, v: u32) -> Result<Self::Ok, Self::Error> {
			self.serialize_i64(v as i64)
		}

		fn serialize_u64(self, v: u64) -> Result<Self::Ok, Self::Error> {
			if let Ok(v) = v.try_into() {
				self.serialize_i64(v)
			} else {
				self.collect_str(&v)
			}
		}

		fn serialize_u128(self, v: u128) -> Result<Self::Ok, Self::Error> {
			if let Ok(v) = v.try_into() {
				self.serialize_i64(v)
			} else {
				self.collect_str(&v)
			}
		}

		fn serialize_f32(self, v: f32) -> Result<Self::Ok, Self::Error> {
			self.serialize_f64(v as f64)
		}

		fn serialize_f64(self, v: f64) -> Result<Self::Ok, Self::Error> {
			Ok(Some(AnyValue::Double(v)))
		}

		fn serialize_char(self, v: char) -> Result<Self::Ok, Self::Error> {
			self.collect_str(&v)
		}

		fn serialize_str(self, v: &str) -> Result<Self::Ok, Self::Error> {
			Ok(Some(AnyValue::String(StringValue::from(v.to_owned()))))
		}

		fn serialize_bytes(self, v: &[u8]) -> Result<Self::Ok, Self::Error> {
			Ok(Some(AnyValue::Bytes(Box::new(v.to_owned()))))
		}

		fn serialize_none(self) -> Result<Self::Ok, Self::Error> {
			Ok(None)
		}

		fn serialize_some<T: serde::Serialize + ?Sized>(
			self,
			value: &T,
		) -> Result<Self::Ok, Self::Error> {
			value.serialize(self)
		}

		fn serialize_unit(self) -> Result<Self::Ok, Self::Error> {
			Ok(None)
		}

		fn serialize_unit_struct(self, name: &'static str) -> Result<Self::Ok, Self::Error> {
			name.serialize(self)
		}

		fn serialize_unit_variant(
			self,
			_: &'static str,
			_: u32,
			variant: &'static str,
		) -> Result<Self::Ok, Self::Error> {
			variant.serialize(self)
		}

		fn serialize_newtype_struct<T: serde::Serialize + ?Sized>(
			self,
			_: &'static str,
			value: &T,
		) -> Result<Self::Ok, Self::Error> {
			value.serialize(self)
		}

		fn serialize_newtype_variant<T: serde::Serialize + ?Sized>(
			self,
			_: &'static str,
			_: u32,
			variant: &'static str,
			value: &T,
		) -> Result<Self::Ok, Self::Error> {
			let mut map = self.serialize_map(Some(1))?;
			map.serialize_entry(variant, value)?;
			map.end()
		}

		fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
			Ok(ValueSerializeSeq { value: Vec::new() })
		}

		fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, Self::Error> {
			Ok(ValueSerializeTuple { value: Vec::new() })
		}

		fn serialize_tuple_struct(
			self,
			_: &'static str,
			_: usize,
		) -> Result<Self::SerializeTupleStruct, Self::Error> {
			Ok(ValueSerializeTupleStruct { value: Vec::new() })
		}

		fn serialize_tuple_variant(
			self,
			_: &'static str,
			_: u32,
			variant: &'static str,
			_: usize,
		) -> Result<Self::SerializeTupleVariant, Self::Error> {
			Ok(ValueSerializeTupleVariant {
				variant,
				value: Vec::new(),
			})
		}

		fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
			Ok(ValueSerializeMap {
				key: None,
				value: HashMap::new(),
			})
		}

		fn serialize_struct(
			self,
			_: &'static str,
			_: usize,
		) -> Result<Self::SerializeStruct, Self::Error> {
			Ok(ValueSerializeStruct {
				value: HashMap::new(),
			})
		}

		fn serialize_struct_variant(
			self,
			_: &'static str,
			_: u32,
			variant: &'static str,
			_: usize,
		) -> Result<Self::SerializeStructVariant, Self::Error> {
			Ok(ValueSerializeStructVariant {
				variant,
				value: HashMap::new(),
			})
		}
	}

	impl SerializeSeq for ValueSerializeSeq {
		type Ok = Option<AnyValue>;

		type Error = ValueError;

		fn serialize_element<T: serde::Serialize + ?Sized>(
			&mut self,
			value: &T,
		) -> Result<(), Self::Error> {
			if let Some(value) = value.serialize(ValueSerializer)? {
				self.value.push(value);
			}

			Ok(())
		}

		fn end(self) -> Result<Self::Ok, Self::Error> {
			Ok(Some(AnyValue::ListAny(Box::new(self.value))))
		}
	}

	impl SerializeTuple for ValueSerializeTuple {
		type Ok = Option<AnyValue>;

		type Error = ValueError;

		fn serialize_element<T: serde::Serialize + ?Sized>(
			&mut self,
			value: &T,
		) -> Result<(), Self::Error> {
			if let Some(value) = value.serialize(ValueSerializer)? {
				self.value.push(value);
			}

			Ok(())
		}

		fn end(self) -> Result<Self::Ok, Self::Error> {
			Ok(Some(AnyValue::ListAny(Box::new(self.value))))
		}
	}

	impl SerializeTupleStruct for ValueSerializeTupleStruct {
		type Ok = Option<AnyValue>;

		type Error = ValueError;

		fn serialize_field<T: serde::Serialize + ?Sized>(
			&mut self,
			value: &T,
		) -> Result<(), Self::Error> {
			if let Some(value) = value.serialize(ValueSerializer)? {
				self.value.push(value);
			}

			Ok(())
		}

		fn end(self) -> Result<Self::Ok, Self::Error> {
			Ok(Some(AnyValue::ListAny(Box::new(self.value))))
		}
	}

	impl SerializeTupleVariant for ValueSerializeTupleVariant {
		type Ok = Option<AnyValue>;

		type Error = ValueError;

		fn serialize_field<T: serde::Serialize + ?Sized>(
			&mut self,
			value: &T,
		) -> Result<(), Self::Error> {
			if let Some(value) = value.serialize(ValueSerializer)? {
				self.value.push(value);
			}

			Ok(())
		}

		fn end(self) -> Result<Self::Ok, Self::Error> {
			Ok(Some(AnyValue::Map({
				let mut variant = Box::<HashMap<Key, AnyValue>>::default();
				variant.insert(
					Key::from(self.variant),
					AnyValue::ListAny(Box::new(self.value)),
				);
				variant
			})))
		}
	}

	impl SerializeMap for ValueSerializeMap {
		type Ok = Option<AnyValue>;

		type Error = ValueError;

		fn serialize_key<T: serde::Serialize + ?Sized>(
			&mut self,
			key: &T,
		) -> Result<(), Self::Error> {
			let key = match key.serialize(ValueSerializer)? {
				Some(AnyValue::String(key)) => Key::from(String::from(key)),
				key => Key::from(format!("{:?}", key)),
			};

			self.key = Some(key);

			Ok(())
		}

		fn serialize_value<T: serde::Serialize + ?Sized>(
			&mut self,
			value: &T,
		) -> Result<(), Self::Error> {
			let key = self
				.key
				.take()
				.ok_or_else(|| Self::Error::custom("missing key"))?;

			if let Some(value) = value.serialize(ValueSerializer)? {
				self.value.insert(key, value);
			}

			Ok(())
		}

		fn end(self) -> Result<Self::Ok, Self::Error> {
			Ok(Some(AnyValue::Map(Box::new(self.value))))
		}
	}

	impl SerializeStruct for ValueSerializeStruct {
		type Ok = Option<AnyValue>;

		type Error = ValueError;

		fn serialize_field<T: serde::Serialize + ?Sized>(
			&mut self,
			key: &'static str,
			value: &T,
		) -> Result<(), Self::Error> {
			let key = Key::from(key);

			if let Some(value) = value.serialize(ValueSerializer)? {
				self.value.insert(key, value);
			}

			Ok(())
		}

		fn end(self) -> Result<Self::Ok, Self::Error> {
			Ok(Some(AnyValue::Map(Box::new(self.value))))
		}
	}

	impl SerializeStructVariant for ValueSerializeStructVariant {
		type Ok = Option<AnyValue>;

		type Error = ValueError;

		fn serialize_field<T: serde::Serialize + ?Sized>(
			&mut self,
			key: &'static str,
			value: &T,
		) -> Result<(), Self::Error> {
			let key = Key::from(key);

			if let Some(value) = value.serialize(ValueSerializer)? {
				self.value.insert(key, value);
			}

			Ok(())
		}

		fn end(self) -> Result<Self::Ok, Self::Error> {
			Ok(Some(AnyValue::Map({
				let mut variant = Box::<HashMap<Key, AnyValue>>::default();
				variant.insert(Key::from(self.variant), AnyValue::Map(Box::new(self.value)));
				variant
			})))
		}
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

	#[test]
	fn json_roundtrip() {
		let m = TestLog { nb: 42 };
		let kv = LogMsgSourceWrapper{
			log_msg: &m,
			trace_id: Some(TraceId::from_hex("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap()),
		};
		let record = log::Record::builder()
			.target(SLOG_TARGET)
			.level(RoundStarted::LEVEL)
			.file(Some("some_file.rs"))
			.line(Some(35))
			.key_values(&kv)
			.build();
		let json = serde_json::to_string(&RecordSerializeWrapper(&record)).unwrap();

		let parsed = serde_json::from_str::<ParsedRecord>(&json).unwrap();
		assert!(parsed.is::<TestLog>());
		let inner = parsed.try_as::<TestLog>().unwrap();
		assert_eq!(inner, m);
		assert_eq!(parsed.trace_id::<TestLog>().unwrap(), kv.trace_id.unwrap());
	}

	#[test]
	fn json_parse() {
		// Check that we can parse messages with extra values.
		let json = serde_json::to_string(&serde_json::json!({
			"message": "test",
			"target": SLOG_TARGET,
			"level": "info",
			"file": "test.rs",
			"line": 35,
			"kv": {
				"slog_id": "TestLog",
				"slog_data": {"nb": 35},
				"slog_trace_id": "abababababababababababababababab",
				"extra": {"extra": 3},
			},
		})).unwrap();
		let parsed = serde_json::from_str::<ParsedRecord>(&json).unwrap();
		assert!(parsed.is::<TestLog>());
		let _ = parsed.try_as::<TestLog>().unwrap();
		let trace_id = parsed.trace_id::<TestLog>();
		assert_eq!(trace_id, Some(TraceId::from_hex("abababababababababababababababab").unwrap()));

		// Check that deserialization works if trace_id is missing
				let json = serde_json::to_string(&serde_json::json!({
			"message": "test",
			"target": SLOG_TARGET,
			"level": "info",
			"file": "test.rs",
			"line": 35,
			"kv": {
				"slog_id": "TestLog",
				"slog_data": {"nb": 35},
				"extra": {"extra": 3},
			},
		})).unwrap();
		let parsed = serde_json::from_str::<ParsedRecord>(&json).unwrap();
		assert!(parsed.is::<TestLog>(), "not recognized: {:?}", parsed.kv);
		let _ = parsed.try_as::<TestLog>().unwrap();
		let trace_id = parsed.trace_id::<TestLog>();
		assert_eq!(trace_id, None);

		// And without slog stuff
		let json = serde_json::to_string(&serde_json::json!({
			"message": "test",
			"target": "random",
			"level": "info",
			"file": "test.rs",
			"line": 35,
			"kv": {
				"extra": {"extra": 3},
			},
		})).unwrap();
		let parsed = serde_json::from_str::<ParsedRecord>(&json).unwrap();
		assert!(!parsed.is::<TestLog>());
		let trace_id = parsed.trace_id::<TestLog>();
		assert_eq!(trace_id, None);
	}
}
