
use anyhow::Context;
use rusqlite::Transaction;

use super::Migration;

pub struct Migration0029 {}

impl Migration for Migration0029 {
	fn name(&self) -> &str {
		"arkoor send action tracking"
	}

	fn to_version(&self) -> i64 { 29 }

	fn do_migration(&self, conn: &Transaction) -> anyhow::Result<()> {
		let queries = [
			"CREATE TABLE bark_arkoor_send_action (
				movement_id INTEGER PRIMARY KEY,
				state_kind TEXT NOT NULL,
				state_payload TEXT NOT NULL,
				destination TEXT NOT NULL,
				amount_sat INTEGER NOT NULL,
				input_vtxo_ids TEXT NOT NULL,
				created_at DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),
				updated_at DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),
				FOREIGN KEY (movement_id) REFERENCES bark_movements(id)
			);",
			"CREATE INDEX bark_arkoor_send_action_state_kind_idx
				ON bark_arkoor_send_action(state_kind);",
		];

		for query in queries {
			conn.execute(query, ()).context("failed to execute migration")?;
		}

		Ok(())
	}
}
