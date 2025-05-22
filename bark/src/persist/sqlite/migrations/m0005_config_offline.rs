use anyhow::Context;

use rusqlite::Transaction;

use super::Migration;

pub struct Migration0005 {}

impl Migration for Migration0005 {
	fn name(&self) -> &str {
		"adding offline column to config"
	}

	fn to_version(&self) -> i64 { 5 }

	fn do_migration(&self, conn: &Transaction) -> anyhow::Result<()> {
		let query = "ALTER TABLE bark_config ADD COLUMN offline BOOLEAN DEFAULT 0";

		conn.execute(query, ()).with_context(|| "Failed to execute migration")?;
		Ok(())
	}
}

