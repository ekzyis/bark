use anyhow::Context;
use rusqlite::Transaction;

use super::Migration;

pub struct Migration0043 {}

impl Migration for Migration0043 {
	fn name(&self) -> &str {
		"Add single-row store for the client-pathfinding Lightning gossip graph"
	}

	fn to_version(&self) -> i64 { 43 }

	fn do_migration(&self, conn: &Transaction) -> anyhow::Result<()> {
		// Holds the serialized LDK NetworkGraph used for client-side Lightning
		// pathfinding (the `client-pathfinding` feature). At most one row; the CHECK
		// pins it to id = 0 so writes are a plain upsert. Empty for wallets that
		// don't use client pathfinding. See docs/lightning-client-pathfinding.md.
		conn.execute(
			"CREATE TABLE bark_lightning_gossip (
				id    INTEGER PRIMARY KEY CHECK (id = 0),
				graph BLOB NOT NULL
			)",
			(),
		).context("failed to create bark_lightning_gossip table")?;

		Ok(())
	}
}
