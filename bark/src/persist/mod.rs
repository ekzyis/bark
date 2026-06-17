//! Persistence abstractions for Bark wallets.
//!
//! This module defines the [BarkPersister] trait and related data models used by the
//! wallet to store and retrieve state. Implementors can provide their own storage backends
//! (e.g., SQLite, PostgreSQL, in-memory, mobile key/value stores) by implementing the
//! [BarkPersister] trait.
//!
//! Design goals
//! - Clear separation between wallet logic and storage.
//! - Transactional semantics where appropriate (round state transitions, movement recording).
//! - Portability across different platforms and environments.
//!
//! Typical usage
//! - Applications construct a concrete persister (for example, a SQLite-backed client) and
//!   pass it to the [crate::Wallet]. The [crate::Wallet] only depends on this trait for reads/writes.
//! - Custom wallet implementations can reuse this trait to remain compatible with Bark
//!   storage expectations without depending on a specific database.
//! - A default rusqlite implementation is provided by [sqlite::SqliteClient].

pub mod adaptor;
pub mod models;
#[cfg(feature = "sqlite")]
pub mod sqlite;
#[cfg(test)]
pub(crate) mod test_suite;


use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use bitcoin::bip32::Fingerprint;
use bitcoin::{Amount, Transaction, Txid};
use bitcoin::secp256k1::PublicKey;
use chrono::DateTime;
use lightning_invoice::Bolt11Invoice;
#[cfg(feature = "onchain-bdk")]
use bdk_wallet::ChangeSet;

use ark::{Vtxo, VtxoId};
use ark::lightning::{PaymentHash, Preimage};
use ark::vtxo::Full;

use crate::WalletProperties;
use crate::actions::{WalletActionCheckpoint, WalletActionId};
use crate::exit::{ExitTxOrigin, ExitStateKind};
use crate::persist::models::{
	PaidInvoice, RoundStateId, SettledLightningReceive,
	StoredExit, StoredRoundState, Unlocked, PendingOffboard,
};
use crate::movement::{Movement, MovementId, MovementStatus, MovementSubsystem, PaymentMethod};
use crate::movement::update::MovementUpdate;
use crate::round::RoundState;
use crate::vtxo::{VtxoState, VtxoStateKind, WalletVtxo};

/// Storage interface for Bark wallets.
///
/// Implement this trait to plug a custom persistence backend. The wallet uses it to:
/// - Initialize and read wallet properties and configuration.
/// - Record movements (spends/receives), recipients, and enforce [Vtxo] state transitions.
/// - Manage round lifecycles (attempts, pending confirmation, confirmations/cancellations).
/// - Persist ephemeral protocol artifacts (e.g., secret nonces) transactionally.
/// - Track Lightning receives and preimage revelation.
/// - Track exit-related data and associated child transactions.
/// - Persist the last synchronized Ark block height.
///
/// Feature integration:
/// - With the `onchain-bdk` feature, methods are provided to initialize and persist a BDK
///   wallet ChangeSet in the same storage.
///
/// Notes for implementors:
/// - Ensure that operations that change multiple records (e.g., registering a movement,
///   storing round state transitions) are executed transactionally.
/// - Enforce state integrity by verifying allowed_old_states before updating a [Vtxo] state.
/// - If your backend is not thread-safe, prefer a short-lived connection per call or use
///   an internal pool with checked-out connections per operation.
/// - Return precise errors so callers can surface actionable diagnostics.
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
pub trait BarkPersister: Send + Sync + 'static {
	/// Check if the wallet is initialized.
	///
	/// Returns:
	/// - `Ok(true)` if the wallet is initialized.
	/// - `Ok(false)` if the wallet is not initialized.
	///
	/// Errors:
	/// - Returns an error if the query fails.
	async fn is_initialized(&self) -> anyhow::Result<bool> {
		let tx = self.new_transaction(true).await?;
		let initialized = tx.read_properties().await?.is_some();
		tx.commit().await?;
		Ok(initialized)
	}

	/// Open a new database transaction.
	///
	/// Prefer the [`read`](BarkPersisterExt::read) / [`write`](BarkPersisterExt::write)
	/// helpers, which handle commit-on-success and rollback-on-error for you,
	/// over driving the returned [PersisterTransaction] by hand. A write
	/// transaction (`read_only = false`) commits or rolls back as a unit; a
	/// read-only transaction performs no writes.
	async fn new_transaction(&self, read_only: bool)
		-> anyhow::Result<BoxPersisterTransaction<'_>>;

	/// Initialize the onchain BDK wallet and return any previously stored ChangeSet.
	///
	/// Must be called before storing any new BDK changesets to bootstrap the BDK state.
	///
	/// Feature: only available with `onchain-bdk`.
	///
	/// Returns:
	/// - `Ok(ChangeSet)` containing the previously persisted BDK state (possibly empty).
	///
	/// Errors:
	/// - Returns an error if the BDK state cannot be created or loaded.
	#[cfg(feature = "onchain-bdk")]
	async fn initialize_bdk_wallet(&self) -> anyhow::Result<ChangeSet>;

	/// Persist an incremental BDK ChangeSet.
	///
	/// The changeset should be applied atomically. Callers typically obtain the changeset
	/// from a BDK wallet instance after mutating wallet state (e.g., sync).
	///
	/// Feature: only available with `onchain-bdk`.
	///
	/// Parameters:
	/// - changeset: The BDK ChangeSet to persist.
	///
	/// Errors:
	/// - Returns an error if the changeset cannot be written.
	#[cfg(feature = "onchain-bdk")]
	async fn store_bdk_wallet_changeset(&self, changeset: &ChangeSet) -> anyhow::Result<()>;

}

/// Return the recommended [`BarkPersister`] backend for the current
/// build target.
///
/// UNIX and Windows platforms require datadir, wasm32 requires fingerprint.
#[allow(unreachable_code)]
pub async fn platform_default(
	datadir: Option<impl Into<PathBuf>>,
	wallet_fingerprint: Option<Fingerprint>,
) -> anyhow::Result<Arc<dyn BarkPersister>> {
	#[cfg(all(target_arch = "wasm32", feature = "indexed-db"))]
	{
		let _ = datadir;
		let fingerprint = wallet_fingerprint
			.context("wallet fingerprint argument is required for this platform")?;
		let client = crate::persist::adaptor::indexed_db::IndexedDbClient::open(
			&fingerprint.to_string(),
		).await?;
		return Ok(Arc::new(self::adaptor::StorageAdaptorWrapper::new(client)))
	}

	#[cfg(all(any(unix, windows), not(target_arch = "wasm32"), feature = "sqlite"))]
	{
		let _ = wallet_fingerprint;
		let datadir = datadir.context("datadir argument is required for this platform")?;
		let dbfile = {
			let mut buf = datadir.into();
			buf.push(crate::persist::sqlite::DEFAULT_DB_FILE);
			buf
		};
		return Ok(Arc::new(crate::persist::sqlite::SqliteClient::open(dbfile)?));
	}

	bail!("persist::platform_default: no default backend for this target");
}

/// A boxed [PersisterTransaction], borrowed from the persister that opened it.
///
/// [PersisterTransaction] is `Send + Sync` (like [BarkPersister]), so the boxed
/// form is too; the lifetime ties it to the persister it came from.
pub type BoxPersisterTransaction<'a> = Box<dyn PersisterTransaction + 'a>;

/// A single, backend-agnostic database transaction.
///
/// This is where all storage operations live. [BarkPersister] is just a factory
/// for these ([BarkPersister::new_transaction]); callers run operations through
/// the [`read`](BarkPersisterExt::read) / [`write`](BarkPersisterExt::write)
/// helpers, which open a transaction, run the closure, and commit on success /
/// roll back on error. Each backend (sqlite, key-value adaptors, indexed-db)
/// provides its own implementation with the appropriate atomicity guarantees.
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
pub trait PersisterTransaction: Send + Sync {
	/// Read the stored wallet properties, if the wallet is initialized.
	async fn read_properties(&self) -> anyhow::Result<Option<WalletProperties>>;

	/// Initialize the wallet with the given properties.
	async fn init_wallet(&self, properties: &WalletProperties) -> anyhow::Result<()>;

	/// Set the server public key in the wallet properties.
	async fn set_server_pubkey(&self, server_pubkey: PublicKey) -> anyhow::Result<()>;

	/// Set the server mailbox public key in the wallet properties.
	async fn set_server_mailbox_pubkey(&self, server_mailbox_pubkey: PublicKey) -> anyhow::Result<()>;

	/// Create a new movement in the given state and return its id.
	async fn create_new_movement(
		&self,
		status: MovementStatus,
		subsystem: &MovementSubsystem,
		time: DateTime<chrono::Local>,
		action_id: Option<&str>,
	) -> anyhow::Result<MovementId>;

	/// Atomically look up the movement owned by `action_id`, or create it and
	/// apply `update` as its initial state.
	///
	/// Returns the movement id and whether it was newly created.
	async fn get_or_create_movement_for_action(
		&self,
		subsystem: &MovementSubsystem,
		time: DateTime<chrono::Local>,
		action_id: &str,
		update: MovementUpdate,
	) -> anyhow::Result<(MovementId, bool)>;

	/// Persist the given movement state.
	async fn update_movement(&self, movement: &Movement) -> anyhow::Result<()>;

	/// Fetch a movement by its id.
	async fn get_movement_by_id(&self, movement_id: MovementId) -> anyhow::Result<Movement>;

	/// Return all movements.
	async fn get_all_movements(&self) -> anyhow::Result<Vec<Movement>>;

	/// Return all movements that used the given payment method.
	async fn get_movements_by_payment_method(
		&self,
		payment_method: &PaymentMethod,
	) -> anyhow::Result<Vec<Movement>>;

	/// Store a round state and return its id.
	async fn store_round_state(&self, round_state: &RoundState) -> anyhow::Result<RoundStateId>;

	/// Update an existing round state.
	async fn update_round_state(&self, round_state: &StoredRoundState) -> anyhow::Result<()>;

	/// Remove a round state.
	async fn remove_round_state(&self, round_state: &StoredRoundState) -> anyhow::Result<()>;

	/// Fetch a round state by id.
	async fn get_round_state_by_id(&self, id: RoundStateId) -> anyhow::Result<Option<StoredRoundState<Unlocked>>>;

	/// Return the ids of all pending round states.
	async fn get_pending_round_state_ids(&self) -> anyhow::Result<Vec<RoundStateId>>;

	/// Store a pending offboard.
	async fn store_pending_offboard(&self, pending: &PendingOffboard) -> anyhow::Result<()>;

	/// Return all pending offboards.
	async fn get_pending_offboards(&self) -> anyhow::Result<Vec<PendingOffboard>>;

	/// Remove the pending offboard for the given movement.
	async fn remove_pending_offboard(&self, movement_id: MovementId) -> anyhow::Result<()>;

	/// Store a derived vtxo public key at the given index.
	async fn store_vtxo_key(&self, index: u32, public_key: PublicKey) -> anyhow::Result<()>;

	/// Return the highest used vtxo key index, if any.
	async fn get_last_vtxo_key_index(&self) -> anyhow::Result<Option<u32>>;

	/// Return the index a public key was derived at, if known.
	async fn get_public_key_idx(&self, public_key: &PublicKey) -> anyhow::Result<Option<u32>>;

	/// Return the stored mailbox checkpoint (0 if unset).
	async fn get_mailbox_checkpoint(&self) -> anyhow::Result<u64>;

	/// Store the mailbox checkpoint.
	async fn store_mailbox_checkpoint(&self, checkpoint: u64) -> anyhow::Result<()>;

	/// Insert or update a wallet action checkpoint.
	async fn upsert_wallet_action_checkpoint(
		&self,
		id: &WalletActionId,
		checkpoint: &WalletActionCheckpoint,
	) -> anyhow::Result<()>;

	/// Fetch a wallet action checkpoint by id.
	async fn get_wallet_action_checkpoint(
		&self,
		id: &WalletActionId,
	) -> anyhow::Result<Option<WalletActionCheckpoint>>;

	/// Return all wallet action checkpoints.
	async fn get_all_wallet_action_checkpoints(
		&self,
	) -> anyhow::Result<Vec<WalletActionCheckpoint>>;

	/// Remove a wallet action checkpoint by id.
	async fn remove_wallet_action_checkpoint(&self, id: &WalletActionId) -> anyhow::Result<()>;

	/// Store the given vtxos with their initial states.
	async fn store_vtxos(&self, vtxos: &[(&Vtxo<Full>, &VtxoState)]) -> anyhow::Result<()>;

	/// Fetch a wallet vtxo by id.
	async fn get_wallet_vtxo(&self, id: VtxoId) -> anyhow::Result<Option<WalletVtxo>>;

	/// Return all wallet vtxos.
	async fn get_all_vtxos(&self) -> anyhow::Result<Vec<WalletVtxo>>;

	/// Return all vtxos in one of the given states.
	async fn get_vtxos_by_state(&self, state: &[VtxoStateKind]) -> anyhow::Result<Vec<WalletVtxo>>;

	/// Fetch the full vtxo for the given id.
	async fn get_full_vtxo(&self, id: VtxoId) -> anyhow::Result<Option<Vtxo<Full>>>;

	/// Fetch the full vtxos for the given ids.
	async fn get_full_vtxos(&self, ids: &[VtxoId]) -> anyhow::Result<Vec<Vtxo<Full>>>;

	/// Remove a vtxo, returning the full vtxo if it existed.
	async fn remove_vtxo(&self, id: VtxoId) -> anyhow::Result<Option<Vtxo<Full>>>;

	/// Return whether the given vtxo is recorded as spent.
	async fn has_spent_vtxo(&self, id: VtxoId) -> anyhow::Result<bool>;

	/// Transition a vtxo to `new_state`, asserting its current state is allowed.
	async fn update_vtxo_state_checked(
		&self,
		vtxo_id: VtxoId,
		new_state: VtxoState,
		allowed_old_states: &[VtxoStateKind],
	) -> anyhow::Result<WalletVtxo>;

	/// Transition several vtxos to `new_state`, asserting each is in an allowed state.
	async fn update_vtxo_states_checked(
		&self,
		vtxo_ids: &[VtxoId],
		new_state: VtxoState,
		allowed_old_states: &[VtxoStateKind],
	) -> anyhow::Result<()>;

	/// Record a paid invoice for replay protection.
	async fn record_paid_invoice(
		&self,
		payment_hash: PaymentHash,
		preimage: Preimage,
	) -> anyhow::Result<()>;

	/// Fetch a previously paid invoice, if any.
	async fn get_paid_invoice(
		&self,
		payment_hash: PaymentHash,
	) -> anyhow::Result<Option<PaidInvoice>>;

	/// Record a settled incoming lightning receive, ignore if already exists.
	async fn record_settled_lightning_receive(
		&self,
		payment_hash: PaymentHash,
		preimage: Preimage,
		invoice: &Bolt11Invoice,
		amount: Amount,
	) -> anyhow::Result<()>;

	/// Look up a settled lightning receive record by payment hash.
	async fn get_settled_lightning_receive(
		&self,
		payment_hash: PaymentHash,
	) -> anyhow::Result<Option<SettledLightningReceive>>;

	/// Store an exit vtxo entry.
	async fn store_exit_vtxo_entry(&self, exit: &StoredExit) -> anyhow::Result<()>;

	/// Remove an exit vtxo entry by id.
	async fn remove_exit_vtxo_entry(&self, id: &VtxoId) -> anyhow::Result<()>;

	/// Return all exit vtxo entries.
	async fn get_exit_vtxo_entries(&self) -> anyhow::Result<Vec<StoredExit>>;

	/// Return all exit vtxo entries whose state matches any of the given kinds.
	async fn get_exit_vtxo_entries_with_states(
		&self,
		states: &[ExitStateKind],
	) -> anyhow::Result<Vec<StoredExit>>;

	/// Fetch the exit entry for a single [Vtxo] ID, if any.
	async fn get_exit_vtxo_entry(&self, id: &VtxoId) -> anyhow::Result<Option<StoredExit>>;

	/// Store an exit child transaction.
	async fn store_exit_child_tx(
		&self,
		exit_txid: Txid,
		child_tx: &Transaction,
		origin: ExitTxOrigin,
	) -> anyhow::Result<()>;

	/// Fetch the exit child transaction for the given exit txid, if any.
	async fn get_exit_child_tx(
		&self,
		exit_txid: Txid,
	) -> anyhow::Result<Option<(Transaction, ExitTxOrigin)>>;

	/// Commit the transaction, persisting all writes.
	async fn commit(&self) -> anyhow::Result<()>;

	/// Roll back the transaction, discarding all writes.
	async fn rollback(&self) -> anyhow::Result<()>;
}

/// A borrowed handle to an open [PersisterTransaction], passed to the closures
/// run by [`BarkPersisterExt::read`] / [`BarkPersisterExt::write`].
///
/// It dereferences to the underlying [PersisterTransaction], so the closure can
/// call any operation directly (`tx.create_new_movement(..)`). This concrete
/// wrapper (rather than a bare `&dyn PersisterTransaction`) is what lets async
/// closures be higher-ranked over the transaction's lifetime.
pub struct PersisterTx<'a> {
	inner: &'a dyn PersisterTransaction,
}

impl<'a> std::ops::Deref for PersisterTx<'a> {
	type Target = dyn PersisterTransaction + 'a;

	fn deref(&self) -> &Self::Target {
		self.inner
	}
}

/// Ergonomic transaction helpers, available on every [BarkPersister].
///
/// [`read`](Self::read) / [`write`](Self::write) run a closure inside a
/// transaction, committing on success and (for writes) rolling back on error.
/// They are generic over the closure's return type, so they live here rather
/// than on [BarkPersister] itself (which must stay object-safe for
/// `Arc<dyn BarkPersister>`); the blanket impl makes them callable on a trait
/// object all the same.
#[allow(async_fn_in_trait)]
pub trait BarkPersisterExt: BarkPersister {
	/// Run `f` inside a read-only transaction.
	async fn read<R, F>(&self, f: F) -> anyhow::Result<R>
	where
		F: AsyncFnOnce(&PersisterTx<'_>) -> anyhow::Result<R>,
	{
		let tx = self.new_transaction(true).await?;
		let ret = {
			let handle = PersisterTx { inner: &*tx };
			f(&handle).await
		};
		// Read-only: nothing was written, so always finish cleanly. A body
		// error is returned as-is rather than masquerading as a tx failure.
		tx.commit().await?;
		ret
	}

	/// Run `f` inside a write transaction, committing on `Ok` and rolling back on `Err`.
	async fn write<R, F>(&self, f: F) -> anyhow::Result<R>
	where
		F: AsyncFnOnce(&PersisterTx<'_>) -> anyhow::Result<R>,
	{
		let tx = self.new_transaction(false).await?;
		let ret = {
			let handle = PersisterTx { inner: &*tx };
			f(&handle).await
		};
		match ret {
			Ok(r) => {
				tx.commit().await?;
				Ok(r)
			},
			Err(e) => {
				tx.rollback().await?;
				Err(e)
			},
		}
	}
}

impl<T: BarkPersister + ?Sized> BarkPersisterExt for T {}
