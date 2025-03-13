use rusqlite::Transaction;

use crate::VtxoState;

use crate::persist::sqlite::{migrations::Migration, query};

pub struct Migration0004 {}

impl Migration for Migration0004 {

	fn name(&self) -> &str {
		"Create and fill onboard info table"
	}

	fn to_version(&self) -> i64 {
		4
	}

	fn do_migration(&self, conn: &Transaction) -> anyhow::Result<()> {
		let q1 = r"
			CREATE TABLE IF NOT EXISTS bark_onboard_info  (
				vtxo_id TEXT PRIMARY KEY REFERENCES bark_vtxo(id),
				funding_tx BLOB NOT NULL,
				created_at DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
		);";

		conn.execute(q1, [])?;

		// We don't know the funding_tx of the transaction
		// By consequence, we don't have the data to register
		// the transaction again.
		//
		// We could scan onchain for the outpoints but I think
		// it isn't worth the time.
		//
		// Currently, we are only using signet and no real funds are
		// involved.
		//
		// The migration will just fail.
		// - The operator should either refresh all vtxo'safe
		// - Delete the vtxo's that don't work manually
		//

		let has_spendable_onboard = query::get_vtxos_by_state(
			&conn, VtxoState::Ready
		)?.into_iter().any(|v| v.is_onboard());

		if has_spendable_onboard {
			bail!("Cannot perform migration because there is a spendable onboard")
		}

		Ok(())
	}

}
