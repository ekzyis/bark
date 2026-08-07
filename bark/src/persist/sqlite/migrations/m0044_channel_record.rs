use rusqlite::Transaction;

use super::Migration;

pub struct Migration0044 {}

impl Migration for Migration0044 {
	fn name(&self) -> &str {
		"Create the channel record table"
	}

	fn to_version(&self) -> i64 { 44 }

	fn do_migration(&self, conn: &Transaction) -> anyhow::Result<()> {
		// One row per channel, born at the cosign (state 'cosigned') —
		// from that point the client's unilateral exit story exists and
		// this row is what carries it: the signed backing VTXO, the
		// cosigned bridge and its aggregate signature, and the pinned
		// admission values (never re-read from live ark info).
		//
		// The state column is load-bearing for recovery: a reload must
		// distinguish cosigned-but-unregistered (feeding the node would
		// violate the readiness gate — the channel must stay unusable)
		// from registered-but-unfed (feed now, level-triggered) from fed
		// (no-op). The synthetic SCID pair is allocated and persisted
		// BEFORE the node ever sees the confirmation, so a crash between
		// allocation and feed re-feeds the same position.
		conn.execute(
			"CREATE TABLE bark_channel (
				channel_id TEXT PRIMARY KEY,
				user_channel_id TEXT NOT NULL UNIQUE,
				counterparty_node_id TEXT NOT NULL,
				backing_vtxo_id TEXT NOT NULL UNIQUE,
				backing_vtxo BLOB NOT NULL,
				bridge_tx BLOB NOT NULL,
				bridge_signature BLOB NOT NULL,
				funding_txid TEXT NOT NULL,
				funding_vout INTEGER NOT NULL,
				funding_redeem_script BLOB NOT NULL,
				pinned_exit_delta INTEGER NOT NULL,
				pinned_max_vtxo_exit_depth INTEGER NOT NULL,
				expiry_height INTEGER NOT NULL,
				scid_height INTEGER,
				scid_tx_index INTEGER,
				state TEXT NOT NULL CHECK (
					state IN ('cosigned', 'registered', 'ready', 'exiting', 'closed')
				),
				confirmation_fed_at TEXT,
				close_observed_at TEXT,
				close_reason TEXT,
				created_at TEXT NOT NULL DEFAULT (datetime('now')),
				updated_at TEXT NOT NULL DEFAULT (datetime('now'))
			)",
			(),
		)?;

		// The synthetic position must be node-unique (it is a fiction the
		// node believes; two channels at one position would collide in
		// LDK's SCID namespace).
		conn.execute(
			"CREATE UNIQUE INDEX bark_channel_scid_ux
			ON bark_channel (scid_height, scid_tx_index)
			WHERE scid_height IS NOT NULL",
			(),
		)?;

		// Establishment context captured from LDK's ChannelPending event,
		// durably, BEFORE the event is acknowledged: the funding redeem
		// script exists only in that event, and the open must adopt the
		// channel across a crash that lands between the event and the
		// action's next checkpoint. Rows are consumed into the channel
		// record and deleted there (or when a remnant is closed).
		conn.execute(
			"CREATE TABLE bark_channel_establishment (
				user_channel_id TEXT PRIMARY KEY,
				channel_id TEXT NOT NULL,
				funding_txid TEXT NOT NULL,
				funding_vout INTEGER NOT NULL,
				funding_redeem_script BLOB,
				seen_at TEXT NOT NULL DEFAULT (datetime('now'))
			)",
			(),
		)?;

		Ok(())
	}
}
