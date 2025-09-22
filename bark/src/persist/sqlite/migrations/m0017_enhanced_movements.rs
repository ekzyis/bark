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

			"ALTER TABLE bark_round_attempt ADD COLUMN movement_id INTEGER REFERENCES bark_movement(id) NOT NULL;",

			"DROP VIEW IF EXISTS most_recent_vtxo_state;",
			"CREATE VIEW most_recent_vtxo_state
				(id, last_updated_at, vtxo_id, state_kind, state, movement_id)
			AS
			WITH most_recent AS (SELECT MAX(id) as id FROM bark_vtxo_state GROUP BY vtxo_id)
			SELECT
				most_recent.id,
				vs.created_at,
				vs.vtxo_id,
				vs.state_kind,
				vs.state,
				vs.movement_id
			FROM most_recent JOIN bark_vtxo_state as vs
				ON vs.id = most_recent.id;
			",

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
				vs.movement_id as state_movement_id,
				vs.last_updated_at
			FROM bark_vtxo as v
			JOIN most_recent_vtxo_state as vs
				ON v.id = vs.vtxo_id;
			",

			"DROP VIEW IF EXISTS round_view;",
			"CREATE VIEW round_view
			AS SELECT
				r.id,
				r.round_seq,
				r.attempt_seq,
				r.status,
				r.round_txid,
				r.round_tx,
				r.payment_requests,
				r.offboard_requests,
				r.cosign_keys,
				r.secret_nonces,
				r.vtxos,
				r.vtxo_tree,
				r.updated_at,
				r.movement_id,
				(
					SELECT JSON_GROUP_ARRAY(hex(bark_vtxo.raw_vtxo))
					FROM bark_vtxo
					WHERE bark_vtxo.locked_in_round_attempt_id = r.id
				) AS inputs,
				(
					SELECT JSON_GROUP_ARRAY(JSON_OBJECT(
						'round_attempt_id', f.round_attempt_id,
						'vtxo_id', f.vtxo_id,
						'double_spend_txid', f.double_spend_txid
					)) FROM vtxo_forfeited_in_round as f WHERE f.round_attempt_id = r.id
				) AS vtxo_forfeited_in_round
			FROM bark_round_attempt as r",
		];

		for query in queries {
			conn.execute(query, ()).with_context(|| format!("Failed to execute migration: {}", self.summary()))?;
		}
		Ok(())
	}
}

