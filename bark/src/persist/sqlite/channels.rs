//! [`ChannelNodeStore`] over the wallet's sqlite database (the m0043
//! tables). One short-lived connection per call, like every other
//! [`SqliteClient`] method — the store is called from LDK's synchronous
//! persistence callbacks, so nothing here may await.

use std::str::FromStr;

use anyhow::Context;
use bitcoin::{OutPoint, Txid};
use rusqlite::{named_params, OptionalExtension};

use crate::channels::persist::{ChannelCloseEventRecord, ChannelNodeStore};
use crate::persist::sqlite::SqliteClient;

impl ChannelNodeStore for SqliteClient {
	fn upsert_channel_monitor(&self, monitor_name: &str, monitor: &[u8]) -> anyhow::Result<()> {
		let conn = self.connect()?;
		// A write for an archived name un-archives it: archival is LDK's
		// advisory opinion that a monitor is prunable, and LDK actively
		// persisting the monitor again overrides that opinion — the fresh
		// blob must be visible to the next reload.
		conn.execute(
			"INSERT INTO bark_ldk_channel_monitor (monitor_name, monitor)
			VALUES (:monitor_name, :monitor)
			ON CONFLICT (monitor_name) DO UPDATE SET
				monitor = excluded.monitor,
				archived_at = NULL,
				updated_at = datetime('now')",
			named_params! {
				":monitor_name": monitor_name,
				":monitor": monitor,
			},
		).context("upserting channel monitor")?;
		Ok(())
	}

	fn archive_channel_monitor(&self, monitor_name: &str) -> anyhow::Result<()> {
		let conn = self.connect()?;
		conn.execute(
			"UPDATE bark_ldk_channel_monitor
			SET archived_at = datetime('now'), updated_at = datetime('now')
			WHERE monitor_name = :monitor_name AND archived_at IS NULL",
			named_params! { ":monitor_name": monitor_name },
		).context("archiving channel monitor")?;
		Ok(())
	}

	fn load_channel_monitors(&self) -> anyhow::Result<Vec<(String, Vec<u8>)>> {
		let conn = self.connect()?;
		let mut statement = conn.prepare(
			"SELECT monitor_name, monitor FROM bark_ldk_channel_monitor
			WHERE archived_at IS NULL ORDER BY monitor_name",
		)?;
		let monitors = statement
			.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
			.collect::<Result<Vec<_>, _>>()
			.context("loading channel monitors")?;
		Ok(monitors)
	}

	fn upsert_channel_manager(&self, manager: &[u8]) -> anyhow::Result<()> {
		let conn = self.connect()?;
		conn.execute(
			"INSERT INTO bark_ldk_channel_manager (id, manager)
			VALUES (0, :manager)
			ON CONFLICT (id) DO UPDATE SET
				manager = excluded.manager,
				updated_at = datetime('now')",
			named_params! { ":manager": manager },
		).context("upserting channel manager")?;
		Ok(())
	}

	fn load_channel_manager(&self) -> anyhow::Result<Option<Vec<u8>>> {
		let conn = self.connect()?;
		let manager = conn.query_row(
			"SELECT manager FROM bark_ldk_channel_manager WHERE id = 0",
			[],
			|row| row.get(0),
		).optional().context("loading channel manager")?;
		Ok(manager)
	}

	fn queue_broadcast(&self, txid: Txid, tx: &[u8]) -> anyhow::Result<()> {
		let conn = self.connect()?;
		// Idempotent per txid: a re-request of an already-captured
		// transaction is a no-op — the row was captured and is never
		// consumed here, and the bytes are identical by txid.
		conn.execute(
			"INSERT INTO bark_ldk_broadcast_queue (txid, tx)
			VALUES (:txid, :tx)
			ON CONFLICT (txid) DO NOTHING",
			named_params! {
				":txid": txid.to_string(),
				":tx": tx,
			},
		).context("queueing broadcast")?;
		Ok(())
	}

	fn upsert_spendable_output(
		&self, outpoint: OutPoint, descriptor: &[u8], channel_id: Option<&str>,
	) -> anyhow::Result<()> {
		let conn = self.connect()?;
		// A re-emission for the same outpoint carries the same claim with
		// possibly fresher details: latest descriptor wins, the sweep and
		// abandonment lifecycles are preserved.
		conn.execute(
			"INSERT INTO bark_ldk_spendable_output (outpoint, descriptor, channel_id)
			VALUES (:outpoint, :descriptor, :channel_id)
			ON CONFLICT (outpoint) DO UPDATE SET
				descriptor = excluded.descriptor,
				channel_id = excluded.channel_id",
			named_params! {
				":outpoint": outpoint.to_string(),
				":descriptor": descriptor,
				":channel_id": channel_id,
			},
		).context("upserting spendable output")?;
		Ok(())
	}

	fn upsert_channel_close_event(&self, event: &ChannelCloseEventRecord) -> anyhow::Result<()> {
		let conn = self.connect()?;
		// LDK may re-emit the same claim with fresher fee figures: latest
		// payload wins.
		conn.execute(
			"INSERT INTO bark_ldk_channel_close_event (
				claim_id, channel_id, counterparty_node_id, commitment_txid,
				commitment_tx, package_target_feerate_sat_per_kwu,
				commitment_fee_sat, anchor_descriptor, pending_htlcs
			) VALUES (
				:claim_id, :channel_id, :counterparty_node_id, :commitment_txid,
				:commitment_tx, :package_target_feerate_sat_per_kwu,
				:commitment_fee_sat, :anchor_descriptor, :pending_htlcs
			)
			ON CONFLICT (claim_id) DO UPDATE SET
				channel_id = excluded.channel_id,
				counterparty_node_id = excluded.counterparty_node_id,
				commitment_txid = excluded.commitment_txid,
				commitment_tx = excluded.commitment_tx,
				package_target_feerate_sat_per_kwu = excluded.package_target_feerate_sat_per_kwu,
				commitment_fee_sat = excluded.commitment_fee_sat,
				anchor_descriptor = excluded.anchor_descriptor,
				pending_htlcs = excluded.pending_htlcs,
				updated_at = datetime('now')",
			named_params! {
				":claim_id": &event.claim_id,
				":channel_id": &event.channel_id,
				":counterparty_node_id": &event.counterparty_node_id,
				":commitment_txid": event.commitment_txid.to_string(),
				":commitment_tx": &event.commitment_tx,
				":package_target_feerate_sat_per_kwu": event.package_target_feerate_sat_per_kwu,
				":commitment_fee_sat": event.commitment_fee_sat as i64,
				":anchor_descriptor": &event.anchor_descriptor,
				":pending_htlcs": &event.pending_htlcs,
			},
		).context("upserting channel-close event")?;
		Ok(())
	}

}

#[cfg(test)]
mod test {
	use super::*;

	use std::str::FromStr;

	fn client() -> (tempfile::TempDir, SqliteClient) {
		let dir = tempfile::tempdir().unwrap();
		let client = SqliteClient::open(dir.path().join("db.sqlite")).unwrap();
		(dir, client)
	}

	fn txid(fill: char) -> Txid {
		Txid::from_str(&fill.to_string().repeat(64)).unwrap()
	}

	#[test]
	fn monitor_lifecycle() {
		let (_dir, client) = client();
		assert!(client.load_channel_monitors().unwrap().is_empty());

		client.upsert_channel_monitor("mon_a", &[1, 2, 3]).unwrap();
		client.upsert_channel_monitor("mon_b", &[4]).unwrap();
		// Update replaces the blob whole.
		client.upsert_channel_monitor("mon_a", &[9, 9]).unwrap();
		assert_eq!(client.load_channel_monitors().unwrap(), vec![
			("mon_a".to_owned(), vec![9, 9]),
			("mon_b".to_owned(), vec![4]),
		]);

		// Archival hides the monitor from load but keeps the row.
		client.archive_channel_monitor("mon_a").unwrap();
		assert_eq!(
			client.load_channel_monitors().unwrap(),
			vec![("mon_b".to_owned(), vec![4])],
		);

		// A later persist of an archived monitor un-archives it: LDK
		// actively writing overrides its earlier prunable opinion.
		client.upsert_channel_monitor("mon_a", &[5]).unwrap();
		assert_eq!(client.load_channel_monitors().unwrap(), vec![
			("mon_a".to_owned(), vec![5]),
			("mon_b".to_owned(), vec![4]),
		]);
	}

	#[test]
	fn manager_singleton() {
		let (_dir, client) = client();
		assert_eq!(client.load_channel_manager().unwrap(), None);
		client.upsert_channel_manager(&[1, 2]).unwrap();
		client.upsert_channel_manager(&[3]).unwrap();
		assert_eq!(client.load_channel_manager().unwrap(), Some(vec![3]));
	}

	#[test]
	fn broadcast_capture_is_durable_and_idempotent() {
		let (_dir, client) = client();
		client.queue_broadcast(txid('a'), &[1]).unwrap();
		client.queue_broadcast(txid('b'), &[2]).unwrap();
		// A re-request of an already-captured transaction is a no-op.
		client.queue_broadcast(txid('a'), &[9]).unwrap();

		// Nothing reads the capture on the recovery path; verify the
		// audit rows directly.
		let conn = client.connect().unwrap();
		let count: i64 = conn
			.query_row("SELECT COUNT(*) FROM bark_ldk_broadcast_queue", [], |r| r.get(0))
			.unwrap();
		assert_eq!(count, 2);
		let first: Vec<u8> = conn
			.query_row(
				"SELECT tx FROM bark_ldk_broadcast_queue WHERE txid = :txid",
				rusqlite::named_params! { ":txid": txid('a').to_string() },
				|r| r.get(0),
			)
			.unwrap();
		assert_eq!(first, vec![1]);
	}

	#[test]
	fn spendable_output_capture() {
		let (_dir, client) = client();
		let outpoint = OutPoint { txid: txid('c'), vout: 7 };
		client.upsert_spendable_output(outpoint, &[1], Some("chan")).unwrap();
		// Re-emission: latest descriptor wins.
		client.upsert_spendable_output(outpoint, &[2], Some("chan")).unwrap();

		let conn = client.connect().unwrap();
		let descriptor: Vec<u8> = conn
			.query_row(
				"SELECT descriptor FROM bark_ldk_spendable_output
				WHERE outpoint = :outpoint",
				rusqlite::named_params! { ":outpoint": outpoint.to_string() },
				|r| r.get(0),
			)
			.unwrap();
		assert_eq!(descriptor, vec![2]);
	}

	#[test]
	fn channel_close_event_lifecycle() {
		let (_dir, client) = client();
		let record = ChannelCloseEventRecord {
			claim_id: "claim".to_owned(),
			channel_id: "chan".to_owned(),
			counterparty_node_id: "peer".to_owned(),
			commitment_txid: txid('d'),
			commitment_tx: vec![1, 2],
			package_target_feerate_sat_per_kwu: 2530,
			commitment_fee_sat: 0,
			anchor_descriptor: vec![3],
			pending_htlcs: vec![0, 0],
		};
		client.upsert_channel_close_event(&record).unwrap();

		// A re-emission with fresher fee figures wins.
		let fresher = ChannelCloseEventRecord {
			package_target_feerate_sat_per_kwu: 5060,
			..record.clone()
		};
		client.upsert_channel_close_event(&fresher).unwrap();

		let conn = client.connect().unwrap();
		let (count, feerate): (i64, u32) = conn
			.query_row(
				"SELECT COUNT(*), package_target_feerate_sat_per_kwu
				FROM bark_ldk_channel_close_event",
				[],
				|r| Ok((r.get(0)?, r.get(1)?)),
			)
			.unwrap();
		assert_eq!(count, 1);
		assert_eq!(feerate, 5060);
	}
}
