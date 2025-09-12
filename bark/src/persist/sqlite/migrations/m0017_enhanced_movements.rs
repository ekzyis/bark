use anyhow::Context;
use rusqlite::Transaction;

use super::Migration;

pub struct Migration0017 {}

impl Migration for Migration0017 {

	fn name(&self) -> &str {
		"No config in database"
	}

	fn to_version(&self) -> i64 { 17 }

	fn do_migration(&self, conn: &Transaction) -> anyhow::Result<()> {
		let queries = [
			"DROP VIEW IF EXISTS movement_view;",
			"ALTER TABLE bark_movement ADD COLUMN state TEXT NOT NULL;",
			"ALTER TABLE bark_movement DROP COLUMN fees_sat;",

			"DROP VIEW IF EXISTS vtxo_view;",
			"ALTER TABLE bark_vtxo_state ADD COLUMN movement_id INTEGER REFERENCES bark_movement(id) NOT NULL;",
			"ALTER TABLE bark_vtxo DROP COLUMN received_in;",
			"ALTER TABLE bark_vtxo DROP COLUMN spent_in;",

			"CREATE VIEW vtxo_view
			AS SELECT
				v.id,
				v.expiry_height,
				v.amount_sat,
				v.raw_vtxo,
				v.created_at,
				v.locked_in_round_attempt_id,
				vs.state,
				vs.state_kind,
				vs.last_updated_at
			FROM bark_vtxo as v
			JOIN most_recent_vtxo_state as vs
				ON v.id = vs.vtxo_id;
			",
		];

		for query in queries {
			conn.execute(query, ()).with_context(|| format!("Failed to execute migration: {}", self.summary()))?;
		}
		Ok(())
	}
}

