/// Backfill the `virtual_transaction` table from existing VTXOs.
///
/// Iterates all VTXOs in the database, extracts their transaction chains,
/// and upserts each transaction into `virtual_transaction`. Signed VTXOs
/// produce signed entries; unsigned VTXOs produce unsigned entries.
///
/// The upsert is idempotent (ON CONFLICT with COALESCE) — a signed tx
/// will not overwrite an existing signed tx.

use std::time::Instant;

use anyhow::Context;
use tracing::info;

use ark::ServerVtxoPolicy;

use crate::database::Db;
use crate::database::model::VtxoState;
use crate::database::query;

pub async fn run(db: &Db) -> anyhow::Result<()> {
	let conn = db.get_conn().await?;

	let rows = conn.query(
		"SELECT id, vtxo_id, vtxo, expiry, oor_spent_txid, spent_in_round, offboarded_in,
			created_at, updated_at
		FROM vtxo",
		&[],
	).await.context("failed to query vtxos")?;

	let total = rows.len();
	info!("Starting backfill of virtual_transaction table for {total} vtxos");

	let mut last_log = Instant::now();

	for (i, row) in rows.into_iter().enumerate() {
		let vtxo_state: VtxoState<ServerVtxoPolicy> = row.try_into()
			.context("failed to deserialize vtxo")?;

		let signed = vtxo_state.vtxo.has_all_witnesses();

		for item in vtxo_state.vtxo.transactions() {
			let txid = item.tx.compute_txid();
			let signed_tx = if signed { Some(&item.tx) } else { None };
			query::upsert_virtual_transaction(&*conn, txid, signed_tx, false, None).await?;
		}

		if last_log.elapsed().as_secs() >= 5 {
			info!("Processed {} out of {} vtxos", i + 1, total);
			last_log = Instant::now();
		}
	}

	info!("Backfill complete: processed {total} vtxos");
	Ok(())
}
