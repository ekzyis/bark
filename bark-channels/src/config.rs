//! The node's `UserConfig` and the designated channel type.
//!
//! Everything here is deliberately hardcoded rather than operator-exposed:
//! the channel type, the zero reserve (LDK clamps it to its 1000-sat floor
//! regardless), no announcement, no forwarding to private channels, and
//! `option_scid_alias` negotiation (a virtual funding has no canonical
//! chain position, so the real SCID must never carry a wire reference).

use lightning::types::features::ChannelTypeFeatures;
use lightning::util::config::UserConfig;

/// The `UserConfig` every node built by this crate runs.
///
/// `minimum_depth` is only meaningful for whichever side ends up being the
/// channel *acceptor*, and must be ≥ 1 there: readiness is released by
/// feeding the virtual confirmation, so a zero-conf accept would bypass the
/// release gate entirely.
pub fn base_user_config(acceptor_minimum_depth: u32) -> UserConfig {
	assert!(acceptor_minimum_depth >= 1, "a zero-conf accept bypasses the confirmation release");
	let mut config = UserConfig { manually_accept_inbound_channels: true, ..Default::default() };
	config.channel_handshake_config.negotiate_anchor_zero_fee_commitments = true;
	config.channel_handshake_config.minimum_depth = acceptor_minimum_depth;
	// A channel over a virtual funding output must never be announced: there
	// is nothing on-chain to prove, and the synthesized SCID is node-local
	// fiction (false is also LDK's default; stated here as an invariant).
	config.channel_handshake_config.announce_for_forwarding = false;
	// Every wire reference to the channel must ride an alias, never the
	// synthesized SCID. This flag makes the FUNDER propose
	// `option_scid_alias` in the channel type (LDK advertises acceptor-side
	// support unconditionally); the acceptor enforces the bit's presence
	// through the designated-type gate below.
	config.channel_handshake_config.negotiate_scid_privacy = true;
	// No reserve requirement on the counterparty beyond LDK's own floor.
	config.channel_handshake_config.their_channel_reserve_proportional_millionths = 0;
	// This node terminates HTLCs at most; it never forwards into private
	// channels (false is LDK's default; stated here as an invariant).
	config.accept_forwards_to_priv_channels = false;
	config
}

/// The one channel type this node negotiates and accepts: zero-fee
/// commitment transactions and `option_scid_alias` (no wire reference may
/// ever ride a synthesized SCID — and only the funder can put the bit in
/// the proposed type, so requiring it here is the acceptor enforcing the
/// funder's obligation). Note the zero-fee-commitments type does NOT
/// carry `static_remote_key`, unlike the legacy anchor types.
pub fn designated_channel_type() -> ChannelTypeFeatures {
	let mut channel_type = ChannelTypeFeatures::empty();
	channel_type.set_anchor_zero_fee_commitments_required();
	channel_type.set_scid_privacy_required();
	channel_type
}

/// Whether `channel_type` is exactly [`designated_channel_type`].
///
/// An allowlist by equality, not a blocklist: legacy anchors, zero-conf
/// (which would bypass the confirmation release), taproot,
/// static-remote-key-only, an empty set, a type missing
/// `option_scid_alias`, and any bit negotiable in a future LDK are all
/// refused without needing to be named.
pub fn is_designated_channel_type(channel_type: &ChannelTypeFeatures) -> bool {
	*channel_type == designated_channel_type()
}

#[cfg(test)]
mod tests {
	use super::*;

	fn zero_fee_type() -> ChannelTypeFeatures {
		let mut t = ChannelTypeFeatures::empty();
		t.set_anchor_zero_fee_commitments_required();
		t
	}

	#[test]
	fn base_config_fixes_the_production_invariants() {
		let config = base_user_config(1);
		assert!(config.manually_accept_inbound_channels);
		assert!(config.channel_handshake_config.negotiate_anchor_zero_fee_commitments);
		assert_eq!(config.channel_handshake_config.minimum_depth, 1);
		assert!(!config.channel_handshake_config.announce_for_forwarding);
		assert!(config.channel_handshake_config.negotiate_scid_privacy);
		assert_eq!(
			config.channel_handshake_config.their_channel_reserve_proportional_millionths,
			0
		);
		assert!(!config.accept_forwards_to_priv_channels);
	}

	#[test]
	#[should_panic(expected = "zero-conf accept bypasses")]
	fn zero_minimum_depth_is_refused() {
		base_user_config(0);
	}

	#[test]
	fn designated_type_requires_scid_alias() {
		assert!(is_designated_channel_type(&designated_channel_type()));

		// Zero-fee commitments WITHOUT option_scid_alias is refused: the
		// synthesized SCIDs are node-local fiction, so a counterparty that
		// did not negotiate the alias bit could legally reference a real
		// SCID on the wire.
		assert!(!is_designated_channel_type(&zero_fee_type()));
	}

	#[test]
	fn non_designated_types_refused() {
		let empty = ChannelTypeFeatures::empty();
		assert!(!is_designated_channel_type(&empty), "empty feature set");

		let static_only = ChannelTypeFeatures::only_static_remote_key();
		assert!(!is_designated_channel_type(&static_only), "static remote key only");

		// The actual legacy-anchors channel type…
		let mut legacy_anchors = ChannelTypeFeatures::only_static_remote_key();
		legacy_anchors.set_anchors_zero_fee_htlc_tx_required();
		assert!(!is_designated_channel_type(&legacy_anchors), "legacy anchor commitments");

		// …and the legacy bit riding ON the otherwise-designated set, so
		// the refusal is attributable to that bit alone.
		let mut mixed = designated_channel_type();
		mixed.set_anchors_zero_fee_htlc_tx_required();
		assert!(!is_designated_channel_type(&mixed), "designated plus legacy anchors");

		let mut zero_conf = zero_fee_type();
		zero_conf.set_zero_conf_required();
		assert!(!is_designated_channel_type(&zero_conf), "zero-conf bypasses the release gate");

		// Taproot riding ON the otherwise-designated set, so the refusal is
		// attributable to that bit alone (a bare zero-fee+taproot type is
		// already refused for missing option_scid_alias).
		let mut taproot = designated_channel_type();
		taproot.set_taproot_required();
		assert!(!is_designated_channel_type(&taproot), "designated plus taproot");

		// A SUPERSET of the designated type is refused too — the gate is
		// equality, so a future negotiable bit can't ride along.
		let mut superset = designated_channel_type();
		superset.set_zero_conf_required();
		assert!(!is_designated_channel_type(&superset), "designated plus an extra bit");
	}
}
