//! Event handling for the channel node.
//!
//! Opens are now admitted — through the durable open state machine: a row
//! is born (keyed by the temporary channel id) BEFORE the accept call, so
//! no accepted channel can exist without its record, and LDK's
//! `ChannelPending` promotes it with the funding ingredients its events
//! split across two messages. A pending channel whose events contradict
//! the recorded state force-closes; it never replays — `ReplayEvent`
//! re-delivers with the whole queue blocked behind it, so replay is
//! reserved for transient *server-local* failures (a database blip on a
//! promotion), never for peer-controlled input.
//!
//! Payments stay refused in stage 1: the server cannot force-close early
//! to defend a preimage-vs-timeout race (it never initiates a bridge
//! unroll — that part is permanent, WD-16), so here it must never hold a
//! preimage under deadline. Every `PaymentClaimable` is failed back on
//! sight. The later payment-safe layer (part 4) lifts the refusal with
//! stage-2 mechanisms that do not need server unroll, not by relaxing
//! WD-16.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use bitcoin::hashes::hex::DisplayHex;

use lightning::events::{Event, InboundChannelFunds, ReplayEvent};
use lightning::ln::types::ChannelId;
use lightning::util::errors::APIError;
use lightning::util::ser::Writeable;

use bark_channels::config::is_designated_channel_type;
use bark_channels::node::ChannelManager;

use crate::database::channels::{ChannelOpeningAdmission, ChannelPromotion};
use crate::database::Db;

/// How many not-yet-cosigned opens one peer may hold. An `opening` or
/// `awaiting_upgrade` channel parks LDK and database state before any
/// cosign exists, so the count is bounded and stale ones are reaped.
pub(super) const MAX_PENDING_OPENS_PER_PEER: i64 = 4;

/// The global half of the pending-open bound. An open request costs the
/// requester nothing (no on-chain funds, no fee — the client's value only
/// arrives at the upgrade cosign) while node identities are free to mint,
/// so the per-peer bound alone leaves total pending LDK state unbounded.
/// A deliberate trade-off rides this cap: an attacker who fills it blocks
/// NEW opens (for up to the reap age) but nothing else — existing
/// channels and every ordinary VTXO operation (refresh, send, offboard)
/// are untouched. The cleaner long-term shape is proof-carrying opens
/// (the `ln_receive_anti_dos` pattern: prove an owned VTXO or present a
/// token), but the open request arrives over the BOLT peer transport,
/// which has no field to carry one — that redesign belongs to the
/// payments-era work.
pub(super) const MAX_PENDING_OPENS_TOTAL: i64 = 64;

pub(super) fn make_event_handler(
	channel_manager: Arc<ChannelManager>, db: Db,
) -> impl Fn(Event) -> Pin<Box<dyn Future<Output = Result<(), ReplayEvent>> + Send>>
	+ Send + Sync + use<>
{
	move |event| {
		let channel_manager = channel_manager.clone();
		let db = db.clone();
		Box::pin(async move { handle_event(&channel_manager, &db, event).await })
	}
}

async fn handle_event(
	channel_manager: &ChannelManager, db: &Db, event: Event,
) -> Result<(), ReplayEvent> {
	match event {
		Event::OpenChannelRequest {
			temporary_channel_id, counterparty_node_id, funding_satoshis,
			channel_negotiation_type, channel_type, is_announced, params: _,
		} => {
			let refuse = |reason: &str| {
				tracing::warn!(
					"refusing inbound channel open {} from {}: {}",
					temporary_channel_id, counterparty_node_id, reason,
				);
				let _ = channel_manager.force_close_broadcasting_latest_txn(
					&temporary_channel_id,
					&counterparty_node_id,
					format!("channel open refused: {}", reason),
				);
			};

			// The server-side halves of the open-time checks that live on
			// the BOLT layer; the Ark-side admission happens at the cosign.
			if is_announced {
				refuse("announced channels are never accepted");
				return Ok(());
			}
			if !is_designated_channel_type(&channel_type) {
				refuse("not the designated channel type");
				return Ok(());
			}
			match channel_negotiation_type {
				InboundChannelFunds::PushMsat(0) => {},
				InboundChannelFunds::PushMsat(_) => {
					// Nothing may move server-ward at open: the admission
					// premise is a zero server balance.
					refuse("push_msat must be zero");
					return Ok(());
				},
				InboundChannelFunds::DualFunded => {
					refuse("dual-funded opens are not accepted");
					return Ok(());
				},
			}

			// The row is born BEFORE the accept: no accepted channel may
			// exist without its record. Classify-first in one transaction:
			// an exact replay (the crash-replay window) bypasses the
			// pending bound — the replayed row already counts toward it —
			// and the bound applies to fresh opens only.
			let counterparty = counterparty_node_id.to_string();
			let temp = temporary_channel_id.0.as_hex().to_string();
			let admitted = db.write(async |tx| {
				tx.admit_channel_opening(
					&temp, &counterparty, funding_satoshis as i64,
					MAX_PENDING_OPENS_PER_PEER, MAX_PENDING_OPENS_TOTAL,
				).await
			}).await;
			let admitted = match admitted {
				Ok(admitted) => admitted,
				Err(e) => {
					// Fail closed — a database blip and a temporary-id
					// collision both refuse; the peer can retry a blip.
					tracing::error!("channels: persisting open {} failed: {:#}", temp, e);
					refuse("temporarily unavailable");
					return Ok(());
				},
			};
			if admitted == ChannelOpeningAdmission::OverLimit {
				refuse("too many pending opens");
				return Ok(());
			}

			if let Err(e) = channel_manager.accept_inbound_channel(
				&temporary_channel_id, &counterparty_node_id, 0, None,
			) {
				tracing::warn!("channels: accepting open {} failed: {:?}", temp, e);
				if admitted == ChannelOpeningAdmission::Inserted {
					// The fresh row would be reaped anyway; clean it now.
					// An exact replay's row is NOT cleaned: it may record
					// an accepted channel whose re-accept legitimately
					// refuses.
					let _ = db
						.write(async |tx| {
							tx.delete_channel_pre_cosign(&temp, &counterparty).await
						})
						.await;
				}
			}
			Ok(())
		},

		Event::ChannelPending {
			channel_id, former_temporary_channel_id, counterparty_node_id, funding_txo,
			channel_type, funding_redeem_script, ..
		} => {
			let fatal = |reason: &str| {
				tracing::error!(
					"channels: pending channel {} from {} contradicts its record: {}; \
					force-closing",
					channel_id, counterparty_node_id, reason,
				);
				let _ = channel_manager.force_close_broadcasting_latest_txn(
					&channel_id,
					&counterparty_node_id,
					format!("inconsistent channel state: {}", reason),
				);
			};

			// Every channel here is inbound and manually funded by the
			// peer, so all three are always present; absence contradicts
			// the accepted open.
			let Some(temporary_channel_id) = former_temporary_channel_id else {
				fatal("no former temporary channel id");
				return Ok(());
			};
			let Some(funding_redeem_script) = funding_redeem_script else {
				fatal("no funding redeem script");
				return Ok(());
			};
			let Some(channel_type) = channel_type else {
				fatal("no negotiated channel type");
				return Ok(());
			};
			// The FINAL negotiated type must still be the designated one.
			if !is_designated_channel_type(&channel_type) {
				fatal("negotiated channel type is not the designated type");
				return Ok(());
			}

			let temp = temporary_channel_id.0.as_hex().to_string();
			let chan = channel_id.0.as_hex().to_string();
			let script = funding_redeem_script.as_bytes().as_hex().to_string();
			let txid = funding_txo.txid.to_string();
			let vout = funding_txo.vout as i32;
			let channel_type_hex = channel_type.encode().as_hex().to_string();

			let promoted = db.write(async |tx| {
				tx.promote_channel_to_awaiting_upgrade(
					&temp, &chan, &script, &txid, vout, &channel_type_hex,
				).await
			}).await;
			match promoted {
				// NOTE: the peer-declared funding txid recorded here is NOT
				// put on the confirmation filter — it is unauthenticated
				// until admission reconstructs and cosigns the bridge, and
				// filtering peer-chosen txids would let a peer blind the
				// node to arbitrary transactions. Pre-cosign, a decoy
				// confirmation at the declared outpoint is answered by the
				// fail-closed `ChannelReady` arm below.
				Ok(ChannelPromotion::Promoted) | Ok(ChannelPromotion::AlreadyApplied) => Ok(()),
				Ok(ChannelPromotion::Contradiction) => {
					// No `opening` row under the temporary id and no
					// already-applied promotion: the pending channel
					// contradicts the machine. Client-shaped failure ⇒
					// force-close, never replay.
					fatal("no opening record for this channel");
					Ok(())
				},
				Err(e) => {
					// Server-local failure: replaying re-delivers the
					// promotion once the database recovers.
					tracing::error!(
						"channels: promoting pending channel {} failed: {:#}; replaying", chan, e,
					);
					Err(ReplayEvent())
				},
			}
		},

		Event::ChannelClosed { channel_id, counterparty_node_id, .. } => {
			// A pre-cosign channel dying on the LDK side has no Ark state;
			// drop its row — the CLOSED PEER's row only: after an
			// occupied-final-id contradiction the squatter's close carries
			// the id of the occupying peer's legitimate row. Post-cosign
			// closes carry money state and are the later flows' business.
			let chan = channel_id.0.as_hex().to_string();
			let Some(counterparty) = counterparty_node_id else {
				// Every channel here has a counterparty; without one no
				// row can be safely matched — leave it to the reaper,
				// which deletes by the row's own recorded counterparty.
				tracing::error!("channels: channel {} closed without a counterparty", chan);
				return Ok(());
			};
			let counterparty = counterparty.to_string();
			let deleted = db
				.write(async |tx| tx.delete_channel_pre_cosign(&chan, &counterparty).await)
				.await;
			match deleted {
				Ok(true) => tracing::info!(
					"channels: pending open {} closed ({}); record dropped",
					chan, counterparty,
				),
				Ok(false) => tracing::debug!("channels: channel {} closed", chan),
				Err(e) => tracing::error!(
					"channels: dropping closed pending open {} failed: {:#}", chan, e,
				),
			}
			Ok(())
		},

		Event::ChannelReady { channel_id, counterparty_node_id, .. } => {
			// Readiness is sanctioned exactly when the row carries the
			// release marker — the reconciler fed the confirmation off it.
			// Anything else means a confirmation reached the node some
			// unsanctioned way: fail closed.
			let chan = channel_id.0.as_hex().to_string();
			match db.read(async |tx| tx.get_channel_state(&chan).await).await {
				Ok(Some(row)) if row.open_state == "registered" => {
					tracing::info!(
						"channels: channel {} with {} is ready", chan, counterparty_node_id,
					);
					Ok(())
				},
				Ok(_) => {
					tracing::error!(
						"channels: channel {} with {} became ready without registration; 						force-closing",
						chan, counterparty_node_id,
					);
					let _ = channel_manager.force_close_broadcasting_latest_txn(
						&channel_id,
						&counterparty_node_id,
						"channel became ready without registration".to_owned(),
					);
					Ok(())
				},
				Err(e) => {
					// Server-local failure: replay once the database
					// recovers rather than judging on missing state.
					tracing::error!(
						"channels: readiness check for {} failed: {:#}; replaying", chan, e,
					);
					Err(ReplayEvent())
				},
			}
		},

		Event::PaymentClaimable { payment_hash, .. } => {
			// Never claim: fulfilling would put the node in an on-chain
			// preimage race it cannot enter (it never unrolls a bridge).
			tracing::warn!("failing back inbound HTLC {} (never claimed)", payment_hash);
			channel_manager.fail_htlc_backwards(&payment_hash);
			Ok(())
		},

		other => {
			tracing::debug!("channel node event (no action): {:?}", other);
			Ok(())
		},
	}
}

/// Reaps pre-cosign channels that outstayed `max_age_secs`: their rows are
/// durably marked `reaping`, their LDK sides force-closed, and the rows
/// deleted only when the close lands (`ChannelClosed`) — so no accepted
/// LDK channel ever exists without its record. A close that does not land
/// is retried on the next call; a channel LDK does not know (its close
/// landed while we crashed, or it never accepted) has its orphaned row
/// deleted directly. Driven from the block feed — once a block is a fine
/// cadence for an hour-scale timeout.
pub(super) async fn reap_stale_opens(
	channel_manager: &ChannelManager, db: &Db, max_age_secs: i64,
) {
	let reaping = match db
		.write(async |tx| tx.mark_stale_channel_openings_reaping(max_age_secs).await)
		.await
	{
		Ok(reaping) => reaping,
		Err(e) => {
			tracing::error!("channels: reaping stale opens failed: {:#}", e);
			return;
		},
	};
	for (channel_id_hex, counterparty_hex) in reaping {
		tracing::info!(
			"channels: reaping stale pending open {} from {}", channel_id_hex, counterparty_hex,
		);
		let delete_row = match (
			<[u8; 32] as bitcoin::hashes::hex::FromHex>::from_hex(&channel_id_hex)
				.map(ChannelId::from_bytes),
			counterparty_hex.parse::<bitcoin::secp256k1::PublicKey>(),
		) {
			(Ok(channel_id), Ok(counterparty)) => {
				match channel_manager.force_close_broadcasting_latest_txn(
					&channel_id,
					&counterparty,
					"channel open timed out".to_owned(),
				) {
					// The close landed; `ChannelClosed` deletes the row.
					Ok(()) => false,
					// LDK does not know the channel: the row is an orphan.
					Err(APIError::ChannelUnavailable { .. }) => true,
					Err(e) => {
						// Anything else is transient; the mark stays and
						// the close is retried next block.
						tracing::warn!(
							"channels: force-closing reaped open {} failed: {:?}",
							channel_id_hex, e,
						);
						false
					},
				}
			},
			// An undecodable row can never be closed; deleting it is the
			// only way it ever leaves (pre-cosign rows carry no Ark state).
			_ => {
				tracing::error!(
					"channels: reaped row {}/{} is not decodable",
					channel_id_hex, counterparty_hex,
				);
				true
			},
		};
		if delete_row {
			let chan = channel_id_hex.clone();
			let counterparty = counterparty_hex.clone();
			let deleted = db
				.write(async |tx| tx.delete_channel_pre_cosign(&chan, &counterparty).await)
				.await;
			if let Err(e) = deleted {
				tracing::error!(
					"channels: deleting orphaned reaped open {} failed: {:#}",
					channel_id_hex, e,
				);
			}
		}
	}
}
