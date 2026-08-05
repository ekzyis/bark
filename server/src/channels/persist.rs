//! Postgres implementations of the channel node's persistence seams.
//!
//! Monitors ride the **synchronous** [`Persist`] trait (persist-before-sign:
//! LDK will not sign a new commitment until the write is durable), bridged
//! to postgres through the dedicated [`DbExecutor`] so concurrent persists
//! cannot starve each other's connection drivers. The singleton manager
//! blob rides the **async** [`KVStore`] used by the background driver —
//! its sole writer, which awaits each persist before the next, so writes
//! are naturally sequential and exact-bytes; nothing gates on manager
//! durability (the reconcilers repair a stale snapshot by idempotent
//! re-application after reload).

use lightning::chain::chainmonitor::Persist;
use lightning::chain::channelmonitor::{ChannelMonitor, ChannelMonitorUpdate};
use lightning::chain::ChannelMonitorUpdateStatus;
use lightning::util::async_poll::AsyncResult;
use lightning::util::persist::{
	KVStore, MonitorName, CHANNEL_MANAGER_PERSISTENCE_KEY,
	CHANNEL_MANAGER_PERSISTENCE_PRIMARY_NAMESPACE, CHANNEL_MANAGER_PERSISTENCE_SECONDARY_NAMESPACE,
};
use lightning::util::ser::Writeable;

use bark_channels::node::Signer;

use crate::database::Db;
use crate::channels::db_executor::DbExecutor;
use crate::system::RuntimeManager;

/// Postgres-backed channel-monitor persistence.
///
/// Crash-consistency: a failed or aborted write must **never** report
/// [`ChannelMonitorUpdateStatus::Completed`] — that would let LDK sign a
/// new commitment that is not durably backed. On error we log and return
/// [`ChannelMonitorUpdateStatus::UnrecoverableError`], which LDK treats as
/// fatal: the node stops rather than continuing on un-persisted state.
pub struct MonitorPersister {
	executor: DbExecutor,
	rtmgr: RuntimeManager,
}

impl MonitorPersister {
	pub fn new(executor: DbExecutor, rtmgr: RuntimeManager) -> Self {
		Self { executor, rtmgr }
	}

	fn persist_blob(&self, monitor_name: MonitorName, monitor: &ChannelMonitor<Signer>)
		-> ChannelMonitorUpdateStatus
	{
		// Full re-serialization on every update (no incremental deltas):
		// the upsert replaces the row, so initial persist and update share
		// one path.
		let name = monitor_name.to_string();
		let bytes = monitor.encode();
		let res = self.executor.block_on_write(move |db| Box::pin(async move {
			db.write(async |tx| tx.upsert_ldk_channel_monitor(&name, &bytes).await).await
		}));
		match res {
			Ok(()) => ChannelMonitorUpdateStatus::Completed,
			Err(e) => {
				// LDK panics the task that sees UnrecoverableError — and an
				// inbound peer future is an untracked task whose panic only
				// gets logged. A node that cannot persist must not keep
				// running, so the shutdown is requested HERE, before LDK
				// even learns of the failure.
				tracing::error!(
					"channel monitor persist failed (unrecoverable): {:#}; shutting down", e,
				);
				self.rtmgr.shutdown();
				ChannelMonitorUpdateStatus::UnrecoverableError
			},
		}
	}
}

impl Persist<Signer> for MonitorPersister {
	fn persist_new_channel(
		&self, monitor_name: MonitorName, monitor: &ChannelMonitor<Signer>,
	) -> ChannelMonitorUpdateStatus {
		self.persist_blob(monitor_name, monitor)
	}

	fn update_persisted_channel(
		&self, monitor_name: MonitorName, _monitor_update: Option<&ChannelMonitorUpdate>,
		monitor: &ChannelMonitor<Signer>,
	) -> ChannelMonitorUpdateStatus {
		self.persist_blob(monitor_name, monitor)
	}

	fn archive_persisted_channel(&self, monitor_name: MonitorName) {
		// Advisory soft-delete; the blob is retained. A failure here only
		// means the monitor keeps being loaded, which is safe.
		let name = monitor_name.to_string();
		let res = self.executor.block_on_write(move |db| Box::pin(async move {
			db.write(async |tx| tx.archive_ldk_channel_monitor(&name).await).await
		}));
		if let Err(e) = res {
			tracing::warn!("archiving channel monitor failed (kept live): {:#}", e);
		}
	}
}

/// Postgres-backed store for the singleton serialized `ChannelManager` —
/// the async [`KVStore`] the background driver persists through.
///
/// Only the channel-manager key exists here by design: the node runs no
/// scorer, no network graph persistence and no sweeper, so any other key
/// is a wiring bug and fails loudly.
///
/// The background driver is the ONLY writer, and it awaits each persist
/// before issuing the next, so writes are naturally sequential and store
/// exactly the bytes they were handed (the `KVStore` contract). NOTHING
/// here acknowledges durability to anyone: the reconcilers do not gate on
/// manager persistence at all — their chain feeds and logical closes are
/// idempotent, and boot simply re-drives them against whatever snapshot
/// reloads (the release marks are cleared at activation, the terminal
/// level-check reads the live manager), so a stale-on-disk manager is
/// repaired by re-application rather than prevented by ordering.
pub struct ManagerStore {
	db: Db,
}

impl ManagerStore {
	pub fn new(db: Db) -> Self {
		ManagerStore { db }
	}

	fn is_manager_key(primary_namespace: &str, secondary_namespace: &str, key: &str) -> bool {
		primary_namespace == CHANNEL_MANAGER_PERSISTENCE_PRIMARY_NAMESPACE
			&& secondary_namespace == CHANNEL_MANAGER_PERSISTENCE_SECONDARY_NAMESPACE
			&& key == CHANNEL_MANAGER_PERSISTENCE_KEY
	}

	fn unsupported(
		primary_namespace: &str, secondary_namespace: &str, key: &str,
	) -> lightning::io::Error {
		tracing::error!(
			"unsupported channel-node KVStore key: {}/{}/{}",
			primary_namespace, secondary_namespace, key,
		);
		lightning::io::Error::new(
			lightning::io::ErrorKind::Other,
			"the channel node persists only the channel manager",
		)
	}
}

impl KVStore for ManagerStore {
	fn read(
		&self, primary_namespace: &str, secondary_namespace: &str, key: &str,
	) -> AsyncResult<'static, Vec<u8>, lightning::io::Error> {
		if !Self::is_manager_key(primary_namespace, secondary_namespace, key) {
			let err = Self::unsupported(primary_namespace, secondary_namespace, key);
			return Box::pin(std::future::ready(Err(err)));
		}
		let db = self.db.clone();
		Box::pin(async move {
			let manager = db
				.read(async |tx| tx.load_ldk_channel_manager().await)
				.await
				.map_err(|e| lightning::io::Error::new(
					lightning::io::ErrorKind::Other,
					format!("loading channel manager: {:#}", e),
				))?;
			manager.ok_or_else(||

				lightning::io::Error::new(lightning::io::ErrorKind::NotFound, "no manager blob"))
		})
	}

	fn write(
		&self, primary_namespace: &str, secondary_namespace: &str, key: &str, buf: Vec<u8>,
	) -> AsyncResult<'static, (), lightning::io::Error> {
		if !Self::is_manager_key(primary_namespace, secondary_namespace, key) {
			let err = Self::unsupported(primary_namespace, secondary_namespace, key);
			return Box::pin(std::future::ready(Err(err)));
		}
		// Exactly the handed bytes, in call order (the single sequential
		// writer awaits each persist before the next).
		let db = self.db.clone();
		Box::pin(async move {
			db.write(async |tx| tx.upsert_ldk_channel_manager(&buf).await)
				.await
				.map_err(|e| lightning::io::Error::new(
					lightning::io::ErrorKind::Other,
					format!("persisting channel manager: {:#}", e),
				))?;
			Ok(())
		})
	}

	fn remove(
		&self, primary_namespace: &str, secondary_namespace: &str, key: &str, _lazy: bool,
	) -> AsyncResult<'static, (), lightning::io::Error> {
		let err = Self::unsupported(primary_namespace, secondary_namespace, key);
		Box::pin(std::future::ready(Err(err)))
	}

	fn list(
		&self, primary_namespace: &str, secondary_namespace: &str,
	) -> AsyncResult<'static, Vec<String>, lightning::io::Error> {
		if primary_namespace == CHANNEL_MANAGER_PERSISTENCE_PRIMARY_NAMESPACE
			&& secondary_namespace == CHANNEL_MANAGER_PERSISTENCE_SECONDARY_NAMESPACE
		{
			let db = self.db.clone();
			return Box::pin(async move {
				let manager = db
					.read(async |tx| tx.load_ldk_channel_manager().await)
					.await
					.map_err(|e| lightning::io::Error::new(
						lightning::io::ErrorKind::Other,
						format!("listing channel manager: {:#}", e),
					))?;
				Ok(match manager {
					Some(_) => vec![CHANNEL_MANAGER_PERSISTENCE_KEY.to_owned()],
					None => vec![],
				})
			});
		}
		Box::pin(std::future::ready(Ok(vec![])))
	}
}
