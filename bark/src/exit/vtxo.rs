//! Unilateral exit tracking and progression for individual VTXOs.
//!
//! This module defines types that track the lifecycle of a single [Vtxo] exit, including its current
//! state, onchain transaction IDs, and a history of prior states for auditing and troubleshooting.
//!
//! The primary type is [ExitVtxo], which provides an async [`ExitVtxo::progress`] method to advance
//! the unilateral exit state machine until completion or until the next step actionable step such
//! as requiring more onchain funds or waiting for a confirmation.
//!
//! See [ExitModel] for persisting the state machine in a database.

use bitcoin::{Amount, Txid};
use log::{debug, trace};

use ark::{Vtxo, VtxoId};
use ark::vtxo::{Bare, Full};
use bitcoin_ext::BlockHeight;

use crate::exit::models::{ExitError, ExitState};
use crate::exit::progress::{ExitStateProgress, ProgressContext, ProgressStep};
use crate::exit::transaction_manager::ExitTransactionManager;
use crate::movement::MovementId;
use crate::persist::BarkPersister;
use crate::persist::models::StoredExit;
use crate::{Wallet, WalletVtxo};

/// Tracks the exit lifecycle for a single [Vtxo].
///
/// An `ExitVtxo` maintains:
/// - the underlying [Vtxo] being exited,
/// - the set of related onchain transaction IDs in topographical order,
/// - the current state [ExitState],
/// - and a history of prior states for debugging and auditing.
///
/// Use [ExitVtxo::progress] to drive the state machine forward. The method is idempotent and will
/// only persist when a logical state transition occurs.
#[derive(Debug, Clone)]
pub struct ExitVtxo {
	vtxo_id: VtxoId,
	amount: Amount,
	state: ExitState,
	history: Vec<ExitState>,
	txids: Option<Vec<Txid>>,
	movement_id: Option<MovementId>,
	/// Present exactly when this exit unrolls a channel-funding VTXO: the
	/// wallet store refuses that policy by design, so every VTXO load
	/// hydrates from this payload instead, and the state machine branches
	/// into the channel tail.
	channel_data: Option<crate::exit::ChannelExitPayload>,
}

impl ExitVtxo {
	/// Create a new instance for the given [VtxoId] with an initial state of [ExitState::Start].
	/// The unilateral exit can't progress until [ExitVtxo::initialize] is called.
	///
	/// # Parameters
	/// - `vtxo`: the [Vtxo] being exited.
	/// - `tip`: current chain tip used to initialize the starting state.
	/// - `movement_id`: the [MovementId] of the pending movement that records this exit.
	pub fn new(vtxo: &Vtxo<Bare>, tip: u32, movement_id: Option<MovementId>) -> Self {
		Self {
			vtxo_id: vtxo.id(),
			amount: vtxo.amount(),
			state: ExitState::new_start(tip),
			history: vec![],
			txids: None,
			movement_id,
			channel_data: None,
		}
	}

	/// Create a new channel exit: the backing VTXO and everything else the
	/// machine needs rides `channel_data` (the wallet store never holds a
	/// channel-funding VTXO).
	pub fn new_channel(
		vtxo: &Vtxo<Full>, tip: u32, movement_id: MovementId,
		channel_data: crate::exit::ChannelExitPayload,
	) -> Self {
		Self {
			vtxo_id: vtxo.id(),
			amount: vtxo.amount(),
			state: ExitState::new_start(tip),
			history: vec![],
			txids: None,
			movement_id: Some(movement_id),
			channel_data: Some(channel_data),
		}
	}

	/// Reconstruct an `ExitVtxo` from its parts. This leaves the instance in an uninitialized
	/// state. Useful when loading a tracked exit from storage.
	///
	/// # Parameters
	/// - `entry`: The persisted data to reconstruct this instance from.
	/// - `vtxo`: The [Vtxo] that this exit is tracking.
	pub fn from_entry(entry: StoredExit, vtxo: &WalletVtxo) -> Self {
		assert_eq!(entry.vtxo_id, vtxo.id());
		ExitVtxo {
			vtxo_id: entry.vtxo_id,
			amount: vtxo.amount(),
			state: entry.state,
			history: entry.history,
			txids: None,
			movement_id: entry.movement_id,
			channel_data: entry.channel_data,
		}
	}

	/// Reconstruct a CHANNEL exit from its stored entry alone — the
	/// backing VTXO lives in the payload, never the wallet store.
	pub fn from_stored_channel(entry: StoredExit) -> anyhow::Result<Self, ExitError> {
		let payload = entry.channel_data.clone().ok_or_else(|| ExitError::InternalError {
			error: format!("exit entry {} carries no channel payload", entry.vtxo_id),
		})?;
		let vtxo = payload_vtxo(entry.vtxo_id, &payload)?;
		Ok(ExitVtxo {
			vtxo_id: entry.vtxo_id,
			amount: vtxo.amount(),
			state: entry.state,
			history: entry.history,
			txids: None,
			movement_id: entry.movement_id,
			channel_data: entry.channel_data,
		})
	}

	/// The channel exit payload, when this exit unrolls a channel.
	pub fn channel_data(&self) -> Option<&crate::exit::ChannelExitPayload> {
		self.channel_data.as_ref()
	}

	/// Returns the ID of the tracked [Vtxo].
	pub fn id(&self) -> VtxoId {
		self.vtxo_id
	}

	/// Returns the amount being exited.
	pub fn amount(&self) -> Amount {
		self.amount
	}

	/// Returns the current state of the unilateral exit.
	pub fn state(&self) -> &ExitState {
		&self.state
	}

	/// Returns the history of the exit machine in the order that states were observed.
	pub fn history(&self) -> &Vec<ExitState> {
		&self.history
	}

	/// Returns the set of exit-related transaction IDs, these may not be broadcast yet. If the
	/// instance is not yet initialized, None will be returned.
	pub fn txids(&self) -> Option<&Vec<Txid>> {
		self.txids.as_ref()
	}

	/// Returns the [MovementId] of the pending movement that records this exit, if any.
	/// Older exits created before movement tracking was wired up may not have an associated
	/// movement here; callers should handle that case gracefully.
	pub fn movement_id(&self) -> Option<MovementId> {
		self.movement_id
	}

	/// True if the exit is currently [ExitState::Claimable] and can be claimed/spent.
	pub fn is_claimable(&self) -> bool {
		matches!(self.state, ExitState::Claimable(..))
	}

	/// True if [ExitVtxo::initialize] has been called and the exit is ready to progress.
	pub fn is_initialized(&self) -> bool {
		self.txids.is_some()
	}

	/// Prepares an [ExitVtxo] for progression by querying the list of transactions required to
	/// process the unilateral exit and adds them to the exit transaction manager.
	pub async fn initialize(
		&mut self,
		tx_manager: &mut ExitTransactionManager,
		persister: &dyn BarkPersister,
	) -> anyhow::Result<(), ExitError> {
		trace!("Initializing VTXO for exit {}", self.vtxo_id);
		if let Some(payload) = self.channel_data.clone() {
			// A channel exit initializes from the payload's SIGNED chain
			// plus the bridge — never `vtxo.transactions()` (the funding
			// VTXO's own view has no bridge). The chain txids drive the
			// generic `Processing` walk; the bridge is tracked for its
			// later broadcast but excluded from that walk — it cannot
			// confirm before the delta elapses.
			use ark::ProtocolEncoding;
			let mut txids = Vec::with_capacity(payload.signed_chain.len());
			for bytes in &payload.signed_chain {
				let vtxo = <ark::Vtxo<ark::vtxo::Full>>::deserialize(bytes)
					.map_err(|e| ExitError::InternalError {
						error: format!("undecodable chain entry in channel payload: {}", e),
					})?;
				for item in vtxo.transactions() {
					let txid = item.tx.compute_txid();
					if !txids.contains(&txid) {
						tx_manager.track_exit_tx(item.tx).await?;
						txids.push(txid);
					}
				}
			}
			let mut bridge: bitcoin::Transaction =
				bitcoin::consensus::encode::deserialize(&payload.bridge_tx)
					.map_err(|e| ExitError::InternalError {
						error: format!("undecodable bridge in channel payload: {}", e),
					})?;
			bridge.input[0].witness.push(&payload.bridge_signature);
			// The bridge is tracked in the manager (so the CPFP loop can
			// bump it during ChannelBridge) but is deliberately NOT added
			// to `txids`: `Start`/`Processing` walk `exit_txids`, and the
			// bridge must not be confirmed/CPFP'd before its CSV delta
			// elapses. Cancellation untracks it explicitly (it is only
			// cancelable pre-bridge, where the commitment does not exist).
			tx_manager.track_exit_tx(bridge).await?;
			// A reloaded channel tail re-tracks its COMMITMENT (a
			// P2A-anchored parent the CPFP loop bumps in ChannelCommitment)
			// — also NOT in `txids`, for the same reason. Sweeps are never
			// tracked: they pay their own fee and broadcast directly.
			match &self.state {
				ExitState::ChannelCommitment(state) => {
					tx_manager.track_exit_tx(state.commitment_tx.clone()).await?;
				},
				ExitState::ChannelSwept(state) => {
					tx_manager.track_exit_tx(state.commitment_tx.clone()).await?;
				},
				_ => {},
			}
			self.txids = Some(txids);
			return Ok(());
		}
		let vtxo = self.get_full_vtxo(persister).await?;
		self.txids = Some(tx_manager.track_vtxo_exits(&vtxo).await?);
		Ok(())
	}

	/// Advances the exit state machine for this [Vtxo].
	///
	/// The method:
	/// - Attempts to transition the unilateral exit state machine.
	/// - Persists only when a logical state change occurs.
	///
	/// Returns:
	/// - `Ok(())` when no more immediate work is required, such as when we're waiting for a
	///   confirmation or when the exit is complete.
	/// - `Err(ExitError)` when an unrecoverable issue occurs, such as requiring more onchain funds
	///   or if an exit transaction fails to broadcast; if the error includes a newer state, it will
	///   be committed before returning.
	///
	pub async fn progress(
		&mut self,
		wallet: &Wallet,
		tx_manager: &mut ExitTransactionManager,
		continue_until_finished: bool,
	) -> anyhow::Result<(), ExitError> {
		if self.txids.is_none() {
			return Err(ExitError::InternalError {
				error: String::from("Unilateral exit not yet initialized"),
			});
		}

		let vtxo = self.get_vtxo(&*wallet.inner.db).await?;
		// A channel exit needs its driver; refusing to progress without
		// one beats progressing wrong (the node may be disabled or
		// stopped — the exit resumes when it is back).
		let channel_driver = match &self.channel_data {
			Some(_) => Some(wallet.channel_exit_driver().map_err(|e| {
				ExitError::InternalError {
					error: format!("channel exit has no driver: {:#}", e),
				}
			})?),
			None => None,
		};
		const MAX_ITERATIONS: usize = 100;
		for _ in 0..MAX_ITERATIONS {
			let mut context = ProgressContext {
				vtxo: &vtxo,
				exit_txids: self.txids.as_ref().unwrap(),
				wallet,
				tx_manager,
				channel: self.channel_data.as_ref().map(|payload| {
					crate::exit::progress::ChannelProgressContext {
						payload,
						driver: channel_driver.as_ref().unwrap().as_ref(),
					}
				}),
			};
			// Attempt to move to the next state, which may or may not generate a new state
			trace!("Progressing VTXO {} at height {}", self.id(), wallet.inner.chain.tip().await.unwrap());
			match self.state.clone().progress(&mut context).await {
				Ok(new_state) => {
					self.update_state_if_newer(new_state, &*wallet.inner.db).await?;
					if !continue_until_finished {
						return Ok(());
					}
					match ProgressStep::from_exit_state(&self.state) {
						ProgressStep::Continue => debug!("VTXO {} can continue", self.id()),
						ProgressStep::Done => return Ok(())
					}
				},
				Err(e) => {
					// We may need to commit a new state before returning an error
					if let Some(new_state) = e.state {
						self.update_state_if_newer(new_state, &*wallet.inner.db).await?;
					}
					return Err(e.error);
				}
			}
		}
		debug_assert!(false, "Exceeded maximum iterations for progressing VTXO {}", self.id());
		Ok(())
	}

	/// Transitions this exit to the terminal-but-resumable [ExitState::Canceled] and persists it.
	///
	/// This only updates the exit's own state and history. The caller
	/// ([crate::exit::Exit::cancel_exit]) is responsible for dropping the exit's transactions from
	/// the transaction manager, finalizing the movement, and removing the exit from active
	/// tracking.
	pub async fn cancel(
		&mut self,
		tip: BlockHeight,
		persister: &dyn BarkPersister,
	) -> anyhow::Result<(), ExitError> {
		self.update_state_if_newer(ExitState::new_canceled(tip), persister).await
	}

	/// The exit machine's ONE VTXO-loading seam (bare form): a channel
	/// exit hydrates from its payload — the wallet store refuses
	/// channel-funding VTXOs by design — and everything else loads from
	/// the store. Every surface of the exit machine routes through this
	/// pair; nothing in the exit code calls the store's VTXO getters
	/// directly.
	pub async fn get_vtxo(&self, persister: &dyn BarkPersister) -> anyhow::Result<WalletVtxo, ExitError> {
		if let Some(payload) = &self.channel_data {
			// A payload-hydrated view: the store never holds this VTXO. The
			// state is a synthetic non-Spent lock (the progress driver's
			// pre-state check must not read it as spent; nothing else may
			// interpret it — channel exits never flip wallet-store state).
			let vtxo = payload_vtxo(self.vtxo_id, payload)?;
			let exit_depth = vtxo.exit_depth();
			let exit_tx_weight = vtxo.transactions()
				.map(|item| item.tx.weight())
				.sum();
			return Ok(WalletVtxo {
				vtxo: vtxo.to_bare(),
				state: crate::vtxo::VtxoState::Locked {
					holder: self.movement_id
						.map(|id| crate::vtxo::VtxoLockHolder::Movement { id }),
				},
				exit_depth,
				exit_tx_weight,
				registered: true,
			});
		}
		persister.get_wallet_vtxo(self.vtxo_id).await
			.map_err(|e| ExitError::InvalidWalletState { error: e.to_string() })?
			.ok_or_else(|| ExitError::InternalError {
				error: format!("VTXO for exit couldn't be found: {}", self.vtxo_id)
			})
	}

	/// Hydrate the underlying [Vtxo] including its full unilateral exit
	/// chain — the full-form half of the loading seam (see
	/// [ExitVtxo::get_vtxo]).
	pub async fn get_full_vtxo(
		&self,
		persister: &dyn BarkPersister,
	) -> anyhow::Result<Vtxo<Full>, ExitError> {
		if let Some(payload) = &self.channel_data {
			return payload_vtxo(self.vtxo_id, payload);
		}
		persister.get_full_vtxo(self.vtxo_id).await
			.map_err(|e| ExitError::InvalidWalletState { error: e.to_string() })?
			.ok_or_else(|| ExitError::InternalError {
				error: format!("VTXO for exit couldn't be found: {}", self.vtxo_id)
			})
	}

	async fn update_state_if_newer(
		&mut self,
		new: ExitState,
		persister: &dyn BarkPersister,
	) -> anyhow::Result<(), ExitError> {
		// We don't want to push a new history item unless the state has changed logically
		if new != self.state {
			self.history.push(self.state.clone());
			self.state = new;
			self.persist(persister).await
		} else {
			Ok(())
		}
	}

	async fn persist(&self, persister: &dyn BarkPersister) -> anyhow::Result<(), ExitError> {
		persister.store_exit_vtxo_entry(&StoredExit::new(self)).await
			.map_err(|e| ExitError::DatabaseVtxoStoreFailure {
				vtxo_id: self.id(), error: e.to_string(),
			})
	}
}

/// Decodes the payload's backing VTXO, pinning its identity to the exit's.
fn payload_vtxo(
	vtxo_id: VtxoId, payload: &crate::exit::ChannelExitPayload,
) -> anyhow::Result<Vtxo<Full>, ExitError> {
	use ark::ProtocolEncoding;
	let vtxo = <Vtxo<Full>>::deserialize(&payload.vtxo)
		.map_err(|e| ExitError::InternalError {
			error: format!("undecodable channel exit payload VTXO: {}", e),
		})?;
	if vtxo.id() != vtxo_id {
		return Err(ExitError::InternalError {
			error: format!(
				"channel exit payload VTXO {} does not match the exit entry {}",
				vtxo.id(), vtxo_id,
			),
		});
	}
	Ok(vtxo)
}
