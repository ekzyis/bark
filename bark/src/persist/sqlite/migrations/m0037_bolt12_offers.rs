use anyhow::Context;
use rusqlite::Transaction;

use super::Migration;

pub struct Migration0037 {}

impl Migration for Migration0037 {
	fn name(&self) -> &str {
		"Add bolt12 offer table"
	}

	fn to_version(&self) -> i64 { 37 }

	fn do_migration(&self, conn: &Transaction) -> anyhow::Result<()> {
		conn.execute(
			"CREATE TABLE bark_bolt12_offer (
				offer_id       TEXT PRIMARY KEY,
				offer          BLOB NOT NULL,
				nonce          BLOB NOT NULL,
				signing_pubkey TEXT NOT NULL UNIQUE,
				created_at     DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
			)",
			(),
		).context("failed to create bark_bolt12_offer table")?;

		Ok(())
	}
}
