//! SQLite persistence backend for Bark.
//!
//! This module provides a concrete implementation of the `BarkPersister` trait
//! backed by a local SQLite database. It encapsulates schema creation and
//! migrations, typed query helpers, and conversions between in-memory models
//! and their stored representations. Operations are performed using explicit
//! connections and transactions to ensure atomic updates across related tables,
//! covering wallet properties, movements, vtxos and their states, round
//! lifecycle data, Lightning receives, exit tracking, and sync metadata.

mod convert;
mod migrations;
mod query;


use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::Context;
use bitcoin::{Amount, Txid};
use bitcoin::secp256k1::PublicKey;
use chrono::DateTime;
use lightning_invoice::Bolt11Invoice;
use log::debug;
use rusqlite::Connection;

use ark::{Vtxo, VtxoId};
use ark::lightning::{PaymentHash, Preimage};
use ark::vtxo::Full;

use crate::WalletProperties;
use crate::actions::{WalletActionCheckpoint, WalletActionId};
use crate::exit::{ExitStateKind, ExitTxOrigin};
use crate::movement::{Movement, MovementId, MovementStatus, MovementSubsystem, PaymentMethod};
use crate::movement::update::MovementUpdate;
use crate::persist::{
	BarkPersister, BarkPersisterExt, BoxPersisterTransaction, PersisterTransaction, RoundStateId,
	StoredRoundState, Unlocked,
};
use crate::persist::models::{
	PaidInvoice, PendingOffboard, SettledLightningReceive,
	StoredExit,
};
use crate::round::RoundState;
use crate::vtxo::{VtxoState, VtxoStateKind, WalletVtxo};


/// The default sqlite db file for when no file path was provided
pub const DEFAULT_DB_FILE: &str = "db.sqlite";

/// An implementation of the BarkPersister using rusqlite. Changes are persisted using the given
/// [PathBuf].
#[derive(Debug, Clone)]
pub struct SqliteClient {
	connection_string: PathBuf,
}

impl SqliteClient {
	/// Open a new [SqliteClient] with the given file path
	pub fn open(db_file: impl AsRef<Path>) -> anyhow::Result<SqliteClient> {
		let path = db_file.as_ref().to_path_buf();

		debug!("Opening database at {}", path.display());
		let mut conn = rusqlite::Connection::open(&path)
			.with_context(|| format!("Error connecting to database {}", path.display()))?;

		// The db holds wallet state. New wallets are hardened at creation; for
		// older or externally-created dbs we only warn rather than chmod on
		// every open, which would override a deliberate setup.
		crate::fs_perms::warn_if_loose(&path, 0o600);

		let migrations = migrations::MigrationContext::new();
		migrations.do_all_migrations(&mut conn)?;

		Ok( Self { connection_string: path })
	}

	fn connect(&self) -> anyhow::Result<Connection> {
		let conn = rusqlite::Connection::open(&self.connection_string)
			.with_context(|| format!("Error connecting to database {}", self.connection_string.display()))?;
		// WAL lets a writer commit against its own snapshot without waiting for
		// readers on other connections. In the default rollback-journal mode a
		// writer's COMMIT blocks until every other connection drops its read lock,
		// and because rusqlite calls block the executor thread, a transaction held
		// across an await that triggers other DB work deadlocks — and SQLite returns
		// SQLITE_BUSY immediately (the busy_timeout handler is bypassed for that
		// lock-upgrade case). WAL removes that reader-vs-writer contention.
		// NB execute_batch (not pragma_update): `journal_mode` returns the new mode
		// as a row, which pragma_update rejects at runtime.
		conn.execute_batch("PRAGMA journal_mode=WAL;")
			.context("failed to enable sqlite WAL mode")?;
		// Concurrent writers still serialize on the single-writer lock; wait for it
		// instead of failing with SQLITE_BUSY.
		conn.busy_timeout(std::time::Duration::from_secs(30))
			.context("failed to set sqlite busy_timeout")?;
		Ok(conn)
	}
}

/// A SQLite-backed [PersisterTransaction].
///
/// Owns its own connection. We can't use rusqlite's borrow-based
/// [`Connection::transaction`](rusqlite::Connection::transaction) here because
/// it borrows the connection, whereas the transaction must outlive
/// [`SqliteClient::new_transaction`] as a [`BoxPersisterTransaction`]. Instead a
/// write transaction issues a manual `BEGIN`, and [`commit`](Self::commit) /
/// [`rollback`](Self::rollback) issue the matching `COMMIT`/`ROLLBACK`. Dropping
/// an uncommitted write transaction lets SQLite roll it back when the
/// connection closes.
///
/// The connection is held behind a [`Mutex`] so the transaction is `Sync`
/// (rusqlite's [`Connection`] is `Send` but not `Sync`); this keeps the
/// persister's futures `Send` on native targets, matching the rest of bark. No
/// lock is ever held across an `.await`, so there is no deadlock surface.
pub struct SqliteTransaction {
	conn: Mutex<Connection>,
	read_only: bool,
}

#[async_trait]
impl PersisterTransaction for SqliteTransaction {
	async fn create_new_movement(&self,
		status: MovementStatus,
		subsystem: &MovementSubsystem,
		time: DateTime<chrono::Local>,
		action_id: Option<&str>,
	) -> anyhow::Result<MovementId> {
		let conn = self.conn.lock().unwrap();
		query::create_new_movement(&conn, status, subsystem, time, action_id)
	}

	async fn get_or_create_movement_for_action(
		&self,
		subsystem: &MovementSubsystem,
		time: DateTime<chrono::Local>,
		action_id: &str,
		update: MovementUpdate,
	) -> anyhow::Result<(MovementId, bool)> {
		let conn = self.conn.lock().unwrap();
		match query::get_movement_id_by_action(&conn, action_id)? {
			Some(id) => Ok((id, false)),
			None => {
				let id = query::create_new_movement(
					&conn, MovementStatus::Pending, subsystem, time, Some(action_id))?;
				let mut movement = query::get_movement_by_id(&conn, id)?;
				update.apply_to(&mut movement, time);
				query::update_movement(&conn, &movement)?;
				Ok((id, true))
			},
		}
	}

	async fn update_movement(&self, movement: &Movement) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::update_movement(&conn, movement)
	}

	async fn get_movement_by_id(&self, movement_id: MovementId) -> anyhow::Result<Movement> {
		let conn = self.conn.lock().unwrap();
		query::get_movement_by_id(&conn, movement_id)
	}

	async fn get_all_movements(&self) -> anyhow::Result<Vec<Movement>> {
		let conn = self.conn.lock().unwrap();
		query::get_all_movements(&conn)
	}

	async fn get_movements_by_payment_method(
		&self,
		payment_method: &PaymentMethod,
	) -> anyhow::Result<Vec<Movement>> {
		let conn = self.conn.lock().unwrap();
		query::get_movements_by_payment_method(&conn, payment_method)
	}

	async fn read_properties(&self) -> anyhow::Result<Option<WalletProperties>> {
		let conn = self.conn.lock().unwrap();
		Ok(query::fetch_properties(&conn)?)
	}

	async fn init_wallet(&self, properties: &WalletProperties) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::set_properties(&conn, properties)?;
		Ok(())
	}

	async fn set_server_pubkey(&self, server_pubkey: PublicKey) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::set_server_pubkey(&conn, &server_pubkey)?;
		Ok(())
	}

	async fn set_server_mailbox_pubkey(&self, server_mailbox_pubkey: PublicKey) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::set_server_mailbox_pubkey(&conn, &server_mailbox_pubkey)?;
		Ok(())
	}

	async fn store_round_state(&self, round_state: &RoundState) -> anyhow::Result<RoundStateId> {
		let conn = self.conn.lock().unwrap();
		query::store_round_state(&conn, round_state)
	}

	async fn update_round_state(&self, round_state: &StoredRoundState) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::update_round_state(&conn, round_state)?;
		Ok(())
	}

	async fn remove_round_state(&self, round_state: &StoredRoundState) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::remove_round_state(&conn, round_state.id())?;
		Ok(())
	}

	async fn get_round_state_by_id(&self, id: RoundStateId) -> anyhow::Result<Option<StoredRoundState<Unlocked>>> {
		let conn = self.conn.lock().unwrap();
		query::get_round_state_by_id(&conn, id)
	}

	async fn get_pending_round_state_ids(&self) -> anyhow::Result<Vec<RoundStateId>> {
		let conn = self.conn.lock().unwrap();
		query::get_pending_round_state_ids(&conn)
	}

	async fn store_pending_offboard(&self, pending: &PendingOffboard) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::store_pending_offboard(&conn, pending)?;
		Ok(())
	}

	async fn get_pending_offboards(&self) -> anyhow::Result<Vec<PendingOffboard>> {
		let conn = self.conn.lock().unwrap();
		query::get_all_pending_offboards(&conn)
	}

	async fn remove_pending_offboard(&self, movement_id: MovementId) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::remove_pending_offboard(&conn, movement_id)?;
		Ok(())
	}

	async fn store_vtxo_key(&self, index: u32, public_key: PublicKey) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::store_vtxo_key(&conn, index, public_key)
	}

	async fn get_last_vtxo_key_index(&self) -> anyhow::Result<Option<u32>> {
		let conn = self.conn.lock().unwrap();
		query::get_last_vtxo_key_index(&conn)
	}

	async fn get_public_key_idx(&self, public_key: &PublicKey) -> anyhow::Result<Option<u32>> {
		let conn = self.conn.lock().unwrap();
		query::get_public_key_idx(&conn, public_key)
	}

	async fn get_mailbox_checkpoint(&self) -> anyhow::Result<u64> {
		let conn = self.conn.lock().unwrap();
		query::get_mailbox_checkpoint(&conn)
	}

	async fn store_mailbox_checkpoint(&self, checkpoint: u64) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::store_mailbox_checkpoint(&conn, checkpoint)?;
		Ok(())
	}

	async fn upsert_wallet_action_checkpoint(
		&self,
		id: &WalletActionId,
		checkpoint: &WalletActionCheckpoint,
	) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::upsert_wallet_action_checkpoint(&conn, id, checkpoint)
	}

	async fn get_wallet_action_checkpoint(
		&self,
		id: &WalletActionId,
	) -> anyhow::Result<Option<WalletActionCheckpoint>> {
		let conn = self.conn.lock().unwrap();
		query::get_wallet_action_checkpoint(&conn, id)
	}

	async fn get_all_wallet_action_checkpoints(
		&self,
	) -> anyhow::Result<Vec<WalletActionCheckpoint>> {
		let conn = self.conn.lock().unwrap();
		query::get_all_wallet_action_checkpoints(&conn)
	}

	async fn remove_wallet_action_checkpoint(&self, id: &WalletActionId) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::remove_wallet_action_checkpoint(&conn, id)
	}

	async fn store_vtxos(&self, vtxos: &[(&Vtxo<Full>, &VtxoState)]) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		for (vtxo, state) in vtxos {
			query::store_vtxo_with_initial_state(&conn, vtxo, state)?;
		}
		Ok(())
	}

	async fn get_wallet_vtxo(&self, id: VtxoId) -> anyhow::Result<Option<WalletVtxo>> {
		let conn = self.conn.lock().unwrap();
		query::get_wallet_vtxo_by_id(&conn, id)
	}

	async fn get_all_vtxos(&self) -> anyhow::Result<Vec<WalletVtxo>> {
		let conn = self.conn.lock().unwrap();
		query::get_all_vtxos(&conn)
	}

	async fn get_vtxos_by_state(&self, state: &[VtxoStateKind]) -> anyhow::Result<Vec<WalletVtxo>> {
		let conn = self.conn.lock().unwrap();
		query::get_vtxos_by_state(&conn, state)
	}

	async fn get_full_vtxo(&self, id: VtxoId) -> anyhow::Result<Option<Vtxo<Full>>> {
		let conn = self.conn.lock().unwrap();
		query::get_full_vtxo_by_id(&conn, id)
	}

	async fn get_full_vtxos(&self, ids: &[VtxoId]) -> anyhow::Result<Vec<Vtxo<Full>>> {
		let conn = self.conn.lock().unwrap();
		query::get_full_vtxos_by_ids(&conn, ids)
	}

	async fn remove_vtxo(&self, id: VtxoId) -> anyhow::Result<Option<Vtxo<Full>>> {
		let conn = self.conn.lock().unwrap();
		query::delete_vtxo(&conn, id)
	}

	async fn has_spent_vtxo(&self, id: VtxoId) -> anyhow::Result<bool> {
		let conn = self.conn.lock().unwrap();
		let state: Option<VtxoState> = query::get_vtxo_state(&conn, id)?;
		Ok(state.map(|s| s == VtxoState::Spent).unwrap_or(false))
	}

	async fn update_vtxo_state_checked(
		&self,
		vtxo_id: VtxoId,
		new_state: VtxoState,
		allowed_old_states: &[VtxoStateKind],
	) -> anyhow::Result<WalletVtxo> {
		let conn = self.conn.lock().unwrap();
		query::update_vtxo_state_checked(&conn, vtxo_id, new_state, allowed_old_states)
	}

	async fn update_vtxo_states_checked(
		&self,
		vtxo_ids: &[VtxoId],
		new_state: VtxoState,
		allowed_old_states: &[VtxoStateKind],
	) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::update_vtxo_states_checked(&conn, vtxo_ids, new_state, allowed_old_states)?;
		Ok(())
	}

	async fn record_paid_invoice(
		&self,
		payment_hash: PaymentHash,
		preimage: Preimage,
	) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::record_paid_invoice(&conn, payment_hash, preimage)
	}

	async fn get_paid_invoice(
		&self,
		payment_hash: PaymentHash,
	) -> anyhow::Result<Option<PaidInvoice>> {
		let conn = self.conn.lock().unwrap();
		query::get_paid_invoice(&conn, payment_hash)
	}

	async fn record_settled_lightning_receive(
		&self,
		payment_hash: PaymentHash,
		preimage: Preimage,
		invoice: &Bolt11Invoice,
		amount: Amount,
	) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::record_settled_lightning_receive(&conn, payment_hash, preimage, invoice, amount)
	}

	async fn get_settled_lightning_receive(
		&self,
		payment_hash: PaymentHash,
	) -> anyhow::Result<Option<SettledLightningReceive>> {
		let conn = self.conn.lock().unwrap();
		query::get_settled_lightning_receive(&conn, payment_hash)
	}

	async fn store_exit_vtxo_entry(&self, exit: &StoredExit) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::store_exit_vtxo_entry(&conn, exit)?;
		Ok(())
	}

	async fn remove_exit_vtxo_entry(&self, id: &VtxoId) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::remove_exit_vtxo_entry(&conn, id)?;
		Ok(())
	}

	async fn get_exit_vtxo_entries(&self) -> anyhow::Result<Vec<StoredExit>> {
		let conn = self.conn.lock().unwrap();
		query::get_exit_vtxo_entries(&conn)
	}

	async fn store_exit_child_tx(
		&self,
		exit_txid: Txid,
		child_tx: &bitcoin::Transaction,
		origin: ExitTxOrigin,
	) -> anyhow::Result<()> {
		let conn = self.conn.lock().unwrap();
		query::store_exit_child_tx(&conn, exit_txid, child_tx, origin)?;
		Ok(())
	}

	async fn get_exit_child_tx(
		&self,
		exit_txid: Txid,
	) -> anyhow::Result<Option<(bitcoin::Transaction, ExitTxOrigin)>> {
		let conn = self.conn.lock().unwrap();
		query::get_exit_child_tx(&conn, exit_txid)
	}

	async fn commit(&self) -> anyhow::Result<()> {
		if !self.read_only {
			self.conn.lock().unwrap().execute_batch("COMMIT")?;
		}
		Ok(())
	}

	async fn rollback(&self) -> anyhow::Result<()> {
		if !self.read_only {
			self.conn.lock().unwrap().execute_batch("ROLLBACK")?;
		}
		Ok(())
	}
}

#[async_trait]
impl BarkPersister for SqliteClient {
	async fn new_transaction(&self, read_only: bool)
		-> anyhow::Result<BoxPersisterTransaction<'_>>
	{
		let conn = self.connect()?;
		if !read_only {
			// IMMEDIATE takes the write lock up front; a deferred BEGIN can deadlock
			// two read-then-write txs on the SHARED->RESERVED upgrade (which
			// busy_timeout can't break).
			conn.execute_batch("BEGIN IMMEDIATE")?;
		}
		Ok(Box::new(SqliteTransaction { conn: Mutex::new(conn), read_only }))
	}

	async fn init_wallet(&self, properties: &WalletProperties) -> anyhow::Result<()> {
		self.write(async |tx| tx.init_wallet(properties).await).await
	}

	#[cfg(feature = "onchain-bdk")]
	async fn initialize_bdk_wallet(&self) -> anyhow::Result<bdk_wallet::ChangeSet> {
	    let mut conn = self.connect()?;
		Ok(bdk_wallet::WalletPersister::initialize(&mut conn)?)
	}

	#[cfg(feature = "onchain-bdk")]
	async fn store_bdk_wallet_changeset(&self, changeset: &bdk_wallet::ChangeSet) -> anyhow::Result<()> {
	    let mut conn = self.connect()?;
		bdk_wallet::WalletPersister::persist(&mut conn, changeset)?;
		Ok(())
	}

	async fn read_properties(&self) -> anyhow::Result<Option<WalletProperties>> {
		self.read(async |tx| tx.read_properties().await).await
	}

	async fn set_server_pubkey(&self, server_pubkey: PublicKey) -> anyhow::Result<()> {
		self.write(async |tx| tx.set_server_pubkey(server_pubkey).await).await
	}

	async fn set_server_mailbox_pubkey(&self, server_mailbox_pubkey: PublicKey) -> anyhow::Result<()> {
		self.write(async |tx| tx.set_server_mailbox_pubkey(server_mailbox_pubkey).await).await
	}

	async fn create_new_movement(&self,
		status: MovementStatus,
		subsystem: &MovementSubsystem,
		time: DateTime<chrono::Local>,
		action_id: Option<&str>,
	) -> anyhow::Result<MovementId> {
		self.write(async |tx| tx.create_new_movement(status, subsystem, time, action_id).await).await
	}

	async fn get_or_create_movement_for_action(
		&self,
		subsystem: &MovementSubsystem,
		time: DateTime<chrono::Local>,
		action_id: &str,
		update: MovementUpdate,
	) -> anyhow::Result<(MovementId, bool)> {
		let mut conn = self.connect()?;
		let tx = conn.transaction()?;
		let result = match query::get_movement_id_by_action(&tx, action_id)? {
			Some(id) => (id, false),
			None => {
				let id = query::create_new_movement(
					&tx, MovementStatus::Pending, subsystem, time, Some(action_id))?;
				let mut movement = query::get_movement_by_id(&tx, id)?;
				update.apply_to(&mut movement, time);
				query::update_movement(&tx, &movement)?;
				(id, true)
			},
		};
		tx.commit()?;
		Ok(result)
	}

	async fn update_movement(&self, movement: &Movement) -> anyhow::Result<()> {
		self.write(async |tx| tx.update_movement(movement).await).await
	}

	async fn get_movement_by_id(&self, movement_id: MovementId) -> anyhow::Result<Movement> {
		self.read(async |tx| tx.get_movement_by_id(movement_id).await).await
	}

	async fn get_all_movements(&self) -> anyhow::Result<Vec<Movement>> {
		self.read(async |tx| tx.get_all_movements().await).await
	}

	async fn get_movements_by_payment_method(
		&self,
		payment_method: &PaymentMethod,
	) -> anyhow::Result<Vec<Movement>> {
		self.read(async |tx| tx.get_movements_by_payment_method(payment_method).await).await
	}

	async fn store_round_state(&self, round_state: &RoundState) -> anyhow::Result<RoundStateId> {
		self.write(async |tx| tx.store_round_state(round_state).await).await
	}

	async fn update_round_state(&self, state: &StoredRoundState) -> anyhow::Result<()> {
		self.write(async |tx| tx.update_round_state(state).await).await
	}

	async fn remove_round_state(&self, round_state: &StoredRoundState) -> anyhow::Result<()> {
		self.write(async |tx| tx.remove_round_state(round_state).await).await
	}

	async fn get_round_state_by_id(&self, id: RoundStateId) -> anyhow::Result<Option<StoredRoundState<Unlocked>>> {
		self.read(async |tx| tx.get_round_state_by_id(id).await).await
	}

	async fn get_pending_round_state_ids(&self) -> anyhow::Result<Vec<RoundStateId>> {
		self.read(async |tx| tx.get_pending_round_state_ids().await).await
	}

	async fn store_vtxos(
		&self,
		vtxos: &[(&Vtxo<Full>, &VtxoState)],
	) -> anyhow::Result<()> {
		self.write(async |tx| tx.store_vtxos(vtxos).await).await
	}

	async fn get_wallet_vtxo(&self, id: VtxoId) -> anyhow::Result<Option<WalletVtxo>> {
		self.read(async |tx| tx.get_wallet_vtxo(id).await).await
	}

	async fn get_all_vtxos(&self) -> anyhow::Result<Vec<WalletVtxo>> {
		self.read(async |tx| tx.get_all_vtxos().await).await
	}

	/// Get all VTXOs that are in one of the provided states
	async fn get_vtxos_by_state(&self, state: &[VtxoStateKind]) -> anyhow::Result<Vec<WalletVtxo>> {
		self.read(async |tx| tx.get_vtxos_by_state(state).await).await
	}

	async fn has_spent_vtxo(&self, id: VtxoId) -> anyhow::Result<bool> {
		self.read(async |tx| tx.has_spent_vtxo(id).await).await
	}

	async fn get_full_vtxo(&self, id: VtxoId) -> anyhow::Result<Option<Vtxo<Full>>> {
		self.read(async |tx| tx.get_full_vtxo(id).await).await
	}

	async fn get_full_vtxos(&self, ids: &[VtxoId]) -> anyhow::Result<Vec<Vtxo<Full>>> {
		self.read(async |tx| tx.get_full_vtxos(ids).await).await
	}

	async fn remove_vtxo(&self, id: VtxoId) -> anyhow::Result<Option<Vtxo<Full>>> {
		self.write(async |tx| tx.remove_vtxo(id).await).await
	}

	async fn store_vtxo_key(&self, index: u32, public_key: PublicKey) -> anyhow::Result<()> {
		self.write(async |tx| tx.store_vtxo_key(index, public_key).await).await
	}

	async fn get_last_vtxo_key_index(&self) -> anyhow::Result<Option<u32>> {
		self.read(async |tx| tx.get_last_vtxo_key_index().await).await
	}

	async fn get_public_key_idx(&self, public_key: &PublicKey) -> anyhow::Result<Option<u32>> {
		self.read(async |tx| tx.get_public_key_idx(public_key).await).await
	}

	async fn get_mailbox_checkpoint(&self) -> anyhow::Result<u64> {
		self.read(async |tx| tx.get_mailbox_checkpoint().await).await
	}

	async fn store_mailbox_checkpoint(&self, checkpoint: u64) -> anyhow::Result<()> {
		self.write(async |tx| tx.store_mailbox_checkpoint(checkpoint).await).await
	}

	async fn upsert_wallet_action_checkpoint(
		&self,
		id: &WalletActionId,
		checkpoint: &WalletActionCheckpoint,
	) -> anyhow::Result<()> {
		self.write(async |tx| tx.upsert_wallet_action_checkpoint(id, checkpoint).await).await
	}

	async fn get_wallet_action_checkpoint(
		&self,
		id: &WalletActionId,
	) -> anyhow::Result<Option<WalletActionCheckpoint>> {
		self.read(async |tx| tx.get_wallet_action_checkpoint(id).await).await
	}

	async fn get_all_wallet_action_checkpoints(
		&self,
	) -> anyhow::Result<Vec<WalletActionCheckpoint>> {
		self.read(async |tx| tx.get_all_wallet_action_checkpoints().await).await
	}

	async fn remove_wallet_action_checkpoint(
		&self,
		id: &WalletActionId,
	) -> anyhow::Result<()> {
		self.write(async |tx| tx.remove_wallet_action_checkpoint(id).await).await
	}

	async fn record_paid_invoice(
		&self,
		payment_hash: PaymentHash,
		preimage: Preimage,
	) -> anyhow::Result<()> {
		self.write(async |tx| tx.record_paid_invoice(payment_hash, preimage).await).await
	}

	async fn get_paid_invoice(
		&self,
		payment_hash: PaymentHash,
	) -> anyhow::Result<Option<PaidInvoice>> {
		self.read(async |tx| tx.get_paid_invoice(payment_hash).await).await
	}

	async fn record_settled_lightning_receive(
		&self,
		payment_hash: PaymentHash,
		preimage: Preimage,
		invoice: &Bolt11Invoice,
		amount: Amount,
	) -> anyhow::Result<()> {
		self.write(async |tx| {
			tx.record_settled_lightning_receive(payment_hash, preimage, invoice, amount).await
		}).await
	}

	async fn get_settled_lightning_receive(
		&self,
		payment_hash: PaymentHash,
	) -> anyhow::Result<Option<SettledLightningReceive>> {
		self.read(async |tx| tx.get_settled_lightning_receive(payment_hash).await).await
	}

	async fn store_exit_vtxo_entry(&self, exit: &StoredExit) -> anyhow::Result<()> {
		self.write(async |tx| tx.store_exit_vtxo_entry(exit).await).await
	}

	async fn remove_exit_vtxo_entry(&self, id: &VtxoId) -> anyhow::Result<()> {
		self.write(async |tx| tx.remove_exit_vtxo_entry(id).await).await
	}

	async fn get_exit_vtxo_entries(&self) -> anyhow::Result<Vec<StoredExit>> {
		self.read(async |tx| tx.get_exit_vtxo_entries().await).await
	}

	async fn get_exit_vtxo_entries_with_states(
		&self,
		states: &[ExitStateKind],
	) -> anyhow::Result<Vec<StoredExit>> {
		let conn = self.connect()?;
		query::get_exit_vtxo_entries_with_states(&conn, states)
	}

	async fn get_exit_vtxo_entry(&self, id: &VtxoId) -> anyhow::Result<Option<StoredExit>> {
		let conn = self.connect()?;
		query::get_exit_vtxo_entry(&conn, id)
	}

	async fn store_exit_child_tx(
		&self,
		exit_txid: Txid,
		child_tx: &bitcoin::Transaction,
		origin: ExitTxOrigin,
	) -> anyhow::Result<()> {
		self.write(async |tx| tx.store_exit_child_tx(exit_txid, child_tx, origin).await).await
	}

	async fn get_exit_child_tx(
		&self,
		exit_txid: Txid,
	) -> anyhow::Result<Option<(bitcoin::Transaction, ExitTxOrigin)>> {
		self.read(async |tx| tx.get_exit_child_tx(exit_txid).await).await
	}

	async fn update_vtxo_state_checked(
		&self,
		vtxo_id: VtxoId,
		new_state: VtxoState,
		allowed_old_states: &[VtxoStateKind]
	) -> anyhow::Result<WalletVtxo> {
		self.write(async |tx| {
			tx.update_vtxo_state_checked(vtxo_id, new_state, allowed_old_states).await
		}).await
	}

	async fn update_vtxo_states_checked(
		&self,
		vtxo_ids: &[VtxoId],
		new_state: VtxoState,
		allowed_old_states: &[VtxoStateKind],
	) -> anyhow::Result<()> {
		self.write(async |tx| {
			tx.update_vtxo_states_checked(vtxo_ids, new_state, allowed_old_states).await
		}).await
	}

	async fn store_pending_offboard(
		&self,
		pending: &PendingOffboard,
	) -> anyhow::Result<()> {
		self.write(async |tx| tx.store_pending_offboard(pending).await).await
	}

	async fn get_pending_offboards(&self) -> anyhow::Result<Vec<PendingOffboard>> {
		self.read(async |tx| tx.get_pending_offboards().await).await
	}

	async fn remove_pending_offboard(&self, movement_id: MovementId) -> anyhow::Result<()> {
		self.write(async |tx| tx.remove_pending_offboard(movement_id).await).await
	}
}

#[cfg(any(test, doc))]
pub mod helpers {
	use std::path::PathBuf;
	use std::str::FromStr;

	use rusqlite::Connection;

	/// Creates an in-memory sqlite connection.
	///
	/// It returns a [PathBuf] and a [Connection].
	/// The user should ensure the [Connection] isn't dropped
	/// until the test completes. If all connections are dropped during
	/// the test the entire database might be cleared.
	#[cfg(any(test, feature = "rand"))]
	pub fn in_memory_db() -> (PathBuf, Connection) {
		use rand::{distr, RngExt};

		// All tests run in the same process and share the same
		// cache. To ensure that each call to `in_memory` results
		// in a new database a random file-name is generated.
		//
		// This database is deleted once all connections are dropped
		let mut rng = rand::rng();
		let filename: String = (&mut rng).sample_iter(distr::Alphanumeric)
			.take(16).map(char::from).collect();

		let connection_string = format!("file:{}?mode=memory&cache=shared", filename);
		let pathbuf = PathBuf::from_str(&connection_string).unwrap();

		let conn = Connection::open(pathbuf.clone()).unwrap();
		(pathbuf.clone(), conn)
	}
}

#[cfg(test)]
mod test {
	use ark::ProtocolEncoding;
	use ark::test_util::VTXO_VECTORS;

	use crate::{persist::sqlite::helpers::in_memory_db, vtxo::VtxoState};
	use crate::persist::BarkPersisterExt;

	use super::*;

	/// The transaction helpers are atomic: a write transaction that fails rolls
	/// back every operation it performed, while one that succeeds commits them.
	#[tokio::test]
	async fn test_transaction_atomicity() {
		use crate::movement::{MovementStatus, MovementSubsystem};

		let (cs, conn) = in_memory_db();
		let db = SqliteClient::open(cs).unwrap();

		let subsystem = MovementSubsystem { name: "test".into(), kind: "test".into() };
		let time = chrono::Local::now();

		// A read transaction runs the body and commits.
		let n = db.read(async |_tx| Ok(7)).await.unwrap();
		assert_eq!(n, 7);

		// A write that returns Err rolls back: the movement it created must not
		// survive, and the error is surfaced to the caller.
		let res: anyhow::Result<()> = db.write(async |tx| {
			tx.create_new_movement(MovementStatus::Pending, &subsystem, time, None).await?;
			anyhow::bail!("force rollback");
		}).await;
		assert!(res.is_err());
		assert!(db.get_all_movements().await.unwrap().is_empty(), "rolled-back movement leaked");

		// A write that returns Ok commits, and a read transaction sees it.
		let id = db.write(async |tx| {
			tx.create_new_movement(MovementStatus::Pending, &subsystem, time, None).await
		}).await.unwrap();
		let fetched = db.read(async |tx| tx.get_movement_by_id(id).await).await.unwrap();
		assert_eq!(fetched.id, id);

		conn.close().unwrap();
	}

	#[tokio::test]
	async fn test_add_and_retrieve_vtxos() {
		let vtxo_1 = &VTXO_VECTORS.board_vtxo;
		let vtxo_2 = &VTXO_VECTORS.arkoor_htlc_out_vtxo;
		let vtxo_3 = &VTXO_VECTORS.round2_vtxo;

		let (cs, conn) = in_memory_db();
		let db = SqliteClient::open(cs).unwrap();

		db.store_vtxos(&[
			(vtxo_1, &VtxoState::Spendable), (vtxo_2, &VtxoState::Spendable)
		]).await.unwrap();

		// Check that vtxo-1 can be retrieved from the database. Listings
		// return the bare form, so compare against `to_bare()`.
		let vtxo_1_db = db.get_wallet_vtxo(vtxo_1.id()).await.expect("No error").expect("A vtxo was found");
		assert_eq!(vtxo_1_db.vtxo, vtxo_1.to_bare());

		// Hydrating to full should round-trip back to the original bytes.
		let vtxo_1_full = db.get_full_vtxo(vtxo_1.id()).await.unwrap().unwrap();
		assert_eq!(vtxo_1_full.serialize(), vtxo_1.serialize());

		// Verify that vtxo 3 is not in the database
		assert!(db.get_wallet_vtxo(vtxo_3.id()).await.expect("No error").is_none());

		// Verify that we have two entries in the database
		let vtxos = db.get_vtxos_by_state(&[VtxoStateKind::Spendable]).await.unwrap();
		assert_eq!(vtxos.len(), 2);
		assert!(vtxos.iter().any(|v| v.vtxo == vtxo_1.to_bare()));
		assert!(vtxos.iter().any(|v| v.vtxo == vtxo_2.to_bare()));
		assert!(!vtxos.iter().any(|v| v.vtxo == vtxo_3.to_bare()));

		// Verify that we can mark a vtxo as spent
		db.update_vtxo_state_checked(
			vtxo_1.id(), VtxoState::Spent, &VtxoStateKind::UNSPENT_STATES,
		).await.unwrap();

		let vtxos = db.get_vtxos_by_state(&[VtxoStateKind::Spendable]).await.unwrap();
		assert_eq!(vtxos.len(), 1);

		// Add the third entry to the database
		db.store_vtxos(&[(vtxo_3, &VtxoState::Spendable)]).await.unwrap();

		let vtxos = db.get_vtxos_by_state(&[VtxoStateKind::Spendable]).await.unwrap();
		assert_eq!(vtxos.len(), 2);
		assert!(vtxos.iter().any(|v| v.vtxo == vtxo_2.to_bare()));
		assert!(vtxos.iter().any(|v| v.vtxo == vtxo_3.to_bare()));

		conn.close().unwrap();
	}

	#[tokio::test]
	#[cfg(feature = "onchain-bdk")]
	async fn test_create_wallet_then_load() {
		use bdk_wallet::chain::DescriptorExt;

		let (connection_string, conn) = in_memory_db();

		let db = SqliteClient::open(connection_string).unwrap();
		let network = bitcoin::Network::Testnet;

		let seed = bip39::Mnemonic::generate(12).unwrap().to_seed("");
		let xpriv = bitcoin::bip32::Xpriv::new_master(network, &seed).unwrap();

		let desc = format!("tr({}/84'/0'/0'/*)", xpriv);

		// need to call init before we call store
		let _ = db.initialize_bdk_wallet().await.unwrap();
		let mut created = bdk_wallet::Wallet::create_single(desc.clone())
			.network(network)
			.create_wallet_no_persist()
			.unwrap();
		db.store_bdk_wallet_changeset(&created.take_staged().unwrap()).await.unwrap();

		let loaded = {
			let changeset = db.initialize_bdk_wallet().await.unwrap();
			bdk_wallet::Wallet::load()
				.descriptor(bdk_wallet::KeychainKind::External, Some(desc.clone()))
				.extract_keys()
				.check_network(network)
				.load_wallet_no_persist(changeset)
				.unwrap()
		};

		assert!(loaded.is_some());
		assert_eq!(
			created.public_descriptor(bdk_wallet::KeychainKind::External).descriptor_id(),
			loaded.unwrap().public_descriptor(bdk_wallet::KeychainKind::External).descriptor_id()
		);

		// Explicitly close the connection here
		// This ensures the database isn't dropped during the test
		conn.close().unwrap();
	}

	#[tokio::test]
	async fn differential_bark_persister_suite() {
		let (cs, _conn) = helpers::in_memory_db();
		let sqlite = SqliteClient::open(cs).unwrap();
		let memory = crate::persist::adaptor::StorageAdaptorWrapper::new(
			crate::persist::adaptor::memory::MemoryStorageAdaptor::new(),
		);
		crate::persist::test_suite::run_all(&sqlite, &memory).await;
	}
}
