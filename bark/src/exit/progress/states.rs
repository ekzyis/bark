use ark::vtxo::policy::signing::VtxoSigner;
use log::{debug, error, info, trace, warn};

use bitcoin_ext::{BlockDelta, P2TR_DUST, TxStatus};
use crate::exit::models::{
	ExitError, ExitAwaitingDeltaState, ExitProcessingState, ExitClaimInProgressState, ExitClaimableState,
	ExitClaimedState, ExitState, ExitStartState, ExitTx, ExitTxStatus, ExitVtxoAlreadySpentState,
	ExitCanceledState, ChannelSweepEntry, ExitChannelBridgeState, ExitChannelCommitmentState,
	ExitChannelSweptState, ExitChannelClaimedState, ObtainedCommitment,
};
use crate::exit::progress::{ExitProgressError, ExitStateProgress, ProgressContext};
use crate::exit::progress::util::{count_broadcast, count_confirmed};
use crate::vtxo::VtxoStateKind;

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl ExitStateProgress for ExitState {
	async fn progress(
		self,
		ctx: &mut ProgressContext<'_>,
	) -> anyhow::Result<ExitState, ExitProgressError> {
		// While the exit is still pre-broadcast another consumer (round forfeit, send, etc.)
		// can still take the VTXO out from under us. If we notice that's happened, bail to
		// the terminal `VtxoAlreadySpent` state so the caller can cancel the movement.
		// Once all exit txs are in mempool the underlying outpoint is committed to the
		// exit chain and a competing offchain spend would either lose in mempool or be
		// refused server-side, so we stop checking.
		if !self.warrants_exited_vtxo() && ctx.vtxo.state.kind() == VtxoStateKind::Spent {
			warn!("VTXO {} was spent before its exit chain was fully broadcast, aborting exit",
				ctx.vtxo.id());
			let tip = ctx.tip_height().await?;
			return Ok(ExitState::new_vtxo_already_spent(tip));
		}
		match self {
			ExitState::Start(s) => s.progress(ctx).await,
			ExitState::Processing(s) => s.progress(ctx).await,
			ExitState::AwaitingDelta(s) => s.progress(ctx).await,
			ExitState::Claimable(s) => s.progress(ctx).await,
			ExitState::ClaimInProgress(s) => s.progress(ctx).await,
			ExitState::Claimed(s) => s.progress(ctx).await,
			ExitState::VtxoAlreadySpent(s) => s.progress(ctx).await,
			ExitState::Canceled(s) => s.progress(ctx).await,
			ExitState::ChannelBridge(s) => s.progress(ctx).await,
			ExitState::ChannelCommitment(s) => s.progress(ctx).await,
			ExitState::ChannelSwept(s) => s.progress(ctx).await,
			ExitState::ChannelClaimed(s) => s.progress(ctx).await,
		}
	}
}

/// The channel payload of the progress context, or the structural error
/// that a channel state was reached without one.
fn channel_payload<'c>(
	ctx: &'c ProgressContext<'_>,
) -> anyhow::Result<&'c crate::exit::ChannelExitPayload, ExitProgressError> {
	Ok(ctx.channel.as_ref().ok_or_else(|| {
		ExitProgressError::from(ExitError::InternalError {
			error: "a channel exit state has no channel context".to_owned(),
		})
	})?.payload)
}

/// The channel driver of the progress context (same structural contract).
fn channel_driver<'c, 'a>(
	ctx: &'c ProgressContext<'a>,
) -> anyhow::Result<&'a dyn crate::exit::ChannelExitDriver, ExitProgressError> {
	Ok(ctx.channel.as_ref().ok_or_else(|| {
		ExitProgressError::from(ExitError::InternalError {
			error: "a channel exit state has no channel context".to_owned(),
		})
	})?.driver)
}

fn channel_internal(msg: String) -> ExitProgressError {
	ExitProgressError::from(ExitError::InternalError { error: msg })
}

/// Whether the channel exit may terminalize: the driver is still healthy
/// (rechecked here, not only at entry, so a node that stops mid-tick
/// cannot race a terminal write) AND nothing is still owed. "Owed" =
/// the driver's claim view (opaque monitor balances, which self-clear,
/// plus every persisted descriptor) MINUS the descriptor outpoints spent
/// by a CONFIRMED sweep recorded in `sweeps`. Both sides are durable, so
/// the decision is a pure function of persisted state.
async fn channel_terminal_ready(
	ctx: &mut ProgressContext<'_>, channel_id: &str, sweeps: &[ChannelSweepEntry],
) -> anyhow::Result<bool, ExitProgressError> {
	if !channel_driver(ctx)?.healthy().await {
		warn!(
			"channel exit {}: node is not healthy; deferring terminal until it recovers",
			channel_id,
		);
		return Ok(false);
	}
	let swept: std::collections::HashSet<bitcoin::OutPoint> = sweeps.iter()
		.filter(|s| s.confirmed.is_some())
		.flat_map(|s| s.tx.input.iter().map(|i| i.previous_output))
		.collect();
	let pending = channel_driver(ctx)?.pending_claims(channel_id).await
		.map_err(|e| channel_internal(format!("querying pending claims: {:#}", e)))?;
	// The persistence watermark: the monitor drops a matured output's
	// balance a drain BEFORE the driver persists its descriptor, so an
	// empty claim view is not by itself proof the claim was handled. The
	// exit therefore requires a persisted descriptor for every maturity
	// the monitor ever announced (recorded pre-advance in the ledger);
	// until every announced maturity has surfaced as a descriptor, an
	// output has matured whose sweep the exit has not yet built.
	//
	// Floored at ONE: every channel commitment owes the client exactly one
	// non-dust output (no HTLCs; the client funds the channel and makes no
	// payments), and an output first discovered by a late
	// `transactions_confirmed` — a confirmation fed when the monitor's best
	// block is already past the output's CSV maturity, e.g. a crash before
	// the feed and a restart after the delay — matures INSIDE that call:
	// no awaiting balance ever spans a snapshot, so the ledger alone
	// records nothing for it. The floor makes terminal unconditionally
	// require that output's persisted descriptor and confirmed sweep.
	// Multi-output commitments need the node to own confirmation delivery
	// end-to-end before this floor can be lifted.
	let descriptor_count = pending.iter().filter(|c| c.outpoint.is_some()).count() as u64;
	let expected = channel_driver(ctx)?.expected_maturity_count(channel_id).await
		.map_err(|e| channel_internal(format!("counting expected maturities: {:#}", e)))?
		.max(1);
	let owed = descriptor_count < expected || pending.into_iter().any(|claim| match claim.outpoint {
		// A descriptor is owed until a confirmed sweep spends it.
		Some(outpoint) => !swept.contains(&outpoint),
		// An opaque monitor balance is always "owed" while present; it
		// self-clears once its claim confirms, so it only delays terminal.
		None => true,
	});
	Ok(!owed)
}

/// Decodes the payload's bridge and applies its witness.
fn signed_bridge(
	payload: &crate::exit::ChannelExitPayload,
) -> anyhow::Result<bitcoin::Transaction, ExitProgressError> {
	let mut bridge: bitcoin::Transaction =
		bitcoin::consensus::encode::deserialize(&payload.bridge_tx)
			.map_err(|e| channel_internal(format!("undecodable bridge in channel payload: {}", e)))?;
	bridge.input[0].witness.push(&payload.bridge_signature);
	Ok(bridge)
}

/// Finds `txid`'s position in the block carrying `block_ref` and returns
/// it with the header, so the node is fed its REAL confirmation.
async fn header_and_index(
	ctx: &mut ProgressContext<'_>, block_ref: bitcoin_ext::BlockRef, txid: bitcoin::Txid,
) -> anyhow::Result<(bitcoin::block::Header, u32), ExitProgressError> {
	let block = ctx.wallet.inner.chain.block(block_ref.hash).await
		.map_err(|e| channel_internal(format!("fetching block {}: {}", block_ref.hash, e)))?
		.ok_or_else(|| channel_internal(format!(
			"block {} unknown to the chain source", block_ref.hash,
		)))?;
	let index = block.txdata.iter().position(|tx| tx.compute_txid() == txid)
		.ok_or_else(|| channel_internal(format!(
			"tx {} not in its confirmation block {}", txid, block_ref.hash,
		)))?;
	Ok((block.header, index as u32))
}

/// Re-validates a hash-bound confirmation; `Ok(false)` means the block
/// was reorged away.
async fn block_still_canonical(
	ctx: &mut ProgressContext<'_>, block: bitcoin_ext::BlockRef,
) -> anyhow::Result<bool, ExitProgressError> {
	let current = ctx.get_block_ref(block.height).await.map_err(ExitProgressError::from)?;
	Ok(current == block)
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl ExitStateProgress for ExitChannelBridgeState {
	async fn progress(
		self,
		ctx: &mut ProgressContext<'_>,
	) -> anyhow::Result<ExitState, ExitProgressError> {
		let tip = ctx.tip_height().await?;
		let payload = channel_payload(ctx)?;
		let channel_id = payload.channel_id.clone();
		let bridge = signed_bridge(payload)?;

		// Confirmation first (hash-bound): a stored confirmation is
		// re-validated every tick; a reorg clears it, and a reorg that
		// unconfirms the bridge's PARENT (the genesis chain) falls all
		// the way back to `Processing` to re-confirm the chain.
		let confirmed = match self.confirmed {
			Some(block) if block_still_canonical(ctx, block).await? => Some(block),
			_ => {
				let bridge_parent = bridge.input[0].previous_output.txid;
				if !ctx.check_confirmed(bridge_parent).await {
					warn!(
						"channel exit {}: the bridge's parent {} is unconfirmed; \
						falling back to re-confirm the genesis chain",
						channel_id, bridge_parent,
					);
					return Ok(ExitState::new_processing(tip, ctx.exit_txids.iter().copied()));
				}
				let status = ctx.get_exit_tx_status(&ExitTx {
					txid: self.bridge_txid,
					status: ExitTxStatus::AwaitingCpfpBroadcast,
				}).await?;
				status.confirmed_in().copied()
			},
		};
		let Some(block) = confirmed else {
			// Broadcast/CPFP is the transaction manager's job (the bridge
			// is tracked from initiation); we only wait, hash-bound.
			return Ok(ExitState::ChannelBridge(ExitChannelBridgeState {
				tip_height: tip,
				bridge_txid: self.bridge_txid,
				confirmed: None,
			}));
		};

		// The bridge is on-chain: feed the node its REAL confirmation
		// (idempotent), then obtain the commitment this exit resolves
		// through.
		let (header, tx_index) = header_and_index(ctx, block, self.bridge_txid).await?;
		let driver = channel_driver(ctx)?;
		driver.feed_confirmation(&channel_id, &bridge, header, block.height, tx_index).await
			.map_err(|e| channel_internal(format!("feeding the bridge confirmation: {:#}", e)))?;

		let commitment = driver.obtain_commitment(&channel_id, self.bridge_txid).await
			.map_err(|e| channel_internal(format!("obtaining the commitment: {:#}", e)))?;
		let Some(commitment) = commitment else {
			// The force-close is in flight; its durable capture lands via
			// the event handler — ask again next tick, keeping the
			// hash-bound confirmation.
			return Ok(ExitState::ChannelBridge(ExitChannelBridgeState {
				tip_height: tip,
				bridge_txid: self.bridge_txid,
				confirmed: Some(block),
			}));
		};
		let (commitment_tx, commitment_confirmed) = match commitment {
			ObtainedCommitment::Ours(tx) => (tx, None),
			ObtainedCommitment::Theirs { tx, confirmed } => (tx, Some(confirmed)),
		};
		let commitment_txid = commitment_tx.compute_txid();
		// Track it for broadcast/CPFP (its shared anchor is P2A like the
		// exit chain's).
		ctx.tx_manager.track_exit_tx(commitment_tx.clone()).await?;
		info!(
			"channel exit {}: bridge confirmed at {}; resolving through commitment {}",
			channel_id, block.height, commitment_txid,
		);
		Ok(ExitState::ChannelCommitment(ExitChannelCommitmentState {
			tip_height: tip,
			commitment_txid,
			commitment_tx,
			confirmed: commitment_confirmed,
			sweeps: vec![],
		}))
	}
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl ExitStateProgress for ExitChannelCommitmentState {
	async fn progress(
		mut self,
		ctx: &mut ProgressContext<'_>,
	) -> anyhow::Result<ExitState, ExitProgressError> {
		let tip = ctx.tip_height().await?;
		let payload = channel_payload(ctx)?;
		let channel_id = payload.channel_id.clone();
		let bridge_txid = signed_bridge(payload)?.compute_txid();

		// The commitment's own confirmation, hash-bound. While it is not
		// stably confirmed the WINNING commitment is re-asked every tick
		// — the counterparty's may have confirmed on a new branch — and
		// sweeps derived from a losing commitment are dropped (their
		// inputs no longer exist). A lost confirmation is fed back to the
		// node before anything else.
		let confirmed = match self.confirmed {
			Some(block) if block_still_canonical(ctx, block).await? => Some(block),
			_ => {
				if self.confirmed.is_some() {
					warn!(
						"channel exit {}: commitment {} was reorged",
						channel_id, self.commitment_txid,
					);
					channel_driver(ctx)?
						.feed_unconfirmation(&channel_id, self.commitment_txid).await
						.map_err(|e| channel_internal(format!(
							"feeding the unconfirmation: {:#}", e,
						)))?;
				}
				// Re-select the winner on EVERY unconfirmed tick, not just
				// the reorg transition — the winner can change while this
				// state is parked unconfirmed.
				let winner = channel_driver(ctx)?
					.obtain_commitment(&channel_id, bridge_txid).await
					.map_err(|e| channel_internal(format!(
						"re-obtaining the commitment: {:#}", e,
					)))?;
				if let Some(winner) = winner {
					let (tx, winner_confirmed) = match winner {
						ObtainedCommitment::Ours(tx) => (tx, None),
						ObtainedCommitment::Theirs { tx, confirmed } => (tx, Some(confirmed)),
					};
					let txid = tx.compute_txid();
					if txid != self.commitment_txid {
						// Sweeps of the losing commitment are dropped: the
						// node is told about each (a spent claim would be
						// re-broadcast forever otherwise), and the persisted
						// attempts reset so fresh sweeps rebuild against the
						// winner. Dropping the losing sweeps (the new state
						// starts with none) re-opens their outputs as owed —
						// swept-ness is state-derived, no flag to clear.
						for sweep in &self.sweeps {
							channel_driver(ctx)?
								.feed_unconfirmation(&channel_id, sweep.txid).await
								.map_err(|e| channel_internal(format!(
									"unconfirming a losing sweep: {:#}", e,
								)))?;
						}
						channel_driver(ctx)?.reset_sweep_attempts(&channel_id).await
							.map_err(|e| channel_internal(format!(
								"resetting sweep attempts: {:#}", e,
							)))?;
						// Untrack the losing commitment before tracking the
						// winner, so the manager's refcounts don't leak
						// across repeated winner changes.
						ctx.tx_manager.untrack_vtxo_exits(&[self.commitment_txid]).await;
						ctx.tx_manager.track_exit_tx(tx.clone()).await?;
						return Ok(ExitState::ChannelCommitment(ExitChannelCommitmentState {
							tip_height: tip,
							commitment_txid: txid,
							commitment_tx: tx,
							confirmed: winner_confirmed,
							sweeps: vec![],
						}));
					}
				}
				let status = ctx.get_exit_tx_status(&ExitTx {
					txid: self.commitment_txid,
					status: ExitTxStatus::AwaitingCpfpBroadcast,
				}).await?;
				status.confirmed_in().copied()
			},
		};
		self.confirmed = confirmed;

		if let Some(block) = confirmed {
			// Feed the node the commitment's confirmation (idempotent):
			// LDK derives the sweep timers from it.
			let (header, tx_index) = header_and_index(ctx, block, self.commitment_txid).await?;
			let commitment_tx = self.commitment_tx.clone();
			let driver = channel_driver(ctx)?;
			driver
				.feed_confirmation(&channel_id, &commitment_tx, header, block.height, tx_index)
				.await
				.map_err(|e| channel_internal(format!(
					"feeding the commitment confirmation: {:#}", e,
				)))?;
		}

		// Pump the driver: the channel's active sweep attempts, returned
		// EVERY tick (idempotent — the dedup below makes re-adding free),
		// so nothing has to survive a crash for a sweep to survive one.
		let pumped = channel_driver(ctx)?.pump(&channel_id, tip).await
			.map_err(|e| channel_internal(format!("pumping the channel driver: {:#}", e)))?;
		for item in pumped {
			if !self.sweeps.iter().any(|sweep| sweep.txid == item.txid) {
				self.sweeps.push(ChannelSweepEntry {
					txid: item.txid,
					tx: item.tx,
					kind: item.sweep_kind,
					confirmed: None,
				});
			}
		}

		// Sweep confirmations, hash-bound, with spends fed back to the
		// node — LDK re-broadcasts a spent claim forever otherwise.
		let mut all_confirmed = self.confirmed.is_some();
		let mut sweeps = std::mem::take(&mut self.sweeps);
		for sweep in sweeps.iter_mut() {
			let confirmed = match sweep.confirmed {
				Some(block) if block_still_canonical(ctx, block).await? => Some(block),
				_ => {
					if sweep.confirmed.is_some() {
						// The old confirmation is gone: tell the node before
						// anything reads the fresh status. No swept flag to
						// clear — swept-ness is derived from this state's
						// confirmed sweeps, and this sweep's confirmation is
						// about to be cleared below.
						channel_driver(ctx)?
							.feed_unconfirmation(&channel_id, sweep.txid).await
							.map_err(|e| channel_internal(format!(
								"feeding a sweep unconfirmation: {:#}", e,
							)))?;
					}
					// A sweep pays its own fee (LDK's spender builds it at
					// the target rate) — no anchor, no CPFP: broadcast it
					// directly, idempotently, until it lands.
					let status = ctx.wallet.inner.chain.tx_status(sweep.txid).await
						.map_err(|e| channel_internal(format!(
							"sweep status: {:#}", e,
						)))?;
					match status {
						bitcoin_ext::TxStatus::Confirmed(block) => Some(block),
						_ => {
							if let Err(e) =
								ctx.wallet.inner.chain.broadcast_tx(&sweep.tx).await
							{
								// Immature CSV or missing parent: retried
								// next tick.
								trace!(
									"sweep {} not broadcastable yet: {:#}",
									sweep.txid, e,
								);
							}
							None
						},
					}
				},
			};
			if let Some(block) = confirmed {
				if sweep.confirmed != Some(block) {
					let (header, tx_index) = header_and_index(ctx, block, sweep.txid).await?;
					channel_driver(ctx)?
						.feed_confirmation(
							&channel_id, &sweep.tx, header, block.height, tx_index,
						).await
						.map_err(|e| channel_internal(format!(
							"feeding a sweep confirmation: {:#}", e,
						)))?;
				}
			}
			sweep.confirmed = confirmed;
			all_confirmed &= confirmed.is_some();
		}
		self.sweeps = sweeps;

		// Terminal only when the commitment and every known sweep are
		// confirmed AND nothing is still owed (claim view minus confirmed
		// sweeps) AND the node is healthy — an empty sweep list alone
		// proves nothing, since LDK knows of maturing outputs before any
		// descriptor exists.
		if all_confirmed
			&& channel_terminal_ready(ctx, &channel_id, &self.sweeps).await?
		{
			let commitment_confirmed = self.confirmed.unwrap();
			info!(
				"channel exit {}: commitment {} and {} sweep(s) confirmed; \
				entering the recovering terminal",
				channel_id, self.commitment_txid, self.sweeps.len(),
			);
			return Ok(ExitState::ChannelSwept(ExitChannelSweptState {
				tip_height: tip,
				commitment_txid: self.commitment_txid,
				commitment_tx: self.commitment_tx,
				commitment_confirmed,
				sweeps: self.sweeps,
			}));
		}
		Ok(ExitState::ChannelCommitment(ExitChannelCommitmentState {
			tip_height: tip,
			..self
		}))
	}
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl ExitStateProgress for ExitChannelSweptState {
	async fn progress(
		self,
		ctx: &mut ProgressContext<'_>,
	) -> anyhow::Result<ExitState, ExitProgressError> {
		let tip = ctx.tip_height().await?;

		// A RECOVERING terminal: every confirmation is re-validated each
		// tick, and any reorg demotes back to `ChannelCommitment` —
		// rebuilt entirely from this row's own bytes, never history.
		let mut reorged = !block_still_canonical(ctx, self.commitment_confirmed).await?;
		for sweep in &self.sweeps {
			match sweep.confirmed {
				Some(block) => {
					if !block_still_canonical(ctx, block).await? {
						reorged = true;
					}
				},
				None => reorged = true,
			}
		}
		let payload = channel_payload(ctx)?;
		let channel_id = payload.channel_id.clone();

		if reorged {
			warn!(
				"channel exit: a confirmation under swept channel commitment {} was \
				reorged; demoting to re-confirm",
				self.commitment_txid,
			);
			// Tell the node about every lost confirmation before the
			// demoted state re-derives; dropping each sweep's confirmation
			// (below) is what re-opens its outputs as owed — swept-ness is
			// state-derived, so there is no separate flag to clear. The
			// next commitment tick re-selects the winner from scratch.
			channel_driver(ctx)?
				.feed_unconfirmation(&channel_id, self.commitment_txid).await
				.map_err(|e| channel_internal(format!(
					"unconfirming the demoted commitment: {:#}", e,
				)))?;
			for sweep in &self.sweeps {
				channel_driver(ctx)?
					.feed_unconfirmation(&channel_id, sweep.txid).await
					.map_err(|e| channel_internal(format!(
						"unconfirming a demoted sweep: {:#}", e,
					)))?;
			}
			return Ok(ExitState::ChannelCommitment(ExitChannelCommitmentState {
				tip_height: tip,
				commitment_txid: self.commitment_txid,
				commitment_tx: self.commitment_tx,
				confirmed: None,
				sweeps: self.sweeps.into_iter()
					.map(|sweep| ChannelSweepEntry { confirmed: None, ..sweep })
					.collect(),
			}));
		}

		// The recovering terminal keeps PUMPING: a descriptor persisted
		// after the transition (LDK's event handling is asynchronous — the
		// monitor forgets a balance the moment it emits the event, before
		// the handler persists it), or an abandoned output rates now
		// afford, re-opens the claim view and demotes back to the working
		// state — with the commitment confirmation kept. A not-yet-owed
		// view under an unhealthy node also holds the exit here (never
		// terminalizing) rather than finalizing blind.
		let _ = channel_driver(ctx)?.pump(&channel_id, tip).await
			.map_err(|e| channel_internal(format!("pumping the channel driver: {:#}", e)))?;
		if !channel_terminal_ready(ctx, &channel_id, &self.sweeps).await? {
			info!(
				"channel exit: an owed claim or an unhealthy node holds swept commitment \
				{}; demoting to keep working it",
				self.commitment_txid,
			);
			return Ok(ExitState::ChannelCommitment(ExitChannelCommitmentState {
				tip_height: tip,
				commitment_txid: self.commitment_txid,
				commitment_tx: self.commitment_tx,
				confirmed: Some(self.commitment_confirmed),
				sweeps: self.sweeps,
			}));
		}

		// Finality: everything at least DEEPLY_CONFIRMED deep — then the
		// evidence is retained and the bytes are dropped; a finality-deep
		// state never demotes.
		let deep = |block: bitcoin_ext::BlockRef| {
			tip.saturating_sub(block.height) + 1 >= bitcoin_ext::DEEPLY_CONFIRMED
		};
		let all_deep = deep(self.commitment_confirmed)
			&& self.sweeps.iter().all(|sweep| sweep.confirmed.map(&deep).unwrap_or(false));
		if all_deep {
			info!(
				"channel exit: commitment {} and sweeps are finality-deep; exit complete",
				self.commitment_txid,
			);
			let claimed_sat: u64 = self.sweeps.iter()
				.map(|sweep| sweep.tx.output.iter().map(|o| o.value.to_sat()).sum::<u64>())
				.sum();
			return Ok(ExitState::ChannelClaimed(ExitChannelClaimedState {
				tip_height: tip,
				commitment: (self.commitment_txid, self.commitment_confirmed),
				sweeps: self.sweeps.into_iter()
					.map(|sweep| (sweep.txid, sweep.confirmed.unwrap()))
					.collect(),
				claimed_sat,
			}));
		}
		Ok(ExitState::ChannelSwept(ExitChannelSweptState { tip_height: tip, ..self }))
	}
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl ExitStateProgress for ExitChannelClaimedState {
	async fn progress(
		self,
		_ctx: &mut ProgressContext<'_>,
	) -> anyhow::Result<ExitState, ExitProgressError> {
		// True terminal.
		Ok(ExitState::ChannelClaimed(self))
	}
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl ExitStateProgress for ExitStartState {
	async fn progress(
		self,
		ctx: &mut ProgressContext<'_>,
	) -> anyhow::Result<ExitState, ExitProgressError> {
		let id = ctx.vtxo.id();
		info!("Checking if VTXO can be exited: {}", id);

		if ctx.vtxo.amount() < P2TR_DUST {
			return Err(ExitError::DustLimit { vtxo: ctx.vtxo.amount(), dust: P2TR_DUST }.into());
		}

		info!("Validated VTXO {}, exit process can now begin", id);

		let tip = ctx.wallet.inner.chain.tip().await.unwrap_or(self.tip_height);
		Ok(ExitState::new_processing(tip, ctx.exit_txids.iter().cloned()))
	}
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl ExitStateProgress for ExitProcessingState {
	async fn progress(
		self,
		ctx: &mut ProgressContext<'_>,
	) -> anyhow::Result<ExitState, ExitProgressError> {
		assert_eq!(self.transactions.len(), ctx.exit_txids.len());

		let tip = ctx.tip_height().await?;
		let mut transactions = self.transactions.clone();

		for i in 0..transactions.len() {
			match progress_exit_tx(&transactions[i], ctx).await {
				Ok(status) => transactions[i].status = status,
				Err(e) => {
					// We may need to commit any changes we have
					if self.transactions != transactions {
						let state = ExitState::new_processing_from_transactions(tip, transactions);
						return Err(ExitProgressError {
							state: Some(state),
							error: e,
						});
					}
					return Err(e.into());
				},
			}
		}

		// Report the current status to the user
		let prev_confirmed = count_confirmed(&self.transactions);
		let now_confirmed = count_confirmed(&transactions);
		if now_confirmed == transactions.len() {
			info!("Exit for VTXO ({}) has been fully confirmed, waiting for funds to become \
				spendable...", ctx.vtxo.id(),
			);
			let conf_block = transactions
				.iter()
				.filter_map(|exit| exit.status.confirmed_in())
				.max_by(|a, b| a.height.cmp(&b.height))
				.unwrap();

			// A channel-funding VTXO has NO user-signable unilateral-exit
			// clause — its delay lives on the bridge input's nSequence, so
			// the wait delta comes from the payload (validated against the
			// bridge bytes at initiation) and the clause lookup is skipped.
			let wait_delta = match &ctx.channel {
				Some(channel) => channel.payload.pinned_exit_delta as BlockDelta,
				None => {
					let clause = ctx.wallet.find_signable_clause(ctx.vtxo).await
						.ok_or_else(|| ExitError::ClaimMissingSignableClause {
							vtxo: ctx.vtxo.id(),
						})?;
					clause.sequence().map_or(0, |csv| csv.0) as BlockDelta
				},
			};
			return Ok(ExitState::new_awaiting_delta(tip, *conf_block, wait_delta));
		}
		if now_confirmed != prev_confirmed {
			info!("Exit for VTXO ({}) now has {} confirmed transactions with {} more required.",
				ctx.vtxo.id(), now_confirmed, transactions.len() - now_confirmed,
			);
		} else {
			let prev_broadcast = count_broadcast(&self.transactions);
			let now_broadcast = count_broadcast(&transactions);
			if now_broadcast == transactions.len() {
				info!("Exit for VTXO ({}) has been fully broadcast, waiting for {} transactions \
					to confirm...", ctx.vtxo.id(), transactions.len() - now_confirmed,
				);
			} else if prev_broadcast != now_broadcast {
				let remaining = transactions.len() - now_broadcast;
				if prev_broadcast > now_broadcast {
					warn!("An exit transaction for VTXO ({}) appears to have fallen out of the \
						mempool", ctx.vtxo.id(),
					);
				}
				info!("Exit for VTXO ({}) now has {} broadcast transactions with {} more required.",
					ctx.vtxo.id(), now_broadcast, remaining,
				);
			}
		}

		if self.transactions != transactions {
			debug!("VTXO exit transactions updated: {:?}", transactions);
			Ok(ExitState::new_processing_from_transactions(tip, transactions))
		} else {
			Ok(self.into())
		}
	}
}

async fn progress_exit_tx(
	exit: &ExitTx,
	ctx: &mut ProgressContext<'_>,
) -> anyhow::Result<ExitTxStatus, ExitError> {
	match &exit.status {
		ExitTxStatus::VerifyInputs => {
			debug!("Verifying inputs for exit tx {}", exit.txid);
			let inputs = ctx.get_unique_inputs(exit.txid).await?;
			ctx.check_status_from_inputs(exit, &inputs).await
		},
		ExitTxStatus::AwaitingInputConfirmation { txids } => {
			debug!("Checking if the {} remaining inputs for exit tx {} have confirmed",
				txids.len(), exit.txid,
			);
			ctx.check_status_from_inputs(exit, &txids).await
		}
		ExitTxStatus::AwaitingCpfpBroadcast => {
			// Check whether another party has already broadcast this transaction before
			// we pause and wait for the caller to provide a CPFP via provide_cpfp_tx.
			ctx.get_exit_tx_status(exit).await
		},
		ExitTxStatus::AwaitingConfirmation { child_txid, .. } => {
			let child_status = ctx.tx_manager.get_child_status(exit.txid).await?;
			match child_status {
				None => {
					error!("Exit CPFP tx {} for exit tx {} has disappeared", child_txid, exit.txid);
					Ok(ExitTxStatus::AwaitingCpfpBroadcast)
				},
				Some(ref c) if c.txid != *child_txid => {
					warn!("Exit CPFP tx {} for exit tx {} has been replaced by {}",
						child_txid, exit.txid, c.txid,
					);
					ctx.get_exit_tx_status(exit).await
				},
				Some(ref c) if c.status == TxStatus::NotFound => {
					debug!("Exit CPFP tx {} fell out of mempool, rebroadcasting", child_txid);
					let package = ctx.tx_manager.get_package(exit.txid)?;
					let guard = package.read().await;
					ctx.tx_manager.broadcast_package(&*guard).await?;
					ctx.get_exit_tx_status(exit).await
				},
				Some(_) => {
					ctx.get_exit_tx_status(exit).await
				},
			}
		},
		ExitTxStatus::Confirmed { child_txid, block, .. } => {
			// Handle cases where we might get a block-reorg so our transaction may unconfirm
			let new_status = ctx.get_exit_tx_status(exit).await?;
			match &new_status {
				ExitTxStatus::Confirmed { child_txid: new_txid, block: new_block, .. } => {
					if new_block != block || new_txid != child_txid {
						warn!("Exit transaction {} was confirmed with block {} but it has been \
							replaced by {} in block {}",
							exit.txid, block.hash, new_txid, new_block.hash
						);
					}
				},
				_ => {
					warn!("Exit transaction {} was confirmed at height {} but it's now unconfirmed",
						exit.txid, block.height
					);
				},
			}
			Ok(new_status)
		}
	}
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl ExitStateProgress for ExitAwaitingDeltaState {
	async fn progress(
		self,
		ctx: &mut ProgressContext<'_>,
	) -> anyhow::Result<ExitState, ExitProgressError> {
		let tip = ctx.tip_height().await?;

		// Ensure the exit transaction hasn't disappeared from the mempool due to a reorg
		if !ctx.check_confirmed(ctx.vtxo.point().txid).await {
			error!("Exit for VTXO ({}) is no longer confirmed, verifying all transactions...",
				ctx.vtxo.id(),
			);
			return Ok(ExitState::new_processing(
				tip, ctx.exit_txids.iter().cloned(),
			));
		}

		// Inform the user of any progress
		if tip >= self.claimable_height {
			// A channel exit's delta gates the BRIDGE, not a claim: the
			// exit proceeds by broadcasting it, never through the generic
			// post-delta states.
			if let Some(channel) = &ctx.channel {
				let bridge_txid = signed_bridge(channel.payload)?.compute_txid();
				info!(
					"Channel exit for VTXO ({}) can broadcast its bridge {}",
					ctx.vtxo.id(), bridge_txid,
				);
				return Ok(ExitState::ChannelBridge(ExitChannelBridgeState {
					tip_height: tip,
					bridge_txid,
					confirmed: None,
				}));
			}
			info!("Exit for VTXO ({}) is spendable!", ctx.vtxo.id());
			let spendable_block = ctx.get_block_ref(self.claimable_height).await?;
			Ok(ExitState::new_claimable(tip, spendable_block, None))
		} else {
			info!("Waiting for {} more confirmations until exit for VTXO ({}) is spendable...",
				self.claimable_height - tip, ctx.vtxo.id(),
			);
			Ok(self.into())
		}
	}
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl ExitStateProgress for ExitClaimableState {
	async fn progress(
		self,
		ctx: &mut ProgressContext<'_>,
	) -> anyhow::Result<ExitState, ExitProgressError> {
		let tip = ctx.tip_height().await?;

		// We should verify the current block hasn't been reorganized.
		let spendable_block = ctx.get_block_ref(self.claimable_since.height).await?;
		if spendable_block.hash != self.claimable_since.hash {
			return Ok(ExitState::new_claimable(tip, spendable_block, None));
		}

		// We can avoid scanning the whole chain provided there hasn't been a re-org
		let scan_height = if let Some(block) = &self.last_scanned_block {
			// Double check we haven't had a re-org since the last scan
			if ctx.get_block_ref(block.height).await?.hash == block.hash {
				block.height
			} else {
				self.claimable_since.height
			}
		} else {
			self.claimable_since.height
		};

		// Check if the VTXO exit has been spent
		let point = ctx.vtxo.point();
		let result = ctx.wallet.inner.chain
			.txs_spending_inputs(
				vec![point],
				scan_height,
			).await
			.map_err(|e| ExitError::TransactionRetrievalFailure {
				txid: ctx.vtxo.point().txid, error: e.to_string(),
			})?;

		if let Some((txid, status)) = result.get(&point) {
			match status {
				TxStatus::Confirmed(block) => {
					debug!("Tx {} has successfully claimed VTXO {}", txid, ctx.vtxo.id());
					Ok(ExitState::new_claimed(tip, txid.clone(), *block))
				},
				TxStatus::Mempool => {
					debug!("Tx {} is attempting to claim VTXO {}", txid, ctx.vtxo.id());
					Ok(ExitState::new_claim_in_progress(tip, self.claimable_since, txid.clone()))
				},
				TxStatus::NotFound => unreachable!(),
			}
		} else {
			// Make sure the wallet is aware of the exit
			debug!("VTXO is still spendable: {}", ctx.vtxo.id());
			let tip_block = Some(ctx.get_block_ref(tip).await?);
			Ok(ExitState::new_claimable(tip, self.claimable_since, tip_block))
		}
	}
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl ExitStateProgress for ExitClaimInProgressState {
	async fn progress(
		self,
		ctx: &mut ProgressContext<'_>,
	) -> anyhow::Result<ExitState, ExitProgressError> {
		// Wait for confirmation of the spending transaction
		let tip = ctx.tip_height().await?;
		match ctx.tx_manager.tx_status(self.claim_txid).await? {
			TxStatus::Confirmed(block) => {
				debug!("Tx {} has successfully spent VTXO {}", self.claim_txid, ctx.vtxo.id());
				Ok(ExitState::new_claimed(tip, self.claim_txid, block))
			},
			TxStatus::Mempool => {
				trace!("Still waiting for TX {} to be confirmed", self.claim_txid);
				Ok(self.into())
			},
			TxStatus::NotFound => {
				warn!("TX {} has dropped from the mempool, VTXO {} is spendable again",
					self.claim_txid, ctx.vtxo.id(),
				);
				Ok(ExitState::new_claimable(tip, self.claimable_since, None))
			},
		}
	}
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl ExitStateProgress for ExitClaimedState {
	async fn progress(
		self,
		ctx: &mut ProgressContext<'_>,
	) -> anyhow::Result<ExitState, ExitProgressError> {
		trace!("Exit for VTXO {} is spent!", ctx.vtxo.id());
		Ok(self.into())
	}
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl ExitStateProgress for ExitVtxoAlreadySpentState {
	async fn progress(
		self,
		ctx: &mut ProgressContext<'_>,
	) -> anyhow::Result<ExitState, ExitProgressError> {
		trace!("Exit for VTXO {} cannot proceed: VTXO was already spent.", ctx.vtxo.id());
		Ok(self.into())
	}
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl ExitStateProgress for ExitCanceledState {
	async fn progress(
		self,
		ctx: &mut ProgressContext<'_>,
	) -> anyhow::Result<ExitState, ExitProgressError> {
		trace!("Exit for VTXO {} was canceled; nothing to progress.", ctx.vtxo.id());
		Ok(self.into())
	}
}
