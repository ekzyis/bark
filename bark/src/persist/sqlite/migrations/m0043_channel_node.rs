use rusqlite::Transaction;

use super::Migration;

pub struct Migration0043 {}

impl Migration for Migration0043 {
	fn name(&self) -> &str {
		"Create the embedded channel node's persistence tables"
	}

	fn to_version(&self) -> i64 { 43 }

	fn do_migration(&self, conn: &Transaction) -> anyhow::Result<()> {
		// Channel monitors: LDK's justice state, one blob per monitor,
		// replaced whole on every update. Archival is soft (LDK's opinion
		// that a monitor is prunable, never proof the bytes are dead).
		conn.execute(
			"CREATE TABLE bark_ldk_channel_monitor (
				monitor_name TEXT PRIMARY KEY,
				monitor BLOB NOT NULL,
				archived_at TEXT,
				created_at TEXT NOT NULL DEFAULT (datetime('now')),
				updated_at TEXT NOT NULL DEFAULT (datetime('now'))
			)",
			(),
		)?;

		// The singleton serialized ChannelManager.
		conn.execute(
			"CREATE TABLE bark_ldk_channel_manager (
				id INTEGER PRIMARY KEY CHECK (id = 0),
				manager BLOB NOT NULL,
				updated_at TEXT NOT NULL DEFAULT (datetime('now'))
			)",
			(),
		)?;

		// The node's broadcast capture: LDK-originated transactions are
		// never relayed from inside its callbacks — they are durably
		// captured here, an audit that no requested broadcast was
		// silently dropped. Nothing reads the capture back on the
		// recovery path; the wallet obtains what it broadcasts through
		// its own paths.
		conn.execute(
			"CREATE TABLE bark_ldk_broadcast_queue (
				txid TEXT PRIMARY KEY,
				tx BLOB NOT NULL,
				seen_at TEXT NOT NULL DEFAULT (datetime('now'))
			)",
			(),
		)?;

		// Spendable-output descriptors: LDK emits each SpendableOutputs
		// event once; the descriptor is persisted before the event is
		// acknowledged. Whether an output still needs sweeping is derived
		// from durable state (the descriptors and the confirmed sweeps
		// that spend them), never from a mutable flag. A descriptor that
		// cannot pay for its own sweep is marked abandoned (with the
		// feerate that made it uneconomical) and revisited if fee rates
		// fall.
		conn.execute(
			"CREATE TABLE bark_ldk_spendable_output (
				outpoint TEXT PRIMARY KEY,
				descriptor BLOB NOT NULL,
				channel_id TEXT,
				seen_at TEXT NOT NULL DEFAULT (datetime('now')),
				abandoned_at TEXT,
				abandoned_feerate_sat_per_kwu INTEGER
			)",
			(),
		)?;

		// Channel-close fee-bump events: LDK emits BumpTransaction close
		// events once per claim (possibly re-emitting with fresher fee
		// figures); the whole payload is persisted before acknowledgement,
		// keyed by the claim id, latest payload winning.
		conn.execute(
			"CREATE TABLE bark_ldk_channel_close_event (
				claim_id TEXT PRIMARY KEY,
				channel_id TEXT NOT NULL,
				counterparty_node_id TEXT NOT NULL,
				commitment_txid TEXT NOT NULL,
				commitment_tx BLOB NOT NULL,
				package_target_feerate_sat_per_kwu INTEGER NOT NULL,
				commitment_fee_sat INTEGER NOT NULL,
				anchor_descriptor BLOB NOT NULL,
				pending_htlcs BLOB NOT NULL,
				seen_at TEXT NOT NULL DEFAULT (datetime('now')),
				updated_at TEXT NOT NULL DEFAULT (datetime('now'))
			)",
			(),
		)?;

		Ok(())
	}
}
