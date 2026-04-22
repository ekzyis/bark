use std::str::FromStr;

use anyhow::Context;
use ark::VtxoId;
use bitcoin::OutPoint;
use bitcoin_ext::{BlockDelta, BlockHeight};

use crate::database::Db;


impl Db {
	/// Record a board cosign attempt for the given UTXO.
	///
	/// Returns an error if the number of existing attempts for this UTXO
	/// already equals or exceeds `max_attempts`.
	pub async fn record_board_cosign_attempt(
		&self,
		utxo: OutPoint,
		max_attempts: usize,
	) -> anyhow::Result<()> {
		let conn = self.get_conn().await?;
		let utxo_str = utxo.to_string();

		conn.execute(
			"INSERT INTO board_cosign_attempt (utxo, funding_txid) VALUES ($1, $2)",
			&[&utxo_str, &utxo.txid.to_string()],
		).await.context("failed to insert board cosign attempt")?;

		let count = conn.query_one(
			"SELECT COUNT(*) FROM board_cosign_attempt WHERE utxo = $1",
			&[&utxo_str],
		).await.context("failed to count board cosign attempts")?.get::<_, i64>(0_usize);

		if count >= max_attempts as i64 {
			bail!("too many cosign attempts for UTXO {}: {} >= {}", utxo, count, max_attempts);
		}

		Ok(())
	}

	/// Delete expired failed board registrations and their associated DB records.
	///
	/// Cleans up:
	/// - `unregistered-board` vtxos whose expiry has passed (+ 144-block buffer)
	/// - Their paired expiry vtxos (found via oor_spent_txid = exit_txid)
	/// - Their watchman frontier entries (must be removed before vtxo rows due to FK)
	/// - `board_cosign_attempt` rows older than (vtxo_lifetime + 144) blocks × 10 min
	pub async fn clean_failed_board_attempts(
		&self,
		tip: BlockHeight,
		vtxo_lifetime: BlockDelta,
	) -> anyhow::Result<()> {
		const BUFFER: BlockDelta = 144;
		let cutoff_height = tip.saturating_sub(BUFFER as BlockHeight);

		let mut conn = self.get_conn().await?;
		let tx = conn.transaction().await?;

		// Selects all exit and funding vtxos related to expired unregistered boards
		// Yes, this query feels a bit unorthodox
		let vtxo_rows = tx.query(
			"SELECT funding_vtxos.vtxo_id AS funding_vtxo_id, exit_vtxos.vtxo_id AS exit_vtxo_id
			FROM vtxo as exit_vtxos JOIN vtxo as funding_vtxos
			ON funding_vtxos.oor_spend_txid = exit_vtxos.txid
			WHERE exit_vtxos.spend_state = 'unregistered_board' AND expiry < $1
			FOR UPDATE;",
			&[&(cutoff_height as i64)],
		).await.context("failed to delete expired funding and exit vtxos for boards")?;
		let mut all_vtxos = Vec::with_capacity(2 * vtxo_rows.len());
		for row in &vtxo_rows {
			let funding_vtxo_id = VtxoId::from_str(row.get::<_, &str>("funding_vtxo_id"))
				.context("corrupt vtxo_id in vtxo row")?;
			slog!(CleanedExpiredBoardVtxo, vtxo_id: funding_vtxo_id, is_user: false);
			all_vtxos.push(funding_vtxo_id.to_string());

			let exit_vtxo_id = VtxoId::from_str(row.get::<_, &str>("exit_vtxo_id"))
				.context("corrupt vtxo_id in vtxo row")?;
			slog!(CleanedExpiredBoardVtxo, vtxo_id: exit_vtxo_id, is_user: true);
			all_vtxos.push(exit_vtxo_id.to_string());
		}

		tx.execute(
			"DELETE FROM watchman_vtxo_frontier WHERE vtxo_id = ANY(UNNEST($1));
			DELETE FROM vtxos where vtxo_id = ANY(UNNEST($1));",
			&[&all_vtxos],
		).await.context("failed to delete frontier vtxos during board cleanup")?;

		tx.commit().await.context("failed to commit failed board vtxo cleanup")?;

		// Clean up cosign attempt log. Each block takes ~10 minutes.
		let timeout_mins = (vtxo_lifetime as i64 + BUFFER as i64) * 10;
		let nb_cosign_attempts = conn.execute(
			"DELETE FROM board_cosign_attempt
			WHERE created_at < NOW() - make_interval(mins => $1)",
			&[&timeout_mins],
		).await.context("failed to clean board cosign attempt log")? as usize;

		slog!(CleanedExpiredBoardAttempts, nb_vtxos: all_vtxos.len(), nb_cosign_attempts);

		Ok(())
	}
}
