//! Event handling for the channel node.
//!
//! No admission path exists yet, so the posture is total refusal: every
//! inbound open is rejected outright, and — permanently, not just for
//! now — no inbound HTLC is ever claimed: the server cannot force-close
//! early to defend a preimage-vs-timeout race (it never initiates a bridge
//! unroll), so it must never hold a preimage under deadline. Every
//! `PaymentClaimable` is failed back on sight.
//!
//! Handler results are always `Ok`: `ReplayEvent` re-delivers an event
//! with the whole queue blocked behind it, so replay is reserved for
//! transient *local* failures — never a response to peer-controlled
//! input, which could otherwise wedge every channel's events.

use std::sync::Arc;

use lightning::events::{Event, ReplayEvent};

use bark_channels::node::ChannelManager;

pub(super) fn make_event_handler(
	channel_manager: Arc<ChannelManager>,
) -> impl Fn(Event) -> std::future::Ready<Result<(), ReplayEvent>> + Send + Sync + use<> {
	move |event| {
		handle_event(&channel_manager, event);
		std::future::ready(Ok(()))
	}
}

fn handle_event(channel_manager: &ChannelManager, event: Event) {
	match event {
		Event::OpenChannelRequest { temporary_channel_id, counterparty_node_id, .. } => {
			tracing::warn!(
				"rejecting inbound channel open {} from {}: no admission path",
				temporary_channel_id, counterparty_node_id,
			);
			let _ = channel_manager.force_close_broadcasting_latest_txn(
				&temporary_channel_id,
				&counterparty_node_id,
				"channel opens are not accepted".to_owned(),
			);
		},
		Event::PaymentClaimable { payment_hash, .. } => {
			// Never claim: fulfilling would put the node in an on-chain
			// preimage race it cannot enter (it never unrolls a bridge).
			tracing::warn!("failing back inbound HTLC {} (never claimed)", payment_hash);
			channel_manager.fail_htlc_backwards(&payment_hash);
		},
		other => {
			tracing::debug!("channel node event (no action): {:?}", other);
		},
	}
}
