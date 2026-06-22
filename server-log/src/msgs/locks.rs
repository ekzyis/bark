
use std::borrow::Cow;
use std::time::Duration;

use crate::LogMsg;


/// Marker trait for events in the `locks` subsystem. Every implementor carries
/// a `name: Cow<'static, str>` field naming the instrumented lock; the
/// [`impl_slog_locks!`] macro enforces this at compile time.
pub trait LocksLogMsg: LogMsg {
	fn name(&self) -> &str;
}


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockAcquired {
	pub name: Cow<'static, str>,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub wait_duration: Duration,
}
impl_slog_locks!(LockAcquired, TRACE, "instrumented lock acquired");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockReleased {
	pub name: Cow<'static, str>,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub held_duration: Duration,
}
impl_slog_locks!(LockReleased, TRACE, "instrumented lock released");
