//! Raw queries for HTLC storage.

use tokio_postgres::Transaction as PgTransaction;

use crate::database::htlc_manager::{ArkHtlc, HtlcId, EventCheckpoint};

/// Store an Ark HTLC in the database and create an event.
///
/// **Idempotent**: If an HTLC with the same vtxo_id already exists, returns the existing ID.
/// Events are always created (checkpoint increases).
///
/// **Success**: Returns (HtlcId, EventCheckpoint) for the stored/existing HTLC.
///
/// **Fails if**: Database error, invalid HTLC data, or advisory lock failure.
pub async fn store_ark_htlc(
	tx: &PgTransaction<'_>,
	htlc: &ArkHtlc,
) -> anyhow::Result<(HtlcId, EventCheckpoint)> {
	// Acquire advisory lock for event ordering
	tx.execute("SELECT pg_advisory_xact_lock(hashtext('htlc_events'))", &[]).await?;

	let vtxo_id_str = htlc.vtxo_id.to_string();
	let kind_data = serde_json::json!({
		"vtxo_id": vtxo_id_str.clone(),
		"user_pubkey": htlc.user_pubkey.to_string(),
	}).to_string();

	// Insert HTLC (idempotent via ON CONFLICT DO NOTHING)
	let row_opt = tx.query_opt("
		INSERT INTO htlc (payment_hash, amount, expiry, direction, kind, kind_data, vtxo_id, created_at)
		VALUES ($1, $2, $3, $4, 'ark', $5::jsonb, $6, NOW())
		ON CONFLICT (vtxo_id) DO NOTHING
		RETURNING id;
	", &[
		&htlc.payment_hash.to_string(),
		&(htlc.amount.to_sat() as i64),
		&(htlc.expiry as i32),
		&htlc.direction.as_str(),
		&kind_data,
		&vtxo_id_str,
	]).await?;

	// If already exists, return existing ID
	let htlc_id = if let Some(row) = row_opt {
		HtlcId(row.get::<_, i64>("id"))
	} else {
		// Get existing ID
		let row = tx.query_one(
			"SELECT id FROM htlc WHERE vtxo_id = $1",
			&[&vtxo_id_str],
		).await?;
		HtlcId(row.get::<_, i64>("id"))
	};

	// Create event
	let event_row = tx.query_one("
		INSERT INTO htlc_events (event_type, htlc_id, payment_hash, direction, amount, expiry, created_at)
		VALUES ('htlc_created', $1, $2, $3, $4, $5, NOW())
		RETURNING checkpoint;
	", &[
		&htlc_id.0,
		&htlc.payment_hash.to_string(),
		&htlc.direction.as_str(),
		&(htlc.amount.to_sat() as i64),
		&(htlc.expiry as i32),
	]).await?;

	let checkpoint: EventCheckpoint = event_row.get::<_, i64>("checkpoint");

	Ok((htlc_id, checkpoint))
}
