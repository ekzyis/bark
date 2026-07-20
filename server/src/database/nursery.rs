
use std::str::FromStr;

use anyhow::Context;
use bitcoin::{Amount, FeeRate, Transaction, Txid};
use bitcoin::consensus::{deserialize, serialize};
use chrono::{DateTime, Local};
use tokio_postgres::types::Type;

use bitcoin_ext::BlockHeight;

use crate::database::Tx;
use crate::nursery::NurseryTxKind;

/// Convert a [BlockHeight] into the INT4 stored in postgres.
fn height_to_sql(height: BlockHeight) -> anyhow::Result<i32> {
	i32::try_from(height).with_context(|| format!("block height {} out of range", height))
}

/// Convert an INT4 from postgres back into a [BlockHeight].
///
/// Negative values can't enter the database through [height_to_sql],
/// so one showing up means the database is corrupt.
fn height_from_sql(height: i32) -> BlockHeight {
	BlockHeight::try_from(height).expect("corrupt db: negative block height")
}

/// A transaction the TxNursery is following up on.
#[derive(Debug, Clone)]
pub struct NurseryTx {
	pub txid: Txid,
	pub kind: NurseryTxKind,
	pub must_confirm_before_height: BlockHeight,
	pub confirmed_at_height: Option<BlockHeight>,
	/// The current CPFP fee-bump child, if any.
	pub last_bump_txid: Option<Txid>,
	/// Raw tx of the current CPFP child, kept for rebroadcast.
	pub last_bump_tx: Option<Transaction>,
	pub bump_count: u32,
	pub last_bump_height: Option<BlockHeight>,
	/// Total fee of the package (ancestors plus child) as of the last
	/// bump; the RBF floor of the next one.
	pub last_bump_package_fee: Option<Amount>,
	/// The package feerate the last bump targeted.
	pub last_bump_package_feerate: Option<FeeRate>,
	pub created_at: DateTime<Local>,
	pub abandoned_at: Option<DateTime<Local>>,
}

impl NurseryTx {
	fn from_row(row: &tokio_postgres::Row) -> NurseryTx {
		let txid = Txid::from_str(row.get("txid"))
			.expect("corrupt db: invalid txid");
		let kind = NurseryTxKind::from_str(row.get("kind"))
			.expect("corrupt db: invalid nursery tx kind");
		let must_confirm_before_height =
			height_from_sql(row.get("must_confirm_before_height"));
		let confirmed_at_height = row.get::<_, Option<i32>>("confirmed_at_height")
			.map(height_from_sql);
		let last_bump_txid = row.get::<_, Option<&str>>("last_bump_txid")
			.map(|s| Txid::from_str(s).expect("corrupt db: invalid txid"));
		let last_bump_tx = row.get::<_, Option<&[u8]>>("last_bump_tx")
			.map(|b| deserialize(b).expect("corrupt db: invalid bitcoin transaction"));
		let bump_count = u32::try_from(row.get::<_, i32>("bump_count"))
			.expect("corrupt db: negative bump count");
		let last_bump_height = row.get::<_, Option<i32>>("last_bump_height")
			.map(height_from_sql);
		let last_bump_package_fee = row.get::<_, Option<i64>>("last_bump_package_fee")
			.map(|v| Amount::from_sat(u64::try_from(v).expect("corrupt db: negative fee")));
		let last_bump_package_feerate = row.get::<_, Option<i64>>("last_bump_package_feerate")
			.map(|v| FeeRate::from_sat_per_kwu(u64::try_from(v).expect("corrupt db: negative feerate")));
		NurseryTx {
			txid, kind, must_confirm_before_height, confirmed_at_height,
			last_bump_txid, last_bump_tx, bump_count, last_bump_height,
			last_bump_package_fee, last_bump_package_feerate,
			created_at: row.get("created_at"),
			abandoned_at: row.get("abandoned_at"),
		}
	}
}

/// The columns needed to build a [NurseryTx].
const NURSERY_TX_COLUMNS: &str = "
	txid, kind::TEXT, must_confirm_before_height, confirmed_at_height,
	last_bump_txid, last_bump_tx, bump_count, last_bump_height,
	last_bump_package_fee, last_bump_package_feerate,
	created_at, abandoned_at
";

impl<'t> Tx<'t> {
	/// Hand a tx over to the TxNursery.
	///
	/// Idempotent: when the tx is already in the nursery, the original
	/// deadline is kept.
	pub async fn upsert_nursery_tx(
		&self,
		tx: &Transaction,
		kind: NurseryTxKind,
		must_confirm_before_height: BlockHeight,
	) -> anyhow::Result<()> {
		let stmt = self.prepare_typed("
			INSERT INTO nursery_tx (txid, kind, tx, must_confirm_before_height, created_at, updated_at)
			VALUES ($1, $2::TEXT::nursery_tx_kind, $3, $4, NOW(), NOW())
			ON CONFLICT (txid) DO NOTHING
		", &[Type::TEXT, Type::TEXT, Type::BYTEA, Type::INT4]).await?;

		self.execute(&stmt, &[
			&tx.compute_txid().to_string(), &kind.name(), &serialize(tx),
			&height_to_sql(must_confirm_before_height)?,
		]).await?;

		Ok(())
	}

	/// Get a single nursery tx by txid.
	pub async fn get_nursery_tx(&self, txid: Txid) -> anyhow::Result<Option<NurseryTx>> {
		let stmt = self.prepare_typed(&format!("
			SELECT {} FROM nursery_tx WHERE txid = $1
		", NURSERY_TX_COLUMNS), &[Type::TEXT]).await?;

		let row = self.query_opt(&stmt, &[&txid.to_string()]).await?;
		Ok(row.as_ref().map(NurseryTx::from_row))
	}

	/// Get the raw tx of a nursery tx.
	pub async fn get_nursery_raw_tx(&self, txid: Txid) -> anyhow::Result<Option<Transaction>> {
		let stmt = self.prepare_typed(
			"SELECT tx FROM nursery_tx WHERE txid = $1",
			&[Type::TEXT],
		).await?;

		Ok(self.query_opt(&stmt, &[&txid.to_string()]).await?.map(|row| {
			deserialize(row.get("tx")).expect("corrupt db: invalid bitcoin transaction")
		}))
	}

	/// Get all nursery txs that still need follow-up: not abandoned and
	/// not confirmed deeper than `deeply_confirmed_height`.
	///
	/// Txs confirmed at or below `deeply_confirmed_height` are considered
	/// final: they can no longer realistically be unconfirmed by a reorg,
	/// so the nursery stops watching them.
	pub async fn get_active_nursery_txs(
		&self,
		deeply_confirmed_height: BlockHeight,
	) -> anyhow::Result<Vec<NurseryTx>> {
		let stmt = self.prepare_typed(&format!("
			SELECT {} FROM nursery_tx
			WHERE abandoned_at IS NULL
			AND (confirmed_at_height IS NULL OR confirmed_at_height > $1)
			ORDER BY id
		", NURSERY_TX_COLUMNS), &[Type::INT4]).await?;

		let rows = self.query(&stmt, &[&height_to_sql(deeply_confirmed_height)?]).await?;
		Ok(rows.iter().map(NurseryTx::from_row).collect())
	}

	/// Record a new CPFP fee-bump child of a nursery tx, replacing the
	/// previous one.
	pub async fn record_nursery_bump(
		&self,
		txid: Txid,
		child: &Transaction,
		height: BlockHeight,
		package_fee: Amount,
		package_feerate: FeeRate,
	) -> anyhow::Result<()> {
		let stmt = self.prepare_typed("
			UPDATE nursery_tx
			SET last_bump_txid = $2, last_bump_tx = $3, bump_count = bump_count + 1,
				last_bump_height = $4, last_bump_package_fee = $5,
				last_bump_package_feerate = $6, updated_at = NOW()
			WHERE txid = $1
		", &[Type::TEXT, Type::TEXT, Type::BYTEA, Type::INT4, Type::INT8, Type::INT8]).await?;

		self.execute(&stmt, &[
			&txid.to_string(), &child.compute_txid().to_string(), &serialize(child),
			&height_to_sql(height)?,
			&i64::try_from(package_fee.to_sat()).context("package fee out of range")?,
			&i64::try_from(package_feerate.to_sat_per_kwu()).context("feerate out of range")?,
		]).await?;

		Ok(())
	}

	/// Get the txids of all unconfirmed nursery txs, so the nursery can
	/// rebroadcast the ones that fell out of the mempool.
	///
	/// Only txids are returned to keep the memory footprint small; the
	/// raw tx of the (rare) tx that actually needs a rebroadcast can be
	/// fetched with [get_nursery_raw_tx](Self::get_nursery_raw_tx).
	pub async fn get_unconfirmed_nursery_txids(&self) -> anyhow::Result<Vec<Txid>> {
		let stmt = self.prepare("
			SELECT txid FROM nursery_tx
			WHERE abandoned_at IS NULL AND confirmed_at_height IS NULL
			ORDER BY id
		").await?;

		let rows = self.query(&stmt, &[]).await?;
		Ok(rows.into_iter().map(|row| {
			Txid::from_str(row.get("txid")).expect("corrupt db: invalid txid")
		}).collect())
	}

	/// Store the confirmation height of a nursery tx.
	///
	/// Returns false when the confirmation was already recorded at this
	/// height.
	pub async fn set_nursery_tx_confirmed(
		&self,
		txid: Txid,
		confirmed_at_height: BlockHeight,
	) -> anyhow::Result<bool> {
		let stmt = self.prepare_typed("
			UPDATE nursery_tx
			SET confirmed_at_height = $2, updated_at = NOW()
			WHERE txid = $1 AND confirmed_at_height IS DISTINCT FROM $2::int4
		", &[Type::TEXT, Type::INT4]).await?;

		let rows = self.execute(&stmt, &[
			&txid.to_string(), &height_to_sql(confirmed_at_height)?,
		]).await?;

		Ok(rows > 0)
	}

	/// Clear the confirmations of all nursery txs confirmed after the
	/// given block height. Used when a reorg evicts the blocks the txs
	/// were confirmed in.
	///
	/// Returns the txid and evicted confirmation height of every cleared
	/// tx.
	pub async fn clear_nursery_confirmations_after(
		&self,
		height: BlockHeight,
	) -> anyhow::Result<Vec<(Txid, BlockHeight)>> {
		let stmt = self.prepare_typed("
			WITH reorged AS (
				SELECT id, txid, confirmed_at_height FROM nursery_tx
				WHERE confirmed_at_height > $1
			)
			UPDATE nursery_tx
			SET confirmed_at_height = NULL, updated_at = NOW()
			FROM reorged WHERE nursery_tx.id = reorged.id
			RETURNING reorged.txid, reorged.confirmed_at_height
		", &[Type::INT4]).await?;

		let rows = self.query(&stmt, &[&height_to_sql(height)?]).await?;
		Ok(rows.into_iter().map(|row| {
			let txid = Txid::from_str(row.get(0))
				.expect("corrupt db: invalid txid");
			(txid, height_from_sql(row.get(1)))
		}).collect())
	}

	/// List nursery txs for the operator's report, newest first.
	///
	/// Deeply confirmed and abandoned rows are only included on request.
	pub async fn list_nursery_txs(
		&self,
		include_confirmed: bool,
		include_abandoned: bool,
	) -> anyhow::Result<Vec<NurseryTx>> {
		let stmt = self.prepare_typed(&format!("
			SELECT {} FROM nursery_tx
			WHERE (confirmed_at_height IS NULL OR $1)
			AND (abandoned_at IS NULL OR $2)
			ORDER BY id DESC
		", NURSERY_TX_COLUMNS), &[Type::BOOL, Type::BOOL]).await?;

		let rows = self.query(&stmt, &[&include_confirmed, &include_abandoned]).await?;
		Ok(rows.iter().map(NurseryTx::from_row).collect())
	}

	/// Admit defeat on a nursery tx: the nursery gives up on the tx and the
	/// operator won't be warned about it anymore.
	///
	/// Returns false when the txid is not in the nursery or was already
	/// abandoned.
	pub async fn abandon_nursery_tx(&self, txid: Txid) -> anyhow::Result<bool> {
		let stmt = self.prepare_typed("
			UPDATE nursery_tx SET abandoned_at = NOW(), updated_at = NOW()
			WHERE txid = $1 AND abandoned_at IS NULL
			RETURNING id
		", &[Type::TEXT]).await?;

		Ok(self.query_opt(&stmt, &[&txid.to_string()]).await?.is_some())
	}
}
