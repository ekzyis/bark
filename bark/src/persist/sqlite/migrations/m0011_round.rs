use anyhow::Context;

use rusqlite::Transaction;

use super::Migration;

pub struct Migration0011 {}

impl Migration for Migration0011 {

	fn name(&self) -> &str {
		"Create table to keep track of rounds"
	}

	fn to_version(&self) -> i64 { 11 }

	fn do_migration(&self, conn: &Transaction) -> anyhow::Result<()> {
		let queries = [
			"CREATE TABLE IF NOT EXISTS bark_round (
				round_seq INTEGER PRIMARY KEY,
				round_id TEXT UNIQUE,
				attempt_seq INTEGER NOT NULL,
				payment_requests BLOB NOT NULL,
				offboard_requests BLOB NOT NULL,
				cosign_keys BLOB,
				cosign_nonces BLOB,
				vtxos BLOB,
				created_at DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),
				updated_at DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
			);",
			"ALTER TABLE bark_vtxo ADD locked_in_round INTEGER NULLABLE REFERENCES bark_round(seq);",
			"DROP VIEW IF EXISTS vtxo_view;",
			"CREATE VIEW vtxo_view
			AS SELECT
				v.id,
				v.expiry_height,
				v.amount_sat,
				v.raw_vtxo,
				v.created_at,
				v.locked_in_round,
				vs.state,
				vs.state_kind,
				vs.last_updated_at
			FROM bark_vtxo as v
			JOIN most_recent_vtxo_state as vs
				ON v.id = vs.vtxo_id;
			",
			"CREATE TABLE IF NOT EXISTS bark_round_state (
				id INTEGER PRIMARY KEY,
				round_seq INTEGER REFERENCES bark_round(seq),
				kind TEXT,
				content TEXT,
				created_at DATETIME NOT NULL DEFAULT  (strftime('%Y-%m-%d %H:%M:%f', 'now'))
			);",
			"CREATE VIEW IF NOT EXISTS current_round_state
				(id, last_updated_at, round_seq, state_kind, state_content)
			AS
			WITH current AS (SELECT MAX(id) as id FROM bark_round_state GROUP BY round_seq)
			SELECT
				current.id,
				rs.created_at,
				rs.round_seq,
				rs.kind,
				rs.content
			FROM current JOIN bark_round_state as rs
				ON rs.id = current.id;
			",
			"CREATE VIEW IF NOT EXISTS round_view
			AS SELECT
				r.seq,
				r.round_id,
				r.created_at,
				(
					SELECT JSON_GROUP_ARRAY(bark_vtxo.id) FROM bark_vtxo WHERE bark_vtxo.locked_in_round = r.seq
				) AS inputs,
				r.payment_requests,
				r.offboard_requests,
				rs.id as state_id,
				rs.state_kind,
				rs.state_content,
				rs.last_updated_at
			FROM bark_round as r
			JOIN current_round_state as rs
				ON r.seq = rs.round_seq;
			"];

		for query in queries {
			conn.execute(query, ()).with_context(|| format!("Failed to execute migration: {}", self.summary()))?;
		}
		Ok(())
	}
}
