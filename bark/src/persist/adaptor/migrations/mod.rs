//! Backend-agnostic data-migration framework for [`StorageAdaptor`].
//!
//! Migrations transform records inside a [`StorageAdaptor`] when their on-disk
//! shape changes. The framework is intentionally minimal: each migration runs
//! against the adaptor's existing trait methods, so the same migration applies
//! to every backend (memory, filestore, indexed_db, sqlite, …).
//!
//! # Versioning model
//!
//! Version state is a single record under [`partition::SCHEMA_VERSION`]; the
//! absence of that record means version `0`. On every open, the framework
//! walks the bundled migrations in order. For each migration whose
//! `from_version` matches the current stored version, it calls
//! [`Migration::migrate`] and — only if it returns `Ok` — writes the new
//! version.
//!
//! # Idempotency contract
//!
//! Unlike the sqlite migration framework next door, this one cannot wrap a
//! migration body in a transaction: memory and filestore backends have nothing
//! to roll back against. We pay for backend-agnosticism with a replay model:
//! a crash between the migration body and the version bump leaves any partial
//! writes in place, and the migration runs again on next open.
//!
//! Every migration MUST therefore be idempotent. In practice that means:
//!
//! - Reads must not assume a "clean" pre-migration shape — partial writes
//!   from a previous failed run may already be present.
//! - Writes via [`StorageAdaptor::put`] are upserts; use them freely.
//! - [`StorageAdaptor::delete`] is safe to call on a key that no longer
//!   exists; check the contract before assuming otherwise.
//! - Do not depend on [`StorageAdaptor::incremental_id`] producing the same
//!   id across runs — allocate ids once and reuse the value via a marker
//!   record if you need stability.
//! - Never read from or write to [`partition::SCHEMA_VERSION`] yourself; that
//!   slot is owned by this module.
//!
//! # Naming convention
//!
//! Each migration lives in its own file under `migrations/`, named
//! `m{NNNN}_short_description.rs`, and exports a `Migration{NNNN}` struct
//! that implements [`Migration`]. This mirrors the layout used by the sqlite
//! migration framework so reviewers don't have to context-switch.
//!
//! # Concurrent opens
//!
//! The framework does not coordinate across processes or threads opening the
//! same adaptor at the same time. That is a pre-existing concern for
//! filestore and is out of scope here — concurrent opens of a wallet were
//! never supported.

use anyhow::Context;
use log::debug;

use crate::persist::adaptor::{partition, Record, StorageAdaptor};

/// Primary key for the schema-version record in [`partition::SCHEMA_VERSION`].
const VERSION_PK: &[u8] = b"v";

/// A single data migration applied to a [`StorageAdaptor`].
///
/// Each migration moves storage from [`from_version`](Self::from_version) to
/// [`to_version`](Self::to_version). Implementations must be idempotent: the
/// framework does not wrap the body in a transaction, and a crash between the
/// migration body and the version bump will cause it to run again.
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
pub trait Migration<S: StorageAdaptor>: Send + Sync {
	fn name(&self) -> &'static str;

	fn to_version(&self) -> u32;

	fn from_version(&self) -> u32 {
		self.to_version() - 1
	}

	async fn migrate(&self, adaptor: &mut S) -> anyhow::Result<()>;
}

/// Reads the current schema version. Returns `0` if no version record exists.
pub(crate) async fn current_version<S: StorageAdaptor>(adaptor: &S) -> anyhow::Result<u32> {
	match adaptor.get(partition::SCHEMA_VERSION, VERSION_PK).await? {
		Some(record) => record.to_data(),
		None => Ok(0),
	}
}

/// Writes the schema version to the adaptor.
pub(crate) async fn set_version<S: StorageAdaptor>(
	adaptor: &mut S,
	version: u32,
) -> anyhow::Result<()> {
	let record = Record::from_data(partition::SCHEMA_VERSION, VERSION_PK, None, &version)?;
	adaptor.put(record).await
}

/// Runs every bundled migration in order, starting from the version currently
/// recorded in `adaptor`.
pub(crate) async fn run_all<S: StorageAdaptor>(adaptor: &mut S) -> anyhow::Result<()> {
	apply(adaptor, &all::<S>()).await
}

async fn apply<S: StorageAdaptor>(
	adaptor: &mut S,
	migrations: &[Box<dyn Migration<S>>],
) -> anyhow::Result<()> {
	let mut current = current_version(adaptor).await?;

	for m in migrations {
		let from = m.from_version();
		let to = m.to_version();

		if from < current {
			continue;
		}
		if from > current {
			bail!(
				"storage adaptor migration gap: storage at version {} but next migration \
				'{}' starts at {}",
				current, m.name(), from,
			);
		}

		debug!("running storage adaptor migration {}: {} -> {}", m.name(), from, to);
		m.migrate(adaptor).await
			.with_context(|| format!("migration '{}' ({} -> {}) failed", m.name(), from, to))?;
		set_version(adaptor, to).await?;
		current = to;
	}

	Ok(())
}

/// The full ordered list of bundled migrations. Empty for now.
fn all<S: StorageAdaptor>() -> Vec<Box<dyn Migration<S>>> {
	Vec::new()
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;
	use std::sync::atomic::{AtomicU32, Ordering};

	use crate::persist::adaptor::memory::MemoryStorageAdaptor;

	use super::*;

	/// Test migration that increments a shared counter when it runs.
	struct OkMigration {
		name: &'static str,
		to: u32,
		runs: Arc<AtomicU32>,
	}

	impl OkMigration {
		fn new(name: &'static str, to: u32) -> (Self, Arc<AtomicU32>) {
			let runs = Arc::new(AtomicU32::new(0));
			(Self { name, to, runs: runs.clone() }, runs)
		}
	}

	#[async_trait]
	impl Migration<MemoryStorageAdaptor> for OkMigration {
		fn name(&self) -> &'static str { self.name }
		fn to_version(&self) -> u32 { self.to }
		async fn migrate(&self, _: &mut MemoryStorageAdaptor) -> anyhow::Result<()> {
			self.runs.fetch_add(1, Ordering::SeqCst);
			Ok(())
		}
	}

	/// Test migration that writes a "side effect" record before erroring out,
	/// so tests can observe that partial writes survive while the version is
	/// not bumped.
	struct FailingMigration;

	#[async_trait]
	impl Migration<MemoryStorageAdaptor> for FailingMigration {
		fn name(&self) -> &'static str { "failing" }
		fn to_version(&self) -> u32 { 1 }
		async fn migrate(&self, adaptor: &mut MemoryStorageAdaptor) -> anyhow::Result<()> {
			let record = Record::from_data(0, b"side-effect", None, &"written")?;
			adaptor.put(record).await?;
			bail!("intentional failure");
		}
	}

	#[tokio::test]
	async fn current_version_defaults_to_zero() {
		let adaptor = MemoryStorageAdaptor::new();
		assert_eq!(current_version(&adaptor).await.unwrap(), 0);
	}

	#[tokio::test]
	async fn set_then_get_roundtrip() {
		let mut adaptor = MemoryStorageAdaptor::new();
		set_version(&mut adaptor, 7).await.unwrap();
		assert_eq!(current_version(&adaptor).await.unwrap(), 7);
		set_version(&mut adaptor, 8).await.unwrap();
		assert_eq!(current_version(&adaptor).await.unwrap(), 8);
	}

	#[tokio::test]
	async fn run_all_empty_is_noop() {
		let mut adaptor = MemoryStorageAdaptor::new();
		run_all(&mut adaptor).await.unwrap();
		// No version record was written for the empty list.
		assert_eq!(current_version(&adaptor).await.unwrap(), 0);
		// Idempotent.
		run_all(&mut adaptor).await.unwrap();
		assert_eq!(current_version(&adaptor).await.unwrap(), 0);
	}

	#[tokio::test]
	async fn apply_runs_in_order_and_bumps_version() {
		let mut adaptor = MemoryStorageAdaptor::new();
		let (first, _) = OkMigration::new("first", 1);
		let (second, _) = OkMigration::new("second", 2);
		let migrations: Vec<Box<dyn Migration<MemoryStorageAdaptor>>> = vec![
			Box::new(first),
			Box::new(second),
		];

		apply(&mut adaptor, &migrations).await.unwrap();
		assert_eq!(current_version(&adaptor).await.unwrap(), 2);
	}

	#[tokio::test]
	async fn apply_is_idempotent_when_rerun() {
		let mut adaptor = MemoryStorageAdaptor::new();
		let (first, first_runs) = OkMigration::new("first", 1);
		let (second, second_runs) = OkMigration::new("second", 2);
		let migrations: Vec<Box<dyn Migration<MemoryStorageAdaptor>>> = vec![
			Box::new(first),
			Box::new(second),
		];

		apply(&mut adaptor, &migrations).await.unwrap();
		apply(&mut adaptor, &migrations).await.unwrap();

		assert_eq!(first_runs.load(Ordering::SeqCst), 1);
		assert_eq!(second_runs.load(Ordering::SeqCst), 1);
		assert_eq!(current_version(&adaptor).await.unwrap(), 2);
	}

	#[tokio::test]
	async fn failed_migration_leaves_version_unchanged() {
		let mut adaptor = MemoryStorageAdaptor::new();
		let migrations: Vec<Box<dyn Migration<MemoryStorageAdaptor>>> = vec![
			Box::new(FailingMigration),
		];

		let err = apply(&mut adaptor, &migrations).await.unwrap_err();
		assert!(err.to_string().contains("failing"), "got: {}", err);

		// Version is still 0 — the bump only happens after Ok.
		assert_eq!(current_version(&adaptor).await.unwrap(), 0);

		// Partial side effect survives, because the framework offers no atomicity.
		// This is what makes the idempotency contract load-bearing for authors.
		let record = adaptor.get(0, b"side-effect").await.unwrap();
		assert!(record.is_some(), "side-effect record should still be present");
	}

	#[tokio::test]
	async fn gap_in_versions_errors() {
		let mut adaptor = MemoryStorageAdaptor::new();
		// Storage is at version 0; migrations list starts at 1->2, so there's a gap.
		let (skipper, _) = OkMigration::new("skips-zero-to-one", 2);
		let migrations: Vec<Box<dyn Migration<MemoryStorageAdaptor>>> = vec![Box::new(skipper)];

		let err = apply(&mut adaptor, &migrations).await.unwrap_err();
		assert!(err.to_string().contains("gap"), "got: {}", err);
	}

	#[tokio::test]
	async fn already_applied_migrations_are_skipped() {
		let mut adaptor = MemoryStorageAdaptor::new();
		set_version(&mut adaptor, 1).await.unwrap();

		let (first, runs) = OkMigration::new("first", 1);
		let migrations: Vec<Box<dyn Migration<MemoryStorageAdaptor>>> = vec![Box::new(first)];

		apply(&mut adaptor, &migrations).await.unwrap();

		// to_version == current_version means the migration is already applied.
		assert_eq!(runs.load(Ordering::SeqCst), 0);
		assert_eq!(current_version(&adaptor).await.unwrap(), 1);
	}
}
