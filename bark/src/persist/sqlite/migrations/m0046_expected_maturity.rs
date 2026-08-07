use rusqlite::Transaction;

use super::Migration;

pub struct Migration0046 {}

impl Migration for Migration0046 {
	fn name(&self) -> &str {
		"Record the monitor's announced output maturities"
	}

	fn to_version(&self) -> i64 { 46 }

	fn do_migration(&self, conn: &Transaction) -> anyhow::Result<()> {
		// Every claimable output the channel monitor has announced (a
		// `ClaimableAwaitingConfirmations` balance), recorded BEFORE the
		// block that matures it is fed to the monitor. The local monitor
		// only matures an output — dropping its balance and enqueuing the
		// `SpendableOutputs` event whose descriptor the node's background
		// event handler persists — when we advance its best block across the maturity
		// height, so a pre-advance snapshot observes every announced output
		// at least once while its balance is still reported. The exit
		// trusts an empty claim view only once it has persisted a
		// descriptor for every recorded output: this table is the proof
		// that the asynchronously-persisted descriptor caught up before
		// terminal.
		//
		// Keyed by the claimable AMOUNT, not the maturity height: a
		// commitment reorg re-announces the SAME output at a fresh maturity
		// height, and a height key would double-count it into a maturity
		// that will never produce its own descriptor, wedging terminal
		// forever. A commitment carries exactly one client output (the
		// client funds the whole channel, push is refused, and no HTLC
		// output can exist), so distinct outputs cannot share an amount
		// and the amount is a stable per-output identity across reorgs.
		conn.execute(
			"CREATE TABLE bark_ldk_expected_maturity (
				channel_id TEXT NOT NULL,
				amount_sat INTEGER NOT NULL,
				seen_at TEXT NOT NULL DEFAULT (datetime('now')),
				PRIMARY KEY (channel_id, amount_sat)
			)",
			(),
		)?;
		Ok(())
	}
}
