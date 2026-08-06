//! The channel side of backing-chain registration: the release
//! precondition of the confirmation gate.
//!
//! Runs INSIDE the same transaction that persists the signed chain and
//! flips the VTXOs registered, with the channel row locked — registration
//! and the chain-derived watch resolution contend on that one lock, so
//! "is the input's exit terminal yet?" and the release marker cannot
//! interleave with a resolving block. The marker (`registered` +
//! `backing_registered_at`) plus the armed watch commit atomically; the
//! actual confirmation feed is level-triggered off the marker and happens
//! elsewhere, after this commits.

use std::str::FromStr;

use anyhow::Context;
use bitcoin::OutPoint;
use bitcoind_async_client::Client as BitcoindClient;

use ark::{Vtxo, VtxoId};
use ark::vtxo::Full;
use bitcoin_ext::TxStatus;

use crate::bitcoind as bcd;
use crate::database::Tx;

/// Walks a VTXO's exit chain against the REAL chain: any outpoint the
/// chain must consume that is already spent on-chain — while the chain's
/// own spender is absent — was taken by a FOREIGN transaction, and the
/// VTXO's output can never exist. The block listener catches these live
/// (block delivery replays across downtime from the shared cursor); this
/// direct walk covers history from before the watch duty existed.
pub(crate) async fn exit_chain_foreclosed(
	bitcoind: &BitcoindClient,
	vtxo: &Vtxo<Full>,
) -> anyhow::Result<Option<OutPoint>> {
	// One status lookup per txid for the whole walk: in a chain-shaped
	// ancestry every item's prevout IS the previous item's txid, so the
	// uncached walk queries everything twice.
	let mut confirmed: std::collections::HashMap<bitcoin::Txid, bool> =
		std::collections::HashMap::new();
	async fn is_confirmed(
		bitcoind: &BitcoindClient,
		cache: &mut std::collections::HashMap<bitcoin::Txid, bool>,
		txid: bitcoin::Txid,
	) -> anyhow::Result<bool> {
		if let Some(known) = cache.get(&txid) {
			return Ok(*known);
		}
		let confirmed = bcd::tx_status(bitcoind, txid).await?.is_confirmed();
		cache.insert(txid, confirmed);
		Ok(confirmed)
	}
	for item in vtxo.transactions() {
		let txid = item.tx.compute_txid();
		if is_confirmed(bitcoind, &mut confirmed, txid).await? {
			// A confirmed prefix consumed its inputs itself.
			continue;
		}
		for txin in &item.tx.input {
			let prev = txin.previous_output;
			// Only an on-chain output can have been taken: the prevout's
			// creating transaction must be confirmed for spent-ness to
			// mean anything.
			if !is_confirmed(bitcoind, &mut confirmed, prev.txid).await? {
				continue;
			}
			if bcd::get_tx_out(bitcoind, &prev.txid, prev.vout, Some(false)).await?.is_none() {
				// Spent, and not by this chain (its spender is absent).
				return Ok(Some(prev));
			}
		}
	}
	Ok(None)
}

/// The chain-side release preconditions, run BEFORE the registration
/// transaction — they are RPC walks, and locks must never wait on the
/// chain. A refusal here mutates nothing. Anything these screens miss
/// that confirms afterwards lands as a recorded watch fact (the row
/// exists from cosign on, and blocks reach the listener while any live
/// channel exists — the subsystem refuses to run disabled over live
/// rows), and the transaction's own resolution re-read refuses on it; a
/// final exit confirming inside the residual cursor-lag window degrades
/// to the ordinary armed-watch race the response machinery answers.
pub(crate) async fn check_release_preconditions(
	db: &crate::database::Db,
	bitcoind: &BitcoindClient,
	vtxo: &Vtxo<Full>,
) -> anyhow::Result<()> {
	let backing_hex = vtxo.id().to_string();
	let Some(row) = db
		.read(async |t| t.get_channel_state_by_backing(&backing_hex).await)
		.await?
	else {
		// A channel-funding VTXO this server cosigned is always bound to a
		// row at admission; registering an untracked one is refused.
		return badarg!("channel-funding vtxo {} backs no tracked channel", vtxo.id());
	};
	match row.open_state.as_str() {
		"cosigned" => {},
		// The release already committed; the transaction no-ops.
		"registered" => return Ok(()),
		state => {
			return badarg!(
				"refusing registration for channel {}: channel is {}",
				row.channel_id, state,
			);
		},
	}
	let watch = db.read(async |t| t.get_channel_parent_watch(&row.channel_id).await).await?
		.context("cosigned channel without its watch row")?;
	if let Some(reason) = watch.resolution_reason.as_deref() {
		return badarg!(
			"refusing registration for channel {}: the backing input's exit is terminal \
			 ({})",
			row.channel_id, reason,
		);
	}
	let input_id = VtxoId::from_str(&watch.input_vtxo_id)
		.context("stored watch input id is not a vtxo id")?;
	match bcd::tx_status(bitcoind, input_id.to_point().txid).await? {
		TxStatus::Confirmed(_) => {
			return badarg!(
				"refusing registration for channel {}: the backing input's exit chain has \
				 confirmed on-chain",
				row.channel_id,
			);
		},
		// An exit merely broadcast does not foreclose the open: the watch
		// arms and the response lands ahead of the exit_delta window once
		// a prefix confirms.
		TxStatus::Mempool | TxStatus::NotFound => {},
	}
	// And the deeper history from before the watch duty existed: a
	// foreign spend of any exit-chain ancestor output forecloses the
	// input's creation.
	let input_vtxo = db.read(async |t| t.get_user_vtxo_by_id(input_id).await).await
		.context("loading the watched input vtxo")?;
	if let Some(outpoint) = exit_chain_foreclosed(bitcoind, &input_vtxo.vtxo).await? {
		return badarg!(
			"refusing registration for channel {}: the backing input's exit chain is \
			 foreclosed on-chain (ancestor output {} is spent)",
			row.channel_id, outpoint,
		);
	}
	Ok(())
}

/// The transactional half: pure database work under the channel row's
/// lock (taken by the caller before the tree update). The watch's
/// recorded resolution is THE authority — the resolving listener takes
/// this same lock — and the release marker plus the armed watch commit
/// atomically with the signed chain.
pub(crate) async fn register_channel_backing(
	t: &Tx<'_>,
	vtxo: &Vtxo<Full>,
) -> anyhow::Result<()> {
	let backing_hex = vtxo.id().to_string();
	let Some(row) = t.get_channel_state_by_backing_locked(&backing_hex).await? else {
		return badarg!("channel-funding vtxo {} backs no tracked channel", vtxo.id());
	};
	match row.open_state.as_str() {
		"cosigned" => {},
		// The release already committed; re-uploading the same signed
		// chain is the sanctioned idempotent retry.
		"registered" => return Ok(()),
		state => {
			return badarg!(
				"refusing registration for channel {}: channel is {}",
				row.channel_id, state,
			);
		},
	}
	let watch = t.get_channel_parent_watch(&row.channel_id).await?
		.context("cosigned channel without its watch row")?;
	if let Some(reason) = watch.resolution_reason.as_deref() {
		return badarg!(
			"refusing registration for channel {}: the backing input's exit is terminal \
			 ({})",
			row.channel_id, reason,
		);
	}
	anyhow::ensure!(
		t.transition_channel_registered(&row.channel_id).await?,
		"row state changed under its own lock",
	);
	anyhow::ensure!(
		t.arm_channel_parent_watch(&row.channel_id).await?,
		"watch vanished under the row lock",
	);
	tracing::info!(
		"channels: channel {} registered; backing {}, watch armed",
		row.channel_id, backing_hex,
	);
	Ok(())
}
