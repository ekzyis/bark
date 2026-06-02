
use std::collections::BTreeMap;

use bitcoin::Txid;
use tokio_postgres::types::Type;

use ark::{ProtocolEncoding, ServerVtxo, VtxoId};
use bitcoin_ext::BlockHeight;
use tokio_stream::StreamExt;

use crate::database::{OnchainSpentKind, Tx, NOARG};

/// Aggregate vtxo metrics for telemetry.
pub struct VtxoMetrics {
	/// (kind, count, volume) per onchain_spent_kind on directly
	/// on-chain-spent vtxos. `"pending"` is reported when the kind has
	/// not yet been classified by the watchman.
	pub by_onchain_spent_kind: Vec<(String, u64, u64)>,
	/// Count and volume of forfeit descendants whose lineage was
	/// killed by a Swept / Exited ancestor — rows with
	/// onchain_dead_by_txid set but onchain_spent_txid NULL.
	pub voided_count: u64,
	pub voided_volume: u64,
	/// Count and volume of vtxos that are still alive on-chain.
	pub active_count: u64,
	pub active_volume: u64,
	/// (state_name, count, volume) per spend_state
	pub by_state: Vec<(String, u64, u64)>,
	pub expired_unspent_count: u64,
	pub expired_unspent_volume: u64,
}

/// Above this many iterations a cascade loop emits an
/// [OnchainSpendCascadeDeep] slog. Typical chains are 1-3 levels deep;
/// reaching the threshold is a signal that a chain grew unexpectedly
/// long or that something is wrong with the cascade's exit condition.
pub(crate) const CASCADE_SOFT_THRESHOLD: u64 = 10;
/// Hard ceiling on cascade iterations. Reaching it converts an
/// otherwise infinite hang (holding row locks) into a loud failure
/// the watchman will retry on the next tick.
pub(crate) const CASCADE_HARD_LIMIT: u64 = 1000;

impl<'t> Tx<'t> {
	/// Add all vtxos whose vtxo_txid matches `funding_txid` to the frontier.
	///
	/// Used when a new funding tx is registered (finish_round, register_board,
	/// vtxopool issuance) so the watchman can pick them up without a full scan.
	/// Pass `confirmed_height` when the funding tx is already confirmed on-chain
	/// (e.g. board vtxos), or `None` when it is still unconfirmed.
	///
	/// `frontier_at` is preserved on rows that were already frontiered. A
	/// supplied `confirmed_height` overwrites any existing value — callers
	/// pass it straight from a fresh bitcoind observation, which is more
	/// reliable than what's already on the row (e.g. across reorgs).
	pub async fn add_funding_vtxos_to_frontier(
		&self,
		funding_txid: Txid,
		confirmed_height: Option<BlockHeight>,
	) -> anyhow::Result<()> {
		self.execute("
			UPDATE vtxo
			SET frontier_at = COALESCE(frontier_at, NOW()),
				confirmed_height = COALESCE($2::int4, confirmed_height),
				updated_at = NOW()
			WHERE vtxo_txid = $1
			AND (frontier_at IS NULL
				OR ($2::int4 IS NOT NULL
					AND confirmed_height IS DISTINCT FROM $2::int4))
		", &[&funding_txid.to_string(), &confirmed_height.map(|h| h as i32)]).await?;

		Ok(())
	}

	/// Add a new vtxo to the frontier.
	///
	/// Idempotent: a no-op if the vtxo is already in the frontier.
	pub async fn add_vtxo_to_frontier(&self, vtxo_id: VtxoId) -> anyhow::Result<()> {
		let stmt = self.prepare_typed("
			UPDATE vtxo SET frontier_at = NOW(), updated_at = NOW()
			WHERE vtxo_id = $1 AND frontier_at IS NULL
		", &[Type::TEXT]).await?;

		self.execute(&stmt, &[&vtxo_id.to_string()]).await?;

		Ok(())
	}

	/// Register a confirmation for a vtxo at a given block height.
	///
	/// The `IS DISTINCT FROM` guard skips the UPDATE when the value is
	/// unchanged. Plain `<>` would silently filter out rows where
	/// `confirmed_height IS NULL` (since `NULL <> $2` is NULL, not true), so
	/// the first confirmation would never land. `IS DISTINCT FROM` is the
	/// NULL-safe inequality and treats NULL as a comparable value, which is
	/// what we want here. Avoiding no-op updates matters because every
	/// UPDATE fires `vtxo_update_trigger` and writes a `vtxo_history` row.
	pub async fn register_vtxo_confirmation(
		&self,
		vtxo_id: VtxoId,
		height: BlockHeight,
	) -> anyhow::Result<()> {
		let stmt = self.prepare_typed("
			UPDATE vtxo SET confirmed_height = $2, updated_at = NOW()
			WHERE vtxo_id = $1 AND confirmed_height IS DISTINCT FROM $2::int4
		", &[Type::TEXT, Type::INT4]).await?;

		self.execute(&stmt, &[&vtxo_id.to_string(), &(height as i32)]).await?;

		Ok(())
	}

	/// Register a spend for a vtxo at a given block height and txid.
	///
	/// Sets `onchain_spent_height`, `onchain_spent_txid` and
	/// `onchain_dead_by_txid = onchain_spent_txid` on the directly-spent
	/// vtxo. When the spending txid does NOT match the vtxo's
	/// `oor_spent_txid` (a sweep or exit, not a server continuation),
	/// also walks the forfeit chain and marks every descendant with
	/// `onchain_dead_by_txid = txid`: those forfeit txs can never confirm
	/// because the ancestor's UTXO has been consumed.
	pub async fn register_vtxo_spend(
		&self,
		vtxo_id: VtxoId,
		height: BlockHeight,
		txid: Txid,
	) -> anyhow::Result<()> {
		let vtxo_id_str = vtxo_id.to_string();
		let txid_str = txid.to_string();

		// Sets onchain_dead_by_txid on the root, regardless of kind:
		// either spend type makes the directly-spent UTXO dead. Returns
		// is_continuation so we can decide whether to cascade.
		// (oor_spent_txid = $3) is NULL when oor_spent_txid is NULL, and
		// Option<bool>::None unwraps to false — exactly the
		// non-continuation behaviour we want.
		let row = self.query_opt("
			UPDATE vtxo
			SET onchain_spent_height = $2,
				onchain_spent_txid = $3,
				onchain_dead_by_txid = $3,
				onchain_spent_kind = CASE WHEN oor_spent_txid = $3
					THEN 'continuation'::onchain_spent_kind
					ELSE NULL
				END,
				updated_at = NOW()
			WHERE vtxo_id = $1 AND onchain_spent_height IS NULL
			RETURNING (oor_spent_txid = $3) AS is_continuation
		", &[&vtxo_id_str, &(height as i32), &txid_str]).await?;

		let is_continuation = row.and_then(|r|
			r.get::<_, Option<bool>>("is_continuation")
		).unwrap_or(false);

		if is_continuation {
			slog!(OnchainSpentKindResolved,
				onchain_spent_txid: txid,
				onchain_spent_kind: OnchainSpentKind::Continuation.to_string(),
				vtxo_count: 1,
			);
			return Ok(());
		}

		// Sweep / exit: walk the forfeit chain and mark descendants as
		// dead by this on-chain txid. One level per UPDATE so a
		// concurrently-inserted descendant picks up the marker on a
		// later iteration; see propagate_onchain_dead for the same
		// pattern and rationale.
		let mut iterations = 0u64;
		let mut rows_total = 0u64;
		loop {
			if iterations >= CASCADE_HARD_LIMIT {
				bail!("register_vtxo_spend cascade exceeded {} iterations \
					(txid {})", CASCADE_HARD_LIMIT, txid_str);
			}
			iterations += 1;
			let n = self.execute("
				UPDATE vtxo
				SET onchain_dead_by_txid = $1, updated_at = NOW()
				WHERE onchain_dead_by_txid IS NULL
				AND vtxo_txid IN (
					SELECT oor_spent_txid FROM vtxo
					WHERE oor_spent_txid IS NOT NULL
					AND onchain_dead_by_txid = $1
				)
			", &[&txid_str]).await?;
			rows_total += n;
			if n == 0 {
				break;
			}
		}
		if iterations > CASCADE_SOFT_THRESHOLD {
			slog!(OnchainSpendCascadeDeep,
				site: "register_vtxo_spend".to_string(),
				iterations: iterations,
				rows_total: rows_total,
			);
		}

		Ok(())
	}

	/// Set `onchain_spent_kind` on the directly-spent vtxo with this
	/// `onchain_spent_txid`. Only rows with `onchain_spent_height IS
	/// NOT NULL` are matched — `onchain_spent_kind` lives only on the
	/// root of a cascade, never on cascade-marked descendants.
	pub async fn set_onchain_spent_kind(
		&self,
		onchain_spent_txid: Txid,
		kind: OnchainSpentKind,
	) -> anyhow::Result<u64> {
		let txid_str = onchain_spent_txid.to_string();
		let kind_str = kind.to_string();

		let stmt = self.prepare_typed("
			UPDATE vtxo
			SET onchain_spent_kind = $2::onchain_spent_kind, updated_at = NOW()
			WHERE onchain_spent_txid = $1
			AND onchain_spent_height IS NOT NULL
			AND onchain_spent_kind IS NULL
		", &[Type::TEXT, Type::TEXT]).await?;
		Ok(self.execute(&stmt, &[&txid_str, &kind_str]).await?)
	}

	/// Get distinct `onchain_spent_txid`s on directly-spent vtxos whose
	/// kind is still NULL. These are the spends the watchman needs to
	/// classify as Swept vs Exited via bitcoind.
	pub async fn get_unresolved_onchain_spent_txids(&self) -> anyhow::Result<Vec<Txid>> {
		let rows = self.query("
			SELECT DISTINCT onchain_spent_txid
			FROM vtxo
			WHERE onchain_spent_txid IS NOT NULL
			AND onchain_spent_height IS NOT NULL
			AND onchain_spent_kind IS NULL
		", &[]).await?;
		rows.iter()
			.map(|r| {
				let s: &str = r.get("onchain_spent_txid");
				Ok(s.parse()?)
			})
			.collect()
	}

	/// Collect on-chain spend and vtxo metrics from the database.
	pub async fn get_vtxo_metrics(
		&self,
		chain_tip: BlockHeight,
	) -> anyhow::Result<VtxoMetrics> {
		// On-chain spend volume/count by kind (directly-spent only).
		let spent_rows = self.query("
			SELECT COALESCE(onchain_spent_kind::TEXT, 'pending') AS kind,
				COUNT(*) AS count,
				COALESCE(SUM(amount)::bigint, 0::bigint) AS volume
			FROM vtxo
			WHERE onchain_spent_height IS NOT NULL
			GROUP BY onchain_spent_kind
		", &[]).await?;
		let by_onchain_spent_kind = spent_rows.iter().map(|row| {
			let kind: String = row.get("kind");
			let count: i64 = row.get("count");
			let volume: i64 = row.get("volume");
			(kind, count as u64, volume as u64)
		}).collect();

		// Voided descendants — onchain_dead_by_txid set but no direct
		// on-chain spend on this row.
		let voided_row = self.query_one("
			SELECT COUNT(*) AS count, COALESCE(SUM(amount)::bigint, 0::bigint) AS volume
			FROM vtxo
			WHERE onchain_dead_by_txid IS NOT NULL
			AND onchain_spent_txid IS NULL
		", &[]).await?;
		let voided_count: i64 = voided_row.get("count");
		let voided_volume: i64 = voided_row.get("volume");

		// Active vtxos — alive on-chain (single predicate).
		let active_row = self.query_one("
			SELECT COUNT(*) AS count, COALESCE(SUM(amount)::bigint, 0::bigint) AS volume
			FROM vtxo
			WHERE onchain_dead_by_txid IS NULL
		", &[]).await?;
		let active_count: i64 = active_row.get("count");
		let active_volume: i64 = active_row.get("volume");

		// Volume by spend_state
		let state_rows = self.query("
			SELECT spend_state::TEXT AS state,
				COUNT(*) AS count,
				COALESCE(SUM(amount)::bigint, 0::bigint) AS volume
			FROM vtxo
			GROUP BY spend_state
		", &[]).await?;
		let by_state = state_rows.iter().map(|row| {
			let state: String = row.get("state");
			let count: i64 = row.get("count");
			let volume: i64 = row.get("volume");
			(state, count as u64, volume as u64)
		}).collect();

		// Expired but still alive on-chain.
		let expired_row = self.query_one("
			SELECT COUNT(*) AS count, COALESCE(SUM(amount)::bigint, 0::bigint) AS volume
			FROM vtxo
			WHERE expiry <= $1
			AND onchain_dead_by_txid IS NULL
		", &[&(chain_tip as i32)]).await?;
		let expired_unspent_count: i64 = expired_row.get("count");
		let expired_unspent_volume: i64 = expired_row.get("volume");

		Ok(VtxoMetrics {
			by_onchain_spent_kind,
			voided_count: voided_count as u64,
			voided_volume: voided_volume as u64,
			active_count: active_count as u64,
			active_volume: active_volume as u64,
			by_state,
			expired_unspent_count: expired_unspent_count as u64,
			expired_unspent_volume: expired_unspent_volume as u64,
		})
	}

	/// Get the current frontier: all vtxos that are in the frontier and not yet
	/// spent on-chain, grouped by confirmation height.
	pub async fn get_frontier(
		&self,
	) -> anyhow::Result<BTreeMap<VtxoId, (Option<BlockHeight>, ServerVtxo)>> {
		let stmt = self.prepare("
			SELECT confirmed_height, vtxo FROM vtxo
			WHERE frontier_at IS NOT NULL AND onchain_spent_height IS NULL
		").await?;

		let mut frontier = BTreeMap::new();

		let rows = self.query_raw(&stmt, NOARG).await?;
		tokio::pin! { rows };
		while let Some(row) = rows.next().await {
			let row = row?;
			let confirmed_height: Option<i32> = row.get("confirmed_height");
			let confirmed_height = confirmed_height.map(|h| h as BlockHeight);
			let vtxo = ServerVtxo::deserialize(row.get("vtxo"))?;
			frontier.insert(vtxo.id(), (confirmed_height, vtxo));
		}

		Ok(frontier)
	}

	/// Get frontier vtxos that joined the frontier after `since`, used for the
	/// periodic in-memory sync. Returns unspent entries so the caller can
	/// register any that are not yet in the in-memory frontier.
	pub async fn get_frontier_vtxos_since(
		&self,
		since: chrono::DateTime<chrono::Utc>,
	) -> anyhow::Result<Vec<(ServerVtxo, Option<BlockHeight>)>> {
		let stmt = self.prepare_typed("
			SELECT confirmed_height, vtxo FROM vtxo
			WHERE frontier_at > $1 AND onchain_spent_height IS NULL
		", &[Type::TIMESTAMPTZ]).await?;

		let rows = self.query(&stmt, &[&since]).await?;

		rows.iter().map(|row| {
			let confirmed_height: Option<i32> = row.get("confirmed_height");
			let confirmed_height = confirmed_height.map(|h| h as BlockHeight);
			let vtxo = ServerVtxo::deserialize(row.get("vtxo"))?;
			Ok((vtxo, confirmed_height))
		}).collect()
	}

	/// Get all vtxos that originate from a specific transaction.
	pub async fn get_vtxos_by_txid(&self, txid: Txid) -> anyhow::Result<Vec<ServerVtxo>> {
		let stmt = self.prepare_typed(
			"SELECT vtxo FROM vtxo WHERE vtxo_txid = $1",
			&[Type::TEXT],
		).await?;

		let rows = self.query(&stmt, &[&txid.to_string()]).await?;

		rows.iter().map(|row| Ok(ServerVtxo::deserialize(row.get("vtxo"))?)).collect()
	}

	/// Get all funding transaction txids that have vtxos not yet in the frontier.
	///
	/// TODO: remove this once all deployments have run with finish_round adding
	/// vtxos directly to the frontier. It is only called once at startup now.
	pub async fn get_unfrontiered_funding_txids(&self) -> anyhow::Result<Vec<Txid>> {
		let stmt = self.prepare("
			SELECT DISTINCT v.vtxo_txid
			FROM vtxo v
			JOIN virtual_transaction vt ON vt.txid = v.vtxo_txid AND vt.is_funding = true
			WHERE v.frontier_at IS NULL
		").await?;

		let rows = self.query(&stmt, &[]).await?;

		rows.iter()
			.map(|row| {
				let txid_str: String = row.get("vtxo_txid");
				Ok(txid_str.parse()?)
			})
			.collect()
	}

	/// Rollback frontier state after a chain reorg.
	/// Clears confirmed_height + the direct on-chain spend columns on
	/// rolled-back rows, then cascade-clears `onchain_dead_by_txid` on
	/// descendants whose dead-marker root just got rolled back.
	pub async fn reorg_frontier(&self, height: BlockHeight) -> anyhow::Result<()> {
		let stmt = self.prepare_typed("
			UPDATE vtxo SET confirmed_height = NULL, updated_at = NOW()
			WHERE confirmed_height > $1
		", &[Type::INT4]).await?;
		self.execute(&stmt, &[&(height as i32)]).await?;

		// Lock the vtxo rows whose on-chain spend is being rolled back.
		// Serializes against propagate_onchain_dead which locks the same
		// rows via SELECT FOR UPDATE when inheriting on-chain spend status.
		self.execute("
			SELECT vtxo_id FROM vtxo WHERE onchain_spent_height > $1
			FOR UPDATE
		", &[&(height as i32)]).await?;

		// Clear the direct columns on the base set (the root also has
		// onchain_dead_by_txid set; clearing it here together).
		// onchain_spent_kind only lives on rows with
		// onchain_spent_height IS NOT NULL, so it must clear with them.
		self.execute("
			UPDATE vtxo
			SET onchain_spent_height = NULL,
				onchain_spent_txid = NULL,
				onchain_spent_kind = NULL,
				onchain_dead_by_txid = NULL,
				updated_at = NOW()
			WHERE onchain_spent_height > $1
		", &[&(height as i32)]).await?;

		// Cascade-clear onchain_dead_by_txid on descendants whose
		// parent (via vtxo_txid = parent.oor_spent_txid) no longer
		// carries the marker. Iterate until no more matches; see the
		// comment on the cascade in register_vtxo_spend for why this
		// uses a loop instead of a recursive CTE.
		let mut iterations = 0u64;
		let mut rows_total = 0u64;
		loop {
			if iterations >= CASCADE_HARD_LIMIT {
				bail!("reorg_frontier cascade exceeded {} iterations \
					(height {})", CASCADE_HARD_LIMIT, height);
			}
			iterations += 1;
			let n = self.execute("
				UPDATE vtxo AS child
				SET onchain_dead_by_txid = NULL, updated_at = NOW()
				FROM vtxo AS parent
				WHERE child.onchain_dead_by_txid IS NOT NULL
				AND parent.oor_spent_txid IS NOT NULL
				AND child.vtxo_txid = parent.oor_spent_txid
				AND parent.onchain_dead_by_txid IS NULL
			", &[]).await?;
			rows_total += n;
			if n == 0 {
				break;
			}
		}
		if iterations > CASCADE_SOFT_THRESHOLD {
			slog!(OnchainSpendCascadeDeep,
				site: "reorg_frontier".to_string(),
				iterations: iterations,
				rows_total: rows_total,
			);
		}

		Ok(())
	}
}
