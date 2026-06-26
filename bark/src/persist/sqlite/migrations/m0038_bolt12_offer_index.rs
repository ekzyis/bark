use anyhow::Context;
use rusqlite::Transaction;

use super::Migration;

pub struct Migration0038 {}

impl Migration for Migration0038 {
	fn name(&self) -> &str {
		"Add monotonic bolt12 offer index counter to properties"
	}

	fn to_version(&self) -> i64 { 38 }

	fn do_migration(&self, conn: &Transaction) -> anyhow::Result<()> {
		// Monotonic counter used to derive a deterministic, seed-recoverable
		// nonce per bolt12 offer. It only ever increases (never reused, even
		// after an offer is removed) so two offers can't share a nonce.
		conn.execute(
			"ALTER TABLE bark_properties ADD COLUMN next_bolt12_offer_index INTEGER NOT NULL DEFAULT 0;",
			(),
		).context("failed to add next_bolt12_offer_index column")?;

		Ok(())
	}
}
