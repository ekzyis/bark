use anyhow::Context;
use rusqlite::Transaction;
use super::Migration;


pub struct Migration0009;

impl Migration for Migration0009 {
	fn name(&self) -> &str {
		"Add vtxo_origin to bark_vtxo table"
	}

	fn to_version(&self) -> i64 { 9 }

	fn do_migration(&self, conn: &Transaction) -> anyhow::Result<()> {
		let query = "ALTER TABLE bark_vtxo ADD COLUMN origin TEXT NOT NULL DEFAULT 'Board'";
		conn.execute(query, ()).with_context(|| "Failed to execute migration")?;

		Ok(())
	}
}
