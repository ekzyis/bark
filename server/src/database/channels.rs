use crate::database::{AdvisoryLock, Tx};

impl<'t> Tx<'t> {
	/// Persist (or replace) a channel-monitor blob. Full re-serialization
	/// on every update — the upsert replaces the row, so initial persist
	/// and update share one path. Un-archives on write: LDK re-persisting
	/// a monitor it knows means the monitor is live.
	pub async fn upsert_ldk_channel_monitor(
		&self,
		monitor_name: &str,
		monitor: &[u8],
	) -> anyhow::Result<()> {
		self.execute("
			INSERT INTO ldk_channel_monitor (monitor_name, monitor)
			VALUES ($1, $2)
			ON CONFLICT (monitor_name) DO UPDATE
			SET monitor = EXCLUDED.monitor, archived_at = NULL, updated_at = NOW()
		", &[&monitor_name, &monitor]).await?;
		Ok(())
	}

	/// Soft-delete a monitor LDK considers prunable. The blob is retained:
	/// monitors are justice state and archiving is LDK's opinion, not a
	/// proof nothing will ever need the bytes again.
	pub async fn archive_ldk_channel_monitor(&self, monitor_name: &str) -> anyhow::Result<()> {
		self.execute("
			UPDATE ldk_channel_monitor
			SET archived_at = NOW(), updated_at = NOW()
			WHERE monitor_name = $1
		", &[&monitor_name]).await?;
		Ok(())
	}

	/// Every live (un-archived) monitor blob, for node reload.
	pub async fn load_ldk_channel_monitors(&self) -> anyhow::Result<Vec<(String, Vec<u8>)>> {
		let rows = self.query("
			SELECT monitor_name, monitor
			FROM ldk_channel_monitor
			WHERE archived_at IS NULL
		", &[]).await?;
		Ok(rows.into_iter().map(|row| (row.get(0), row.get(1))).collect())
	}

	/// Persist (or replace) the singleton serialized `ChannelManager`.
	pub async fn upsert_ldk_channel_manager(&self, manager: &[u8]) -> anyhow::Result<()> {
		self.execute("
			INSERT INTO ldk_channel_manager (id, manager)
			VALUES (0, $1)
			ON CONFLICT (id) DO UPDATE
			SET manager = EXCLUDED.manager, updated_at = NOW()
		", &[&manager]).await?;
		Ok(())
	}

	/// The singleton serialized `ChannelManager`, if one was ever persisted.
	pub async fn load_ldk_channel_manager(&self) -> anyhow::Result<Option<Vec<u8>>> {
		let row = self.query_opt("
			SELECT manager FROM ldk_channel_manager WHERE id = 0
		", &[]).await?;
		Ok(row.map(|row| row.get(0)))
	}
}

/// The result of a [`Tx::promote_channel_to_awaiting_upgrade`] call. LDK
/// replays an event when the daemon crashed after handling it but before
/// the manager persisted the removal, so an exact re-promotion (the same
/// ingredients already recorded, in `awaiting_upgrade` or any later state)
/// is a no-op, not a contradiction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelPromotion {
	/// The `opening` row was rekeyed and promoted.
	Promoted,
	/// The promotion already committed with these exact ingredients — the
	/// crash-replay window; nothing to redo.
	AlreadyApplied,
	/// No `opening` row and no matching promoted row: the event
	/// contradicts the record.
	Contradiction,
}

/// The result of a [`Tx::admit_channel_opening`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelOpeningAdmission {
	/// A fresh `opening` row was born.
	Inserted,
	/// The identical `opening` row already exists — the crash-replay
	/// window (LDK re-delivered the open after the row's commit); proceed
	/// to re-accept, insert nothing.
	ExactReplay,
	/// A fresh open past a pending bound — the peer's own, or the
	/// server-wide total.
	OverLimit,
}

/// A `channel_state` row: the durable open state machine (§ the channels
/// subsystem). Hex-encoded identifiers at this seam; the subsystem layer
/// owns the typed conversions.
#[derive(Debug, Clone)]
pub struct ChannelStateRow {
	pub channel_id: String,
	pub temporary_channel_id: Option<String>,
	pub counterparty: String,
	pub funding_satoshis: i64,
	pub funding_redeem_script: Option<String>,
	pub funding_txid: Option<String>,
	pub funding_vout: Option<i32>,
	pub final_channel_type: Option<String>,
	pub pinned_exit_delta: Option<i32>,
	pub pinned_max_vtxo_exit_depth: Option<i32>,
	pub backing_vtxo: Option<String>,
	pub open_state: String,
}

impl ChannelStateRow {
	fn from_row(row: &tokio_postgres::Row) -> Self {
		ChannelStateRow {
			channel_id: row.get("channel_id"),
			temporary_channel_id: row.get("temporary_channel_id"),
			counterparty: row.get("counterparty"),
			funding_satoshis: row.get("funding_satoshis"),
			funding_redeem_script: row.get("funding_redeem_script"),
			funding_txid: row.get("funding_txid"),
			funding_vout: row.get("funding_vout"),
			final_channel_type: row.get("final_channel_type"),
			pinned_exit_delta: row.get("pinned_exit_delta"),
			pinned_max_vtxo_exit_depth: row.get("pinned_max_vtxo_exit_depth"),
			backing_vtxo: row.get("backing_vtxo"),
			open_state: row.get("open_state"),
		}
	}
}

/// A `channel_parent_watch` row: the parent-exit watch duty (§ the
/// channels subsystem). Written unarmed at cosign, armed at registration,
/// resolved with full chain evidence.
#[derive(Debug, Clone)]
pub struct ChannelParentWatchRow {
	pub input_vtxo_id: String,
	pub channel_id: String,
	pub kind: String,
	pub response_txids: Vec<String>,
	pub armed_at: Option<chrono::DateTime<chrono::Utc>>,
	pub resolution_reason: Option<String>,
	pub spending_txid: Option<String>,
	pub block_hash: Option<String>,
	pub block_height: Option<i32>,
	pub resolved_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl ChannelParentWatchRow {
	fn from_row(row: &tokio_postgres::Row) -> Self {
		ChannelParentWatchRow {
			input_vtxo_id: row.get("input_vtxo_id"),
			channel_id: row.get("channel_id"),
			kind: row.get("kind"),
			response_txids: row.get("response_txids"),
			armed_at: row.get("armed_at"),
			resolution_reason: row.get("resolution_reason"),
			spending_txid: row.get("spending_txid"),
			block_hash: row.get("block_hash"),
			block_height: row.get("block_height"),
			resolved_at: row.get("resolved_at"),
		}
	}
}

const CHANNEL_PARENT_WATCH_COLUMNS: &str = "
	input_vtxo_id, channel_id, kind, response_txids, armed_at,
	resolution_reason, spending_txid, block_hash, block_height, resolved_at
";

const CHANNEL_STATE_COLUMNS: &str = "
	channel_id, temporary_channel_id, counterparty, funding_satoshis,
	funding_redeem_script, funding_txid, funding_vout, final_channel_type,
	pinned_exit_delta, pinned_max_vtxo_exit_depth, backing_vtxo, open_state
";

impl<'t> Tx<'t> {
	/// Births a channel row at open acceptance, keyed by the temporary
	/// channel id (the final id does not exist yet), BEFORE the accept
	/// call — so no accepted channel can exist without its row.
	/// Classify-first: an exact replay (LDK re-delivering the open after a
	/// crash between this row's commit and the manager persist) finds its
	/// identical `opening` row and bypasses the pending bound, which
	/// applies to FRESH opens only. The count and the insert are
	/// serialized under an advisory lock — READ COMMITTED alone would let
	/// two concurrent counts both pass the bound. Any other collision on
	/// the temporary id refuses.
	pub async fn admit_channel_opening(
		&self,
		temporary_channel_id: &str,
		counterparty: &str,
		funding_satoshis: i64,
		max_pending: i64,
		max_pending_total: i64,
	) -> anyhow::Result<ChannelOpeningAdmission> {
		// Released when the transaction commits or rolls back.
		self.execute(
			&format!(
				"SELECT pg_advisory_xact_lock({})",
				AdvisoryLock::ChannelOpenAdmission as i64,
			),
			&[],
		).await?;
		if let Some(row) = self.get_channel_state(temporary_channel_id).await? {
			if row.open_state == "opening"
				&& row.counterparty == counterparty
				&& row.funding_satoshis == funding_satoshis
			{
				return Ok(ChannelOpeningAdmission::ExactReplay);
			}
			anyhow::bail!("channel open {} already tracked", temporary_channel_id);
		}
		if self.count_pending_channel_opens(counterparty).await? >= max_pending {
			return Ok(ChannelOpeningAdmission::OverLimit);
		}
		if self.count_pending_channel_opens_total().await? >= max_pending_total {
			return Ok(ChannelOpeningAdmission::OverLimit);
		}
		let n = self.execute("
			INSERT INTO channel_state
				(channel_id, temporary_channel_id, counterparty, funding_satoshis, open_state)
			VALUES ($1, $1, $2, $3, 'opening')
			ON CONFLICT (channel_id) DO NOTHING
		", &[&temporary_channel_id, &counterparty, &funding_satoshis]).await?;
		anyhow::ensure!(n == 1, "channel open {} already tracked", temporary_channel_id);
		Ok(ChannelOpeningAdmission::Inserted)
	}

	/// Rekeys an `opening` row to LDK's assigned channel id and records the
	/// funding ingredients its events carry (the redeem script and outpoint
	/// arrive here; `funding_satoshis` arrived at the open request — no
	/// single event carries both). See [`ChannelPromotion`] for the replay
	/// semantics of the non-promoted outcomes.
	///
	/// The occupied-id contradiction is detected via the UNIQUE violation,
	/// which aborts the surrounding postgres transaction — the commit then
	/// degrades to a rollback, so this call must be the transaction's ONLY
	/// mutation (it is: the promotion handler runs it alone).
	pub async fn promote_channel_to_awaiting_upgrade(
		&self,
		temporary_channel_id: &str,
		channel_id: &str,
		funding_redeem_script: &str,
		funding_txid: &str,
		funding_vout: i32,
		final_channel_type: &str,
	) -> anyhow::Result<ChannelPromotion> {
		let rekey = self.execute("
			UPDATE channel_state
			SET channel_id = $2,
				funding_redeem_script = $3,
				funding_txid = $4,
				funding_vout = $5,
				final_channel_type = $6,
				open_state = 'awaiting_upgrade',
				updated_at = NOW()
			WHERE channel_id = $1 AND open_state = 'opening'
		", &[
			&temporary_channel_id, &channel_id, &funding_redeem_script, &funding_txid,
			&funding_vout, &final_channel_type,
		]).await;
		let n = match rekey {
			Ok(n) => n,
			// Rekeying onto an occupied final id trips the UNIQUE
			// constraint: a contradiction (the id belongs to some other
			// tracked channel — reachable cross-peer, since LDK's own
			// collision check is per-peer), NOT a transient failure — as
			// an error it would replay the event forever.
			Err(e) if e.code() == Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION) => {
				return Ok(ChannelPromotion::Contradiction);
			},
			Err(e) => return Err(e.into()),
		};
		if n == 1 {
			return Ok(ChannelPromotion::Promoted);
		}
		// No `opening` row under the temporary id: either this exact
		// promotion already committed (an LDK event replay) or the event
		// contradicts the record. Only a full ingredient match — under the
		// FINAL id, past `opening` — is the replay.
		let row = self.get_channel_state(channel_id).await?;
		Ok(match row {
			Some(row) if row.open_state != "opening"
				&& row.temporary_channel_id.as_deref() == Some(temporary_channel_id)
				&& row.funding_redeem_script.as_deref() == Some(funding_redeem_script)
				&& row.funding_txid.as_deref() == Some(funding_txid)
				&& row.funding_vout == Some(funding_vout)
				&& row.final_channel_type.as_deref() == Some(final_channel_type) =>
			{
				ChannelPromotion::AlreadyApplied
			},
			_ => ChannelPromotion::Contradiction,
		})
	}

	pub async fn get_channel_state(
		&self,
		channel_id: &str,
	) -> anyhow::Result<Option<ChannelStateRow>> {
		let row = self.query_opt(&format!("
			SELECT {} FROM channel_state WHERE channel_id = $1
		", CHANNEL_STATE_COLUMNS), &[&channel_id]).await?;
		Ok(row.as_ref().map(ChannelStateRow::from_row))
	}

	/// [`Self::get_channel_state`] with the row locked for the rest of the
	/// transaction: admission decisions and the transition they imply must
	/// not interleave with a concurrent close or reap of the same row.
	pub async fn get_channel_state_locked(
		&self,
		channel_id: &str,
	) -> anyhow::Result<Option<ChannelStateRow>> {
		let row = self.query_opt(&format!("
			SELECT {} FROM channel_state WHERE channel_id = $1 FOR UPDATE
		", CHANNEL_STATE_COLUMNS), &[&channel_id]).await?;
		Ok(row.as_ref().map(ChannelStateRow::from_row))
	}

	/// [`Self::get_channel_state`], looked up by the backing VTXO.
	pub async fn get_channel_state_by_backing(
		&self,
		backing_vtxo: &str,
	) -> anyhow::Result<Option<ChannelStateRow>> {
		let row = self.query_opt(&format!("
			SELECT {} FROM channel_state WHERE backing_vtxo = $1
		", CHANNEL_STATE_COLUMNS), &[&backing_vtxo]).await?;
		Ok(row.as_ref().map(ChannelStateRow::from_row))
	}

	/// [`Self::get_channel_state_locked`], looked up by the backing VTXO —
	/// the registration path knows the VTXO it is registering, not the
	/// channel id. Same locking rationale: the release decision must not
	/// interleave with a concurrent watch resolution or close of the row.
	pub async fn get_channel_state_by_backing_locked(
		&self,
		backing_vtxo: &str,
	) -> anyhow::Result<Option<ChannelStateRow>> {
		let row = self.query_opt(&format!("
			SELECT {} FROM channel_state WHERE backing_vtxo = $1 FOR UPDATE
		", CHANNEL_STATE_COLUMNS), &[&backing_vtxo]).await?;
		Ok(row.as_ref().map(ChannelStateRow::from_row))
	}

	/// Admission passed and the bridge partial is being handed out: pin the
	/// timing parameters, bind the backing VTXO, and write the (unarmed)
	/// parent-exit watch row — one transaction, so no cosigned channel can
	/// exist without its watch duty on record. Returns false if the row is
	/// not in `awaiting_upgrade` (the caller refuses; the idempotent
	/// same-backing re-cosign is the caller's carve-out, checked before).
	pub async fn transition_channel_cosigned(
		&self,
		channel_id: &str,
		pinned_exit_delta: i32,
		pinned_max_vtxo_exit_depth: i32,
		backing_vtxo: &str,
		input_vtxo_id: &str,
		response_txids: &[String],
	) -> anyhow::Result<bool> {
		let n = self.execute("
			UPDATE channel_state
			SET pinned_exit_delta = $2,
				pinned_max_vtxo_exit_depth = $3,
				backing_vtxo = $4,
				open_state = 'cosigned',
				updated_at = NOW()
			WHERE channel_id = $1 AND open_state = 'awaiting_upgrade'
		", &[
			&channel_id, &pinned_exit_delta, &pinned_max_vtxo_exit_depth, &backing_vtxo,
		]).await?;
		if n != 1 {
			return Ok(false);
		}
		self.execute("
			INSERT INTO channel_parent_watch
				(input_vtxo_id, channel_id, kind, response_txids)
			VALUES ($1, $2, 'upgrade', $3)
		", &[&input_vtxo_id, &channel_id, &response_txids]).await?;
		Ok(true)
	}

	/// The backing chain registered and the release preconditions held (the
	/// caller checked them under this row's lock): record the release
	/// marker. Returns false if the row is not in `cosigned`.
	pub async fn transition_channel_registered(&self, channel_id: &str) -> anyhow::Result<bool> {
		let n = self.execute("
			UPDATE channel_state
			SET open_state = 'registered',
				backing_registered_at = NOW(),
				updated_at = NOW()
			WHERE channel_id = $1 AND open_state = 'cosigned'
		", &[&channel_id]).await?;
		Ok(n == 1)
	}

	/// The channel's parent-exit watch row, if any. Read it under the
	/// channel row's lock when the answer gates a transition.
	pub async fn get_channel_parent_watch(
		&self,
		channel_id: &str,
	) -> anyhow::Result<Option<ChannelParentWatchRow>> {
		let row = self.query_opt(&format!("
			SELECT {} FROM channel_parent_watch WHERE channel_id = $1
		", CHANNEL_PARENT_WATCH_COLUMNS), &[&channel_id]).await?;
		Ok(row.as_ref().map(ChannelParentWatchRow::from_row))
	}

	/// Arms the channel's parent-exit watch — the registration committed,
	/// so from here a confirmed prefix of the input's exit chain demands
	/// the retained response. Returns false if no unresolved, unarmed
	/// watch exists for the channel.
	pub async fn arm_channel_parent_watch(&self, channel_id: &str) -> anyhow::Result<bool> {
		let n = self.execute("
			UPDATE channel_parent_watch
			SET armed_at = NOW(), updated_at = NOW()
			WHERE channel_id = $1 AND armed_at IS NULL AND resolved_at IS NULL
		", &[&channel_id]).await?;
		Ok(n == 1)
	}

	/// Channels whose release marker is set but whose synthetic
	/// confirmation has not been fed this process lifetime — the
	/// level-triggered feed reconciler's work list.
	pub async fn channels_awaiting_confirmation_feed(
		&self,
	) -> anyhow::Result<Vec<ChannelStateRow>> {
		let rows = self.query(&format!("
			SELECT {} FROM channel_state
			WHERE open_state = 'registered' AND confirmation_fed_at IS NULL
		", CHANNEL_STATE_COLUMNS), &[]).await?;
		Ok(rows.iter().map(ChannelStateRow::from_row).collect())
	}

	/// The synthetic confirmation was fed this process lifetime: the
	/// reconciler stops re-feeding the channel. A within-process latch
	/// ONLY — boot clears every mark and re-feeds (idempotently), so no
	/// durability ordering against the manager snapshot is ever needed.
	pub async fn mark_channel_confirmation_fed(&self, channel_id: &str) -> anyhow::Result<bool> {
		let n = self.execute("
			UPDATE channel_state
			SET confirmation_fed_at = NOW(), updated_at = NOW()
			WHERE channel_id = $1 AND open_state = 'registered'
				AND confirmation_fed_at IS NULL
		", &[&channel_id]).await?;
		Ok(n == 1)
	}

	/// Clears every release latch: run at subsystem ACTIVATION, before the
	/// reconciler starts, so every registered channel is re-fed against
	/// whatever manager snapshot reloaded. Safe because the feed is
	/// idempotent under an unchanged anchor and the catch-up withdraws
	/// moved ones.
	pub async fn clear_channel_confirmation_feed_marks(&self) -> anyhow::Result<u64> {
		let n = self.execute("
			UPDATE channel_state
			SET confirmation_fed_at = NULL, updated_at = NOW()
			WHERE open_state = 'registered' AND confirmation_fed_at IS NOT NULL
		", &[]).await?;
		Ok(n)
	}

	/// The channel's synthetic SCID position: (height, tx_index), allocated
	/// once and persisted BEFORE it is ever fed to the node — a crash
	/// between allocation and feed recovers the same position from this
	/// row, never from an already-serialized manager. The tx_index walks up
	/// from the caller's txid-derived base (wrapping within the band) until
	/// `(height, tx_index)` is unique; vout is fixed 0 so that pair is the
	/// full-SCID key. Idempotent per channel.
	pub async fn get_or_allocate_channel_scid(
		&self,
		channel_id: &str,
		anchor_hash: &str,
		height: i32,
		base_index: i32,
	) -> anyhow::Result<(i32, i32)> {
		// LDK's own SCID aliases are drawn from tx indices 0..2500; the
		// synthetic band starts above them.
		const BAND_START: i64 = 2500;
		const BAND_END: i64 = 1 << 24;
		anyhow::ensure!(
			(0..BAND_END).contains(&(height as i64)),
			"anchor height {} does not fit the SCID encoding", height,
		);
		// An allocation that outlived its anchor (a reorg between
		// allocating and feeding moved the backing's confirmation) is
		// STALE: the height the node would derive no longer matches the
		// uniqueness key. Only never-fed channels reach this path, so the
		// position can simply be re-walked against the new anchor.
		if let Some(row) = self.query_opt("
			SELECT anchor_hash, height, tx_index FROM channel_scid WHERE channel_id = $1
		", &[&channel_id]).await? {
			let stored_hash: String = row.get(0);
			if stored_hash == anchor_hash {
				return Ok((row.get(1), row.get(2)));
			}
			self.execute("
				DELETE FROM channel_scid WHERE channel_id = $1
			", &[&channel_id]).await?;
		}
		for bump in 0..1024i64 {
			let candidate =
				(BAND_START + (base_index as i64 + bump) % (BAND_END - BAND_START)) as i32;
			// Both UNIQUE constraints (channel_id; height,tx_index) land in
			// the DO NOTHING, so no attempt can abort the transaction; the
			// read-back decides which one hit.
			self.execute("
				INSERT INTO channel_scid
					(channel_id, anchor_hash, height, tx_index, collision_bump)
				VALUES ($1, $2, $3, $4, $5)
				ON CONFLICT DO NOTHING
			", &[&channel_id, &anchor_hash, &height, &candidate, &(bump as i32)]).await?;
			let row = self.query_opt("
				SELECT height, tx_index FROM channel_scid WHERE channel_id = $1
			", &[&channel_id]).await?;
			if let Some(row) = row {
				return Ok((row.get(0), row.get(1)));
			}
			// The position belonged to another channel; walk the band.
		}
		anyhow::bail!("no free synthetic SCID position near base {}", base_index);
	}

	/// Every unresolved parent-exit watch, armed or not — the chain
	/// side's per-block work list.
	pub async fn load_unresolved_channel_parent_watches(
		&self,
	) -> anyhow::Result<Vec<ChannelParentWatchRow>> {
		let rows = self.query(&format!("
			SELECT {} FROM channel_parent_watch WHERE resolved_at IS NULL
		", CHANNEL_PARENT_WATCH_COLUMNS), &[]).await?;
		Ok(rows.iter().map(ChannelParentWatchRow::from_row).collect())
	}

	/// Records a watch's chain-derived resolution with its full evidence —
	/// the reason, the confirmed spending transaction, and where it
	/// confirmed — so a reorg past that block can identify and reopen it.
	/// The caller holds the channel row's lock (the same one registration
	/// takes): a resolution and a release decision must never interleave.
	pub async fn resolve_channel_parent_watch(
		&self,
		input_vtxo_id: &str,
		reason: &str,
		spending_txid: &str,
		block_hash: &str,
		block_height: i32,
	) -> anyhow::Result<bool> {
		let n = self.execute("
			UPDATE channel_parent_watch
			SET resolution_reason = $2,
				spending_txid = $3,
				block_hash = $4,
				block_height = $5,
				resolved_at = NOW(),
				updated_at = NOW()
			WHERE input_vtxo_id = $1 AND resolved_at IS NULL
		", &[&input_vtxo_id, &reason, &spending_txid, &block_hash, &block_height]).await?;
		Ok(n == 1)
	}

	/// Reopens every chain-derived resolution recorded above the fork: the
	/// evidence block is gone, so the duty is live again. Returns the
	/// reopened watches' channel ids.
	pub async fn reopen_channel_parent_watches_above(
		&self,
		fork_height: i32,
	) -> anyhow::Result<Vec<String>> {
		let rows = self.query("
			UPDATE channel_parent_watch
			SET resolution_reason = NULL,
				spending_txid = NULL,
				block_hash = NULL,
				block_height = NULL,
				resolved_at = NULL,
				updated_at = NOW()
			WHERE resolved_at IS NOT NULL AND block_height > $1
			RETURNING channel_id
		", &[&fork_height]).await?;
		Ok(rows.into_iter().map(|row| row.get(0)).collect())
	}

	/// The virtual funding is permanently impossible (an expiry sweep took
	/// the channel VTXO output, or an ancestor sweep foreclosed the
	/// input): record the Ark-terminal transition. The LDK-side logical
	/// close is level-triggered off this marker.
	pub async fn mark_channel_terminal(&self, channel_id: &str) -> anyhow::Result<bool> {
		let n = self.execute("
			UPDATE channel_state
			SET open_state = 'terminal', terminal_at = NOW(), updated_at = NOW()
			WHERE channel_id = $1 AND open_state IN ('cosigned', 'registered')
		", &[&channel_id]).await?;
		Ok(n == 1)
	}

	/// Terminal rows, for the level-triggered logical-close reconciler
	/// (re-driven until the restored manager no longer knows the channel).
	pub async fn terminal_channels(&self) -> anyhow::Result<Vec<ChannelStateRow>> {
		let rows = self.query(&format!("
			SELECT {} FROM channel_state WHERE open_state = 'terminal'
		", CHANNEL_STATE_COLUMNS), &[]).await?;
		Ok(rows.iter().map(ChannelStateRow::from_row).collect())
	}

	/// Channel rows in the given states — for per-block work lists, which
	/// must not scale with the all-time (terminal-included) channel count.
	pub async fn channel_states_in(&self, states: &[&str]) -> anyhow::Result<Vec<ChannelStateRow>> {
		let states = states.iter().map(|s| s.to_string()).collect::<Vec<_>>();
		let rows = self.query(&format!("
			SELECT {} FROM channel_state WHERE open_state = ANY($1)
		", CHANNEL_STATE_COLUMNS), &[&states]).await?;
		Ok(rows.iter().map(ChannelStateRow::from_row).collect())
	}

	/// Every channel row, for restart reconciliation.
	pub async fn load_channel_states(&self) -> anyhow::Result<Vec<ChannelStateRow>> {
		let rows = self.query(&format!("
			SELECT {} FROM channel_state
		", CHANNEL_STATE_COLUMNS), &[]).await?;
		Ok(rows.iter().map(ChannelStateRow::from_row).collect())
	}

	/// How many not-yet-cosigned opens a peer currently holds — the
	/// admission bound that keeps a peer from parking unbounded LDK and
	/// database state before any cosign exists. `reaping` rows still count:
	/// they hold LDK and database state until their close completes.
	pub async fn count_pending_channel_opens(&self, counterparty: &str) -> anyhow::Result<i64> {
		let row = self.query_one("
			SELECT COUNT(*) FROM channel_state
			WHERE counterparty = $1 AND open_state IN ('opening', 'awaiting_upgrade', 'reaping')
		", &[&counterparty]).await?;
		Ok(row.get(0))
	}

	/// How many not-yet-cosigned opens exist across ALL peers — the global
	/// half of the admission bound. Node identities are free to mint, so
	/// the per-peer count alone bounds nothing server-wide.
	pub async fn count_pending_channel_opens_total(&self) -> anyhow::Result<i64> {
		let row = self.query_one("
			SELECT COUNT(*) FROM channel_state
			WHERE open_state IN ('opening', 'awaiting_upgrade', 'reaping')
		", &[]).await?;
		Ok(row.get(0))
	}

	/// Marks pre-cosign rows that have sat past `max_age_secs` as
	/// `reaping`, returning (channel_id, counterparty) so the caller can
	/// close the LDK side — the row itself is only deleted when the close
	/// lands (`ChannelClosed`), so a crash or close failure never leaves an
	/// accepted LDK channel without its record. Rows already `reaping` are
	/// returned again on every call: the close is retried until it lands.
	/// Cosigned and later states are never reaped: from cosign on, the row
	/// carries Ark money state — and the mark serializes against a
	/// concurrent admission through the row lock admission holds.
	pub async fn mark_stale_channel_openings_reaping(
		&self,
		max_age_secs: i64,
	) -> anyhow::Result<Vec<(String, String)>> {
		let rows = self.query("
			UPDATE channel_state
			SET open_state = 'reaping', updated_at = NOW()
			WHERE (
					open_state IN ('opening', 'awaiting_upgrade')
					AND updated_at < NOW() - make_interval(secs => $1::double precision)
				)
				OR open_state = 'reaping'
			RETURNING channel_id, counterparty
		", &[&(max_age_secs as f64)]).await?;
		Ok(rows.into_iter().map(|row| (row.get(0), row.get(1))).collect())
	}

	/// Removes a channel's pre-cosign row when its LDK side dies before any
	/// cosign existed. Post-cosign rows carry Ark state and are kept for
	/// their later resolution. Returns whether a row was removed.
	///
	/// Qualified by counterparty: a close is only ever cleanup for the
	/// closed peer's OWN row. An occupied-final-id contradiction
	/// force-closes the SQUATTING peer's channel under the id it collided
	/// with — an unqualified delete would take the occupying peer's
	/// legitimate record with it.
	pub async fn delete_channel_pre_cosign(
		&self,
		channel_id: &str,
		counterparty: &str,
	) -> anyhow::Result<bool> {
		let n = self.execute("
			DELETE FROM channel_state
			WHERE channel_id = $1 AND counterparty = $2
				AND open_state IN ('opening', 'awaiting_upgrade', 'reaping')
		", &[&channel_id, &counterparty]).await?;
		Ok(n == 1)
	}
}
