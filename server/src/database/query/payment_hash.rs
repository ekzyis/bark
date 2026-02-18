//! Raw queries for payment hash storage.

use tokio_postgres::GenericClient;

use ark::lightning::PaymentHash;

/// Store a Lightning HTLC payment hash with kind='ln'.
///
/// **Idempotent**: If hash already exists with kind='ln', succeeds without changes.
///
/// **Success**: Returns Ok(()) when hash is stored or already exists with kind='ln'.
///
/// **Fails if**: Hash already exists with kind='hark' (cannot reuse hArk forfeit hash
/// for Lightning HTLC), or database error.
pub async fn store_htlc_payment_hash<C: GenericClient>(
	client: &C,
	payment_hash: PaymentHash,
) -> anyhow::Result<()> {
	let hash_str = payment_hash.to_string();

	// Check if hash already exists
	let check_stmt = client.prepare("SELECT kind FROM hash WHERE hash = $1;").await?;

	if let Some(row) = client.query_opt(&check_stmt, &[&hash_str]).await? {
		let kind: &str = row.get("kind");
		if kind == "hark" {
			anyhow::bail!(
				"cannot store Lightning HTLC payment hash when hArk forfeit hash already exists"
			);
		}
		// Already exists with kind='ln', idempotent
		return Ok(());
	}

	// Insert new hash
	client.execute("
		INSERT INTO hash (hash, kind, created_at)
		VALUES ($1, 'ln', NOW())
		ON CONFLICT (hash) DO NOTHING;
	", &[&hash_str]).await?;

	Ok(())
}
