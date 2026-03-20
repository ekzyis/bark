
use anyhow::Context;
use rusqlite::Transaction;

use super::Migration;

pub struct Migration0034 {}

impl Migration for Migration0034 {
	fn name(&self) -> &str {
		"bolt12 offers"
	}

	fn to_version(&self) -> i64 { 34 }

	fn do_migration(&self, conn: &Transaction) -> anyhow::Result<()> {
		let queries = [
			"CREATE TABLE bark_bolt12_offer (
				id INTEGER PRIMARY KEY AUTOINCREMENT,
				offer_id TEXT NOT NULL UNIQUE,
				offer BLOB NOT NULL,
				nonce BLOB NOT NULL,
				signing_pubkey TEXT NOT NULL,
				created_at DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
			);",
		];

		for query in queries {
			conn.execute(query, ()).context("failed to execute migration")?;
		}

		Ok(())
	}
}
