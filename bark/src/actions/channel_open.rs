//! The channel open wallet action.
//!
//! Opening an Ark channel upgrades exactly one `pubkey` VTXO into a
//! channel-funding VTXO backing a real BOLT channel whose funding output
//! is the bridge transaction's — virtual until someone exits. The action
//! owns the durable lifecycle: LDK establishment against the planned
//! bridge, the upgrade cosign (with the bridge signature verified before
//! the client completes anything), the channel record, registration (the
//! Ark-side point of no return), and the confirmation self-feed that
//! releases readiness.
//!
//! The checkpoint carries the complete deterministic plan: from the
//! identity fields alone the client rebuilds the byte-identical unsigned
//! package — and therefore the same backing VTXO id and bridge txid — on
//! any re-drive. That is what makes the server's same-backing re-cosign
//! carve-out reachable after every crash; only the MuSig2 secret nonces
//! are volatile (fresh per attempt by design).

#[cfg(feature = "channels")]
use anyhow::Context;
use bitcoin::{Amount, ScriptBuf};
use bitcoin::secp256k1::PublicKey;
#[cfg(feature = "channels")]
use log::{info, warn};

use ark::{Vtxo, VtxoId};
#[cfg(feature = "channels")]
use ark::{ProtocolEncoding, VtxoPolicy};
#[cfg(feature = "channels")]
use ark::arkoor::{ArkoorDestination, BridgeCosignRequest, ChannelAuthorization};
#[cfg(feature = "channels")]
use ark::arkoor::package::ArkoorPackageBuilder;
use ark::vtxo::Full;
#[cfg(feature = "channels")]
use bitcoin::hashes::hex::DisplayHex;
#[cfg(feature = "channels")]
use bitcoin::hashes::Hash;

#[cfg(feature = "channels")]
use crate::Wallet;
use crate::actions::WalletActionId;
#[cfg(feature = "channels")]
use crate::actions::{Advance, AdvanceError, WalletAction};
#[cfg(feature = "channels")]
use crate::movement::MovementStatus;
#[cfg(feature = "channels")]
use crate::movement::update::MovementUpdate;
#[cfg(feature = "channels")]
use crate::subsystem::{ChannelMovement, Subsystem};
#[cfg(feature = "channels")]
use crate::vtxo::VtxoStateKind;

/// The synthetic confirmation position band: above LDK's own alias
/// namespace floor, below 2^24 (the tx-index field's width in an SCID).
pub(crate) const SCID_TX_INDEX_FLOOR: u32 = 2_500;
pub(crate) const SCID_TX_INDEX_BOUND: u32 = 1 << 24;

/// An in-flight channel open, persisted as a single checkpoint row and
/// driven across crashes by the executor. The identity fields are the
/// deterministic plan; [`Progress`] is the mutable state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelOpen {
	pub id: WalletActionId,
	/// The stable LDK-side join key, chosen at creation.
	pub user_channel_id: u128,
	/// The single `pubkey` input being upgraded, locked under the action.
	pub input_vtxo_id: VtxoId,
	/// The channel's funding amount; the input's remainder is change.
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub amount: Amount,
	/// The derived change key index, when the input exceeds [Self::amount].
	pub change_key_index: Option<u32>,
	/// Whether the upgrade package routes through a checkpoint hop (every
	/// shape with change does; the exact-amount single-output shape is a
	/// pass-through).
	pub use_checkpoint: bool,
	/// The server's channel node id, pinned at creation.
	pub server_node_id: PublicKey,
	/// Admission values pinned at creation — never re-read from live ark
	/// info for this open.
	pub pinned_max_vtxo_exit_depth: u16,
	pub pinned_claim_slack: u16,

	pub progress: Progress,
}

/// The states of an in-flight channel open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Progress {
	/// LDK establishment, first half: ensure the peer connection and the
	/// pending channel exist, await the negotiated funding script.
	Establishing,
	/// Funding script known (the bridge txid is derivable from the plan +
	/// script): feed LDK the manual funding, await the permanent channel
	/// id.
	Funding {
		#[serde(with = "bitcoin_ext::serde::encodable")]
		funding_script: ScriptBuf,
	},
	/// Channel id assigned (eager re-key: it never changes again): cosign
	/// the upgrade, verify the bridge signature, persist the channel
	/// record — all one re-entrant step ending at the record.
	Cosigning {
		#[serde(with = "bitcoin_ext::serde::encodable")]
		funding_script: ScriptBuf,
		channel_id: [u8; 32],
		/// The funding output's witness script, from `ChannelPending`.
		#[serde(with = "bitcoin_ext::serde::encodable")]
		funding_redeem_script: ScriptBuf,
	},
	/// The record exists (state `cosigned`; the exit story is durable):
	/// register the signed chain — the Ark-side point of no return —
	/// then settle the wallet's own bookkeeping.
	Registering {
		channel_id: [u8; 32],
		movement_id: crate::movement::MovementId,
		#[serde(with = "ark::encode::serde::vec")]
		signed_change_vtxos: Vec<Vtxo<Full>>,
	},
	/// Registered: allocate the synthetic position, self-feed the signed
	/// bridge at the backing VTXO's chain-anchor height, await readiness.
	Feeding {
		channel_id: [u8; 32],
		movement_id: crate::movement::MovementId,
	},
}

/// Stable action id derived from the user channel id, which is unique per
/// open by construction.
pub(crate) fn channel_open_action_id(user_channel_id: u128) -> WalletActionId {
	format!("channel-open.{:032x}", user_channel_id)
}

impl ChannelOpen {
	pub fn id(&self) -> WalletActionId {
		self.id.clone()
	}

	/// The current state's name, for diagnostics and tests.
	pub fn progress_name(&self) -> &'static str {
		match self.progress {
			Progress::Establishing => "Establishing",
			Progress::Funding { .. } => "Funding",
			Progress::Cosigning { .. } => "Cosigning",
			Progress::Registering { .. } => "Registering",
			Progress::Feeding { .. } => "Feeding",
		}
	}
}

#[cfg(feature = "channels")]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl WalletAction for ChannelOpen {
	fn id(&self) -> WalletActionId { ChannelOpen::id(self) }

	async fn advance(self, wallet: &Wallet) -> Result<Advance<Self>, AdvanceError> {
		match self.progress.clone() {
			Progress::Establishing => run_establish(wallet, self).await,
			Progress::Funding { funding_script } => {
				run_funding(wallet, self, funding_script).await
			},
			Progress::Cosigning { funding_script, channel_id, funding_redeem_script } => {
				run_cosign(wallet, self, funding_script, channel_id, funding_redeem_script).await
			},
			Progress::Registering { channel_id, movement_id, signed_change_vtxos } => {
				run_register(wallet, self, channel_id, movement_id, signed_change_vtxos).await
			},
			Progress::Feeding { channel_id, movement_id } => {
				run_feed(wallet, self, channel_id, movement_id).await
			},
		}
	}

	async fn on_rejection(
		self,
		wallet: &Wallet,
		error: AdvanceError,
	) -> anyhow::Result<Advance<Self>> {
		match self.progress {
			// Nothing exists server-side before the cosign: tear the open
			// down cleanly. The LDK-side remnant (funded or not) is closed
			// HERE — the executor removes the checkpoint on Failed, so no
			// later drive would ever revisit it. No movement exists before
			// the cosign step creates one.
			Progress::Establishing | Progress::Funding { .. } => {
				warn!("channel open {} rejected before any server state: {:#}", self.id, error);
				close_open_remnant(wallet, &self).await;
				Ok(Advance::Failed(anyhow::anyhow!("channel open rejected: {:#}", error)))
			},
			// A clean refusal of the cosign leaves no server state either
			// (a refusal is not a cosign); ambiguous outcomes surface as
			// transient errors and retry instead of landing here. The
			// funded LDK remnant is closed and the movement (created just
			// before the RPC) is failed by its action id — a failure to
			// FAIL the movement keeps the checkpoint (error out) so a
			// later drive retries this teardown.
			Progress::Cosigning { .. } => {
				warn!("channel open {} cosign refused: {:#}", self.id, error);
				close_open_remnant(wallet, &self).await;
				let movement_id = wallet.inner.movements.get_or_create_movement_with_action(
					Subsystem::CHANNEL,
					ChannelMovement::Open.to_string(),
					&self.id,
					MovementUpdate::new(),
				).await.context("resolving the channel movement")?;
				wallet.inner.movements
					.finish_movement(movement_id, MovementStatus::Failed).await
					.context("failing the channel movement")?;
				Ok(Advance::Failed(anyhow::anyhow!("channel open cosign refused: {:#}", error)))
			},
			// From the record on, the open can only go forward: the server
			// row is cosigned and the input is committed. Registration and
			// feeding are idempotent; keep re-driving.
			Progress::Registering { .. } | Progress::Feeding { .. } => {
				warn!(
					"channel open {} rejected post-cosign; the open can only complete — \
					re-driving: {:#}",
					self.id, error,
				);
				Ok(Advance::Park { state: self, wake_after: None, error: None })
			},
		}
	}
}

/// Best-effort teardown of the open's LDK-side remnant and establishment
/// capture on terminal failure — the executor removes the checkpoint on
/// `Failed`, so nothing would ever revisit them.
#[cfg(feature = "channels")]
async fn close_open_remnant(wallet: &Wallet, open: &ChannelOpen) {
	let Ok(node) = node(wallet, open) else { return };
	if let Some(details) = node.channel_by_user_id(open.user_channel_id) {
		node.close_remnant(
			&details.channel_id, &open.server_node_id, "channel open failed",
		);
	}
	if let Err(e) = node.store().delete_channel_establishment(open.user_channel_id) {
		warn!("channel open {}: clearing establishment capture failed: {:#}", open.id, e);
	}
}

/// The node handle, or a parked action when channels are not enabled on
/// this wallet instance (the checkpoint outlives configuration).
#[cfg(feature = "channels")]
fn node<'w>(
	wallet: &'w Wallet, open: &ChannelOpen,
) -> Result<&'w std::sync::Arc<crate::channels::ChannelNode>, AdvanceError> {
	wallet.inner.channels.as_ref().ok_or_else(|| {
		AdvanceError::Other(anyhow::anyhow!(
			"channel open {} pending but the channel node is not enabled", open.id,
		))
	})
}

/// Rebuilds the byte-identical unsigned package from the checkpointed
/// plan: the channel-funding destination (the input's own user key) plus
/// the change destination when the plan carries one.
#[cfg(feature = "channels")]
async fn rebuild_plan(
	wallet: &Wallet, open: &ChannelOpen,
) -> anyhow::Result<(
	Vtxo<Full>,
	bitcoin::secp256k1::Keypair,
	ArkoorPackageBuilder<ark::arkoor::state::Initial>,
	Vtxo<Full>,
)> {
	let input = wallet.get_full_vtxo(open.input_vtxo_id).await
		.context("loading the channel open's input")?;
	let input_keypair = wallet.pubkey_keypair(&input.user_pubkey()).await
		.context("loading the input keypair")?
		.map(|(_idx, keypair)| keypair)
		.context("the input's key is not ours")?;

	let mut destinations = vec![ArkoorDestination {
		total_amount: open.amount,
		policy: VtxoPolicy::new_channel_funding(input.user_pubkey()),
	}];
	if let Some(change_index) = open.change_key_index {
		let change_keypair = wallet.peek_keypair(change_index).await
			.context("loading the change keypair")?;
		let change_amount = input.amount().checked_sub(open.amount)
			.context("input smaller than the channel amount")?;
		destinations.push(ArkoorDestination {
			total_amount: change_amount,
			policy: VtxoPolicy::new_pubkey(change_keypair.public_key()),
		});
	}

	let builder = if open.use_checkpoint {
		ArkoorPackageBuilder::new_with_checkpoints(
			[input.clone()], destinations, ChannelAuthorization::UpgradeOutput,
		)?
	} else {
		ArkoorPackageBuilder::new_without_checkpoints(
			[input.clone()], destinations, ChannelAuthorization::UpgradeOutput,
		)?
	};
	let channel_vtxo = builder.build_unsigned_vtxos()
		.find(|v| matches!(v.policy(), VtxoPolicy::ChannelFunding(..)))
		.context("the package carries no channel-funding destination")?;
	Ok((input, input_keypair, builder, channel_vtxo))
}

/// Builds the (unsigned) bridge over the planned channel VTXO paying the
/// negotiated funding script: one input (the channel VTXO's point, with
/// its exit delta as the relative locktime), the funding output, and the
/// shared fee anchor.
#[cfg(feature = "channels")]
fn build_bridge(channel_vtxo: &Vtxo<Full>, funding_script: &ScriptBuf) -> bitcoin::Transaction {
	bitcoin::Transaction {
		version: bitcoin::transaction::Version(3),
		lock_time: bitcoin::absolute::LockTime::ZERO,
		input: vec![bitcoin::TxIn {
			previous_output: channel_vtxo.point(),
			script_sig: bitcoin::ScriptBuf::new(),
			sequence: bitcoin::Sequence::from_height(channel_vtxo.exit_delta()),
			witness: bitcoin::Witness::new(),
		}],
		output: vec![
			bitcoin::TxOut {
				value: channel_vtxo.amount(),
				script_pubkey: funding_script.clone(),
			},
			bitcoin_ext::fee::fee_anchor(),
		],
	}
}

/// The adopt path shared by re-entry: the durable establishment capture
/// (written before `ChannelPending` was acknowledged) is validated
/// against BOTH the deterministic plan and the live manager state, and
/// on a full match the open proceeds straight to the cosign with the
/// permanent channel id. Anything else is a stale capture — from a
/// closed or superseded attempt — and is retired together with whatever
/// channel currently exists, re-establishing from the plan.
///
/// The binding is deliberately three-way: the capture's redeem script
/// alone would be self-consistent (the bridge is BUILT from it), so the
/// capture must also name the manager's live channel (same permanent id,
/// same funding outpoint) and, when the checkpoint pinned the negotiated
/// funding script, hash to exactly that script.
#[cfg(feature = "channels")]
async fn adopt_established_channel(
	wallet: &Wallet, open: &ChannelOpen,
	establishment: crate::channels::persist::ChannelEstablishment,
	checkpointed_funding_script: Option<&ScriptBuf>,
) -> Result<Advance<ChannelOpen>, AdvanceError> {
	let node = node(wallet, open)?;

	// The establishment capture supersedes the parked funding payload:
	// the channel is funded, the payload is spent. Idempotent discard.
	node.discard_pending_funding(open.user_channel_id);

	let stale = |reason: &str| -> Result<Advance<ChannelOpen>, AdvanceError> {
		warn!(
			"channel open {}: establishment capture for channel {} is stale ({}); \
			retiring it and re-establishing",
			open.id, establishment.channel_id, reason,
		);
		if let Some(details) = node.channel_by_user_id(open.user_channel_id) {
			node.close_remnant(
				&details.channel_id, &open.server_node_id,
				"channel open superseded this establishment",
			);
		}
		node.store().delete_channel_establishment(open.user_channel_id)
			.context("clearing the stale establishment capture")?;
		Ok(Advance::Next(ChannelOpen {
			progress: Progress::Establishing, ..open.clone()
		}))
	};

	// A manually funded channel always carries its redeem script; a
	// capture without one cannot complete the record and is not
	// adoptable.
	let Some(redeem_bytes) = establishment.funding_redeem_script.clone() else {
		return stale("no funding redeem script");
	};
	let funding_redeem_script = ScriptBuf::from(redeem_bytes);
	let funding_script = funding_redeem_script.to_p2wsh();

	// When the checkpoint pinned the negotiated script (the Funding
	// state), the capture must hash to exactly it.
	if let Some(pinned) = checkpointed_funding_script {
		if funding_script != *pinned {
			return stale("redeem script does not hash to the negotiated funding script");
		}
	}

	// The plan fixes the bridge; the captured channel must fund exactly
	// the planned outpoint.
	let (.., channel_vtxo) = rebuild_plan(wallet, open).await?;
	let bridge_txid = build_bridge(&channel_vtxo, &funding_script).compute_txid();
	if establishment.funding_txid != bridge_txid || establishment.funding_vout != 0 {
		return stale("funds a different outpoint than the plan's bridge");
	}

	// The capture must name the LIVE channel: same permanent id, same
	// funding outpoint in the reloaded manager. A capture whose channel
	// is gone (closed, superseded) must never be adopted — the server's
	// row for it is gone too, and cosigning against it only burns the
	// attempt on a refusal.
	let Some(details) = node.channel_by_user_id(open.user_channel_id) else {
		return stale("the manager knows no channel for this open");
	};
	let live_chan_hex = details.channel_id.0.as_hex().to_string();
	if live_chan_hex != establishment.channel_id {
		return stale("the manager's live channel has a different id");
	}
	match details.funding_txo {
		Some(txo) if txo.txid == establishment.funding_txid
			&& txo.index as u32 == establishment.funding_vout => {},
		_ => return stale("the live channel funds a different outpoint"),
	}

	let channel_id: [u8; 32] = {
		let decoded = <Vec<u8> as bitcoin::hashes::hex::FromHex>::from_hex(
			&establishment.channel_id,
		).ok().filter(|b| b.len() == 32)
			.context("corrupt channel id in the establishment capture")?;
		let mut bytes = [0u8; 32];
		bytes.copy_from_slice(&decoded);
		bytes
	};
	Ok(Advance::Next(ChannelOpen {
		progress: Progress::Cosigning {
			funding_script,
			channel_id,
			funding_redeem_script,
		},
		..open.clone()
	}))
}

/// `Establishing`: inspect-before-acting, then drive the LDK side until
/// the negotiated funding script exists.
#[cfg(feature = "channels")]
async fn run_establish(
	wallet: &Wallet, open: ChannelOpen,
) -> Result<Advance<ChannelOpen>, AdvanceError> {
	let node = node(wallet, &open)?;
	let (_srv, ark_info) = wallet.require_server().await?;
	node.ensure_peer_connected(open.server_node_id, &ark_info.channel_addresses).await
		.context("connecting to the server's channel node")?;

	// A durable establishment capture means ChannelPending already
	// happened for this open (whatever the checkpoint says): adopt it.
	if let Some(establishment) =
		node.store().get_channel_establishment(open.user_channel_id)
			.context("loading the establishment capture")?
	{
		return adopt_established_channel(wallet, &open, establishment, None).await;
	}

	// Inspect before acting — never blind-retry (§4 crash semantics).
	if let Some(details) = node.channel_by_user_id(open.user_channel_id) {
		if details.funding_txo.is_some() {
			// Funded but no establishment capture yet: the ChannelPending
			// event is queued behind the handler (it is persisted-before-
			// ack and events are redelivered until acknowledged, so it
			// WILL land). Wait for it.
			return Ok(park_establish(open));
		}
		// Pre-funding: a same-process open may still be waiting on its
		// funding event; consume it when it arrives — but only the event
		// of the LATEST attempt (matched by temporary channel id): a late
		// event from a closed earlier attempt is discarded, never fed to
		// a fresh channel. A pre-funding channel from a PREVIOUS run is a
		// remnant whose event is gone for good — close it and let the
		// next drive start fresh.
		let created = node.created_this_run(open.user_channel_id);
		if let Some(pending) = node.pending_funding(open.user_channel_id) {
			if created == Some(pending.temporary_channel_id) {
				return accept_funding_event(node, &open, pending);
			}
			warn!(
				"channel open {}: discarding a funding event for superseded attempt {}",
				open.id, pending.temporary_channel_id,
			);
			node.discard_pending_funding(open.user_channel_id);
			return Ok(park_establish(open));
		}
		if created.is_none() {
			warn!(
				"channel open {}: pre-funding remnant {} from a previous run; \
				closing it and starting a fresh attempt",
				open.id, details.channel_id,
			);
			node.close_remnant(
				&details.channel_id, &open.server_node_id,
				"channel open lost its establishment context",
			);
		}
		return Ok(park_establish(open));
	}

	// No channel: consume a parked funding event if the channel raced to
	// completion... it cannot have (no channel, no event) — create one.
	node.create_channel(open.server_node_id, open.amount, open.user_channel_id)
		.context("creating the channel")?;
	Ok(park_establish(open))
}

#[cfg(feature = "channels")]
fn park_establish(open: ChannelOpen) -> Advance<ChannelOpen> {
	Advance::Park {
		state: ChannelOpen { progress: Progress::Establishing, ..open },
		wake_after: Some(std::time::Duration::from_millis(500)),
		error: None,
	}
}

/// Validates the negotiated funding script's shape and advances to the
/// funding state. The payload is only peeked (never consumed), so both a
/// deterministic refusal and a re-drive of the same step re-derive the
/// identical outcome; the funding state discards it once LDK holds the
/// funding.
#[cfg(feature = "channels")]
fn accept_funding_event(
	node: &std::sync::Arc<crate::channels::ChannelNode>, open: &ChannelOpen,
	pending: crate::channels::PendingFunding,
) -> Result<Advance<ChannelOpen>, AdvanceError> {
	let refusal = if pending.counterparty_node_id != open.server_node_id {
		Some(anyhow::anyhow!(
			"funding event names counterparty {} (expected {})",
			pending.counterparty_node_id, open.server_node_id,
		))
	} else if pending.value != open.amount {
		Some(anyhow::anyhow!(
			"funding event value {} (expected {})", pending.value, open.amount,
		))
	} else if !pending.output_script.is_p2wsh() {
		// The negotiated funding script must be the P2WSH form the
		// bridge pays; anything else cannot be the designated type.
		Some(anyhow::anyhow!("negotiated funding script is not P2WSH"))
	} else {
		None
	};
	if let Some(refusal) = refusal {
		return Err(AdvanceError::Other(refusal));
	}
	Ok(Advance::Next(ChannelOpen {
		progress: Progress::Funding { funding_script: pending.output_script },
		..open.clone()
	}))
}

/// `Funding`: hand LDK the manual funding at the planned bridge outpoint,
/// await the permanent channel id (eager re-key), verify the monitor.
#[cfg(feature = "channels")]
async fn run_funding(
	wallet: &Wallet, open: ChannelOpen, funding_script: ScriptBuf,
) -> Result<Advance<ChannelOpen>, AdvanceError> {
	let node = node(wallet, &open)?;

	// ChannelPending's durable capture is the authority for "the
	// permanent channel id exists"; it is written before the event is
	// acknowledged and the event is redelivered until then.
	if let Some(establishment) =
		node.store().get_channel_establishment(open.user_channel_id)
			.context("loading the establishment capture")?
	{
		// The adopt validates against the plan, the live manager state,
		// AND the checkpointed negotiated script; the monitor check
		// belongs to the cosign step, which re-verifies it.
		return adopt_established_channel(
			wallet, &open, establishment, Some(&funding_script),
		).await;
	}

	let (.., channel_vtxo) = rebuild_plan(wallet, &open).await?;
	let bridge_txid = build_bridge(&channel_vtxo, &funding_script).compute_txid();

	let Some(details) = node.channel_by_user_id(open.user_channel_id) else {
		// The pre-funding channel did not survive (a crash landed here):
		// start a fresh establishment; the plan is deterministic, so the
		// re-negotiated channel funds the same bridge input.
		warn!(
			"channel open {}: pending channel vanished before funding; re-establishing",
			open.id,
		);
		return Ok(Advance::Next(ChannelOpen {
			progress: Progress::Establishing, ..open
		}));
	};

	if details.funding_txo.is_some() {
		// Funded, capture pending: wait for the handler (see above).
		return Ok(Advance::Park {
			state: ChannelOpen { progress: Progress::Funding { funding_script }, ..open },
			wake_after: Some(std::time::Duration::from_millis(500)),
			error: None,
		});
	}

	// Still pre-funding: hand LDK the manual funding — but only to the
	// channel this process created for the checkpointed negotiation (the
	// script in this state came from ITS funding event). A different
	// pre-funding channel means the attempt was superseded: close it and
	// re-establish rather than bind a fresh channel to a stale script.
	let temporary_channel_id = details.channel_id;
	if node.created_this_run(open.user_channel_id) != Some(temporary_channel_id) {
		warn!(
			"channel open {}: pre-funding channel {} does not match this attempt; \
			closing it and re-establishing",
			open.id, temporary_channel_id,
		);
		node.close_remnant(
			&temporary_channel_id, &open.server_node_id,
			"channel open superseded this attempt",
		);
		return Ok(Advance::Next(ChannelOpen {
			progress: Progress::Establishing, ..open
		}));
	}
	if let Err(e) = node.funding_transaction_generated(
		temporary_channel_id, open.server_node_id, bridge_txid,
	) {
		warn!("channel open {}: manual funding not accepted (retrying): {:#}", open.id, e);
	}
	Ok(Advance::Park {
		state: ChannelOpen { progress: Progress::Funding { funding_script }, ..open },
		wake_after: Some(std::time::Duration::from_millis(500)),
		error: None,
	})
}

/// `Cosigning`: one re-entrant step from the plan to the durable record —
/// rebuild the package, cosign with fresh nonces, verify the bridge
/// signature BEFORE completing anything, persist the record.
#[cfg(feature = "channels")]
async fn run_cosign(
	wallet: &Wallet, open: ChannelOpen, funding_script: ScriptBuf, channel_id: [u8; 32],
	funding_redeem_script: ScriptBuf,
) -> Result<Advance<ChannelOpen>, AdvanceError> {
	let node = node(wallet, &open)?;
	let (input, input_keypair, builder, channel_vtxo) = rebuild_plan(wallet, &open).await?;
	let bridge = build_bridge(&channel_vtxo, &funding_script);
	let bridge_txid = bridge.compute_txid();

	// The channel monitor must exist and watch the planned bridge before
	// the client signs anything over it.
	let ldk_channel_id = lightning::ln::types::ChannelId(channel_id);
	let monitor_ok = node.monitor_watches(&ldk_channel_id, bridge_txid);
	if !monitor_ok {
		return Err(AdvanceError::Other(anyhow::anyhow!(
			"no channel monitor watching the bridge funding {}:0", bridge_txid,
		)));
	}

	// The movement is born before the request — an attempt that gets
	// refused fails it; get_or_create keeps re-drives on the same row.
	// The balance delta is the CHANNEL amount: the change comes back as
	// an ordinary VTXO at registration.
	let neg_amount = -open.amount.to_signed().context("amount out-of-range")?;
	let movement_update = MovementUpdate::new()
		.intended_and_effective_balance(neg_amount)
		.consumed_vtxos(&[input.clone()]);
	let movement_id = wallet.inner.movements.get_or_create_movement_with_action(
		Subsystem::CHANNEL,
		ChannelMovement::Open.to_string(),
		&open.id,
		movement_update,
	).await.context("creating the channel movement")?;

	// Fresh MuSig2 nonces per attempt — the secret halves live only in
	// this step; a crash re-runs the whole step and the server's
	// same-backing carve-out re-cosigns.
	let builder = builder.generate_user_nonces(&[input_keypair])
		.context("generating cosign nonces")?;
	let (bridge_sec_nonce, bridge_pub_nonce) = ark::musig::nonce_pair(&input_keypair);
	let mut request = builder.cosign_request();
	request.requests[0].bridge = Some(BridgeCosignRequest {
		channel_id,
		pub_nonce: bridge_pub_nonce.clone(),
	});

	let (mut srv, ark_info) = wallet.require_server().await?;
	let response = srv.client
		.request_arkoor_cosign(server_rpc::protos::ArkoorPackageCosignRequest::from(request))
		.await
		.map_err(AdvanceError::Server)?
		.into_inner();
	let response = ark::arkoor::package::ArkoorPackageCosignResponse::try_from(response)
		.context("undecodable cosign response")?;

	// Verify-before-complete: the aggregated bridge signature must verify
	// before the client's own cosign — completing without a valid bridge
	// would mint a channel-funding VTXO with no unilateral exit.
	let bridge_response = response.responses.get(0)
		.and_then(|r| r.bridge.clone())
		.context("cosign response carries no bridge cosign")?;
	let sighash = ark::channel::bridge_sighash(&bridge, bitcoin::TxOut {
		value: channel_vtxo.amount(),
		script_pubkey: channel_vtxo.output_script_pubkey(),
	});
	let bridge_signature = ark::channel::finish_bridge_cosign(
		&input_keypair,
		bridge_sec_nonce,
		&bridge_pub_nonce,
		ark_info.server_pubkey,
		&bridge_response.pub_nonce,
		&bridge_response.partial_sig,
		channel_vtxo.output_taproot().tap_tweak(),
		sighash,
	).context("the bridge cosign does not verify")?;

	// Complete the user side; the signed backing VTXO and change are the
	// registration payload.
	let signed = builder.user_cosign(&[input_keypair], response)
		.context("completing the upgrade cosign")?
		.build_signed_vtxos();
	let signed_backing = signed.iter()
		.find(|v| matches!(v.policy(), VtxoPolicy::ChannelFunding(..)))
		.context("the signed package carries no channel-funding VTXO")?
		.clone();
	let signed_change: Vec<Vtxo<Full>> = signed.into_iter()
		.filter(|v| !matches!(v.policy(), VtxoPolicy::ChannelFunding(..)))
		.collect();

	// The record is the exit story; durable BEFORE registration.
	let record = crate::channels::persist::ChannelRecord {
		channel_id: channel_id[..].as_hex().to_string(),
		user_channel_id: open.user_channel_id,
		counterparty_node_id: open.server_node_id.to_string(),
		backing_vtxo_id: signed_backing.id(),
		backing_vtxo: signed_backing.serialize().to_vec(),
		bridge_tx: bitcoin::consensus::encode::serialize(&bridge),
		bridge_signature: bridge_signature.as_ref().to_vec(),
		funding_txid: bridge_txid,
		funding_vout: ark::channel::BRIDGE_FUNDING_VOUT,
		funding_redeem_script: funding_redeem_script.to_bytes(),
		pinned_exit_delta: input.exit_delta(),
		pinned_max_vtxo_exit_depth: open.pinned_max_vtxo_exit_depth,
		expiry_height: input.expiry_height(),
		scid: None,
		state: crate::channels::persist::ChannelRecordState::Cosigned,
		confirmation_fed: false,
		close_observed: false,
		close_reason: None,
	};
	node.store().create_channel_record(&record)
		.context("persisting the channel record")?;
	// The establishment capture is consumed into the record; failing to
	// clear it is harmless (the adopt path re-validates and lands here
	// again).
	if let Err(e) = node.store().delete_channel_establishment(open.user_channel_id) {
		warn!("channel open {}: clearing establishment capture failed: {:#}", open.id, e);
	}
	info!(
		"channel open {}: cosigned; channel {} backed by {} (bridge {})",
		open.id, record.channel_id, record.backing_vtxo_id, bridge_txid,
	);

	Ok(Advance::Next(ChannelOpen {
		progress: Progress::Registering {
			channel_id, movement_id, signed_change_vtxos: signed_change,
		},
		..open
	}))
}

/// `Registering`: upload the signed chain (the Ark-side point of no
/// return; idempotent server-side), then settle the wallet bookkeeping.
#[cfg(feature = "channels")]
async fn run_register(
	wallet: &Wallet, open: ChannelOpen, channel_id: [u8; 32],
	movement_id: crate::movement::MovementId, signed_change_vtxos: Vec<Vtxo<Full>>,
) -> Result<Advance<ChannelOpen>, AdvanceError> {
	let node = node(wallet, &open)?;
	let chan_hex = channel_id[..].as_hex().to_string();
	let record = node.store().get_channel_record(&chan_hex)
		.context("loading the channel record")?
		.context("channel record vanished before registration")?;

	let mut payload: Vec<Vec<u8>> = vec![record.backing_vtxo.clone()];
	payload.extend(signed_change_vtxos.iter().map(|v| v.serialize().to_vec()));

	let (mut srv, _) = wallet.require_server().await?;
	srv.client
		.register_vtxo_transactions(server_rpc::protos::RegisterVtxoTransactionsRequest {
			vtxos: payload,
		})
		.await
		.map_err(AdvanceError::Server)?;

	node.store().set_channel_record_state(
		&chan_hex,
		&[crate::channels::persist::ChannelRecordState::Cosigned],
		crate::channels::persist::ChannelRecordState::Registered,
	).context("marking the channel registered")?;

	// The input is spent; change enters the wallet through the ordinary
	// path. The channel-funding VTXO itself deliberately never enters
	// store_vtxos (which refuses its policy by design) — the record is
	// its only home.
	wallet.inner.db.update_vtxo_state_checked(
		open.input_vtxo_id,
		crate::vtxo::VtxoState::Spent,
		&[VtxoStateKind::Locked],
	).await.context("marking the input spent")?;
	if !signed_change_vtxos.is_empty() {
		wallet.store_vtxos(&signed_change_vtxos, &crate::vtxo::VtxoState::Spendable).await
			.context("storing the change VTXOs")?;
	}

	Ok(Advance::Next(ChannelOpen {
		progress: Progress::Feeding { channel_id, movement_id },
		..open
	}))
}

/// `Feeding`: allocate the synthetic position, self-feed the signed
/// bridge at the backing VTXO's chain-anchor height, await readiness.
#[cfg(feature = "channels")]
async fn run_feed(
	wallet: &Wallet, open: ChannelOpen, channel_id: [u8; 32],
	movement_id: crate::movement::MovementId,
) -> Result<Advance<ChannelOpen>, AdvanceError> {
	let node = node(wallet, &open)?;
	let chan_hex = channel_id[..].as_hex().to_string();
	let record = node.store().get_channel_record(&chan_hex)
		.context("loading the channel record")?
		.context("channel record vanished before the feed")?;

	// Readiness first: level-triggered, so a re-drive after the feed only
	// polls.
	if let Some(details) = node.channel_by_user_id(open.user_channel_id) {
		if details.is_channel_ready {
			node.store().set_channel_record_state(
				&chan_hex,
				&[crate::channels::persist::ChannelRecordState::Registered],
				crate::channels::persist::ChannelRecordState::Ready,
			).context("marking the channel ready")?;
			// A failed finish keeps the checkpoint (error out): the next
			// drive re-runs this idempotent block and retries it.
			wallet.inner.movements
				.finish_movement(movement_id, MovementStatus::Successful).await
				.context("finishing the channel movement")?;
			info!("channel open {}: channel {} is ready", open.id, chan_hex);
			return Ok(Advance::Done);
		}
	}

	// Level-triggered: re-feed on every pass until readiness — the fed
	// marker is bookkeeping, never authority; a crash between the feed
	// and the driver's manager persist leaves the reloaded node unfed,
	// and same-position re-feeds are idempotent. The same helper backs
	// the daemon's reconciliation for channels whose ACTION is already
	// gone (a crash after Done but before the manager persist).
	wallet.feed_channel_confirmation(&record).await?;

	Ok(Advance::Park {
		state: ChannelOpen {
			progress: Progress::Feeding { channel_id, movement_id }, ..open
		},
		wake_after: Some(std::time::Duration::from_millis(500)),
		error: None,
	})
}
