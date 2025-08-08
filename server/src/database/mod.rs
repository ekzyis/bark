

mod embedded {
	use refinery::embed_migrations;
	embed_migrations!("src/database/migrations");
}
mod cln;
mod utils;
pub mod models;

pub mod model;
pub use self::cln::ClnNodeId;
use self::model::{ForfeitClaimState, ForfeitRoundState};


use std::borrow::Borrow;
use std::collections::HashMap;

use anyhow::Context;
use ark::arkoor::ArkoorPackageBuilder;
use bb8::Pool;
use bb8_postgres::PostgresConnectionManager;
use bdk_wallet::{chain::Merge, ChangeSet};
use bitcoin::{Transaction, Txid};
use bitcoin::consensus::{serialize, deserialize};
use bitcoin::secp256k1::{PublicKey, SecretKey};
use chrono::{DateTime, Local};
use bitcoin_ext::BlockHeight;
use futures::{Stream, TryStreamExt, StreamExt};
use tokio_postgres::{types::Type, Client, GenericClient, NoTls};
use log::info;
use toml::to_string_pretty;
use ark::{Vtxo, VtxoId, VtxoRequest};
use ark::encode::ProtocolEncoding;
use ark::integration::{TokenStatus, TokenType};
use ark::rounds::RoundId;
use ark::tree::signed::CachedSignedVtxoTree;
use crate::wallet::WalletKind;
use crate::config::Postgres as PostgresConfig;
use crate::database::model::{ForfeitState, PendingSweep, VtxoState};
use crate::database::models::intman::{Integration, IntegrationApiKey, IntegrationToken, IntegrationTokenConfig};
use crate::database::models::round::{RoundStatus, RoundTrigger, StoredRound, StoredRoundLifecycle};
use crate::filters;

const DEFAULT_DATABASE: &str = "postgres";

#[derive(Clone)]
pub struct Db {
	pool: Pool<PostgresConnectionManager<NoTls>>
}

impl Db {
	async fn run_migrations(&self) -> anyhow::Result<()> {
		let mut conn = self.pool.get().await?;
		embedded::migrations::runner().run_async::<Client>(&mut conn).await?;
		info!("All migrations got successfully run");
		Ok(())
	}

	pub fn config(database: &str, config: &PostgresConfig) -> tokio_postgres::Config {
		let mut pg_config = tokio_postgres::Config::new();
		pg_config.host(&config.host);
		pg_config.port(config.port);
		pg_config.dbname(database);
		if let Some(user) = &config.user {
			pg_config.user(user);
		}
		if let Some(password) = &config.password {
			pg_config.password(password);
		}

		pg_config
	}

	async fn raw_connect(postgres_config: &PostgresConfig) -> anyhow::Result<Client> {
		let config = Self::config(&postgres_config.name, postgres_config);
		let (client, connection) = config.connect(NoTls).await?;

		tokio::spawn(async move {
			if let Err(e) = connection.await {
				panic!("postgres daemon connection error: {}", e);
			}
		});

		Ok(client)
	}

	async fn pool_connect(database: &str, postgres_config: &PostgresConfig) -> anyhow::Result<Pool<PostgresConnectionManager<NoTls>>> {
		let config = Self::config(database, postgres_config);

		let manager = PostgresConnectionManager::new(config, NoTls);
		Ok(Pool::builder().build(manager).await?)
	}

	async fn check_database_emptiness(conn: &Client) -> anyhow::Result<()> {
		let statement = conn.prepare("
			SELECT COUNT(*)
			FROM pg_catalog.pg_tables
			WHERE schemaname NOT IN ('pg_catalog', 'information_schema');
		").await?;

		if conn.query_one(&statement, &[]).await?.get::<_, i64>(0) > 0 {
			bail!("Database must be empty to create an Ark Server in it.")
		}

		Ok(())
	}

	pub async fn connect(config: &PostgresConfig)  -> anyhow::Result<Self> {
		let pool = Self::pool_connect(&config.name, config).await?;

		let db = Db { pool };
		db.run_migrations().await?;

		Ok(db)
	}

	pub async fn create(config: &PostgresConfig) -> anyhow::Result<Self> {
		info!("Checking if a database exists...");
		let connect = Self::raw_connect(config).await;

		if let Ok(conn) = connect {
			info!("A database already exists for the server, checking if it is empty.");
			Self::check_database_emptiness(&conn).await?;
		} else {
			info!("No database set up yet, creating a new one.");
			let pool = Self::pool_connect(DEFAULT_DATABASE, config).await?;
			let conn= pool.get().await?;

			let statement = conn.prepare(
				&format!("CREATE DATABASE \"{}\"", config.name)
			).await?;
			conn.execute(&statement, &[]).await?;
		}

		Self::connect(config).await
	}

	/**
	 * VTXOs
	*/

	async fn inner_upsert_vtxos<T, V: Borrow<Vtxo>>(
		client: &T,
		vtxos: impl IntoIterator<Item = V>,
	) -> Result<(), tokio_postgres::Error>
		where T: GenericClient
	{
		// Store all vtxos created in this round.
		let statement = client.prepare_typed("
			INSERT INTO vtxo (id, vtxo, expiry) VALUES (
				UNNEST($1), UNNEST($2), UNNEST($3))
			ON CONFLICT DO NOTHING
		", &[Type::TEXT_ARRAY, Type::BYTEA_ARRAY, Type::INT4_ARRAY]).await?;

		let vtxos = vtxos.into_iter();
		let mut ids = Vec::with_capacity(vtxos.size_hint().0);
		let mut data = Vec::with_capacity(vtxos.size_hint().0);
		let mut expiry = Vec::with_capacity(vtxos.size_hint().0);
		for vtxo in vtxos {
			let vtxo = vtxo.borrow();
			ids.push(vtxo.id().to_string());
			data.push(vtxo.serialize());
			expiry.push(vtxo.expiry_height() as i32);
		}

		client.execute(
			&statement,
			&[&ids, &data, &expiry]
		).await?;

		Ok(())
	}


	/// Atomically insert the given vtxos.
	///
	/// If one or more vtxo's is already present in the database
	/// the query will succeed.
	pub async fn upsert_vtxos<V: Borrow<Vtxo>>(
		&self,
		vtxos: impl IntoIterator<Item = V>,
	) -> anyhow::Result<()> {
		let mut conn = self.pool.get().await?;
		let tx = conn.transaction().await?;

		Self::inner_upsert_vtxos(&tx, vtxos).await?;

		tx.commit().await?;
		Ok(())
	}

	/// Get all board vtxos that expired before or on `height`.
	pub async fn get_expired_boards(
		&self,
		height: BlockHeight,
	) -> anyhow::Result<impl Stream<Item = anyhow::Result<Vtxo>> + '_> {
		let conn = self.pool.get().await?;

		// TODO: maybe store kind in a column to filter board at the db level
		let statement = conn.prepare_typed("
			SELECT id, vtxo, expiry, oor_spent, forfeit_state, forfeit_round_id, board_swept FROM vtxo \
			WHERE expiry <= $1 AND board_swept = false
		", &[Type::INT4]).await?;

		let rows = conn.query_raw(&statement, &[&(height as i32)]).await?;

		//TODO(stevenroose) this is very inefficient but I suspect this code
		// will be deprecated soon
		Ok(rows.map_err(anyhow::Error::from).try_filter_map(|row| async {
			let vtxo = VtxoState::try_from(row).expect("corrupt db").vtxo;
			if !self.is_round_tx(vtxo.chain_anchor().txid).await? {
				Ok(Some(vtxo))
			} else {
				Ok(None)
			}
		}).fuse())
	}

	pub async fn mark_board_swept(&self, vtxo: &Vtxo) -> anyhow::Result<()> {
		let conn = self.pool.get().await?;

		let statement = conn.prepare("
			UPDATE vtxo SET board_swept = true WHERE id = $1;
		").await?;

		conn.execute(&statement, &[&vtxo.id().to_string()]).await?;

		Ok(())
	}

	/// Get vtxos by id and ensure the order of the returned vtxos matches the order of the provided ids.
	async fn get_vtxos_by_id_with_client<T>(client: &T, ids: &[VtxoId]) -> anyhow::Result<Vec<VtxoState>>
		where T : GenericClient + Sized
	{
		let statement = client.prepare_typed("
			SELECT id, vtxo, expiry, oor_spent, forfeit_state, forfeit_round_id, board_swept
			FROM vtxo
			WHERE id = any($1);
		", &[Type::TEXT_ARRAY]).await?;

		let id_str = ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
		let rows = client.query(&statement, &[&id_str]).await
			.context("Query get_vtxos_by_id failed")?;

		// Parse all rows
		let mut vtxos = rows.into_iter()
			.map(|row| {
				let vtxo = VtxoState::try_from(row)?;
				Ok((vtxo.vtxo.id(), vtxo))
			})
			.collect::<anyhow::Result<HashMap<_, _>>>()
			.context("Failed to parse VtxoState from database")?;

		// Bail if one of the id's could not be found
		if vtxos.len() != ids.len() {
			let missing = ids.into_iter().filter(|id| !vtxos.contains_key(id));
			return not_found!(missing, "vtxo does not exist");
		}

		Ok(ids.iter().map(|id| vtxos.remove(id).unwrap()).collect())
	}

	pub async fn get_vtxos_by_id(&self, ids: &[VtxoId]) -> anyhow::Result<Vec<VtxoState>> {
		let conn = self.pool.get().await?;
		Self::get_vtxos_by_id_with_client(&*conn, ids).await
	}

	/// Fetch all vtxos that have been forfeited.
	pub async fn fetch_all_forfeited_vtxos(
		&self,
	) -> anyhow::Result<impl Stream<Item = anyhow::Result<(Vtxo, ForfeitState)>> + '_> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			SELECT id, vtxo, expiry, oor_spent, forfeit_state, forfeit_round_id, board_swept \
			FROM vtxo WHERE forfeit_state IS NOT NULL
		").await?;

		let params: Vec<String> = vec![];
		let rows = conn.query_raw(&statement, params).await?;
		Ok(rows.try_filter_map(|row| async {
			let vtxo = VtxoState::try_from(row).expect("corrupt db");
			if let Some(state) = vtxo.forfeit_state {
				Ok(Some((vtxo.vtxo, state)))
			} else {
				Ok(None)
			}
		}).err_into())
	}

	/// Returns [None] if all the ids were not previously marked as signed
	/// and are now correctly marked as such.
	/// Returns [Some] for the first vtxo that was already signed.
	///
	/// Also stores the new OOR vtxos atomically.
	pub async fn check_set_vtxo_oor_spent_package(
		&self,
		builder: &ArkoorPackageBuilder<'_, VtxoRequest>,
	) -> anyhow::Result<Option<VtxoId>> {
		let mut conn = self.pool.get().await?;
		let tx = conn.transaction().await?;

		let new_vtxos = builder.new_vtxos().into_iter().flatten().collect::<Vec<_>>();

		for input in builder.inputs() {
			let txid = builder.spending_tx(input.id())
				.expect("spending tx should be present").compute_txid();

			let statement = tx.prepare_typed("
				UPDATE vtxo SET oor_spent = $2 WHERE id = $1;
			", &[Type::TEXT, Type::BYTEA]).await?;

			let vtxos = Self::get_vtxos_by_id_with_client(&tx, &[input.id()]).await?;
			for vtxo_state in vtxos {
				if !vtxo_state.is_spendable() {
					return Ok(Some(vtxo_state.id));
				}

				tx.execute(&statement, &[&vtxo_state.id.to_string(), &serialize(&txid)]).await?;
			}
		}

		Self::inner_upsert_vtxos(&tx, new_vtxos).await?;

		tx.commit().await?;
		Ok(None)
	}

	/**
	 * Arkoors
	*/

	pub async fn store_oor(&self, pubkey: PublicKey, arkoor_package_id: &[u8; 32], vtxo: Vtxo) -> anyhow::Result<()> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			INSERT INTO arkoor_mailbox (id, pubkey, arkoor_package_id, vtxo) VALUES ($1, $2, $3, $4);
		").await?;
		conn.execute(&statement, &[
			&vtxo.id().to_string(),
			&pubkey.serialize().to_vec(),
			&arkoor_package_id.to_vec(),
			&vtxo.serialize(),
		]).await?;

		Ok(())
	}

	pub async fn pull_oors(
		&self,
		pubkeys: &[PublicKey],
	) -> anyhow::Result<HashMap<[u8; 32], Vec<Vtxo>>> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			SELECT vtxo, arkoor_package_id FROM arkoor_mailbox WHERE pubkey = ANY($1)
		").await?;

		let serialized_pubkeys = pubkeys.iter()
			.map(|pk| pk.serialize().to_vec())
			.collect::<Vec<_>>();
		let rows = conn.query(&statement, &[&serialized_pubkeys]).await?;

		let mut vtxos_by_package_id = HashMap::<_, Vec<_>>::new();
		for row in &rows {
			let vtxo = Vtxo::deserialize(row.get("vtxo"))?;
			let package_id = row.get::<_, Vec<u8>>("arkoor_package_id")
				.try_into().expect("invalid arkoor package id");

			vtxos_by_package_id.entry(package_id).or_default().push(vtxo);
		}

		let statement = conn.prepare("
			UPDATE arkoor_mailbox SET deleted_at = NOW() WHERE pubkey = ANY($1);
		").await?;
		let result = conn.execute(&statement, &[&serialized_pubkeys]).await?;
		assert_eq!(result, rows.len() as u64);

		Ok(vtxos_by_package_id)
	}

	/**
	 * Rounds
	*/
	pub async fn store_round_lifecycle(
		&self,
		triggered_by: RoundTrigger,
		status: RoundStatus,
		attempt: u32,
	) -> anyhow::Result<StoredRoundLifecycle> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			INSERT INTO round_lifecycle (
				triggered_by, status, attempt, created_at, updated_at
			) VALUES ($1, $2, $3, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)
			RETURNING round_lifecycle_id,
				triggered_by, status, attempt,
				created_at, updated_at
		").await?;

		let row = conn.query_one(&statement, &[&triggered_by, &status, &(attempt as i32)]).await?;

		Ok(StoredRoundLifecycle::try_from(row)?)
	}

	pub async fn update_round_lifecycle(
		&self,
		round_lifecycle: StoredRoundLifecycle,
	) -> anyhow::Result<StoredRoundLifecycle> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			UPDATE round_lifecycle SET
				status=$3, attempt=$4, updated_at=CURRENT_TIMESTAMP
			WHERE round_lifecycle_id=$1 AND updated_at=$2
			RETURNING round_lifecycle_id,
				triggered_by, status, attempt,
				created_at, updated_at
		").await?;

		let row = conn.query_one(&statement, &[
			&round_lifecycle.round_lifecycle_id,
			&round_lifecycle.updated_at,
			&round_lifecycle.status,
			&(round_lifecycle.attempt as i32),
		]).await?;

		Ok(StoredRoundLifecycle::try_from(row)?)
	}

	pub async fn get_last_round_lifecycle_id(&self) -> anyhow::Result<i64> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			SELECT COALESCE(MAX(round_lifecycle_id), 0) AS round_lifecycle_id
			FROM round_lifecycle;
		").await?;

		let row = conn.query_one(&statement, &[]).await?;

		let last_round_lifecycle_id = row.get::<_, i64>("round_lifecycle_id");

		Ok(last_round_lifecycle_id)
	}

	pub async fn finish_round(
		&self,
		round_lifecycle_id: i64,
		round_tx: &Transaction,
		vtxos: &CachedSignedVtxoTree,
		connector_key: &SecretKey,
		forfeit_vtxos: Vec<(VtxoId, ForfeitState)>,
	) -> anyhow::Result<()> {
		let round_id = round_tx.compute_txid();

		let mut conn = self.pool.get().await?;
		let tx = conn.transaction().await?;

		// First, store the round itself.
		let statement = tx.prepare_typed("
			INSERT INTO round (id, tx, round_lifecycle_id, signed_tree, nb_input_vtxos, connector_key, expiry)
			VALUES ($1, $2, $3, $4, $5, $6, $7);
		", &[Type::TEXT, Type::BYTEA, Type::INT8, Type::BYTEA, Type::INT4, Type::BYTEA, Type::INT4]).await?;
		tx.execute(
			&statement,
			&[
				&round_id.to_string(),
				&serialize(&round_tx),
				&round_lifecycle_id,
				&vtxos.spec.serialize(),
				&(forfeit_vtxos.len() as i32),
				&connector_key.secret_bytes().to_vec(),
				&(vtxos.spec.spec.expiry_height as i32),
			]
		).await?;

		// Then mark inputs as forfeited.
		let statement = tx.prepare_typed("
			UPDATE vtxo SET forfeit_state = $2, forfeit_round_id = $3 WHERE id = $1 AND spendable = true;
		", &[Type::TEXT, Type::BYTEA, Type::TEXT]).await?;
		for (id, forfeit_state) in forfeit_vtxos {
			let state_bytes = rmp_serde::to_vec_named(&forfeit_state)
				.expect("serde serialization");
			let rows_affected = tx.execute(&statement, &[
				&id.to_string(),
				&state_bytes,
				&round_id.to_string(),
			]).await?;
			if rows_affected == 0 {
				bail!("tried to mark unspendable vtxo as forfeited: {}", id);
			}
		}

		// Finally insert new vtxos.
		Self::inner_upsert_vtxos(&tx, vtxos.all_vtxos()).await?;

		tx.commit().await?;
		Ok(())
	}

	pub async fn is_round_tx(&self, txid: Txid) -> anyhow::Result<bool> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("SELECT 1 FROM round WHERE id = $1 LIMIT 1;").await?;

		let rows = conn.query(&statement, &[&txid.to_string()]).await?;
		Ok(!rows.is_empty())
	}

	pub async fn get_round(&self, id: RoundId) -> anyhow::Result<Option<StoredRound>> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			SELECT id, tx, round_lifecycle_id, signed_tree, nb_input_vtxos, connector_key, expiry
			FROM round WHERE id = $1;
		").await?;

		let rows = conn.query(&statement, &[&id.to_string()]).await?;
		let round = match rows.get(0) {
			Some(row) => Some(StoredRound::try_from(row.clone()).expect("corrupt db")),
			_ => None
		};

		Ok(round)
	}

	pub async fn remove_round(&self, id: RoundId) -> anyhow::Result<()> {
		let conn = self.pool.get().await?;

		let statement = conn.prepare("
			UPDATE round SET deleted_at = NOW() WHERE id = $1;
		").await?;

		conn.execute(&statement, &[&id.to_string()]).await?;

		Ok(())
	}

	/// Get all round IDs of rounds that expired before or on `height`.
	pub async fn get_expired_rounds(&self, height: BlockHeight) -> anyhow::Result<Vec<RoundId>> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			SELECT id, tx, round_lifecycle_id, signed_tree, nb_input_vtxos, connector_key, expiry
			FROM round WHERE expiry <= $1
		").await?;

		let rows = conn.query_raw(&statement, &[&(height as i32)]).await?;
		Ok(rows.map_ok(|row| StoredRound::try_from(row).expect("corrupt db").id).try_collect::<Vec<_>>().await?)
	}

	pub async fn get_fresh_round_ids(&self, height: u32) -> anyhow::Result<Vec<RoundId>> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			SELECT id, tx, round_lifecycle_id, signed_tree, nb_input_vtxos, connector_key, expiry
			FROM round WHERE expiry > $1
		").await?;

		let rows = conn.query_raw(&statement, &[&(height as i32)]).await?;
		Ok(rows.map_ok(|row| StoredRound::try_from(row).expect("corrupt db").id).try_collect::<Vec<_>>().await?)
	}

	/**
	 * Sweeps
	*/

	/// Add the pending sweep tx.
	pub async fn store_pending_sweep(&self, txid: &Txid, tx: &Transaction) -> anyhow::Result<()> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare_typed("
			INSERT INTO pending_sweep (txid, tx) VALUES ($1, $2);
		", &[Type::TEXT, Type::BYTEA]).await?;
		conn.execute(
			&statement,
			&[&txid.to_string(), &serialize(tx)]
		).await?;

		Ok(())
	}

	/// Drop the pending sweep tx by txid.
	pub async fn drop_pending_sweep(&self, txid: &Txid) -> anyhow::Result<()> {
		let conn = self.pool.get().await?;

		let statement = conn.prepare("
			UPDATE pending_sweep SET deleted_at = NOW() WHERE txid = $1;
		").await?;
		conn.execute(&statement, &[&txid.to_string()]).await?;

		Ok(())
	}

	/// Fetch all pending sweep txs.
	pub async fn fetch_pending_sweeps(&self) -> anyhow::Result<HashMap<Txid, Transaction>> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			SELECT txid, tx FROM pending_sweep
		").await?;

		let rows = conn.query(&statement, &[]).await?;

		let pending_sweeps = rows
			.into_iter()
			.map(|row| -> anyhow::Result<(Txid, Transaction)> {
				let sweep = PendingSweep::try_from(row).expect("corrupt db");
				Ok((sweep.txid, sweep.tx))
			})
			.collect::<Result<HashMap<Txid, Transaction>, _>>()?;

		Ok(pending_sweeps)
	}

	// **********
	// * WALLET *
	// **********

	pub async fn store_changeset(&self, wallet: WalletKind, c: &ChangeSet) -> anyhow::Result<()> {
		let bytes = rmp_serde::to_vec_named(c).expect("serde serialization");

		let conn = self.pool.get().await?;
		let table = wallet_table(wallet);
		let statement = conn.prepare_typed(&format!("
			INSERT INTO {table} (content) VALUES ($1);
		"), &[Type::BYTEA]).await?;
		conn.execute(&statement, &[&bytes]).await?;

		Ok(())
	}

	pub async fn read_aggregate_changeset(
		&self,
		wallet: WalletKind,
	) -> anyhow::Result<Option<ChangeSet>> {
		let conn = self.pool.get().await?;
		let table = wallet_table(wallet);
		let statement = conn.prepare(&format!("
			SELECT content FROM {table}
		")).await?;
		let rows = conn.query(&statement, &[]).await?;

		let mut ret = Option::<ChangeSet>::None;
		for row in rows {
			let value = row.get::<_, Vec<u8>>(0);
			let cs = rmp_serde::from_slice::<ChangeSet>(&*value)
				.context("corrupt db: changeset value")?;

			if let Some(ref mut r) = ret {
				r.merge(cs);
			} else {
				ret = Some(cs);
			}
		}

		Ok(ret)
	}

	// ************
	// * FORFEITS *
	// ************

	pub async fn store_forfeits_round_state(
		&self,
		round_id: RoundId,
		nb_connectors_used: u32,
	) -> anyhow::Result<()> {
		let conn = self.pool.get().await?;
		let stmt = conn.prepare(&format!("
			INSERT INTO forfeits_round_state (round_id, nb_connectors_used)
			VALUES ($1, $2)
			ON CONFLICT (round_id) DO UPDATE
			SET nb_connectors_used = EXCLUDED.nb_connectors_used;
		")).await?;
		let _ = conn.query(&stmt, &[&round_id.to_string(), &nb_connectors_used]).await?;
		Ok(())
	}

	pub async fn get_forfeits_round_states(&self) -> anyhow::Result<Vec<ForfeitRoundState>> {
		let conn = self.pool.get().await?;
		let stmt = conn.prepare(&format!("
			SELECT round.id, round.connector_key, round.nb_input_vtxos, state.nb_connectors_used
			FROM
				round
			INNER JOIN
				forfeits_round_state state
			ON
				round.id = state.round_id;
		")).await?;
		let rows = conn.query(&stmt, &[]).await?;

		Ok(rows.into_iter().map(TryFrom::try_from).collect::<Result<_, _>>()
				.context("corrupt db: invalid forfeit round state row")?)
	}

	pub async fn store_forfeits_claim_state(
		&self,
		claim_state: ForfeitClaimState<'_>,
	) -> anyhow::Result<()> {
		let conn = self.pool.get().await?;
		let stmt = conn.prepare(&format!("
			INSERT INTO forfeits_claim_state
				(vtxo_id, connector_tx, connector_cpfp, connector_point, forfeit_tx, forfeit_cpfp)
			VALUES ($1, $2, $3, $4, $5, $6)
			ON CONFLICT (vtxo) DO UPDATE
			SET forfeit_cpfp = EXCLUDED.forfeit_cpfp;
		")).await?;
		let _ = conn.query(&stmt, &[
			&claim_state.vtxo.to_string(),
			&claim_state.connector_tx.map(|tx| serialize(tx.as_ref())),
			&claim_state.connector_cpfp.map(|tx| serialize(tx.as_ref())),
			&serialize(&claim_state.connector),
			&serialize(claim_state.forfeit_tx.as_ref()),
			&claim_state.forfeit_cpfp.map(|tx| serialize(tx.as_ref())),
		]).await?;
		Ok(())
	}

	pub async fn get_forfeits_claim_states(&self) -> anyhow::Result<Vec<ForfeitClaimState>> {
		let conn = self.pool.get().await?;
		let stmt = conn.prepare(&format!("
			SELECT vtxo_id, connector_tx, connector_cpfp, connector_point, forfeit_tx, forfeit_cpfp
			FROM forfeits_claim_state
		")).await?;
		let rows = conn.query(&stmt, &[]).await?;

		Ok(rows.into_iter().map(TryFrom::try_from).collect::<Result<_, _>>()
				.context("corrupt db: invalid forfeit claim state row")?)
	}

	/// Adds a [bitcoin::Transaction] to the database
	/// that can be queried by [bitcoin::Txid].
	pub async fn upsert_bitcoin_transaction(
		&self,
		txid: Txid,
		tx: &Transaction
	) -> anyhow::Result<()> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare_typed(
			"INSERT INTO bitcoin_transaction
				(txid, tx, created_at)
			VALUES
				($1, $2, NOW())
			ON CONFLICT DO NOTHING"
			, &[Type::TEXT, Type::BYTEA]).await?;

		// Prepare the data

		conn.execute(
			&statement,
			&[&txid.to_string(), &serialize(&tx)]
		).await?;

		Ok(())
	}

	pub async fn get_bitcoin_transaction_by_id(
		&self,
		txid: Txid,
	) -> anyhow::Result<Option<Transaction>> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare(
			"SELECT tx FROM bitcoin_transaction WHERE txid = $1",
		).await?;

		match conn.query_opt(&statement, &[&txid.to_string()]).await? {
			Some(row) => {
				let tx_bytes: &[u8] = row.get("tx");
				let tx = deserialize(tx_bytes)
					.expect("Corrupt transaction in database");
				Ok(Some(tx))
			},
			None => Ok(None)
		}
	}


	// ***************
	// * INTEGRATION *
	// ***************
	pub async fn store_integration(
		&self,
		name: String,
	) -> anyhow::Result<Integration> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			INSERT INTO integration (
				name,
				created_at, updated_at
			) VALUES ($1, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)
			RETURNING integration_id,
				name,
				created_at, updated_at, deleted_at
		").await?;

		let row = conn.query_one(&statement, &[&name]).await?;

		Ok(Integration::from(row))
	}

	/// Only updates `deleted_at` column.
	/// Do not change updated_at this is a field for optimistic locking.
	pub async fn update_integration(
		&self,
		integration: Integration,
	) -> anyhow::Result<Integration> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			UPDATE integration
			SET deleted_at=$1, updated_at=NOW()
			WHERE integration_id=$2 AND updated_at=$3
			RETURNING integration_id,
				name,
				created_at, updated_at, deleted_at
		").await?;

		let row = conn.query_one(&statement, &[
			&integration.deleted_at,
			&integration.integration_id,
			&integration.updated_at,
		]).await?;

		Ok(Integration::from(row))
	}

	pub async fn get_integration_by_name(
		&self,
		name: String,
	) -> anyhow::Result<Option<Integration>> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			SELECT * FROM integration WHERE name = $1
		").await?;

		let row = conn.query_opt(&statement, &[&name]).await?;

		Ok(row.map(Integration::from))
	}

	pub async fn get_integration_by_id(
		&self,
		integration_id: i64,
	) -> anyhow::Result<Option<Integration>> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			SELECT * FROM integration WHERE integration_id = $1
		").await?;

		let row = conn.query_opt(&statement, &[&integration_id]).await?;

		Ok(row.map(Integration::from))
	}

	pub async fn store_integration_api_key(
		&self,
		name: String,
		api_key: uuid::Uuid,
		filters: filters::Filters,
		integration_id: i64,
		expires_at: chrono::DateTime<Local>,
	) -> anyhow::Result<IntegrationApiKey> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			INSERT INTO integration_api_key (
				name, api_key, filters, integration_id, expires_at,
				created_at, updated_at
			) VALUES ($1, $2, $3, $4, $5, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)
			RETURNING integration_api_key_id,
				name, api_key, filters, integration_id, expires_at,
				created_at, updated_at, deleted_at
		").await?;

		let api_key = api_key.to_string();
		let filters = if filters.is_empty() {
			None
		} else {
			Some(to_string_pretty(&filters).unwrap())
		};

		let row = conn.query_one(&statement, &[&name, &api_key, &filters, &integration_id, &expires_at]).await?;

		Ok(IntegrationApiKey::from(row))
	}

	pub async fn get_integration_api_key_by_api_key(
		&self,
		api_key: uuid::Uuid,
	) -> anyhow::Result<Option<IntegrationApiKey>> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			SELECT * FROM integration_api_key WHERE api_key = $1
		").await?;

		let row = conn.query_opt(&statement, &[&api_key.to_string()]).await?;

		Ok(row.map(IntegrationApiKey::from))
	}

	pub async fn get_integration_api_key_by_name(
		&self,
		integration_name: String,
		api_key_name: String,
	) -> anyhow::Result<Option<IntegrationApiKey>> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			SELECT iak.*
			FROM integration_api_key AS iak
			JOIN integration AS i ON i.integration_id = iak.integration_id
			WHERE i.name = $1 AND iak.name = $2
		").await?;

		let row = conn.query_opt(&statement, &[&integration_name, &api_key_name]).await?;

		Ok(row.map(IntegrationApiKey::from))
	}

	/// This will ONLY update `filters`, `deleted_at` and `updated_at`.
	/// Do not change updated_at this is a field for optimistic locking.
	pub async fn update_integration_api_key(
		&self,
		integration_api_key: IntegrationApiKey,
	) -> anyhow::Result<IntegrationApiKey> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			UPDATE integration_api_key
			SET filters=$1, deleted_at=$2, updated_at=NOW()
			WHERE integration_api_key_id=$3 AND updated_at=$4
			RETURNING integration_api_key_id,
				name, api_key, filters, integration_id, expires_at,
				created_at, updated_at, deleted_at
		").await?;

		let filters_json: Option<String> = integration_api_key
			.filters
			.as_ref()
			.map(|f| serde_json::to_string(f))
			.transpose()?;

		let row = conn.query_one(&statement, &[
			&filters_json,
			&integration_api_key.deleted_at,
			&integration_api_key.integration_api_key_id,
			&integration_api_key.updated_at,
		]).await?;

		Ok(IntegrationApiKey::from(row))
	}

	pub async fn store_integration_token_config(
		&self,
		token_type: TokenType,
		maximum_open_tokens: u32,
		active_seconds: Option<u32>,
		active_rounds: Option<u32>,
		integration_id: i64,
	) -> anyhow::Result<IntegrationTokenConfig> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			INSERT INTO integration_token_config (
				type, maximum_open_tokens, active_seconds, active_rounds, integration_id,
				created_at, updated_at
			) VALUES ($1::TEXT::token_type, $2, $3, $4, $5,
				CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)
			RETURNING integration_token_config_id,
				type::TEXT, maximum_open_tokens, active_seconds, active_rounds,
				integration_id,
				created_at, updated_at, deleted_at
		").await?;

		let token_type = token_type.to_string();
		let maximum_open_tokens = maximum_open_tokens as i32;
		let active_seconds = active_seconds.map(|s| s as i32);
		let active_rounds = active_rounds.map(|s| s as i32);

		let row = conn.query_one(&statement, &[
			&token_type,
			&maximum_open_tokens,
			&active_seconds,
			&active_rounds,
			&integration_id,
		]).await?;

		Ok(IntegrationTokenConfig::from(row))
	}

	pub async fn get_integration_token_config(
		&self,
		token_type: TokenType,
		integration_id: i64,
	) -> anyhow::Result<Option<IntegrationTokenConfig>> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			SELECT integration_token_config_id,
				type::TEXT, maximum_open_tokens, active_seconds, active_rounds,
				integration_id,
				created_at, updated_at, deleted_at
			FROM integration_token_config
			WHERE integration_id=$1 AND type=$2::TEXT::token_type
		").await?;

		let token_type = token_type.to_string();
		let row = conn.query_opt(&statement, &[&integration_id, &token_type]).await?;

		Ok(row.map(IntegrationTokenConfig::from))
	}

	/// This will ONLY update `maximum_open_tokens`, `active_seconds`, `active_rounds`, `deleted_at` and `updated_at`.
	/// Do not change updated_at this is a field for optimistic locking.
	pub async fn update_integration_token_config(
		&self,
		integration_token_config: IntegrationTokenConfig,
	) -> anyhow::Result<IntegrationTokenConfig> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			UPDATE integration_token_config
			SET maximum_open_tokens=$1, active_seconds=$2, active_rounds=$3,
				deleted_at=$4, updated_at=NOW()
			WHERE integration_token_config_id=$5 AND updated_at=$6
			RETURNING integration_token_config_id,
				type::TEXT, maximum_open_tokens, active_seconds, active_rounds,
				integration_id,
				created_at, updated_at, deleted_at
		").await?;

		let maximum_open_tokens = integration_token_config.maximum_open_tokens as i32;
		let active_seconds = integration_token_config.active_seconds.map(|s| s as i32);
		let active_rounds = integration_token_config.active_rounds.map(|s| s as i32);

		let row = conn.query_one(&statement, &[
			&maximum_open_tokens,
			&active_seconds,
			&active_rounds,
			&integration_token_config.deleted_at,
			&integration_token_config.integration_token_config_id,
			&integration_token_config.updated_at,
		]).await?;

		Ok(IntegrationTokenConfig::from(row))
	}

	pub async fn get_integration_token(
		&self,
		token: String,
	) -> anyhow::Result<Option<IntegrationToken>> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			SELECT integration_token_id, token, type::TEXT, status::TEXT, filters,
				integration_id, expires_at, expires_after_round,
				created_at, created_by_api_key_id, updated_at, updated_by_api_key_id
			FROM integration_token
			WHERE token = $1
		").await?;

		let row = conn.query_opt(&statement, &[&token]).await?;

		Ok(row.map(IntegrationToken::from))
	}

	pub async fn count_open_integration_tokens(
		&self,
		integration_id: i64,
		token_type: TokenType,
	) -> anyhow::Result<u32> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			SELECT COUNT(*) AS open_count
			FROM integration_token it
			WHERE it.status=$1::TEXT::token_status AND
				it.type=$2::TEXT::token_type AND
				it.integration_id=$3 AND
				(
					(it.expires_at IS NOT NULL AND it.expires_at>NOW()) OR
					(it.expires_after_round IS NOT NULL AND it.expires_after_round >
						COALESCE((SELECT MAX(round_lifecycle_id) FROM round_lifecycle), 0)
					)
				)
		").await?;
		let unused = TokenStatus::Unused.to_string();
		let token_type = token_type.to_string();

		let row = conn.query_one(&statement, &[
			&unused,
			&token_type,
			&integration_id,
		]).await?;

		Ok(row.get::<_, i64>("open_count") as u32)
	}

	pub async fn store_integration_token(
		&self,
		token_string: String,
		token_type: TokenType,
		status: TokenStatus,
		expiry_time: Option<DateTime<Local>>,
		expiry_round: Option<i64>,
		filters: filters::Filters,
		integration_id: i64,
		api_key_id: i64,
	) -> anyhow::Result<IntegrationToken> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			INSERT INTO integration_token (
				token, type, status, filters, expires_at, expires_after_round, integration_id,
				created_at, created_by_api_key_id, updated_at, updated_by_api_key_id
			) VALUES ($1, $2::TEXT::token_type, $3::TEXT::token_status, $4, $5, $6, $7, CURRENT_TIMESTAMP, $8, CURRENT_TIMESTAMP, $8)
			RETURNING integration_token_id,
				token, type::TEXT, status::TEXT, filters, expires_at, expires_after_round, integration_id,
				created_at, created_by_api_key_id, updated_at, updated_by_api_key_id
		").await?;
		let token_type = token_type.to_string();
		let token_status = status.to_string();
		let filters = if filters.is_empty() {
			None
		} else {
			Some(to_string_pretty(&filters).unwrap())
		};
		let expiry_round = expiry_round.map(|s| s as i64);

		let row = conn.query_one(&statement,
			&[
				&token_string,
				&token_type,
				&token_status,
				&filters,
				&expiry_time,
				&expiry_round,
				&integration_id,
				&api_key_id,
			]).await?;

		Ok(IntegrationToken::from(row))
	}

	/// This will ONLY update status, filters, updated_at and updated_by_api_key_id.
	/// Do not change updated_at this is a field for optimistic locking.
	pub async fn update_integration_token(
		&self,
		integration_token: IntegrationToken,
	) -> anyhow::Result<IntegrationToken> {
		let conn = self.pool.get().await?;
		let statement = conn.prepare("
			UPDATE integration_token
			SET status=$1::TEXT::token_status, filters=$2,
				updated_at=NOW(), updated_by_api_key_id=$3
			WHERE token=$4 AND updated_at=$5
			RETURNING integration_token_id, token, type::TEXT, status::TEXT, filters,
				integration_id, expires_at, expires_after_round,
				created_at, created_by_api_key_id, updated_at, updated_by_api_key_id
		").await?;
		let status = integration_token.status.to_string();
		let filters_json: Option<String> = integration_token
			.filters
			.as_ref()
			.map(|f| serde_json::to_string(f))
			.transpose()?;

		let row = conn.query_one(&statement,
			&[
				&status,
				&filters_json,
				&integration_token.updated_by_api_key_id,
				&integration_token.token,
				&integration_token.updated_at,
			]).await?;

		Ok(IntegrationToken::from(row))
	}
}

fn wallet_table(kind: WalletKind) -> &'static str {
	match kind {
		WalletKind::Rounds => "wallet_changeset",
		WalletKind::Forfeits => "forfeits_wallet_changeset",
	}
}

#[cfg(test)]
mod test {
	use std::str::FromStr;
	use std::sync::Arc;

	use bdk_wallet::chain::{keychain_txout, local_chain, tx_graph, ConfirmationBlockTime, DescriptorId};
	use bitcoin::{BlockHash, OutPoint, Transaction};
	use bitcoin::consensus::encode::deserialize_hex;
	use bitcoin::hashes::{sha256, Hash};
	use bitcoin::hashes::hex::DisplayHex;

	#[test]
	fn bdk_changeset_serialization_stability() {
		let block1 = BlockHash::from_str("36781cb353907ac940052d1c6a88d599e48ef7351307803a24899b4f672bb22b").unwrap();
		let block2 = BlockHash::from_str("9381aff9163f7ba4ae7504b4c95c0e3f8f5f99961db113d0dd57337127c23eb0").unwrap();
		let tx = deserialize_hex::<Transaction>("020000000001012c4d834818787a979ed1f35104baf1b6d3d78c290d95b11f6c9c1796ece37f930000000000fdffffff0280841e0000000000225120d2e18c25e0947343ef6b0bc11daea76302fcb1e0a97de340582453a003ccd523793f7c3b0000000022512097abba9f4e0f470cbbbef97bc68ca8abf488b67aa97ef394cc7347dd5e96fc0301405f5489f911968a6d4e2bc57477c8b7f2d6f977d75dc603358754ea27f86dad666cf1c443a33a7cec7bba477800f954ed0600b13fcad4aab5865f72ee83d9236a69000000").unwrap();
		let txid = tx.compute_txid();
		let xpub = "xpub661MyMwAqRbcGUSLHUTToGHgqHDy17ZFcDgHtF6X1unzY9bhz8VyHqfVFoJZeYmtUz7G86sTRLPa4BjQ6aAzE1UqfizPhxKcPtrxNSGgYh9";
		let conf = ConfirmationBlockTime {
			block_id: (101456, block1).into(),
			confirmation_time: 11_111_111,
		};
		let cs = bdk_wallet::ChangeSet {
			descriptor: Some(format!("tr({xpub}/0'/0/*)").parse().unwrap()),
			change_descriptor: Some(format!("tr({xpub}/0'/1/*)").parse().unwrap()),
			network: Some(bitcoin::Network::Bitcoin),
			local_chain: local_chain::ChangeSet {
				blocks: [
					(420, Some(block1)),
					(421, Some(block2)),
				].into_iter().collect(),
			},
			tx_graph: tx_graph::ChangeSet {
				txs: [Arc::new(tx.clone()), Arc::new(tx.clone())].into_iter().collect(),
				txouts: [
					(OutPoint::new(txid, 0), tx.output[0].clone()),
					(OutPoint::new(txid, 1), tx.output[1].clone()),
				].into_iter().collect(),
				anchors: [(conf.clone(), txid), (conf.clone(), txid)].into_iter().collect(),
				last_seen: [(txid, 11_111_112), (txid, 22_222_222)].into_iter().collect(),
				last_evicted: [(txid, 11_111_114), (txid, 22_222_224)].into_iter().collect(),
				first_seen: [(txid, 11_111_115), (txid, 22_222_225)].into_iter().collect(),
			},
			indexer: keychain_txout::ChangeSet {
				last_revealed: [
				].into_iter().collect(),
				spk_cache: [
					(DescriptorId(sha256::Hash::hash(&[0])), [
						(420, tx.output[0].script_pubkey.clone()),
						(421, tx.output[1].script_pubkey.clone()),
					].into_iter().collect()),
					(DescriptorId(sha256::Hash::hash(&[1])), [
						(430, tx.output[0].script_pubkey.clone()),
						(431, tx.output[1].script_pubkey.clone()),
					].into_iter().collect()),
				].into_iter().collect(),
			},
		};

		let encoded = rmp_serde::to_vec_named(&cs).unwrap();
		let decoded = rmp_serde::from_slice(&encoded).unwrap();
		assert_eq!(cs, decoded);
		let re_encoded = rmp_serde::to_vec_named(&decoded).unwrap();
		assert_eq!(encoded.as_hex().to_string(), re_encoded.as_hex().to_string());

		let stable = "86aa64657363726970746f72d983747228787075623636314d794d7741715262634755534c485554546f4748677148447931375a46634467487446365831756e7a593962687a38567948716656466f4a5a65596d74557a374738367354524c506134426a513661417a4531557166697a5068784b63507472784e5347675968392f30272f302f2a2923713867333270336ab16368616e67655f64657363726970746f72d983747228787075623636314d794d7741715262634755534c485554546f4748677148447931375a46634467487446365831756e7a593962687a38567948716656466f4a5a65596d74557a374738367354524c506134426a513661417a4531557166697a5068784b63507472784e5347675968392f30272f312f2a2923336e647368357032a76e6574776f726ba7626974636f696eab6c6f63616c5f636861696e81a6626c6f636b7382cd01a4c4202bb22b674f9b89243a80071335f78ee499d5886a1c2d0540c97a9053b31c7836cd01a5c420b03ec227713357ddd013b11d96995f8f3f0e5cc9b40475aea47b3f16f9af8193a874785f677261706886a37478739184a776657273696f6e02a96c6f636b5f74696d6569a5696e7075749184af70726576696f75735f6f757470757482a474786964c4202c4d834818787a979ed1f35104baf1b6d3d78c290d95b11f6c9c1796ece37f93a4766f757400aa7363726970745f736967c400a873657175656e6365cefffffffda77769746e65737391dc00405f54cc89ccf911cc96cc8a6d4e2bccc57477ccc8ccb7ccf2ccd6ccf977ccd75dccc60335cc8754ccea27ccf86dccad666cccf1ccc443cca33a7cccec7bccba477800ccf954cced0600ccb13fcccaccd4ccaaccb5cc865f72cceecc83ccd9236aa66f75747075749282a576616c7565ce001e8480ad7363726970745f7075626b6579c4225120d2e18c25e0947343ef6b0bc11daea76302fcb1e0a97de340582453a003ccd52382a576616c7565ce3b7c3f79ad7363726970745f7075626b6579c422512097abba9f4e0f470cbbbef97bc68ca8abf488b67aa97ef394cc7347dd5e96fc03a674786f7574738282a474786964c420a7dec2bb3de2e38232180628c0a32ae87bba7f40afa639ed03090c9f57c5dcb0a4766f75740082a576616c7565ce001e8480ad7363726970745f7075626b6579c4225120d2e18c25e0947343ef6b0bc11daea76302fcb1e0a97de340582453a003ccd52382a474786964c420a7dec2bb3de2e38232180628c0a32ae87bba7f40afa639ed03090c9f57c5dcb0a4766f75740182a576616c7565ce3b7c3f79ad7363726970745f7075626b6579c422512097abba9f4e0f470cbbbef97bc68ca8abf488b67aa97ef394cc7347dd5e96fc03a7616e63686f7273919282a8626c6f636b5f696482a6686569676874ce00018c50a468617368c4202bb22b674f9b89243a80071335f78ee499d5886a1c2d0540c97a9053b31c7836b1636f6e6669726d6174696f6e5f74696d65ce00a98ac7c420a7dec2bb3de2e38232180628c0a32ae87bba7f40afa639ed03090c9f57c5dcb0a96c6173745f7365656e81c420a7dec2bb3de2e38232180628c0a32ae87bba7f40afa639ed03090c9f57c5dcb0ce0153158eac6c6173745f6576696374656481c420a7dec2bb3de2e38232180628c0a32ae87bba7f40afa639ed03090c9f57c5dcb0ce01531590aa66697273745f7365656e81c420a7dec2bb3de2e38232180628c0a32ae87bba7f40afa639ed03090c9f57c5dcb0ce01531591a7696e646578657282ad6c6173745f72657665616c656480a973706b5f636163686582c4204bf5122f344554c53bde2ebb8cd2b7e3d1600ad631c385a5d7cce23c7785459a82cd01aec4225120d2e18c25e0947343ef6b0bc11daea76302fcb1e0a97de340582453a003ccd523cd01afc422512097abba9f4e0f470cbbbef97bc68ca8abf488b67aa97ef394cc7347dd5e96fc03c4206e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d82cd01a4c4225120d2e18c25e0947343ef6b0bc11daea76302fcb1e0a97de340582453a003ccd523cd01a5c422512097abba9f4e0f470cbbbef97bc68ca8abf488b67aa97ef394cc7347dd5e96fc03";
		assert_eq!(encoded.as_hex().to_string(), stable);
	}
}
