//! Stateful, resumable arkoor send action.
//!
//! Walks an in-flight arkoor payment through a linear state machine. The
//! state is persisted after every transition, so a process crash leaves the
//! action in a well-defined state that the next caller can resume from.
//!
//! The action holds the `"{fingerprint}.arkoor.send"` named lock for the
//! duration of its run, so two callers can never trample each other on the
//! same wallet.

use std::str::FromStr;
use std::time::Duration;

use anyhow::Context;
use bitcoin::Amount;
use bitcoin::bip32::Fingerprint;
use log::{error, info, warn};

use ark::ProtocolEncoding;
use ark::arkoor::ArkoorDestination;
use ark::vtxo::{Full, Vtxo, VtxoId};
use server_rpc::protos;

use crate::arkoor::CosignError;
use crate::lock_manager::LockGuard;
use crate::movement::{MovementDestination, MovementId, MovementStatus};
use crate::movement::update::MovementUpdate;
use crate::subsystem::Subsystem;
use crate::{ArkoorMovement, Wallet, WalletVtxo, VtxoDelivery};

pub const ARKOOR_SEND_LOCK_TIMEOUT: Duration = Duration::from_secs(30);

pub mod state_kind {
	pub const INITIATED: &str = "initiated";
	pub const COSIGNED: &str = "cosigned";
	pub const DELIVERED: &str = "delivered";
	pub const COMPLETED: &str = "completed";
	pub const FAILED: &str = "failed";
}

/// Linear state machine for an in-flight arkoor send.
///
/// Each non-terminal transition is idempotent: re-entering a state on resume
/// replays its work safely. The terminal states (`Completed`, `Failed`) mean
/// the persister has already released the input vtxos in the appropriate
/// direction (spent vs unlocked-back-to-spendable) atomically with the state
/// transition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ArkoorSendState {
	/// Inputs have been locked to this action's movement and the destination
	/// has been validated. No server interactions have happened yet.
	Initiated(ArkoorSendInitiated),
	/// The arkoor package has been cosigned with the server and the change
	/// keypair (if any) has been stored. The signed destination and change
	/// vtxos are checkpointed here so resume never needs to re-cosign.
	Cosigned(ArkoorSendCosigned),
	/// At least one delivery channel has accepted the destination vtxos. The
	/// remaining work is purely local: mark inputs spent and store change.
	Delivered(ArkoorSendDelivered),
	/// Inputs have been spent, change has been stored. The destination vtxos
	/// are retained so a `send_arkoor_payment` call that resumes an already
	/// finished action can return them to the caller.
	Completed(ArkoorSendCompleted),
	/// No path to success. Inputs have been returned to spendable.
	Failed { reason: String },
}

impl ArkoorSendState {
	pub fn kind(&self) -> &'static str {
		match self {
			ArkoorSendState::Initiated(_) => state_kind::INITIATED,
			ArkoorSendState::Cosigned(_) => state_kind::COSIGNED,
			ArkoorSendState::Delivered(_) => state_kind::DELIVERED,
			ArkoorSendState::Completed(_) => state_kind::COMPLETED,
			ArkoorSendState::Failed { .. } => state_kind::FAILED,
		}
	}

	pub fn is_terminal(&self) -> bool {
		matches!(self, ArkoorSendState::Completed(_) | ArkoorSendState::Failed { .. })
	}
}

/// Payload of [`ArkoorSendState::Initiated`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArkoorSendInitiated {
	/// Destination address in its canonical string form. Parsed back into an
	/// [`ark::Address`] when the action runner needs it.
	pub destination: String,
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub amount: Amount,
	pub input_vtxo_ids: Vec<VtxoId>,
	/// VTXO-key derivation index reserved for the change pubkey at action
	/// creation. Persisted so a retry of `step_cosign` re-derives the same
	/// change keypair and produces a byte-identical cosign request, hitting
	/// the server's per-spending-txid idempotency check.
	pub change_key_index: u32,
}

/// Payload of [`ArkoorSendState::Cosigned`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArkoorSendCosigned {
	pub destination: String,
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub amount: Amount,
	pub input_vtxo_ids: Vec<VtxoId>,
	/// Signed destination vtxos. Persisted so resume never re-cosigns.
	#[serde(with = "ark::encode::serde::vec")]
	pub created_vtxos: Vec<Vtxo<Full>>,
	/// Signed change vtxos. Empty when no change was produced.
	#[serde(with = "ark::encode::serde::vec")]
	pub change_vtxos: Vec<Vtxo<Full>>,
}

/// Payload of [`ArkoorSendState::Delivered`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArkoorSendDelivered {
	pub destination: String,
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub amount: Amount,
	pub input_vtxo_ids: Vec<VtxoId>,
	#[serde(with = "ark::encode::serde::vec")]
	pub created_vtxos: Vec<Vtxo<Full>>,
	#[serde(with = "ark::encode::serde::vec")]
	pub change_vtxos: Vec<Vtxo<Full>>,
}

/// Payload of [`ArkoorSendState::Completed`]. The destination vtxos are
/// retained so the wallet can return them to a caller that re-runs
/// `send_arkoor_payment` against an already completed action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArkoorSendCompleted {
	#[serde(with = "ark::encode::serde::vec")]
	pub created_vtxos: Vec<Vtxo<Full>>,
}

/// Runner for the arkoor send action state machine.
///
/// `ArkoorSendAction` is a zero-sized namespace: all real work is associated
/// functions that take a `&Wallet`. Use [`ArkoorSendAction::run`] from a
/// caller that doesn't already hold the lock; use
/// [`ArkoorSendAction::run_with_guard`] from one that does (e.g. inside
/// `Wallet::send_arkoor_payment` which acquires the lock to first decide
/// between creating a new action and resuming a pending one).
pub struct ArkoorSendAction;

impl ArkoorSendAction {
	/// The named-lock key under which exactly one arkoor send may run at a
	/// time for a given wallet.
	pub fn lock_key(fingerprint: Fingerprint) -> String {
		format!("{}.arkoor.send", fingerprint)
	}

	/// Create a new arkoor send action for the given destination and amount,
	/// with the given pre-selected inputs. Atomically locks the inputs to
	/// the newly created movement.
	///
	/// The caller is responsible for having validated the destination and
	/// selected inputs that cover the amount.
	pub(crate) async fn create(
		wallet: &Wallet,
		destination: &ark::Address,
		amount: Amount,
		inputs: Vec<WalletVtxo>,
	) -> anyhow::Result<MovementId> {
		let negative_amount = -amount.to_signed().context("amount out-of-range")?;
		let input_vtxo_ids: Vec<VtxoId> = inputs.iter().map(|v| v.id()).collect();

		// Reserve a change keypair before we touch the server. Storing the
		// pubkey here (rather than after a successful cosign) means a retry
		// of `step_cosign` derives the same keypair via `peek_keypair`, so
		// the second cosign request is byte-identical to the first and the
		// server returns its cached response instead of rejecting it as a
		// conflicting double-spend.
		let (change_keypair, change_key_index) = wallet.peek_next_keypair().await
			.context("failed to derive change keypair for arkoor send")?;
		if destination.policy().user_pubkey() == change_keypair.public_key() {
			bail!("Cannot create arkoor to same address as change");
		}
		wallet.db.store_vtxo_key(change_key_index, change_keypair.public_key()).await
			.context("failed to store arkoor send change keypair")?;

		let movement_id = wallet.movements.new_movement_with_update(
			Subsystem::ARKOOR,
			ArkoorMovement::Send.to_string(),
			MovementUpdate::new()
				.intended_and_effective_balance(negative_amount)
				.consumed_vtxos(&input_vtxo_ids)
				.sent_to([MovementDestination::ark(destination.clone(), amount)])
		).await?;

		let initial = ArkoorSendState::Initiated(ArkoorSendInitiated {
			destination: destination.to_string(),
			amount,
			input_vtxo_ids: input_vtxo_ids.clone(),
			change_key_index,
		});

		wallet.db.create_arkoor_send_action(
			movement_id,
			&destination.to_string(),
			amount,
			&input_vtxo_ids,
			&initial,
		).await.context("failed to persist new arkoor send action")?;

		Ok(movement_id)
	}

	/// Acquire the per-wallet arkoor send lock and run the action through to
	/// completion (or terminal failure).
	pub async fn run(
		wallet: &Wallet,
		movement_id: MovementId,
	) -> anyhow::Result<Vec<Vtxo<Full>>> {
		let guard = wallet.lock_manager.lock(
			&Self::lock_key(wallet.fingerprint()),
			ARKOOR_SEND_LOCK_TIMEOUT,
		).await.context("timed out acquiring arkoor.send lock")?;
		Self::run_with_guard(wallet, movement_id, guard.as_ref()).await
	}

	/// Variant of [`run`] for callers that already hold the
	/// [`Self::lock_key`] lock (e.g. `Wallet::send_arkoor_payment`).
	pub(crate) async fn run_with_guard(
		wallet: &Wallet,
		movement_id: MovementId,
		_guard: &dyn LockGuard,
	) -> anyhow::Result<Vec<Vtxo<Full>>> {
		loop {
			let stored = wallet.db
				.get_arkoor_send_action_by_movement_id(movement_id).await?
				.with_context(|| format!("arkoor send action {} not found", movement_id))?;

			match stored.state {
				ArkoorSendState::Initiated(s) => {
					Self::step_cosign(wallet, movement_id, &s).await?;
				}
				ArkoorSendState::Cosigned(s) => {
					Self::step_deliver(wallet, movement_id, &s).await?;
				}
				ArkoorSendState::Delivered(s) => {
					Self::step_complete(wallet, movement_id, &s).await?;
				}
				ArkoorSendState::Completed(s) => {
					Self::ensure_movement_successful(wallet, movement_id).await?;
					return Ok(s.created_vtxos);
				}
				ArkoorSendState::Failed { reason } => {
					Self::ensure_movement_failed(wallet, movement_id).await?;
					bail!("arkoor send action {} failed: {}", movement_id, reason);
				}
			}
		}
	}

	/// Initiated -> Cosigned. Pulls locked input VTXOs from the DB, runs the
	/// server cosign round-trip via the existing
	/// `create_checkpointed_arkoor_with_vtxos` helper, and durably
	/// checkpoints the signed destination + change vtxos.
	async fn step_cosign(
		wallet: &Wallet,
		movement_id: MovementId,
		initiated: &ArkoorSendInitiated,
	) -> anyhow::Result<()> {
		let destination = ark::Address::from_str(&initiated.destination)
			.context("failed to parse stored arkoor send destination")?;

		// Load the locked inputs back into WalletVtxo form so we can feed
		// them to the cosign helper.
		let mut inputs = Vec::with_capacity(initiated.input_vtxo_ids.len());
		for id in &initiated.input_vtxo_ids {
			let wv = wallet.db.get_wallet_vtxo(*id).await?
				.with_context(|| format!("locked input vtxo {} missing from db", id))?;
			inputs.push(wv);
		}

		let arkoor_dest = ArkoorDestination {
			total_amount: initiated.amount,
			policy: destination.policy().clone(),
		};

		// Re-derive the change keypair from the index we stored at create
		// time. `peek_keypair` errors if the index was never persisted, which
		// would mean the action row exists but its prerequisite key store
		// did not, i.e. the action is unresumable and must be failed.
		let change_keypair = wallet.peek_keypair(initiated.change_key_index).await
			.with_context(|| format!(
				"arkoor send action {}: stored change_key_index {} not in keystore",
				movement_id, initiated.change_key_index,
			))?;

		let arkoor = match wallet.create_checkpointed_arkoor_with_vtxos(
			arkoor_dest, inputs.into_iter(), change_keypair,
		).await {
			Ok(result) => result,
			Err(CosignError::Transient(e)) => {
				// Server state is unknown: the OOR-spend may already be
				// committed under our spending_txid, or the request may
				// never have arrived. Leaving the action at Initiated
				// lets the next caller (maintenance or user) retry with
				// the same change keypair so the server's
				// per-spending-txid idempotency check accepts it.
				return Err(e.context("arkoor cosign transient failure; action remains resumable"));
			}
			Err(rejected @ (CosignError::ServerRejected(_) | CosignError::LocalFatal(_))) => {
				// Same request will never succeed: server-attested
				// rejection or deterministic local failure. Unlock
				// inputs and mark the action Failed.
				let reason = format!("cosign failed: {:#}", rejected);
				wallet.db.fail_arkoor_send_action(movement_id, &reason).await?;
				return Err(anyhow::Error::from(rejected)
					.context("arkoor cosign rejected; action marked failed"));
			}
		};

		let next = ArkoorSendState::Cosigned(ArkoorSendCosigned {
			destination: initiated.destination.clone(),
			amount: initiated.amount,
			input_vtxo_ids: initiated.input_vtxo_ids.clone(),
			created_vtxos: arkoor.created,
			change_vtxos: arkoor.change,
		});
		wallet.db.advance_arkoor_send_action_state(
			movement_id, state_kind::INITIATED, &next,
		).await
	}

	/// Cosigned -> Delivered. Best-effort registers the output chains, then
	/// posts the destination vtxos to every supported delivery channel. If
	/// at least one delivery succeeds, advances to Delivered. If every
	/// supported channel failed, marks the action Failed (unlocking the
	/// inputs).
	async fn step_deliver(
		wallet: &Wallet,
		movement_id: MovementId,
		cosigned: &ArkoorSendCosigned,
	) -> anyhow::Result<()> {
		let destination = ark::Address::from_str(&cosigned.destination)
			.context("failed to parse stored arkoor send destination")?;

		// Best-effort: same semantics as the legacy send.
		let to_register: Vec<&Vtxo<Full>> = cosigned.created_vtxos.iter()
			.chain(cosigned.change_vtxos.iter())
			.collect();
		if let Err(e) = wallet.register_vtxo_transactions_with_server(&to_register).await {
			warn!("Failed to register arkoor output vtxo transactions with server: {:#}", e);
		}

		let (mut srv, _) = wallet.require_server().await?;

		let mut delivered_any = false;
		let mut supported_any = false;
		for delivery in destination.delivery() {
			match delivery {
				VtxoDelivery::ServerMailbox { blinded_id } => {
					supported_any = true;
					let req = protos::mailbox_server::PostArkoorMessageRequest {
						blinded_id: blinded_id.to_vec(),
						vtxos: cosigned.created_vtxos.iter()
							.map(|v| v.serialize().to_vec()).collect(),
					};
					if let Err(e) = srv.mailbox_client.post_arkoor_message(req).await {
						error!("Failed to post arkoor vtxos to destination mailbox: {:#}", e);
					} else {
						delivered_any = true;
					}
				}
				VtxoDelivery::Unknown { delivery_type, data } => {
					info!("Skipping unknown arkoor delivery type {} (data: {} bytes)",
						delivery_type, data.len());
				}
				_ => {
					info!("Skipping unsupported arkoor delivery type: {:?}", delivery);
				}
			}
		}

		if !supported_any {
			let reason = "no supported delivery mechanism in destination address".to_string();
			wallet.db.fail_arkoor_send_action(movement_id, &reason).await?;
			bail!("{}", reason);
		}

		if !delivered_any {
			// Every supported channel was tried and failed. This is
			// transient: leave the action at Cosigned and let the caller
			// retry. We deliberately do NOT mark Failed here because the
			// signed vtxos are still valid and a later retry can deliver
			// them.
			bail!("failed to deliver arkoor vtxos to any destination");
		}

		let next = ArkoorSendState::Delivered(ArkoorSendDelivered {
			destination: cosigned.destination.clone(),
			amount: cosigned.amount,
			input_vtxo_ids: cosigned.input_vtxo_ids.clone(),
			created_vtxos: cosigned.created_vtxos.clone(),
			change_vtxos: cosigned.change_vtxos.clone(),
		});
		wallet.db.advance_arkoor_send_action_state(
			movement_id, state_kind::COSIGNED, &next,
		).await
	}

	/// Delivered -> Completed. Atomic in the persister: marks inputs spent,
	/// stores change vtxos as spendable, and transitions the action state.
	/// This is the only path that ever transitions inputs to Spent, and it
	/// can only be reached after Delivered has been durably persisted.
	async fn step_complete(
		wallet: &Wallet,
		movement_id: MovementId,
		delivered: &ArkoorSendDelivered,
	) -> anyhow::Result<()> {
		wallet.db.complete_arkoor_send_action(movement_id, delivered).await?;

		// Update the movement: include produced change vtxos and mark
		// Successful. Done outside the action's atomic transition since
		// movement-status writes go through the manager (which dispatches
		// notifications). A crash here is recoverable: on resume we will
		// observe state = Completed and re-run `ensure_movement_successful`.
		if !delivered.change_vtxos.is_empty() {
			let change_ids: Vec<VtxoId> = delivered.change_vtxos.iter().map(|v| v.id()).collect();
			wallet.movements.update_movement(
				movement_id,
				MovementUpdate::new().produced_vtxos(&change_ids),
			).await?;
		}
		Self::ensure_movement_successful(wallet, movement_id).await
	}

	async fn ensure_movement_successful(
		wallet: &Wallet,
		movement_id: MovementId,
	) -> anyhow::Result<()> {
		let m = wallet.db.get_movement_by_id(movement_id).await?;
		if m.status != MovementStatus::Successful {
			wallet.movements.finish_movement(movement_id, MovementStatus::Successful).await?;
		}
		Ok(())
	}

	async fn ensure_movement_failed(
		wallet: &Wallet,
		movement_id: MovementId,
	) -> anyhow::Result<()> {
		let m = wallet.db.get_movement_by_id(movement_id).await?;
		if m.status == MovementStatus::Pending {
			wallet.movements.finish_movement(movement_id, MovementStatus::Failed).await?;
		}
		Ok(())
	}
}

impl Wallet {
	pub async fn resume_pending_arkoor_sends(&self) -> anyhow::Result<()> {
		let pending = self.db.get_pending_arkoor_send_actions().await?;
		for action in pending {
			let id = action.movement_id;
			match ArkoorSendAction::run(self, id).await {
				Ok(_) => info!("Resumed arkoor send action {} to completion", id),
				Err(e) => warn!("Arkoor send action {} did not finish: {:#}", id, e),
			}
		}
		Ok(())
	}

	pub async fn pending_arkoor_send_actions(&self)
		-> anyhow::Result<Vec<crate::persist::models::StoredArkoorSendAction>>
	{
		self.db.get_pending_arkoor_send_actions().await
	}
}

#[cfg(test)]
mod test {
	use super::*;

	#[test]
	fn state_kinds_roundtrip_via_serde() {
		let initiated = ArkoorSendState::Initiated(ArkoorSendInitiated {
			destination: "ark1example".to_string(),
			amount: Amount::from_sat(1000),
			input_vtxo_ids: vec![],
			change_key_index: 0,
		});
		assert_eq!(initiated.kind(), state_kind::INITIATED);
		assert!(!initiated.is_terminal());

		let json = serde_json::to_string(&initiated).unwrap();
		let back: ArkoorSendState = serde_json::from_str(&json).unwrap();
		assert_eq!(initiated, back);

		let completed = ArkoorSendState::Completed(ArkoorSendCompleted {
			created_vtxos: vec![],
		});
		assert_eq!(completed.kind(), state_kind::COMPLETED);
		assert!(completed.is_terminal());

		let failed = ArkoorSendState::Failed { reason: "boom".to_string() };
		assert_eq!(failed.kind(), state_kind::FAILED);
		assert!(failed.is_terminal());

		let json = serde_json::to_string(&failed).unwrap();
		let back: ArkoorSendState = serde_json::from_str(&json).unwrap();
		assert_eq!(failed, back);
	}
}
