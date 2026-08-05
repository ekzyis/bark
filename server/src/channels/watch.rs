//! Parent-exit watch bookkeeping: the chain side of the duty written at
//! cosign and armed at registration.
//!
//! The RESPONSE itself rides the generic watchman (a spent input whose
//! exit confirms has its registered spending transaction progressed
//! on-chain, CPFP-bumped — nothing channel-specific); what lives here is
//! the durable record the release decision is linearized against:
//!
//! - an UNARMED watch resolves only on the input's FINAL exit confirming
//!   or on a confirmed foreign spend of an exit-chain ancestor output (an
//!   expiry sweep foreclosing the input) — either makes a later
//!   registration a late-registration refusal;
//! - an ARMED watch resolves when the retained response confirms
//!   (`responded`), or terminally when the input output is taken by a
//!   foreign spend;
//! - every resolution carries its full chain evidence, and a reorg above
//!   the evidence block REOPENS it.
//!
//! Resolutions take the channel row's lock — the same lock registration
//! holds — so "is the input's exit terminal yet?" can never interleave
//! with the release commit.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use anyhow::Context;
use bitcoin::{OutPoint, Txid};

use ark::VtxoId;
use bitcoin_ext::TxStatus;

use lightning::ln::types::ChannelId;

use crate::bitcoind as bcd;
use crate::channels::ChannelsSubsystem;
use crate::sync::BlockData;

/// The in-memory shape of one unresolved watch: everything block scanning
/// needs, derived once from the input VTXO's own bytes.
pub(super) struct WatchEntry {
	channel_id: String,
	armed: bool,
	/// The retained response transactions (the registered transfer(s)
	/// spending the input undelayed).
	responses: HashSet<Txid>,
	/// Every outpoint the input's exit chain spends, mapped to the chain's
	/// own spending txid — a confirmed FOREIGN spender of one of these is
	/// an ancestor being swept out from under the input.
	expected_spends: HashMap<OutPoint, Txid>,
	/// The input VTXO's own output: its creating txid confirming is the
	/// final exit; a foreign spend of it is the input being taken.
	input_point: OutPoint,
}

/// What kind of chain event a scan observed. The scan records FACTS; the
/// armed/unarmed judgement (and whether the channel turns terminal) is
/// made under the channel row's lock, against the row as it is THEN —
/// never against the cached view the scan happened to hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchFactKind {
	/// A retained response transaction confirmed.
	ResponseConfirmed,
	/// The input's final exit transaction confirmed.
	FinalExitConfirmed,
	/// A foreign transaction (not a response) spent the input's output.
	InputOutputSpent,
	/// A foreign transaction spent an exit-chain ancestor output.
	AncestorForeignSpend,
}

/// A chain fact observed by a scan, judged later under the row lock.
struct WatchFact {
	input_vtxo_id: VtxoId,
	channel_id: String,
	kind: WatchFactKind,
	spending_txid: Txid,
	block_hash: bitcoin::BlockHash,
	block_height: i32,
}

impl ChannelsSubsystem {
	/// Per-block watch pass: sync the caches against the rows, reconcile
	/// first-seen entries against chain history, scan the block, and apply
	/// resolutions under the channel row locks. Errors propagate — the
	/// sync manager re-delivers the block.
	pub(super) async fn process_parent_watches(&self, block: &BlockData) -> anyhow::Result<()> {
		self.sync_watch_cache().await?;

		// Foreclosures first: a confirmed foreign spend of a channel
		// VTXO's own output (anything but the bridge — the expiry sweep)
		// makes the virtual funding permanently impossible.
		let mut foreclosed: Vec<String> = Vec::new();
		{
			let cache = self.foreclosure_cache.lock().unwrap();
			if !cache.is_empty() {
				tracing::trace!(
					"channels: foreclosure scan over {} channel outpoints at height {}",
					cache.len(), block.block_ref.height,
				);
			}
			for tx in &block.block.txdata {
				let txid = tx.compute_txid();
				for txin in &tx.input {
					if let Some((channel_id, bridge_txid)) = cache.get(&txin.previous_output) {
						tracing::debug!(
							"channels: channel {} funding outpoint spent by {} (bridge {})",
							channel_id, txid, bridge_txid,
						);
						if txid != *bridge_txid {
							foreclosed.push(channel_id.clone());
						}
					}
				}
			}
		}
		for channel_id in foreclosed {
			let marked = self.db
				.write(async |t| t.mark_channel_terminal(&channel_id).await)
				.await?;
			if marked {
				tracing::info!(
					"channels: channel {} funding foreclosed on-chain; terminal", channel_id,
				);
				self.nudge_release();
			}
		}

		let mut facts: Vec<WatchFact> = Vec::new();
		{
			let cache = self.watch_cache.lock().unwrap();
			for tx in &block.block.txdata {
				let txid = tx.compute_txid();
				for (input_id, entry) in cache.iter() {
					let fact = |kind| WatchFact {
						input_vtxo_id: *input_id,
						channel_id: entry.channel_id.clone(),
						kind,
						spending_txid: txid,
						block_hash: block.block_ref.hash,
						block_height: block.block_ref.height as i32,
					};
					if entry.responses.contains(&txid) {
						facts.push(fact(WatchFactKind::ResponseConfirmed));
						continue;
					}
					if txid == entry.input_point.txid {
						facts.push(fact(WatchFactKind::FinalExitConfirmed));
						continue;
					}
					for txin in &tx.input {
						if txin.previous_output == entry.input_point {
							// The input output taken by something that is
							// not the retained response (handled above).
							facts.push(fact(WatchFactKind::InputOutputSpent));
							break;
						}
						if let Some(expected) = entry.expected_spends.get(&txin.previous_output)
							&& *expected != txid
						{
							// A foreign spender of an exit-chain ancestor
							// output: the input's creation is foreclosed
							// (an expiry sweep — or any spend that is not
							// the chain's own next transaction).
							facts.push(fact(WatchFactKind::AncestorForeignSpend));
							break;
						}
					}
				}
			}
		}
		self.apply_watch_facts(facts).await
	}

	/// Brings the caches in line with the rows: new watch entries are
	/// derived from the input VTXO's bytes and reconciled against chain
	/// HISTORY (the listener only sees future blocks), armed flags follow
	/// the rows, resolved rows leave; the foreclosure cache tracks every
	/// live channel VTXO's outpoint with its one sanctioned spender.
	async fn sync_watch_cache(&self) -> anyhow::Result<()> {
		// State-filtered in the query: this runs per block, and the full
		// table grows with every channel that ever lived.
		let channels = self.db
			.read(async |t| t.channel_states_in(&["cosigned", "registered"]).await)
			.await?;
		{
			let mut cache = self.foreclosure_cache.lock().unwrap();
			cache.clear();
			for row in &channels {
				let (Some(backing), Some(funding_txid)) =
					(row.backing_vtxo.as_deref(), row.funding_txid.as_deref())
				else {
					continue;
				};
				let point = VtxoId::from_str(backing)
					.context("stored backing vtxo id")?
					.to_point();
				let bridge_txid = Txid::from_str(funding_txid)
					.context("stored funding txid")?;
				cache.insert(point, (row.channel_id.clone(), bridge_txid));
			}
		}

		let rows = self.db
			.read(async |t| t.load_unresolved_channel_parent_watches().await)
			.await?;

		// Additions and flag updates are computed outside the lock (they
		// read the database and the chain).
		let mut fresh: Vec<(VtxoId, WatchEntry)> = Vec::new();
		let mut historical: Vec<WatchFact> = Vec::new();
		{
			let cache = self.watch_cache.lock().unwrap();
			for row in &rows {
				let input_id = VtxoId::from_str(&row.input_vtxo_id)
					.context("stored watch input id")?;
				if !cache.contains_key(&input_id) {
					fresh.push((input_id, WatchEntry {
						channel_id: row.channel_id.clone(),
						armed: row.armed_at.is_some(),
						responses: row.response_txids.iter()
							.map(|t| Txid::from_str(t).context("stored response txid"))
							.collect::<anyhow::Result<_>>()?,
						expected_spends: HashMap::new(),
						input_point: OutPoint::default(),
					}));
				}
			}
		}
		for (input_id, entry) in &mut fresh {
			let vtxo = self.db
				.read(async |t| t.get_user_vtxo_by_id(*input_id).await)
				.await
				.context("loading a watched input vtxo")?;
			entry.input_point = vtxo.vtxo.point();
			for item in vtxo.vtxo.transactions() {
				let txid = item.tx.compute_txid();
				for txin in &item.tx.input {
					entry.expected_spends.insert(txin.previous_output, txid);
				}
			}
			// First-sight history reconcile: a final exit (or a response)
			// that confirmed before this row was ever scanned. Recorded as
			// FACTS: the armed/unarmed judgement happens under the row
			// lock like every other.
			if let TxStatus::Confirmed(block_ref) =
				bcd::tx_status(&self.bitcoind, entry.input_point.txid).await?
			{
				historical.push(WatchFact {
					input_vtxo_id: *input_id,
					channel_id: entry.channel_id.clone(),
					kind: WatchFactKind::FinalExitConfirmed,
					spending_txid: entry.input_point.txid,
					block_hash: block_ref.hash,
					block_height: block_ref.height as i32,
				});
			}
			for response in &entry.responses {
				if let TxStatus::Confirmed(block_ref) =
					bcd::tx_status(&self.bitcoind, *response).await?
				{
					historical.push(WatchFact {
						input_vtxo_id: *input_id,
						channel_id: entry.channel_id.clone(),
						kind: WatchFactKind::ResponseConfirmed,
						spending_txid: *response,
						block_hash: block_ref.hash,
						block_height: block_ref.height as i32,
					});
				}
			}
		}
		{
			let mut cache = self.watch_cache.lock().unwrap();
			// Parsed once and compared as ids — a corrupt row errors here
			// exactly as it would in the arming loop below.
			let unresolved: HashSet<VtxoId> = rows.iter()
				.map(|r| VtxoId::from_str(&r.input_vtxo_id))
				.collect::<Result<_, _>>()?;
			cache.retain(|id, _| unresolved.contains(id));
			for row in &rows {
				let input_id = VtxoId::from_str(&row.input_vtxo_id)?;
				if let Some(entry) = cache.get_mut(&input_id) {
					entry.armed = row.armed_at.is_some();
				}
			}
			for (input_id, entry) in fresh {
				cache.insert(input_id, entry);
			}
		}
		self.apply_watch_facts(historical).await
	}

	/// Judges and applies facts one by one, each in ONE transaction under
	/// its channel row's lock — the linearization registration contends
	/// on. The armed/unarmed predicate is evaluated against the watch row
	/// AS IT IS under the lock (a fact queued before a registration
	/// committed must be judged against the ARMED watch it finds), and a
	/// terminal outcome commits atomically with its resolution.
	async fn apply_watch_facts(&self, facts: Vec<WatchFact>) -> anyhow::Result<()> {
		for fact in facts {
			let input_hex = fact.input_vtxo_id.to_string();
			let outcome: Option<(&'static str, bool)> = self.db.write(async |t| {
				// The row lock first: a registration holding it commits
				// (or refuses) before this fact is judged, never both.
				if t.get_channel_state_locked(&fact.channel_id).await?.is_none() {
					return Ok(None);
				}
				let Some(watch) = t.get_channel_parent_watch(&fact.channel_id).await? else {
					return Ok(None);
				};
				if watch.resolved_at.is_some() {
					return Ok(None);
				}
				let armed = watch.armed_at.is_some();
				let judged = match fact.kind {
					WatchFactKind::ResponseConfirmed => Some(("responded", false)),
					// The final exit confirming under an ARMED watch is
					// the response's cue, not a resolution; unarmed, the
					// open never operated and never may.
					WatchFactKind::FinalExitConfirmed if armed => None,
					WatchFactKind::FinalExitConfirmed => {
						Some(("input_final_confirmed", true))
					},
					// The input output taken by a foreign spend: whatever
					// the arming state, the funding chain is broken.
					WatchFactKind::InputOutputSpent => Some(("input_final_confirmed", true)),
					WatchFactKind::AncestorForeignSpend => Some(("ancestor_swept", true)),
				};
				let Some((reason, terminal)) = judged else {
					return Ok(None);
				};
				let resolved = t.resolve_channel_parent_watch(
					&input_hex,
					reason,
					&fact.spending_txid.to_string(),
					&fact.block_hash.to_string(),
					fact.block_height,
				).await?;
				if !resolved {
					return Ok(None);
				}
				if terminal {
					// Atomically with the resolution: a crash between the
					// two must never leave a resolved watch on a live
					// channel.
					t.mark_channel_terminal(&fact.channel_id).await?;
				}
				Ok(Some((reason, terminal)))
			}).await?;
			if let Some((reason, terminal)) = outcome {
				tracing::info!(
					"channels: parent-exit watch for {} (channel {}) resolved: {} by {} at \
					 height {}{}",
					fact.input_vtxo_id, fact.channel_id, reason, fact.spending_txid,
					fact.block_height, if terminal { "; channel terminal" } else { "" },
				);
				self.watch_cache.lock().unwrap().remove(&fact.input_vtxo_id);
				if terminal {
					self.nudge_release();
				}
			}
		}
		Ok(())
	}

	/// Reorg: every resolution whose evidence block is above the fork is
	/// reopened (the duty is live again), and the cache rebuilds on the
	/// next block.
	pub(super) async fn reopen_parent_watches_above(
		&self,
		fork_height: i32,
	) -> anyhow::Result<()> {
		let reopened = self.db
			.write(async |t| t.reopen_channel_parent_watches_above(fork_height).await)
			.await?;
		if !reopened.is_empty() {
			tracing::info!(
				"channels: reorg above {} reopened parent-exit watches for channels {:?}",
				fork_height, reopened,
			);
			self.watch_cache.lock().unwrap().clear();
		}
		Ok(())
	}
}

impl ChannelsSubsystem {
	/// Level-triggered LDK-side cleanup of Ark-terminal channels: a
	/// logical force-close (the commitment spends an off-chain-only
	/// funding and is captured, never relayed), re-driven until the
	/// manager no longer knows the channel — `terminal_at` and the manager
	/// snapshot are separate durable writes, so a crash between them just
	/// re-runs this.
	pub(super) async fn reconcile_terminal_channels(&self) -> anyhow::Result<()> {
		let rows = self.db.read(async |t| t.terminal_channels().await).await?;
		if rows.is_empty() {
			return Ok(());
		}
		for row in rows {
			let Ok(bytes) = <[u8; 32] as bitcoin::hashes::hex::FromHex>::from_hex(
				&row.channel_id,
			) else {
				// Level-triggered: a silent skip would re-hit this row
				// every pass with no trace of why.
				tracing::warn!(
					"channels: terminal row carries a corrupt channel id {:?}; skipping",
					row.channel_id,
				);
				continue;
			};
			let channel_id = ChannelId::from_bytes(bytes);
			let Some(details) = self.handles.channel_manager.list_channels().into_iter()
				.find(|details| details.channel_id == channel_id)
			else {
				continue;
			};
			tracing::info!(
				"channels: logically closing terminal channel {} in LDK", row.channel_id,
			);
			if let Err(e) = self.handles.channel_manager.force_close_broadcasting_latest_txn(
				&channel_id,
				&details.counterparty.node_id,
				"channel funding foreclosed on-chain".to_owned(),
			) {
				// The next pass re-drives it; the reason should not vanish.
				tracing::warn!(
					"channels: logical close of terminal channel {} failed: {:?}",
					row.channel_id, e,
				);
			}
		}
		// No persistence barrier: the level check is the live manager
		// itself, so a close that fails to persist before a crash is
		// simply re-driven on the next pass after reload.
		Ok(())
	}
}
