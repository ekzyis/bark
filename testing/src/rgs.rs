//! Minimal RGS v1 snapshot encoder for integration tests (no RGS server), built
//! from a known regtest topology and fed to
//! [`bark::Wallet::apply_lightning_gossip_snapshot`] to exercise the real
//! `lightning-rapid-gossip-sync` decode path.
//!
//! Byte layout mirrors the 0.2.0 decoder (`processing.rs`): `LDK\x01` header,
//! chain hash, timestamp, node id table, delta-encoded channel announcements,
//! then updates. We write each update's policy explicitly (field-present bits)
//! rather than via snapshot-wide defaults so differing policies round-trip.

use bitcoin::constants::ChainHash;
use bitcoin::secp256k1::PublicKey;

/// Per-direction channel policy: the fields an RGS channel update carries.
#[derive(Debug, Clone, Copy)]
pub struct ChannelPolicy {
	pub cltv_expiry_delta: u16,
	pub htlc_minimum_msat: u64,
	pub htlc_maximum_msat: u64,
	pub fee_base_msat: u32,
	pub fee_proportional_millionths: u32,
}

/// A public channel to advertise in the synthetic graph. The policy is applied
/// in both directions (regtest channels are symmetric enough for routing tests).
pub struct RgsChannel {
	pub short_channel_id: u64,
	pub node_a: PublicKey,
	pub node_b: PublicKey,
	pub policy: ChannelPolicy,
}

/// Parse a CLN short channel id (`"BLOCKxTXxOUT"`) into LDK's u64 encoding
/// (`block << 40 | tx << 16 | output`).
pub fn parse_scid(s: &str) -> u64 {
	let parts: Vec<&str> = s.split('x').collect();
	assert_eq!(parts.len(), 3, "unexpected short_channel_id format: {s}");
	let block: u64 = parts[0].parse().expect("scid block");
	let tx: u64 = parts[1].parse().expect("scid tx");
	let out: u64 = parts[2].parse().expect("scid output");
	(block << 40) | (tx << 16) | out
}

/// BOLT BigSize varint (as consumed by the RGS decoder's `BigSize::read`).
fn write_bigsize(buf: &mut Vec<u8>, val: u64) {
	if val < 0xfd {
		buf.push(val as u8);
	} else if val < 0x1_0000 {
		buf.push(0xfd);
		buf.extend_from_slice(&(val as u16).to_be_bytes());
	} else if val < 0x1_0000_0000 {
		buf.push(0xfe);
		buf.extend_from_slice(&(val as u32).to_be_bytes());
	} else {
		buf.push(0xff);
		buf.extend_from_slice(&val.to_be_bytes());
	}
}

/// BOLT node ordering: node_1 is the lexicographically smaller compressed key.
fn ordered(a: PublicKey, b: PublicKey) -> (PublicKey, PublicKey) {
	if a.serialize() <= b.serialize() { (a, b) } else { (b, a) }
}

/// Build a version-1 RGS snapshot advertising `channels` on `chain_hash`,
/// timestamped `latest_seen` (unix seconds; keep it recent so the decoder's
/// two-week staleness check passes).
pub fn build_snapshot_v1(chain_hash: ChainHash, latest_seen: u32, channels: &[RgsChannel]) -> Vec<u8> {
	// Distinct node ids, each assigned a stable index referenced by announcements.
	let mut node_ids: Vec<PublicKey> = Vec::new();
	for ch in channels {
		for pk in [ch.node_a, ch.node_b] {
			if !node_ids.contains(&pk) {
				node_ids.push(pk);
			}
		}
	}
	let idx = |pk: &PublicKey| node_ids.iter().position(|p| p == pk).unwrap() as u64;

	// Announcements and updates are both delta-encoded over scids, so process
	// channels in ascending scid order.
	let mut chans: Vec<&RgsChannel> = channels.iter().collect();
	chans.sort_by_key(|c| c.short_channel_id);

	let mut buf: Vec<u8> = Vec::new();

	// Header: prefix "LDK" + version 1 + chain hash + timestamp.
	buf.extend_from_slice(&[76, 68, 75]);
	buf.push(1);
	buf.extend_from_slice(&chain_hash.to_bytes());
	buf.extend_from_slice(&latest_seen.to_be_bytes());

	// Node id table (33-byte compressed keys; no node-detail section in v1).
	buf.extend_from_slice(&(node_ids.len() as u32).to_be_bytes());
	for pk in &node_ids {
		buf.extend_from_slice(&pk.serialize());
	}

	// Channel announcements: empty features, scid delta, node indices.
	buf.extend_from_slice(&(chans.len() as u32).to_be_bytes());
	let mut prev_scid = 0u64;
	for ch in &chans {
		let (n1, n2) = ordered(ch.node_a, ch.node_b);
		buf.extend_from_slice(&[0u8, 0u8]); // ChannelFeatures::empty() (u16 len 0)
		write_bigsize(&mut buf, ch.short_channel_id - prev_scid);
		write_bigsize(&mut buf, idx(&n1));
		write_bigsize(&mut buf, idx(&n2));
		prev_scid = ch.short_channel_id;
	}

	// Channel updates: two directions per channel, each carrying explicit values.
	buf.extend_from_slice(&((chans.len() * 2) as u32).to_be_bytes());
	// Snapshot-wide defaults are unused (every update sets the field-present
	// bits below), but the decoder always reads them.
	buf.extend_from_slice(&0u16.to_be_bytes()); // default cltv_expiry_delta
	buf.extend_from_slice(&0u64.to_be_bytes()); // default htlc_minimum_msat
	buf.extend_from_slice(&0u32.to_be_bytes()); // default fee_base_msat
	buf.extend_from_slice(&0u32.to_be_bytes()); // default fee_proportional_millionths
	buf.extend_from_slice(&0u64.to_be_bytes()); // default htlc_maximum_msat

	// Field-present flags: cltv | htlc_min | fee_base | fee_prop | htlc_max.
	const FIELDS: u8 = 0b0100_0000 | 0b0010_0000 | 0b0001_0000 | 0b0000_1000 | 0b0000_0100;
	prev_scid = 0;
	for ch in &chans {
		for direction in 0u8..2 {
			// scid delta is only non-zero on the first of a channel's updates.
			let delta = if direction == 0 { ch.short_channel_id - prev_scid } else { 0 };
			write_bigsize(&mut buf, delta);
			buf.push(direction | FIELDS);
			buf.extend_from_slice(&ch.policy.cltv_expiry_delta.to_be_bytes());
			buf.extend_from_slice(&ch.policy.htlc_minimum_msat.to_be_bytes());
			buf.extend_from_slice(&ch.policy.fee_base_msat.to_be_bytes());
			buf.extend_from_slice(&ch.policy.fee_proportional_millionths.to_be_bytes());
			buf.extend_from_slice(&ch.policy.htlc_maximum_msat.to_be_bytes());
		}
		prev_scid = ch.short_channel_id;
	}

	buf
}
