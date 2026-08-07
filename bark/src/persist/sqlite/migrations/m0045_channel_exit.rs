use rusqlite::Transaction;

use super::Migration;

pub struct Migration0045 {}

impl Migration for Migration0045 {
	fn name(&self) -> &str {
		"Add the channel exit payload to the exit table"
	}

	fn to_version(&self) -> i64 { 45 }

	fn do_migration(&self, conn: &Transaction) -> anyhow::Result<()> {
		// The channel exit's payload: present exactly when the exit
		// unrolls a channel-funding VTXO (which the wallet VTXO store
		// refuses by design — this column is what hydrates every VTXO
		// load instead). Written once at initiation; state updates never
		// touch it.
		conn.execute(
			"ALTER TABLE bark_exit_states ADD COLUMN channel_data TEXT",
			(),
		)?;

		// The ACTIVE sweep attempt per spendable output: exactly one
		// sweep transaction is built per output and reused verbatim on
		// every pump (rebuilding would derive a fresh destination and a
		// conflicting txid — attempts competing with themselves). Reset
		// when a reorg replaces the commitment under them.
		conn.execute(
			"ALTER TABLE bark_ldk_spendable_output ADD COLUMN sweep_txid TEXT",
			(),
		)?;
		conn.execute(
			"ALTER TABLE bark_ldk_spendable_output ADD COLUMN sweep_tx BLOB",
			(),
		)?;

		// The claim slack pinned at open: the deadline floor's third term
		// (max exit depth + exit delta + slack), fixed against the server
		// parameters admission validated. Added here — never by editing
		// the earlier migration, which an already-migrated database would
		// skip. The default is deliberately the u16 maximum: a row
		// predating this column gets an unsatisfiable floor, forcing the
		// conservative path (immediate unilateral exit) rather than
		// risking a deadline computed from an understated slack.
		conn.execute(
			"ALTER TABLE bark_channel
			ADD COLUMN pinned_claim_slack INTEGER NOT NULL DEFAULT 65535",
			(),
		)?;
		Ok(())
	}
}

#[cfg(test)]
mod test {
	use crate::persist::sqlite::migrations::MigrationContext;

	/// A database that ran through migration 44 holds channel records
	/// without `pinned_claim_slack`; upgrading must back-fill them with
	/// the fail-safe maximum (an unsatisfiable deadline floor — the row
	/// exits conservatively rather than computing a deadline from an
	/// understated slack).
	#[test]
	fn upgrade_backfills_claim_slack_fail_safe() {
		let mut conn = rusqlite::Connection::open(":memory:").unwrap();
		MigrationContext::up_to(44).do_all_migrations(&mut conn).unwrap();

		conn.execute(
			"INSERT INTO bark_channel (
				channel_id, user_channel_id, counterparty_node_id,
				backing_vtxo_id, backing_vtxo, bridge_tx, bridge_signature,
				funding_txid, funding_vout, funding_redeem_script,
				pinned_exit_delta, pinned_max_vtxo_exit_depth,
				expiry_height, state
			) VALUES (
				'chan', 'user', 'peer', 'vtxo', x'01', x'02', x'03',
				'aa', 0, x'04', 12, 16, 100000, 'ready'
			)",
			(),
		).unwrap();

		MigrationContext::new().do_all_migrations(&mut conn).unwrap();

		let slack: i64 = conn.query_row(
			"SELECT pinned_claim_slack FROM bark_channel WHERE channel_id = 'chan'",
			[], |row| row.get(0),
		).unwrap();
		assert_eq!(slack, 65535);
	}
}
