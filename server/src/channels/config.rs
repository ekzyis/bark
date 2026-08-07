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

	/// Addresses advertised to clients (`ArkInfo.channel_addresses`) for
	/// dialing the channel node, `host:port`. The bound [listen_address]
	/// is never advertised — it is not dialable in general (the default
	/// binds `0.0.0.0`). Empty means clients cannot open channels.
	///
	/// [listen_address]: Self::listen_address
	#[serde(default)]
	pub advertise_addresses: Vec<String>,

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
			advertise_addresses: Vec::new(),
			cltv_claim_slack: 18,
		}
	}
}

impl Config {
	pub fn validate(&self) -> anyhow::Result<()> {
		if self.cltv_claim_slack == 0 {
			bail!("channels.cltv_claim_slack must be at least 1 block");
		}
		for address in &self.advertise_addresses {
			if address.parse::<SocketAddr>().is_err() {
				// Hostnames are legitimate; require host:port where the
				// host carries no ':' of its own — an IPv6 literal must
				// come bracketed (and then parses as a SocketAddr above),
				// or a bare `::1` would silently advertise its final
				// hextet as the port.
				let (host, port) = address.rsplit_once(':')
					.ok_or_else(|| anyhow::anyhow!(
						"channels.advertise_addresses entry {:?} has no port", address,
					))?;
				if host.contains(':') {
					bail!(
						"channels.advertise_addresses entry {:?} is not dialable: bracket 						IPv6 addresses ([host]:port)",
						address,
					);
				}
				if host.is_empty() || port.parse::<u16>().is_err() {
					bail!("channels.advertise_addresses entry {:?} has an invalid host or port", address);
				}
			}
		}
		Ok(())
	}
}

#[cfg(test)]
mod test {
	use super::*;

	fn config_with(addresses: &[&str]) -> Config {
		Config {
			advertise_addresses: addresses.iter().map(|s| s.to_string()).collect(),
			..Default::default()
		}
	}

	#[test]
	fn advertise_addresses_validation() {
		// Empty stays valid: it means clients cannot open channels.
		assert!(config_with(&[]).validate().is_ok());

		assert!(config_with(&["203.0.113.5:9735"]).validate().is_ok());
		assert!(config_with(&["[2001:db8::1]:9735"]).validate().is_ok());
		assert!(config_with(&["ark.example.com:9735"]).validate().is_ok());

		// No port, bare IPv6 (its final hextet is NOT a port), empty
		// host, and junk ports are all refused.
		assert!(config_with(&["ark.example.com"]).validate().is_err());
		assert!(config_with(&["::1"]).validate().is_err());
		assert!(config_with(&["2001:db8::1:9735"]).validate().is_err());
		assert!(config_with(&[":9735"]).validate().is_err());
		assert!(config_with(&["ark.example.com:no"]).validate().is_err());
	}
}
