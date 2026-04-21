use anyhow::Context;
use bitcoin::OutPoint;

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
}
