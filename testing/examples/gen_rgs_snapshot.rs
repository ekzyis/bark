//! Generate a Rapid Gossip Sync (RGS) v1 snapshot from a CLN `listchannels`
//! dump, so client-side Lightning pathfinding can be demoed on a network that has
//! no RGS server (e.g. regtest). This is a demo/dev tool, not part of bark.
//!
//! Usage:
//!   lightning-cli listchannels \
//!     | cargo run -p ark-testing --example gen_rgs_snapshot -- --network regtest --out snapshot/0
//!
//! Reads `{"channels":[...]}` JSON on stdin and writes RGS snapshot bytes to
//! `--out` (default: stdout). Serve the file so it answers requests at
//! `{rgs_url}/{last_sync_timestamp}` (for a fresh client that's `/0`), and point
//! bark's `rgs_url` config option at the base URL.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use ark_testing::rgs::{self, ChannelPolicy, RgsChannel};
use bitcoin::constants::ChainHash;
use bitcoin::secp256k1::PublicKey;
use serde_json::Value;

fn chain_hash(network: &str) -> ChainHash {
	match network {
		"bitcoin" | "mainnet" => ChainHash::BITCOIN,
		"signet" => ChainHash::SIGNET,
		"regtest" => ChainHash::REGTEST,
		other => panic!("unsupported --network {other:?} (use bitcoin|signet|regtest)"),
	}
}

/// CLN JSON amount fields are integer msats in modern versions, but tolerate the
/// legacy `"1000msat"` string form too.
fn as_msat(v: &Value) -> Option<u64> {
	if let Some(n) = v.as_u64() {
		return Some(n);
	}
	v.as_str().and_then(|s| s.trim_end_matches("msat").trim().parse().ok())
}

fn main() {
	let mut network = "regtest".to_string();
	let mut out: Option<String> = None;
	let mut args = std::env::args().skip(1);
	while let Some(arg) = args.next() {
		match arg.as_str() {
			"--network" => network = args.next().expect("--network needs a value"),
			"--out" => out = Some(args.next().expect("--out needs a value")),
			other => panic!("unknown argument {other:?}"),
		}
	}

	let mut input = String::new();
	std::io::stdin().read_to_string(&mut input).expect("read stdin");
	let json: Value = serde_json::from_str(&input).expect("parse `listchannels` JSON");
	let entries = json["channels"].as_array().expect("`channels` array in listchannels output");

	// listchannels reports one entry per direction; collapse to one channel per
	// scid (first direction seen supplies the policy, applied both ways).
	let mut channels: BTreeMap<u64, RgsChannel> = BTreeMap::new();
	for e in entries {
		let scid = rgs::parse_scid(e["short_channel_id"].as_str().expect("short_channel_id"));
		if channels.contains_key(&scid) {
			continue;
		}
		let node_a = PublicKey::from_str(e["source"].as_str().expect("source")).expect("source pubkey");
		let node_b = PublicKey::from_str(e["destination"].as_str().expect("destination")).expect("destination pubkey");
		let policy = ChannelPolicy {
			cltv_expiry_delta: e["delay"].as_u64().expect("delay") as u16,
			htlc_minimum_msat: e.get("htlc_minimum_msat").and_then(as_msat).unwrap_or(0),
			htlc_maximum_msat: e.get("htlc_maximum_msat").and_then(as_msat)
				.or_else(|| e.get("amount_msat").and_then(as_msat))
				.unwrap_or(2_100_000_000_000_000_000),
			fee_base_msat: e["base_fee_millisatoshi"].as_u64().expect("base_fee_millisatoshi") as u32,
			fee_proportional_millionths: e["fee_per_millionth"].as_u64().expect("fee_per_millionth") as u32,
		};
		channels.insert(scid, RgsChannel { short_channel_id: scid, node_a, node_b, policy });
	}
	let channels: Vec<RgsChannel> = channels.into_values().collect();
	assert!(!channels.is_empty(), "no channels in listchannels output; is the graph gossiped yet?");

	let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as u32;
	let snapshot = rgs::build_snapshot_v1(chain_hash(&network), timestamp, &channels);

	match out {
		Some(path) => {
			std::fs::write(&path, &snapshot).expect("write snapshot");
			eprintln!("wrote {}-byte snapshot ({} channels) to {}", snapshot.len(), channels.len(), path);
		},
		None => std::io::stdout().write_all(&snapshot).expect("write snapshot to stdout"),
	}
}
