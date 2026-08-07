//! [`ChannelNodeStore`] over the wallet's sqlite database (the m0043
//! tables). One short-lived connection per call, like every other
//! [`SqliteClient`] method — the store is called from LDK's synchronous
//! persistence callbacks, so nothing here may await.

use std::str::FromStr;

use anyhow::Context;
use bitcoin::{OutPoint, Txid};
use rusqlite::{named_params, OptionalExtension};

use ark::VtxoId;

use crate::actions::WalletActionCheckpoint;
use crate::channels::persist::{
	ChannelCloseEventRecord, ChannelEstablishment, ChannelNodeStore, ChannelRecord,
	ChannelRecordState, SpendableOutputRow,
};
use crate::persist::models::StoredExit;
use crate::persist::sqlite::SqliteClient;
use crate::vtxo::{VtxoLockHolder, VtxoState, VtxoStateKind};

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

	fn channel_spendable_outputs(
		&self, channel_id: &str,
	) -> anyhow::Result<Vec<SpendableOutputRow>> {
		let conn = self.connect()?;
		// Every descriptor for the channel, not filtered by any swept
		// marker — the exit's terminal accounting subtracts swept
		// outputs from the exit state's confirmed sweeps, so a mutable
		// column here would only reintroduce the mark-before-persist
		// crash window.
		let mut statement = conn.prepare(
			"SELECT outpoint, descriptor, sweep_txid, sweep_tx, abandoned_at IS NOT NULL
			FROM bark_ldk_spendable_output
			WHERE channel_id = :channel_id
			ORDER BY seen_at, outpoint",
		)?;
		let rows = statement
			.query_map(named_params! { ":channel_id": channel_id }, |row| {
				Ok((
					row.get::<_, String>(0)?,
					row.get::<_, Vec<u8>>(1)?,
					row.get::<_, Option<String>>(2)?,
					row.get::<_, Option<Vec<u8>>>(3)?,
					row.get::<_, bool>(4)?,
				))
			})?
			.collect::<Result<Vec<_>, _>>()
			.context("loading channel spendable outputs")?;
		rows.into_iter()
			.map(|(outpoint, descriptor, sweep_txid, sweep_tx, abandoned)| {
				Ok(SpendableOutputRow {
					outpoint: OutPoint::from_str(&outpoint).with_context(|| {
						format!("corrupt outpoint in spendable outputs: {}", outpoint)
					})?,
					descriptor,
					sweep_txid: sweep_txid.map(|t| Txid::from_str(&t)).transpose()
						.context("corrupt sweep txid in spendable outputs")?,
					sweep_tx,
					abandoned,
				})
			})
			.collect()
	}

	fn set_spendable_output_attempt(
		&self, outpoint: OutPoint, sweep_txid: Txid, sweep_tx: &[u8],
	) -> anyhow::Result<()> {
		let conn = self.connect()?;
		conn.execute(
			"UPDATE bark_ldk_spendable_output
			SET sweep_txid = :sweep_txid, sweep_tx = :sweep_tx
			WHERE outpoint = :outpoint",
			named_params! {
				":outpoint": outpoint.to_string(),
				":sweep_txid": sweep_txid.to_string(),
				":sweep_tx": sweep_tx,
			},
		).context("persisting the sweep attempt")?;
		Ok(())
	}

	fn reset_spendable_output_attempts(&self, channel_id: &str) -> anyhow::Result<()> {
		let conn = self.connect()?;
		conn.execute(
			"UPDATE bark_ldk_spendable_output
			SET sweep_txid = NULL, sweep_tx = NULL
			WHERE channel_id = :channel_id",
			named_params! { ":channel_id": channel_id },
		).context("resetting sweep attempts")?;
		Ok(())
	}

	fn mark_spendable_output_abandoned(
		&self, outpoint: OutPoint, feerate_sat_per_kwu: u32,
	) -> anyhow::Result<()> {
		let conn = self.connect()?;
		conn.execute(
			"UPDATE bark_ldk_spendable_output
			SET abandoned_at = datetime('now'),
				abandoned_feerate_sat_per_kwu = :feerate
			WHERE outpoint = :outpoint",
			named_params! {
				":outpoint": outpoint.to_string(),
				":feerate": feerate_sat_per_kwu,
			},
		).context("abandoning a spendable output")?;
		Ok(())
	}

	fn revisit_abandoned_spendable_outputs(
		&self, channel_id: &str, current_feerate_sat_per_kwu: u32,
	) -> anyhow::Result<()> {
		let conn = self.connect()?;
		conn.execute(
			"UPDATE bark_ldk_spendable_output
			SET abandoned_at = NULL, abandoned_feerate_sat_per_kwu = NULL
			WHERE channel_id = :channel_id
				AND abandoned_at IS NOT NULL
				AND abandoned_feerate_sat_per_kwu > :feerate",
			named_params! {
				":channel_id": channel_id,
				":feerate": current_feerate_sat_per_kwu,
			},
		).context("revisiting abandoned outputs")?;
		Ok(())
	}

	fn record_expected_maturity(
		&self, channel_id: &str, amount_sat: u64,
	) -> anyhow::Result<()> {
		let conn = self.connect()?;
		// INSERT OR IGNORE: the same awaiting balance is observed on every
		// tick of the CSV window (and re-announced at a fresh height after a
		// reorg), so the (channel, amount) key dedups it to a single row.
		conn.execute(
			"INSERT OR IGNORE INTO bark_ldk_expected_maturity
				(channel_id, amount_sat)
			VALUES (:channel_id, :amount_sat)",
			named_params! {
				":channel_id": channel_id,
				":amount_sat": amount_sat as i64,
			},
		).context("recording an expected maturity")?;
		Ok(())
	}

	fn count_expected_maturities(&self, channel_id: &str) -> anyhow::Result<u64> {
		let conn = self.connect()?;
		let count: i64 = conn.query_row(
			"SELECT COUNT(*) FROM bark_ldk_expected_maturity WHERE channel_id = :channel_id",
			named_params! { ":channel_id": channel_id },
			|row| row.get(0),
		).context("counting expected maturities")?;
		Ok(count as u64)
	}

	fn upsert_channel_close_event(&self, event: &ChannelCloseEventRecord) -> anyhow::Result<()> {
		let mut conn = self.connect()?;
		// The record must be self-consistent before anything is written:
		// the declared txid IS the hash of the carried bytes.
		let decoded: bitcoin::Transaction =
			bitcoin::consensus::encode::deserialize(&event.commitment_tx)
				.context("undecodable commitment bytes in a close event")?;
		anyhow::ensure!(
			decoded.compute_txid() == event.commitment_txid,
			"close event {} declares txid {} but its bytes hash to {}",
			event.claim_id, event.commitment_txid, decoded.compute_txid(),
		);

		let tx = conn.transaction()?;
		// LDK may re-emit the same claim with fresher fee figures: latest
		// payload wins — but only for the SAME claim identity. A re-emission
		// that renames the channel, the counterparty, or the commitment
		// under an existing claim id is corruption, never an update.
		let existing: Option<(String, String, String)> = tx.query_row(
			"SELECT channel_id, counterparty_node_id, commitment_txid
			FROM bark_ldk_channel_close_event WHERE claim_id = :claim_id",
			named_params! { ":claim_id": &event.claim_id },
			|row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
		).optional()?;
		if let Some((channel_id, counterparty, commitment_txid)) = existing {
			anyhow::ensure!(
				channel_id == event.channel_id
					&& counterparty == event.counterparty_node_id
					&& commitment_txid == event.commitment_txid.to_string(),
				"close event {} re-emitted with a different identity 				(stored {}/{}/{}, event {}/{}/{})",
				event.claim_id, channel_id, counterparty, commitment_txid,
				event.channel_id, event.counterparty_node_id, event.commitment_txid,
			);
		}
		tx.execute(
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
		tx.commit()?;
		Ok(())
	}

	fn channel_close_events(
		&self, channel_id: &str,
	) -> anyhow::Result<Vec<ChannelCloseEventRecord>> {
		let conn = self.connect()?;
		let mut statement = conn.prepare(
			"SELECT claim_id, channel_id, counterparty_node_id, commitment_txid,
				commitment_tx, package_target_feerate_sat_per_kwu,
				commitment_fee_sat, anchor_descriptor, pending_htlcs
			FROM bark_ldk_channel_close_event
			WHERE channel_id = :channel_id ORDER BY seen_at, claim_id",
		)?;
		let rows = statement
			.query_map(named_params! { ":channel_id": channel_id }, |row| {
				Ok((
					row.get::<_, String>(0)?,
					row.get::<_, String>(1)?,
					row.get::<_, String>(2)?,
					row.get::<_, String>(3)?,
					row.get::<_, Vec<u8>>(4)?,
					row.get::<_, u32>(5)?,
					row.get::<_, i64>(6)?,
					row.get::<_, Vec<u8>>(7)?,
					row.get::<_, Vec<u8>>(8)?,
				))
			})?
			.collect::<Result<Vec<_>, _>>()
			.context("loading channel close events")?;
		rows.into_iter()
			.map(|(
				claim_id, channel_id, counterparty_node_id, commitment_txid, commitment_tx,
				package_target_feerate_sat_per_kwu, commitment_fee_sat, anchor_descriptor,
				pending_htlcs,
			)| {
				let commitment_txid = Txid::from_str(&commitment_txid).with_context(|| {
					format!("corrupt commitment txid in close event: {}", commitment_txid)
				})?;
				Ok(ChannelCloseEventRecord {
					claim_id, channel_id, counterparty_node_id, commitment_txid, commitment_tx,
					package_target_feerate_sat_per_kwu,
					commitment_fee_sat: commitment_fee_sat as u64,
					anchor_descriptor, pending_htlcs,
				})
			})
			.collect()
	}

	fn create_channel_open_action(
		&self, input: VtxoId, checkpoint: &WalletActionCheckpoint,
	) -> anyhow::Result<()> {
		let mut conn = self.connect()?;
		let tx = conn.transaction()?;
		let action_id = checkpoint.id();
		crate::persist::sqlite::query::update_vtxo_state_checked(
			&tx,
			input,
			VtxoState::Locked {
				holder: Some(VtxoLockHolder::Action { id: action_id.clone() }),
			},
			&[VtxoStateKind::Spendable],
		).context("locking the channel open's input")?;
		crate::persist::sqlite::query::upsert_wallet_action_checkpoint(
			&tx, &action_id, checkpoint,
		).context("writing the channel open's initial checkpoint")?;
		tx.commit()?;
		Ok(())
	}

	fn create_channel_record(&self, record: &ChannelRecord) -> anyhow::Result<()> {
		let conn = self.connect()?;
		conn.execute(
			"INSERT INTO bark_channel (
				channel_id, user_channel_id, counterparty_node_id,
				backing_vtxo_id, backing_vtxo, bridge_tx, bridge_signature,
				funding_txid, funding_vout, funding_redeem_script,
				pinned_exit_delta, pinned_max_vtxo_exit_depth, pinned_claim_slack,
				expiry_height, state
			) VALUES (
				:channel_id, :user_channel_id, :counterparty_node_id,
				:backing_vtxo_id, :backing_vtxo, :bridge_tx, :bridge_signature,
				:funding_txid, :funding_vout, :funding_redeem_script,
				:pinned_exit_delta, :pinned_max_vtxo_exit_depth, :pinned_claim_slack,
				:expiry_height, :state
			)
			ON CONFLICT (channel_id) DO NOTHING",
			named_params! {
				":channel_id": &record.channel_id,
				":user_channel_id": record.user_channel_id.to_string(),
				":counterparty_node_id": &record.counterparty_node_id,
				":backing_vtxo_id": record.backing_vtxo_id.to_string(),
				":backing_vtxo": &record.backing_vtxo,
				":bridge_tx": &record.bridge_tx,
				":bridge_signature": &record.bridge_signature,
				":funding_txid": record.funding_txid.to_string(),
				":funding_vout": record.funding_vout,
				":funding_redeem_script": &record.funding_redeem_script,
				":pinned_exit_delta": record.pinned_exit_delta,
				":pinned_max_vtxo_exit_depth": record.pinned_max_vtxo_exit_depth,
				":pinned_claim_slack": record.pinned_claim_slack,
				":expiry_height": record.expiry_height,
				":state": record.state.as_str(),
			},
		).context("inserting channel record")?;
		// An existing row must be the byte-identical re-entry rebuild —
		// the same channel bound to a different backing is corruption,
		// never something to overwrite.
		let existing_backing = conn.query_row(
			"SELECT backing_vtxo_id FROM bark_channel WHERE channel_id = :channel_id",
			named_params! { ":channel_id": &record.channel_id },
			|row| row.get::<_, String>(0),
		).context("reading back channel record")?;
		if existing_backing != record.backing_vtxo_id.to_string() {
			anyhow::bail!(
				"channel {} already recorded with backing {} (attempted {})",
				record.channel_id, existing_backing, record.backing_vtxo_id,
			);
		}
		Ok(())
	}

	fn get_channel_record(&self, channel_id: &str) -> anyhow::Result<Option<ChannelRecord>> {
		let conn = self.connect()?;
		let mut statement = conn.prepare(
			&format!("{} WHERE channel_id = :key", CHANNEL_RECORD_SELECT),
		)?;
		let record = statement.query_row(
			named_params! { ":key": channel_id },
			row_to_channel_record,
		).optional().context("loading channel record")?;
		record.map(finish_channel_record).transpose()
	}

	fn get_channel_record_by_user_channel_id(
		&self, user_channel_id: u128,
	) -> anyhow::Result<Option<ChannelRecord>> {
		let conn = self.connect()?;
		let mut statement = conn.prepare(
			&format!("{} WHERE user_channel_id = :key", CHANNEL_RECORD_SELECT),
		)?;
		let record = statement.query_row(
			named_params! { ":key": user_channel_id.to_string() },
			row_to_channel_record,
		).optional().context("loading channel record by user channel id")?;
		record.map(finish_channel_record).transpose()
	}

	fn list_channel_records(&self) -> anyhow::Result<Vec<ChannelRecord>> {
		let conn = self.connect()?;
		let mut statement = conn.prepare(
			&format!("{} ORDER BY created_at, channel_id", CHANNEL_RECORD_SELECT),
		)?;
		let rows = statement
			.query_map([], row_to_channel_record)?
			.collect::<Result<Vec<_>, _>>()
			.context("listing channel records")?;
		rows.into_iter().map(finish_channel_record).collect()
	}

	fn set_channel_record_state(
		&self, channel_id: &str, from: &[ChannelRecordState], to: ChannelRecordState,
	) -> anyhow::Result<()> {
		let conn = self.connect()?;
		let from_list = from.iter().map(|s| s.as_str().to_owned()).collect::<Vec<_>>();
		let updated = conn.execute(
			"UPDATE bark_channel
			SET state = :to_state, updated_at = datetime('now')
			WHERE channel_id = :channel_id
				AND state IN (SELECT value FROM json_each(:from_states))",
			named_params! {
				":channel_id": channel_id,
				":to_state": to.as_str(),
				":from_states": serde_json::to_string(&from_list)?,
			},
		).context("updating channel record state")?;
		if updated == 0 {
			let current = conn.query_row(
				"SELECT state FROM bark_channel WHERE channel_id = :channel_id",
				named_params! { ":channel_id": channel_id },
				|row| row.get::<_, String>(0),
			).optional().context("reading channel record state")?;
			match current {
				// The idempotent re-entry: the transition already applied.
				Some(state) if state == to.as_str() => {},
				Some(state) => anyhow::bail!(
					"channel {} is {} (expected one of {:?})",
					channel_id, state, from_list,
				),
				None => anyhow::bail!("channel {} has no record", channel_id),
			}
		}
		Ok(())
	}

	fn allocate_channel_scid(
		&self, channel_id: &str, height: u32, tx_index: u32,
	) -> anyhow::Result<bool> {
		let conn = self.connect()?;
		let updated = conn.execute(
			"UPDATE bark_channel
			SET scid_height = :height, scid_tx_index = :tx_index,
				updated_at = datetime('now')
			WHERE channel_id = :channel_id AND scid_height IS NULL
				AND NOT EXISTS (
					SELECT 1 FROM bark_channel
					WHERE scid_height = :height AND scid_tx_index = :tx_index
				)",
			named_params! {
				":channel_id": channel_id,
				":height": height,
				":tx_index": tx_index,
			},
		).context("allocating channel scid")?;
		if updated == 1 {
			return Ok(true);
		}
		let current = conn.query_row(
			"SELECT scid_height, scid_tx_index FROM bark_channel
			WHERE channel_id = :channel_id",
			named_params! { ":channel_id": channel_id },
			|row| Ok((row.get::<_, Option<u32>>(0)?, row.get::<_, Option<u32>>(1)?)),
		).optional().context("reading channel scid")?
			.ok_or_else(|| anyhow::anyhow!("channel {} has no record", channel_id))?;
		match current {
			// Idempotent re-allocation of the same position.
			(Some(h), Some(t)) if h == height && t == tx_index => Ok(true),
			// This channel already holds a DIFFERENT position: keep it —
			// the position is persisted-before-feed and must never move.
			(Some(_), Some(_)) => anyhow::bail!(
				"channel {} already holds a different synthetic position", channel_id,
			),
			// Unallocated and the update did not apply: the candidate
			// position is held by another channel.
			_ => Ok(false),
		}
	}

	fn mark_channel_confirmation_fed(&self, channel_id: &str) -> anyhow::Result<()> {
		let conn = self.connect()?;
		conn.execute(
			"UPDATE bark_channel
			SET confirmation_fed_at = datetime('now'), updated_at = datetime('now')
			WHERE channel_id = :channel_id AND confirmation_fed_at IS NULL",
			named_params! { ":channel_id": channel_id },
		).context("marking channel confirmation fed")?;
		Ok(())
	}

	fn initiate_channel_exit(
		&self, channel_id: &str, entry: &StoredExit,
	) -> anyhow::Result<(crate::movement::MovementId, bool)> {
		use crate::persist::sqlite::query;
		let mut conn = self.connect()?;
		let tx = conn.transaction()?;

		let state: Option<String> = tx.query_row(
			"SELECT state FROM bark_channel WHERE channel_id = :channel_id",
			named_params! { ":channel_id": channel_id },
			|row| row.get(0),
		).optional().context("reading the channel record state")?;
		match state.as_deref() {
			Some("ready") => {},
			Some("exiting") => {
				// The retry path: the compound write is atomic, so an
				// `exiting` record implies its entry and movement exist.
				let existing = query::get_exit_vtxo_entry(&tx, &entry.vtxo_id)
					.context("reading the existing exit entry")?
					.context("record is exiting but its exit entry is missing")?;
				let movement_id = existing.movement_id
					.context("record is exiting but its exit movement is missing")?;
				return Ok((movement_id, false));
			},
			Some(other) => anyhow::bail!(
				"channel {} is {} (an exit starts only from ready)", channel_id, other,
			),
			None => anyhow::bail!("channel {} has no record", channel_id),
		}

		tx.execute(
			"UPDATE bark_channel SET state = 'exiting', updated_at = datetime('now')
			WHERE channel_id = :channel_id AND state = 'ready'",
			named_params! { ":channel_id": channel_id },
		).context("flipping the record to exiting")?;

		let movement_id = query::create_new_movement(
			&tx,
			crate::movement::MovementStatus::Pending,
			&crate::movement::MovementSubsystem {
				name: crate::subsystem::Subsystem::CHANNEL.as_name().to_string(),
				kind: crate::subsystem::ChannelMovement::Exit.to_string(),
			},
			chrono::Local::now(),
			// No action id: a channel exit is not a wallet action, and a
			// deterministic label here would collide with the movement a
			// CANCELED earlier attempt left behind (the unique index is
			// per-attempt idempotence for actions). The exit's instance
			// identity is the movement itself, linked from the record.
			None,
		).context("creating the exit movement")?;

		let stored = StoredExit {
			movement_id: Some(movement_id),
			..entry.clone()
		};
		query::store_exit_vtxo_entry(&tx, &stored)
			.context("inserting the exit entry")?;

		tx.commit()?;
		Ok((movement_id, true))
	}

	fn cancel_channel_exit(&self, channel_id: &str, vtxo_id: VtxoId) -> anyhow::Result<()> {
		use crate::persist::sqlite::query;
		let mut conn = self.connect()?;
		let tx = conn.transaction()?;

		let entry = query::get_exit_vtxo_entry(&tx, &vtxo_id)
			.context("reading the exit entry")?;
		let Some(entry) = entry else {
			// Already canceled (or never initiated): idempotent no-op —
			// but make sure the record is not left `exiting`.
			tx.execute(
				"UPDATE bark_channel SET state = 'ready', updated_at = datetime('now')
				WHERE channel_id = :channel_id AND state = 'exiting'",
				named_params! { ":channel_id": channel_id },
			).context("restoring the record")?;
			tx.commit()?;
			return Ok(());
		};
		if let Some(movement_id) = entry.movement_id {
			tx.execute(
				"UPDATE bark_movements SET status = 'canceled',
					updated_at = :now
				WHERE id = :id",
				named_params! {
					":id": movement_id.0,
					":now": chrono::Utc::now(),
				},
			).context("canceling the exit movement")?;
		}
		query::remove_exit_vtxo_entry(&tx, &vtxo_id)
			.context("removing the exit entry")?;
		tx.execute(
			"UPDATE bark_channel SET state = 'ready', updated_at = datetime('now')
			WHERE channel_id = :channel_id AND state = 'exiting'",
			named_params! { ":channel_id": channel_id },
		).context("restoring the record")?;
		tx.commit()?;
		Ok(())
	}

	fn upsert_channel_establishment(
		&self, establishment: &ChannelEstablishment,
	) -> anyhow::Result<()> {
		let conn = self.connect()?;
		conn.execute(
			"INSERT INTO bark_channel_establishment (
				user_channel_id, channel_id, funding_txid, funding_vout,
				funding_redeem_script
			) VALUES (
				:user_channel_id, :channel_id, :funding_txid, :funding_vout,
				:funding_redeem_script
			)
			ON CONFLICT (user_channel_id) DO UPDATE SET
				channel_id = excluded.channel_id,
				funding_txid = excluded.funding_txid,
				funding_vout = excluded.funding_vout,
				funding_redeem_script = excluded.funding_redeem_script",
			named_params! {
				":user_channel_id": establishment.user_channel_id.to_string(),
				":channel_id": &establishment.channel_id,
				":funding_txid": establishment.funding_txid.to_string(),
				":funding_vout": establishment.funding_vout,
				":funding_redeem_script": &establishment.funding_redeem_script,
			},
		).context("upserting channel establishment")?;
		Ok(())
	}

	fn get_channel_establishment(
		&self, user_channel_id: u128,
	) -> anyhow::Result<Option<ChannelEstablishment>> {
		let conn = self.connect()?;
		let row = conn.query_row(
			"SELECT channel_id, funding_txid, funding_vout, funding_redeem_script
			FROM bark_channel_establishment WHERE user_channel_id = :key",
			named_params! { ":key": user_channel_id.to_string() },
			|row| Ok((
				row.get::<_, String>(0)?,
				row.get::<_, String>(1)?,
				row.get::<_, u32>(2)?,
				row.get::<_, Option<Vec<u8>>>(3)?,
			)),
		).optional().context("loading channel establishment")?;
		row.map(|(channel_id, funding_txid, funding_vout, funding_redeem_script)| {
			Ok(ChannelEstablishment {
				user_channel_id,
				channel_id,
				funding_txid: Txid::from_str(&funding_txid)
					.context("corrupt funding txid in channel establishment")?,
				funding_vout,
				funding_redeem_script,
			})
		}).transpose()
	}

	fn delete_channel_establishment(&self, user_channel_id: u128) -> anyhow::Result<()> {
		let conn = self.connect()?;
		conn.execute(
			"DELETE FROM bark_channel_establishment WHERE user_channel_id = :key",
			named_params! { ":key": user_channel_id.to_string() },
		).context("deleting channel establishment")?;
		Ok(())
	}

	fn delete_channel_establishment_by_channel_id(
		&self, channel_id: &str,
	) -> anyhow::Result<()> {
		let conn = self.connect()?;
		conn.execute(
			"DELETE FROM bark_channel_establishment WHERE channel_id = :key",
			named_params! { ":key": channel_id },
		).context("deleting channel establishment by channel id")?;
		Ok(())
	}

	fn observe_channel_close(&self, channel_id: &str, reason: &str) -> anyhow::Result<()> {
		let conn = self.connect()?;
		conn.execute(
			"UPDATE bark_channel
			SET close_observed_at = datetime('now'), close_reason = :reason,
				updated_at = datetime('now')
			WHERE channel_id = :channel_id AND close_observed_at IS NULL",
			named_params! {
				":channel_id": channel_id,
				":reason": reason,
			},
		).context("observing channel close")?;
		Ok(())
	}
}

/// The shared column list for [ChannelRecord] queries.
const CHANNEL_RECORD_SELECT: &str =
	"SELECT channel_id, user_channel_id, counterparty_node_id, backing_vtxo_id,
		backing_vtxo, bridge_tx, bridge_signature, funding_txid, funding_vout,
		funding_redeem_script, pinned_exit_delta, pinned_max_vtxo_exit_depth,
		pinned_claim_slack, expiry_height, scid_height, scid_tx_index, state,
		confirmation_fed_at IS NOT NULL, close_observed_at IS NOT NULL,
		close_reason
	FROM bark_channel";

/// The raw row, before the string fields are parsed into their types.
type RawChannelRecord = (
	String, String, String, String, Vec<u8>, Vec<u8>, Vec<u8>, String, u32,
	Vec<u8>, u16, u16, u16, u32, Option<u32>, Option<u32>, String, bool, bool,
	Option<String>,
);

fn row_to_channel_record(row: &rusqlite::Row) -> Result<RawChannelRecord, rusqlite::Error> {
	Ok((
		row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?,
		row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?, row.get(9)?,
		row.get(10)?, row.get(11)?, row.get(12)?, row.get(13)?, row.get(14)?,
		row.get(15)?, row.get(16)?, row.get(17)?, row.get(18)?, row.get(19)?,
	))
}

fn finish_channel_record(raw: RawChannelRecord) -> anyhow::Result<ChannelRecord> {
	let (
		channel_id, user_channel_id, counterparty_node_id, backing_vtxo_id,
		backing_vtxo, bridge_tx, bridge_signature, funding_txid, funding_vout,
		funding_redeem_script, pinned_exit_delta, pinned_max_vtxo_exit_depth,
		pinned_claim_slack, expiry_height, scid_height, scid_tx_index, state,
		confirmation_fed, close_observed, close_reason,
	) = raw;
	Ok(ChannelRecord {
		channel_id,
		user_channel_id: user_channel_id.parse()
			.context("corrupt user_channel_id in channel record")?,
		counterparty_node_id,
		backing_vtxo_id: backing_vtxo_id.parse()
			.context("corrupt backing vtxo id in channel record")?,
		backing_vtxo,
		bridge_tx,
		bridge_signature,
		funding_txid: Txid::from_str(&funding_txid)
			.context("corrupt funding txid in channel record")?,
		funding_vout,
		funding_redeem_script,
		pinned_exit_delta,
		pinned_max_vtxo_exit_depth,
		pinned_claim_slack,
		expiry_height,
		scid: match (scid_height, scid_tx_index) {
			(Some(h), Some(t)) => Some((h, t)),
			(None, None) => None,
			_ => anyhow::bail!("half-allocated synthetic position in channel record"),
		},
		state: ChannelRecordState::from_str(&state)?,
		confirmation_fed,
		close_observed,
		close_reason,
	})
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

	/// A real decodable transaction and its true txid — the close-event
	/// store verifies declared txids against carried bytes.
	fn real_tx(lock_time: u32) -> (Vec<u8>, Txid) {
		let tx = bitcoin::Transaction {
			version: bitcoin::transaction::Version::TWO,
			lock_time: bitcoin::absolute::LockTime::from_consensus(lock_time),
			input: vec![],
			output: vec![],
		};
		(bitcoin::consensus::encode::serialize(&tx), tx.compute_txid())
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
		// Re-emission: latest descriptor wins; the row is listed for the
		// channel regardless of any swept state (accounting is
		// state-derived, not column-driven).
		client.upsert_spendable_output(outpoint, &[2], Some("chan")).unwrap();
		let rows = client.channel_spendable_outputs("chan").unwrap();
		assert_eq!(rows.len(), 1);
		assert_eq!(rows[0].outpoint, outpoint);
		assert_eq!(rows[0].descriptor, vec![2]);
		assert!(!rows[0].abandoned);
		assert!(rows[0].sweep_txid.is_none());

		// A persisted sweep attempt is reflected and reused verbatim.
		client.set_spendable_output_attempt(outpoint, txid('d'), &[9, 9]).unwrap();
		let rows = client.channel_spendable_outputs("chan").unwrap();
		assert_eq!(rows[0].sweep_txid, Some(txid('d')));
		assert_eq!(rows[0].sweep_tx, Some(vec![9, 9]));

		// Abandonment shows in the flag but keeps the row (still an
		// obligation); resetting attempts clears the stored attempt.
		client.mark_spendable_output_abandoned(outpoint, 2530).unwrap();
		assert!(client.channel_spendable_outputs("chan").unwrap()[0].abandoned);
		client.reset_spendable_output_attempts("chan").unwrap();
		assert!(client.channel_spendable_outputs("chan").unwrap()[0].sweep_txid.is_none());
	}

	fn dummy_record(channel_id: &str, backing_fill: char) -> ChannelRecord {
		ChannelRecord {
			channel_id: channel_id.to_owned(),
			user_channel_id: u128::from_str_radix(channel_id, 16).unwrap_or(7),
			counterparty_node_id: "peer".to_owned(),
			backing_vtxo_id: format!("{}:1", backing_fill.to_string().repeat(64))
				.parse().unwrap(),
			backing_vtxo: vec![1],
			bridge_tx: vec![2],
			bridge_signature: vec![3; 64],
			funding_txid: txid('f'),
			funding_vout: 0,
			funding_redeem_script: vec![4],
			pinned_exit_delta: 12,
			pinned_max_vtxo_exit_depth: 16,
			pinned_claim_slack: 18,
			expiry_height: 1_000,
			scid: None,
			state: ChannelRecordState::Cosigned,
			confirmation_fed: false,
			close_observed: false,
			close_reason: None,
		}
	}

	#[test]
	fn channel_record_lifecycle() {
		let (_dir, client) = client();
		let record = dummy_record("aa", 'a');
		client.create_channel_record(&record).unwrap();
		// The byte-identical re-entry rebuild is a no-op...
		client.create_channel_record(&record).unwrap();
		// ...but the same channel bound to a different backing is refused.
		let clash = ChannelRecord {
			backing_vtxo_id: format!("{}:1", "b".repeat(64)).parse().unwrap(),
			..record.clone()
		};
		assert!(client.create_channel_record(&clash).is_err());

		let loaded = client.get_channel_record("aa").unwrap().unwrap();
		assert_eq!(loaded, record);
		assert_eq!(
			client.get_channel_record_by_user_channel_id(record.user_channel_id)
				.unwrap().unwrap().channel_id,
			"aa",
		);

		// CAS transitions: applied from the expected state, idempotent
		// when already there, refused from anywhere else.
		client.set_channel_record_state(
			"aa", &[ChannelRecordState::Cosigned], ChannelRecordState::Registered,
		).unwrap();
		client.set_channel_record_state(
			"aa", &[ChannelRecordState::Cosigned], ChannelRecordState::Registered,
		).unwrap();
		assert!(client.set_channel_record_state(
			"aa", &[ChannelRecordState::Cosigned], ChannelRecordState::Ready,
		).is_err());
		client.set_channel_record_state(
			"aa", &[ChannelRecordState::Registered], ChannelRecordState::Ready,
		).unwrap();
		assert_eq!(
			client.get_channel_record("aa").unwrap().unwrap().state,
			ChannelRecordState::Ready,
		);

		// The fed marker and the first-wins close observation.
		client.mark_channel_confirmation_fed("aa").unwrap();
		assert!(client.get_channel_record("aa").unwrap().unwrap().confirmation_fed);
		client.observe_channel_close("aa", "coop close").unwrap();
		client.observe_channel_close("aa", "a different story").unwrap();
		let closed = client.get_channel_record("aa").unwrap().unwrap();
		assert!(closed.close_observed);
		assert_eq!(closed.close_reason.as_deref(), Some("coop close"));
	}

	#[test]
	fn channel_scid_allocation() {
		let (_dir, client) = client();
		client.create_channel_record(&dummy_record("aa", 'a')).unwrap();
		client.create_channel_record(&dummy_record("bb", 'c')).unwrap();

		assert!(client.allocate_channel_scid("aa", 100, 2_500).unwrap());
		// Idempotent re-allocation of the same position.
		assert!(client.allocate_channel_scid("aa", 100, 2_500).unwrap());
		// A different position for an allocated channel never moves it.
		assert!(client.allocate_channel_scid("aa", 100, 2_501).is_err());
		// Another channel probing the taken position is told to move on...
		assert!(!client.allocate_channel_scid("bb", 100, 2_500).unwrap());
		// ...and lands on the next candidate.
		assert!(client.allocate_channel_scid("bb", 100, 2_501).unwrap());
		assert_eq!(
			client.get_channel_record("bb").unwrap().unwrap().scid,
			Some((100, 2_501)),
		);
	}

	#[test]
	fn channel_close_event_lifecycle() {
		let (_dir, client) = client();
		let (commitment_tx, commitment_txid) = real_tx(1);
		let record = ChannelCloseEventRecord {
			claim_id: "claim".to_owned(),
			channel_id: "chan".to_owned(),
			counterparty_node_id: "peer".to_owned(),
			commitment_txid,
			commitment_tx,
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
	#[test]
	fn channel_close_event_identity_is_immutable() {
		let (_dir, client) = client();
		let (commitment_tx, commitment_txid) = real_tx(7);
		let record = ChannelCloseEventRecord {
			claim_id: "claim".to_owned(),
			channel_id: "chan".to_owned(),
			counterparty_node_id: "peer".to_owned(),
			commitment_txid,
			commitment_tx: commitment_tx.clone(),
			package_target_feerate_sat_per_kwu: 2530,
			commitment_fee_sat: 0,
			anchor_descriptor: vec![3],
			pending_htlcs: vec![0, 0],
		};
		client.upsert_channel_close_event(&record).unwrap();

		// The same claim id re-emitted under a different channel is
		// refused, never an overwrite.
		let renamed = ChannelCloseEventRecord {
			channel_id: "other".to_owned(),
			..record.clone()
		};
		assert!(client.upsert_channel_close_event(&renamed).is_err());

		// A different commitment under the same claim id is refused too.
		let (other_tx, other_txid) = real_tx(8);
		let swapped = ChannelCloseEventRecord {
			commitment_txid: other_txid,
			commitment_tx: other_tx,
			..record.clone()
		};
		assert!(client.upsert_channel_close_event(&swapped).is_err());

		// Bytes that do not hash to the declared txid never land.
		let inconsistent = ChannelCloseEventRecord {
			commitment_txid: txid('e'),
			..record.clone()
		};
		assert!(client.upsert_channel_close_event(&inconsistent).is_err());

		// The original identity still reads back intact.
		let events = client.channel_close_events("chan").unwrap();
		assert_eq!(events.len(), 1);
		assert_eq!(events[0].commitment_txid, commitment_txid);
	}

}
