use std::net::SocketAddr;

use anyhow::bail;
use bitcoin_ext::BlockDelta;
use serde::{Deserialize, Serialize};

/// Configuration for the channels subsystem: the embedded Lightning node
/// that lets captaind be the counterparty of channels funded inside VTXO
/// exit chains.
///
/// Everything protocol-shaped is deliberately NOT here: the channel type,
/// reserves, announcement and forwarding posture are fixed in the node's
/// own configuration (`bark_channels::config`) — an operator knob for any
/// of those would be a foot-gun.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
	/// Address the embedded Lightning node accepts peer connections on.
	pub listen_address: SocketAddr,

	/// Confirmation-variance and fee-bump margin (in blocks) added on top
	/// of the exit-chain depth and the exit delta when computing the
	/// exit-possibility floor a channel's remaining lifetime must exceed.
	/// A small next-block-CPFP margin, not a depth-scaled value.
	pub cltv_claim_slack: BlockDelta,
}

impl Default for Config {
	fn default() -> Self {
		Config {
			listen_address: "0.0.0.0:9735".parse().unwrap(),
			cltv_claim_slack: 18,
		}
	}
}

impl Config {
	pub fn validate(&self) -> anyhow::Result<()> {
		if self.cltv_claim_slack == 0 {
			bail!("channels.cltv_claim_slack must be at least 1 block");
		}
		Ok(())
	}
}
