//! Dedicated runtime + DB pool for the channel node's **synchronous-context**
//! persistence writes.
//!
//! # The deadlock this prevents
//!
//! LDK calls channel-monitor persistence from *synchronous* trait methods,
//! and with persist-before-sign each such write must *block* the calling
//! task until the DB commit lands, or LDK refuses to sign the new
//! commitment.
//!
//! The naïve bridge — `block_in_place(|| Handle::current().block_on(write))`
//! against the *shared* [`Db`] — deadlocks under two concurrent channel
//! opens: `block_in_place` hands the current main-runtime worker off, but
//! the shared pool's `tokio-postgres` connection-DRIVER tasks were spawned
//! on that same main runtime. Under enough concurrent persists the
//! in-flight write's connection driver is starved of a worker, its response
//! is never read, `block_on` never returns, and LDK holds the channel
//! forever.
//!
//! # The fix
//!
//! Give the blocking writes their **own** multi-thread tokio runtime that
//! owns its **own** pool. Because every write runs the pool's
//! `pool.get().await` inside the dedicated runtime's `block_on` (see
//! [`DbExecutor::block_on_write`]), the pool's connection-driver tasks are
//! spawned on — and driven by — the dedicated runtime's workers, never the
//! main runtime's. The bridge stays `block_in_place(|| dedicated.block_on(
//! write))`: the main worker is freed while we block, and the write's
//! driver cannot be starved by other parked persists.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::Context;

use crate::config::Postgres as PostgresConfig;
use crate::database::Db;

/// Owns a dedicated multi-thread tokio runtime and a [`Db`] pool built
/// within it, used to run the channel node's synchronous-context DB writes
/// without starving the main runtime's connection drivers.
///
/// Cheap to `clone` (the runtime + pool are shared behind an `Arc`).
#[derive(Clone)]
pub struct DbExecutor {
	inner: Arc<Inner>,
}

struct Inner {
	/// Dedicated multi-thread runtime; its workers drive the dedicated
	/// pool's `tokio-postgres` connection-driver tasks. `Some` until
	/// [`Inner::drop`], which shuts it down via `shutdown_background()` —
	/// the last `DbExecutor` clone is typically dropped from inside the
	/// main async runtime at shutdown, where a plain `Runtime` drop panics.
	runtime: Option<tokio::runtime::Runtime>,
	/// [`Db`] whose pool establishes its connections (and thus their
	/// driver tasks) on `runtime`, because every `pool.get()` runs inside
	/// `runtime.block_on` — never on the main runtime.
	db: Db,
}

impl Drop for Inner {
	fn drop(&mut self) {
		// Never block (or panic) on drop: the last clone is typically
		// dropped inside the main async runtime at shutdown.
		// `shutdown_background` consumes the runtime without waiting for
		// its workers; no write can be in flight here, since a writer holds
		// a `DbExecutor` clone for the duration of `block_on_write`.
		if let Some(runtime) = self.runtime.take() {
			runtime.shutdown_background();
		}
	}
}

impl DbExecutor {
	/// Build the dedicated runtime and a [`Db`] pool for it.
	///
	/// Construction runs on a short-lived dedicated OS thread, NOT the
	/// calling thread: the caller is on the main async runtime, where
	/// `Runtime::block_on` panics ("cannot start a runtime from within a
	/// runtime"). The spawned thread is outside any runtime, so it can
	/// build the runtime and `block_on` the pool setup freely; the
	/// runtime's own worker threads keep running after it exits.
	///
	/// The pool is created with [`Db::connect_pool_only`] (no migrations —
	/// the primary [`Db`] already ran them against the same database).
	pub fn new(config: &PostgresConfig) -> anyhow::Result<Self> {
		let config = config.clone();
		let inner = std::thread::Builder::new()
			.name("captaind-channels-db-init".into())
			.spawn(move || -> anyhow::Result<Inner> {
				let runtime = tokio::runtime::Builder::new_multi_thread()
					// A small fixed pool: short blocking DB writes, not a
					// general workload. Two workers keep the driver task
					// and the query future progressing even under several
					// concurrent persists.
					.worker_threads(2)
					.enable_all()
					.thread_name("captaind-channels-db")
					.build()
					.context("failed to build dedicated channels DB runtime")?;

				let db = runtime
					.block_on(Db::connect_pool_only(&config))
					.context("failed to open dedicated channels DB pool")?;

				Ok(Inner { runtime: Some(runtime), db })
			})
			.context("failed to spawn dedicated channels DB init thread")?
			.join()
			.map_err(|_| anyhow::anyhow!("dedicated channels DB init thread panicked"))??;

		Ok(Self { inner: Arc::new(inner) })
	}

	/// Run a DB write to completion on the dedicated runtime, blocking the
	/// calling (LDK sync-context) thread until it resolves.
	///
	/// `block_in_place` frees the current *main-runtime* worker while we
	/// block (the rest of the server keeps progressing) and the write's
	/// connection driver is driven by the *dedicated* runtime's own
	/// workers. Persist-before-sign is preserved exactly: the call blocks
	/// until the commit lands.
	///
	/// Sound on the multi-thread main runtime; `block_in_place` panics on
	/// a current-thread runtime, surfacing a misconfiguration loudly
	/// rather than silently weakening durability.
	pub fn block_on_write<F, T>(&self, f: F) -> anyhow::Result<T>
	where
		F: for<'a> FnOnce(&'a Db) -> Pin<Box<dyn Future<Output = anyhow::Result<T>> + 'a>>,
	{
		let db = &self.inner.db;
		let runtime = self.inner.runtime.as_ref().expect("present until drop");
		tokio::task::block_in_place(|| runtime.block_on(f(db)))
	}
}
