

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AspdTerminated {}
impl_slog!(AspdTerminated, Info, "ASPD Terminated: Shutdown Completed");


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerStarted {
	pub name: String,
	pub critical: bool,
}
impl_slog!(WorkerStarted, Trace, "a worker thread started");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerStopped {
	pub name: String,
}
impl_slog!(WorkerStopped, Trace, "a worker thread stopped");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CriticalWorkerStopped {
	pub name: String,
}
impl_slog!(CriticalWorkerStopped, Error, "a critical worker stopped unexpectedly");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VtxoSweeperStarted {}
impl_slog!(VtxoSweeperStarted, Info, "The vtxo sweeper thread started");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VtxoSweeperTriggered {}
impl_slog!(VtxoSweeperTriggered, Info, "The vtxo sweeper is triggered");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VtxoSweeperStopped {}
impl_slog!(VtxoSweeperStopped, Info, "The vtxo sweeper thread stopped");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForfeitWatcherStarted {}
impl_slog!(ForfeitWatcherStarted, Info, "The forfeit watcher thread started");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForfeitWatcherStopped {}
impl_slog!(ForfeitWatcherStopped, Info, "The forfeit watcher thread stopped");
