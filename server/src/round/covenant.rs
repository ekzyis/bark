//! The covenant round runner.
//!
//! Covenant rounds are non-interactive: there is nothing for participants
//! to sign at tree-construction time, so a round simply drains the queued
//! participations, builds the tree and funding tx, persists and
//! broadcasts, and emits a single [CovenantRoundFinished] event. A failed
//! round is invisible to users: the queued participations are retried in
//! a next round.
//!
//! Only participations flagged for covenant rounds at submission time
//! end up here: the flag requires a client that can decode covenant
//! VTXOs (pver >= PROTOCOL_VERSION_COVENANT_ROUNDS).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use bitcoin::Amount;
use tracing::{error, info, warn};

use ark::{Vtxo, VtxoId, VtxoPolicy, VtxoRequest};
use ark::mailbox::MailboxIdentifier;
use ark::rounds::{CovenantRoundFinished, RoundEvent, RoundSeq};
use ark::tree::templatehash::{self, VtxoLeafSpec};
use ark::tree::signed::UnlockHash;
use ark::vtxo::Full;
use bitcoin_ext::{BlockHeight, P2WSH_DUST};

use crate::round::validate_refresh_fee;
use crate::Server;
use crate::database::rounds::StoredRoundParticipation;
use crate::database::tree::VtxoTreeUpdate;
use crate::error::ContextExt;
use crate::flux::VtxoFluxGuard;
use crate::wallet::BdkWalletExt;

use super::{validate_payment_amounts, RoundError};
use super::{UNSPENDABLE_PUBKEY, UNSPENDABLE_UNLOCK_HASH};
use super::funding::FundingTxSpec;

/// Validate a queued participation for inclusion in a covenant round.
///
/// The checks mirror the delegated-participation intake of signed rounds:
/// lock the inputs, make sure they exist, are spendable and not exited,
/// and that amounts and refresh fees add up.
async fn validate_participation<'a>(
	srv: &'a Server,
	all_inputs: &HashMap<VtxoId, Vtxo<Full>>,
	part: &StoredRoundParticipation,
	chain_tip: BlockHeight,
) -> anyhow::Result<(VtxoFluxGuard<'a>, Vec<Vtxo<Full>>)> {
	let input_ids = part.inputs.iter().map(|i| i.vtxo_id).collect::<Vec<_>>();

	let lock = srv.vtxos_in_flux.try_lock(&input_ids)
		.map_err(|e| anyhow!("VTXO already in use by another process: {e:#}"))?;

	for id in &input_ids {
		if all_inputs.contains_key(id) {
			bail!("vtxo {} already registered in this round", id);
		}
	}

	let vtxos = srv.db.read(async |t| t.get_user_vtxos_by_id(&input_ids).await).await?;
	let mut unusable = Vec::new();
	let mut input_vtxos = Vec::with_capacity(vtxos.len());
	for v in vtxos {
		if let Err(e) = v.check_spendable(chain_tip) {
			tracing::debug!("covenant round input vtxo {} is not spendable: {:#}", v.vtxo_id, e);
			unusable.push(v.vtxo_id);
		} else {
			input_vtxos.push(v.vtxo);
		}
	}
	if !unusable.is_empty() {
		return badarg!("input vtxo(s) unusable").unusable_inputs(unusable);
	}

	validate_payment_amounts(&input_vtxos, part.outputs.iter())
		.context("amount check failed")?;
	validate_refresh_fee(
		&input_vtxos, part.outputs.iter(), &srv.config.fees.refresh, chain_tip,
	).context("amount check failed")?;

	Ok((lock, input_vtxos))
}

/// This method is called from a tokio thread so it can be long-lasting.
///
/// Covenant rounds run on the same interval as signed rounds, but wait
/// half an interval before starting so that the two round types stay
/// mostly interspersed throughout runtime. A message on `trigger_rx`
/// (the admin TriggerRound RPC) starts a round immediately.
pub async fn run_covenant_round_coordinator(
	srv: &Arc<Server>,
	mut trigger_rx: tokio::sync::mpsc::Receiver<()>,
) -> anyhow::Result<()> {
	let _worker = srv.rtmgr.spawn_critical("CovenantRoundCoordinator");

	// Covenant rounds keep their own sequence, independent from the signed
	// rounds'. Both derive from the wall clock so they can overlap
	// numerically; rounds are identified by their funding txid.
	let mut round_seq = {
		let epoch = UNIX_EPOCH + Duration::from_secs(1741015334);
		RoundSeq::new(SystemTime::now().duration_since(epoch).unwrap().as_secs())
	};

	// The first wait is only half an interval so that the two round
	// types stay interspersed.
	let mut wait = srv.config.round_interval / 2;

	loop {
		tokio::select! {
			() = tokio::time::sleep(wait) => {},
			Some(()) = trigger_rx.recv() => {
				info!("Starting covenant round on admin trigger");
			},
			_ = srv.rtmgr.shutdown_signal() => {
				info!("Shutdown signal received. Exiting covenant round coordinator loop...");
				return Ok(());
			},
		}
		wait = srv.config.round_interval;

		round_seq.increment();
		let mut result = perform_covenant_round(srv, round_seq).await;

		// If the queue was empty, give in-flight submissions one
		// submission window and drain again, like the signed round's
		// submission window. Without this an admin trigger racing a
		// concurrent SubmitRoundParticipation (the common shape in
		// tests) drains an empty queue and the participant has to wait
		// a full interval for the next round.
		if matches!(result, Ok(None)) {
			tokio::select! {
				() = tokio::time::sleep(srv.config.round_submit_time) => {},
				_ = srv.rtmgr.shutdown_signal() => {
					info!("Shutdown signal received. Exiting covenant round coordinator loop...");
					return Ok(());
				},
			}
			result = perform_covenant_round(srv, round_seq).await;
		}

		match result {
			Ok(Some(finished)) => {
				srv.rounds.broadcast_event(RoundEvent::CovenantFinished(finished));
			},
			Ok(None) => slog!(CovenantRoundEmpty, round_seq),
			// Nothing was persisted; the queued participations are
			// picked up again by the next covenant round.
			Err(RoundError::Recoverable(e)) => {
				error!("Covenant round error stack trace: {:?}", e);
				slog!(CovenantRoundError, round_seq, error: format!("{:#}", e));
			},
			// Fatal error, halt operations.
			Err(RoundError::Fatal(e)) => {
				error!("Fatal covenant round error: {:?}", e);
				return Err(e);
			},
		}
	}
}

/// Perform a single covenant round.
///
/// Returns `None` when there was nothing to do (no valid participations
/// queued). On a recoverable error nothing has been persisted and the
/// queued participations are picked up again by the next round.
async fn perform_covenant_round(
	srv: &Arc<Server>,
	round_seq: RoundSeq,
) -> Result<Option<CovenantRoundFinished>, RoundError> {
	let chain_tip = srv.chain_tip().height;

	let parts = srv.db.read(async |t| {
		t.get_all_pending_round_participations(chain_tip, true).await
	}).await.map_err(RoundError::Recoverable)?;
	if parts.is_empty() {
		return Ok(None);
	}

	slog!(CovenantRoundStarted, round_seq);

	// Collect and validate the participations. Invalid ones are dropped
	// from the queue, like the signed rounds' delegated intake does.
	// The flux locks are held until the round is done.
	let mut locked_inputs = srv.vtxos_in_flux.empty_guard().into_owned();
	let mut all_inputs = HashMap::<VtxoId, Vtxo<Full>>::new();
	let mut leaves = Vec::<VtxoLeafSpec>::new();
	let mut mailbox_posts = Vec::<(MailboxIdentifier, UnlockHash)>::new();
	for part in parts {
		if leaves.len() + part.outputs.len() > srv.config.round_max_output_vtxos {
			// leave it queued for a next round
			continue;
		}

		match validate_participation(srv, &all_inputs, &part, chain_tip).await {
			Ok((lock, input_vtxos)) => {
				locked_inputs.absorb(lock);
				all_inputs.extend(input_vtxos.into_iter().map(|v| (v.id(), v)));
				for output in part.outputs {
					if let Some(mailbox_id) = output.unblinded_mailbox_id {
						mailbox_posts.push((mailbox_id, part.unlock_hash));
					}
					leaves.push(VtxoLeafSpec {
						vtxo: output.vtxo_request,
						unlock_hash: part.unlock_hash,
					});
				}
			},
			Err(e) => {
				slog!(RoundParticipationRejected,
					unlock_hash: part.unlock_hash, reason: format!("{:#}", e),
				);
				let res = srv.db.write(async |t| {
					t.remove_round_participation(part.unlock_hash).await
				}).await;
				match res {
					Err(e) => warn!("Error removing round participation for \
						unlock hash {}: {:#}", part.unlock_hash, e),
					Ok(false) => warn!("Couldn't remove round participation for \
						unlock hash {}: no longer there", part.unlock_hash),
					Ok(true) => {},
				}
			},
		}
	}
	if leaves.is_empty() {
		return Ok(None);
	}

	// The tree construction requires at least two outputs, pad with
	// unspendable ones. See the signed round's equivalent padding for the
	// reasoning.
	while leaves.len() <= 1 {
		leaves.push(VtxoLeafSpec {
			vtxo: VtxoRequest {
				policy: VtxoPolicy::new_pubkey(*UNSPENDABLE_PUBKEY),
				amount: P2WSH_DUST,
			},
			unlock_hash: *UNSPENDABLE_UNLOCK_HASH,
		});
	}

	let expiry_height = chain_tip + srv.config.vtxo_lifetime as BlockHeight;
	let mut spec = templatehash::VtxoTreeSpec::new(
		leaves,
		srv.server_pubkey,
		expiry_height,
		srv.config.vtxo_exit_delta,
		None,
	);

	let funding_tx = FundingTxSpec {
		tree_output: spec.funding_tx_txout(),
		fee_rate: srv.fee_estimator.fast(),
		min_trusted_confs: srv.config.min_trusted_confs,
		// covenant rounds have no attempts, so no input needs pinning
		pinned_input: None,
	}.build(&srv.rounds_wallet).await.map_err(RoundError::Recoverable)?;

	spec.set_utxo(funding_tx.tree_outpoint());
	let tree = spec.into_cached_tree();

	// Persist the round to the database before signing and broadcasting.
	let input_ids = all_inputs.keys().copied().collect::<Vec<_>>();
	srv.db.write(async |t| {
		t.finish_covenant_round(
			round_seq, funding_tx.unsigned_tx(), input_ids.iter().copied(), &tree,
		).await?;

		// Post VTXOs to mailboxes for wallet recovery support. This is
		// best-effort: log but don't fail the round.
		for (mailbox_id, unlock_hash) in &mailbox_posts {
			match t.store_round_participation_in_mailbox(*mailbox_id, *unlock_hash).await {
				Ok(Some(checkpoint)) => srv.mailbox_manager.notify(*mailbox_id, checkpoint),
				Ok(None) => {},
				Err(e) => warn!("Failed to post covenant round participation with \
					unlock hash {} to mailbox: {:#}", unlock_hash, e),
			}
		}

		Ok(())
	}).await.map_err(|e| RoundError::Fatal(e.context("failed to persist covenant round")))?;

	// Sign the funding tx.
	let signed_round_tx = {
		let mut wallet = srv.rounds_wallet.lock().await;
		funding_tx.sign(&mut wallet).map_err(RoundError::Recoverable)?
	};

	// Persist the signed funding tx to the database.
	let update = VtxoTreeUpdate::new()
		.upsert_funding_tx(&signed_round_tx.tx);
	let signed_tx = signed_round_tx.tx.clone();
	srv.db.write(async |t| {
		t.execute_vtxo_tree_update(update).await?;
		t.update_round_funding_tx(&signed_tx).await
	}).await.map_err(|e| RoundError::Fatal(e.context("failed to persist signed funding tx")))?;

	// Persist the signed tx to the BDK wallet.
	{
		let mut wallet = srv.rounds_wallet.lock().await;
		wallet.commit_tx(&signed_round_tx.tx);
		if let Err(e) = wallet.persist().await {
			warn!("Failed to persist BDK wallet to db: {:?}", e);
		}
	}

	// Broadcast the transaction.
	if let Err(e) = srv.tx_nursery.broadcast_tx(signed_round_tx.tx.clone()).await {
		warn!("Failed to broadcast covenant round tx: {:?}", e);
	}

	slog!(CovenantRoundFinished, round_seq,
		txid: signed_round_tx.txid,
		vtxo_expiry_block_height: expiry_height,
		nb_input_vtxos: input_ids.len(),
		nb_output_vtxos: tree.nb_leaves(),
		total_output_amount: tree.spec.vtxos.iter().map(|v| v.vtxo.amount).sum::<Amount>(),
		round_tx_fee: signed_round_tx.fee,
	);

	Ok(Some(CovenantRoundFinished {
		round_seq,
		signed_round_tx: signed_round_tx.tx,
		vtxos_spec: tree.spec,
	}))
}
