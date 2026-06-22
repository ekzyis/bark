#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerTerminated {}
impl_slog_system!(ServerTerminated, INFO, "server terminated: shutdown completed");


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerStarted {
	pub name: String,
	pub critical: bool,
}
impl_slog_system!(WorkerStarted, TRACE, "a worker thread started");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerStopped {
	pub name: String,
}
impl_slog_system!(WorkerStopped, TRACE, "a worker thread stopped");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CriticalWorkerStopped {
	pub name: String,
}
impl_slog_system!(CriticalWorkerStopped, ERROR, "a critical worker stopped unexpectedly");


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostgresPoolError {
	pub error: String,
	pub code: Option<String>,
}
impl_slog_database!(PostgresPoolError, ERROR, "a bb8 postgresql pool error");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokioRuntimeDelay {
	pub expected_ms: u64,
	pub actual_ms: u64,
}
impl_slog_system!(TokioRuntimeDelay, WARN, "tokio runtime poll delay detected, possible starvation");
