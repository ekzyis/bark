//!
//! VTXO policies
//! =============
//!
//! # Block height and block delta invariants
//!
//! [PolicyBlockHeight] and [PolicyBlockDelta] are validating newtypes around
//! [BlockHeight] and [BlockDelta]. Construction (`new`, `new_const`, decode,
//! deserialize) is the only place value bounds are checked; arithmetic stays
//! typed and the invariants are carried by the API itself.
//!
//! The bounds and their proofs (see [MAX_BLOCK_DELTA], [MAX_BLOCK_HEIGHT] and
//! the `const _: () = { ... }` block below):
//!
//! * Up to four policy deltas sum into a value that fits in [BlockDelta] (u16).
//!   This makes [PolicyBlockDelta::raw_add] and [PolicyBlockDelta::raw_double]
//!   infallible and lets clause `block_delta` (relative locktime) fields hold
//!   any in-codebase composition without separate checks.
//! * Any chain tip plus up to four policy deltas stays a valid
//!   [PolicyBlockHeight] (and therefore a valid absolute locktime height).
//!   This makes [PolicyBlockHeight::from_chain_tip_plus_blocks] succeed at the
//!   policy-height boundary for any composition the watchman builds today.
//!
//! Today's maximum composition is two policy deltas (htlc-send clause's
//! `2 * exit_delta`, watchman `confirmed_at + 2 * exit_delta`, htlc-recv clause
//! and watchman `exit_delta + htlc_expiry_delta`); the extra 2x of headroom is
//! defensive so future operations can be added without retuning the bounds.
//!

pub mod clause;
pub mod signing;

use std::fmt;
use std::str::FromStr;

use bitcoin::{taproot, Amount, ScriptBuf, Sequence, TxOut};
use bitcoin::secp256k1::PublicKey;

use bitcoin_ext::{BlockDelta, BlockHeight, TaprootSpendInfoExt};

use crate::{SECP, musig };
use crate::lightning::PaymentHash;
use crate::tree::signed::UnlockHash;
use crate::vtxo::TapScriptClause;
use crate::vtxo::policy::clause::{
	DelayedSignClause, DelayedTimelockSignClause, HashDelaySignClause, HashSignClause,
	TimelockSignClause, VtxoClause,
};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid policy data: {msg}")]
pub struct PolicyError {
	// intentionally very limited and lightweight
	msg: &'static str,
}

impl PolicyError {
	fn new(msg: &'static str) -> Self {
		Self { msg }
	}
}

/// The maximum value of a block delta used in policies.
pub const MAX_BLOCK_DELTA: BlockDelta = u16::MAX / 4;

/// The maximum value of a block height used in policies.
///
/// Reserves enough headroom below [bitcoin::absolute::LOCK_TIME_THRESHOLD]
/// for any [PolicyBlockHeight] plus up to `4 * MAX_BLOCK_DELTA` of additional
/// blocks to still produce a valid absolute locktime height. See the module
/// docstring for why 4x.
pub const MAX_BLOCK_HEIGHT: BlockHeight =
	bitcoin::absolute::LOCK_TIME_THRESHOLD - 1 - 4 * MAX_BLOCK_DELTA as u32;

const _: () = {
	// Up to four policy deltas (or any combination summing to <= 4*MAX_BLOCK_DELTA)
	// fit in u16. Anchors PolicyBlockDelta::raw_add and PolicyBlockDelta::raw_double
	// as infallible, and proves clause `block_delta` fields cannot overflow.
	assert!(4 * (MAX_BLOCK_DELTA as u32) <= u16::MAX as u32);
	// Any chain tip plus a value up to 4*MAX_BLOCK_DELTA stays a valid PolicyBlockHeight
	// (and therefore a valid LockTime height). Anchors PolicyBlockHeight::to_lock_time
	// as infallible and bounds the success domain of from_chain_tip_plus_blocks.
	assert!((MAX_BLOCK_HEIGHT as u64) + 4 * (MAX_BLOCK_DELTA as u64)
		< (bitcoin::absolute::LOCK_TIME_THRESHOLD as u64));
};


/// A block height used in VTXO policies
///
/// For the invariant of this type, see the module documentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct PolicyBlockHeight(BlockHeight);

impl PolicyBlockHeight {
	/// The maximum representable [PolicyBlockHeight].
	///
	/// Useful as the identity element when reducing a set of heights to their
	/// minimum (`fold(Self::MAX, |acc, h| acc.min(h))`).
	pub const MAX: Self = Self(MAX_BLOCK_HEIGHT);

	/// Create a new [PolicyBlockHeight].
	pub fn new(block_height: BlockHeight) -> Result<PolicyBlockHeight, PolicyError> {
		if block_height > MAX_BLOCK_HEIGHT {
			Err(PolicyError::new("block height exceeds maximum value"))
		} else {
			Ok(Self(block_height))
		}
	}

	/// Const constructor: panics at compile time when the input is a constant
	/// exceeding [MAX_BLOCK_HEIGHT]. Use this for hard-coded configuration
	/// defaults and test literals.
	pub const fn new_const(block_height: BlockHeight) -> PolicyBlockHeight {
		assert!(block_height <= MAX_BLOCK_HEIGHT, "PolicyBlockHeight exceeds MAX_BLOCK_HEIGHT");
		Self(block_height)
	}

	/// Convert into a regular [BlockHeight].
	///
	/// This is the sole raw escape for [PolicyBlockHeight]. Use it only at
	/// boundaries: wire-format serialization (ProtocolEncoding, postgres,
	/// gRPC, JSON), [Display]/logs, and external LN node hand-off.
	pub fn to_raw(self) -> BlockHeight {
		self.0
	}

	/// Create an absolute locktime with this block height value.
	///
	/// Infallible by the const-asserted invariant that
	/// `MAX_BLOCK_HEIGHT < LOCK_TIME_THRESHOLD`.
	pub fn to_lock_time(self) -> bitcoin::absolute::LockTime {
		bitcoin::absolute::LockTime::from_height(self.0)
			.expect("MAX_BLOCK_HEIGHT < LOCK_TIME_THRESHOLD by const assertion")
	}

	/// Add a [PolicyBlockDelta] to this height. Returns [None] if the result
	/// would exceed [MAX_BLOCK_HEIGHT].
	pub fn checked_add(self, delta: PolicyBlockDelta) -> Option<Self> {
		self.0.checked_add(delta.0 as BlockHeight).and_then(|v| Self::new(v).ok())
	}

	/// Construct a [PolicyBlockHeight] from a chain tip plus a single
	/// [PolicyBlockDelta]. Returns [None] on overflow or if the result would
	/// exceed [MAX_BLOCK_HEIGHT].
	pub fn from_chain_tip_plus(tip: BlockHeight, delta: PolicyBlockDelta) -> Option<Self> {
		tip.checked_add(delta.0 as BlockHeight).and_then(|v| Self::new(v).ok())
	}

	/// Construct a [PolicyBlockHeight] from a chain tip plus a raw [BlockDelta]
	/// offset, where the offset is permitted to be up to `4 * MAX_BLOCK_DELTA`
	/// (and is normally composed via [PolicyBlockDelta::raw_add] or
	/// [PolicyBlockDelta::raw_double]).
	///
	/// Returns [None] on overflow or if the result would exceed
	/// [MAX_BLOCK_HEIGHT].
	pub fn from_chain_tip_plus_blocks(tip: BlockHeight, blocks: BlockDelta) -> Option<Self> {
		tip.checked_add(blocks as BlockHeight).and_then(|v| Self::new(v).ok())
	}

	/// Blocks remaining until this height. Saturates at 0 when `tip >= self`.
	pub fn blocks_until(self, tip: BlockHeight) -> BlockHeight {
		self.0.saturating_sub(tip)
	}
}

impl PartialEq<BlockHeight> for PolicyBlockHeight {
	fn eq(&self, other: &BlockHeight) -> bool {
		self.0 == *other
	}
}

impl PartialOrd<BlockHeight> for PolicyBlockHeight {
	fn partial_cmp(&self, other: &BlockHeight) -> Option<std::cmp::Ordering> {
		self.0.partial_cmp(other)
	}
}

impl TryFrom<BlockHeight> for PolicyBlockHeight {
	type Error = PolicyError;
	fn try_from(v: BlockHeight) -> Result<Self, Self::Error> {
	    Self::new(v)
	}
}

impl fmt::Display for PolicyBlockHeight {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
	    fmt::Display::fmt(&self.0, f)
	}
}

impl serde::Serialize for PolicyBlockHeight {
	fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
		self.0.serialize(s)
	}
}

impl<'de> serde::Deserialize<'de> for PolicyBlockHeight {
	fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		let raw = BlockHeight::deserialize(d)?;
		Self::new(raw).map_err(serde::de::Error::custom)
	}
}


/// A block height delta used in VTXO policies
///
/// For the invariant of this type, see the module documentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct PolicyBlockDelta(BlockDelta);

impl PolicyBlockDelta {
	/// A [PolicyBlockDelta] of zero.
	pub const ZERO: PolicyBlockDelta = PolicyBlockDelta(0);

	/// The maximum representable [PolicyBlockDelta].
	pub const MAX: PolicyBlockDelta = PolicyBlockDelta(MAX_BLOCK_DELTA);

	/// Create a new [PolicyBlockDelta].
	pub fn new(block_delta: BlockDelta) -> Result<PolicyBlockDelta, PolicyError> {
		if block_delta > MAX_BLOCK_DELTA {
			Err(PolicyError::new("block height delta exceeds maximum value"))
		} else {
			Ok(Self(block_delta))
		}
	}

	/// Const constructor: panics at compile time when the input is a constant
	/// exceeding [MAX_BLOCK_DELTA]. Use this for hard-coded configuration
	/// defaults and test literals.
	pub const fn new_const(block_delta: BlockDelta) -> PolicyBlockDelta {
		assert!(block_delta <= MAX_BLOCK_DELTA, "PolicyBlockDelta exceeds MAX_BLOCK_DELTA");
		Self(block_delta)
	}

	/// Convert into a regular [BlockDelta].
	///
	/// This is the sole raw escape for [PolicyBlockDelta]. Use it only at
	/// boundaries: wire-format serialization (ProtocolEncoding, postgres,
	/// gRPC, JSON), [Display]/logs, external LN node hand-off, and `Duration`
	/// math (block count * seconds_per_block).
	pub fn to_raw(self) -> BlockDelta {
		self.0
	}

	/// Convert to an input sequence number to be used as a relative locktime.
	///
	/// Infallible by construction: any [BlockDelta] is a valid [Sequence] height.
	pub fn to_sequence(self) -> Sequence {
		Sequence::from_height(self.0)
	}

	/// Typed sum: returns `Some(_)` iff the result is still
	/// `<= MAX_BLOCK_DELTA`. Use when the result must remain a
	/// [PolicyBlockDelta] (e.g. composing a CLTV-delta request before
	/// comparing against `max_user_invoice_cltv_delta`).
	pub fn checked_add(self, other: Self) -> Option<Self> {
		self.0.checked_add(other.0).and_then(|v| Self::new(v).ok())
	}

	/// Sum of two policy deltas as a raw [BlockDelta]. Infallible by the
	/// const-asserted invariant `4 * MAX_BLOCK_DELTA <= u16::MAX`.
	///
	/// Use for clause `block_delta` (relative-locktime [Sequence]) fields,
	/// where the result is consumed by Bitcoin script rather than stored as
	/// a future policy delta.
	pub fn raw_add(self, other: Self) -> BlockDelta {
		self.0 + other.0
	}

	/// Double a policy delta as a raw [BlockDelta]. Infallible by the same
	/// const-asserted invariant as [raw_add](Self::raw_add).
	pub fn raw_double(self) -> BlockDelta {
		self.0 * 2
	}
}

impl TryFrom<BlockDelta> for PolicyBlockDelta {
	type Error = PolicyError;
	fn try_from(v: BlockDelta) -> Result<Self, Self::Error> {
	    Self::new(v)
	}
}

impl fmt::Display for PolicyBlockDelta {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
	    fmt::Display::fmt(&self.0, f)
	}
}

impl serde::Serialize for PolicyBlockDelta {
	fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
		self.0.serialize(s)
	}
}

impl<'de> serde::Deserialize<'de> for PolicyBlockDelta {
	fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		let raw = BlockDelta::deserialize(d)?;
		Self::new(raw).map_err(serde::de::Error::custom)
	}
}


/// Trait for policy types that can be used in a Vtxo.
pub trait Policy: Clone + Send + Sync + 'static {
	fn policy_type(&self) -> VtxoPolicyKind;

	fn taproot(
		&self,
		server_pubkey: PublicKey,
		exit_delta: PolicyBlockDelta,
		expiry_height: PolicyBlockHeight,
	) -> taproot::TaprootSpendInfo;

	fn script_pubkey(
		&self,
		server_pubkey: PublicKey,
		exit_delta: PolicyBlockDelta,
		expiry_height: PolicyBlockHeight,
	) -> ScriptBuf {
		Policy::taproot(self, server_pubkey, exit_delta, expiry_height).script_pubkey()
	}

	fn txout(
		&self,
		amount: Amount,
		server_pubkey: PublicKey,
		exit_delta: PolicyBlockDelta,
		expiry_height: PolicyBlockHeight,
	) -> TxOut {
		TxOut {
			script_pubkey: Policy::script_pubkey(self, server_pubkey, exit_delta, expiry_height),
			value: amount,
		}
	}

	fn clauses(
		&self,
		exit_delta: PolicyBlockDelta,
		expiry_height: PolicyBlockHeight,
		server_pubkey: PublicKey,
	) -> Vec<VtxoClause>;
}

/// Type enum of [VtxoPolicy].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VtxoPolicyKind {
	/// Standard VTXO output protected with a public key.
	Pubkey,
	/// A VTXO that represents an HTLC with the Ark server to send money.
	ServerHtlcSend,
	/// A VTXO that represents an HTLC with the Ark server to receive money.
	ServerHtlcRecv,
	/// Simple VTXO owned by the server key
	ServerOwned,
	/// A public policy that grants bitcoin back to the server after expiry
	/// It is used to construct checkpoint transactions
	Checkpoint,
	/// Server-only policy where coins can only be swept by the server after expiry.
	Expiry,
	/// hArk leaf output policy (intermediate outputs spent by leaf txs).
	HarkLeaf,
	/// hArk forfeit tx output policy
	HarkForfeit,
}

impl fmt::Display for VtxoPolicyKind {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		match self {
			Self::Pubkey => f.write_str("pubkey"),
			Self::ServerHtlcSend => f.write_str("server-htlc-send"),
			Self::ServerHtlcRecv => f.write_str("server-htlc-receive"),
			Self::ServerOwned => f.write_str("server-owned"),
			Self::Checkpoint => f.write_str("checkpoint"),
			Self::Expiry => f.write_str("expiry"),
			Self::HarkLeaf => f.write_str("hark-leaf"),
			Self::HarkForfeit => f.write_str("hark-forfeit"),
		}
	}
}

impl FromStr for VtxoPolicyKind {
	type Err = String;
	fn from_str(s: &str) -> Result<Self, Self::Err> {
		Ok(match s {
			"pubkey" => Self::Pubkey,
			"server-htlc-send" => Self::ServerHtlcSend,
			"server-htlc-receive" => Self::ServerHtlcRecv,
			"server-owned" => Self::ServerOwned,
			"checkpoint" => Self::Checkpoint,
			"expiry" => Self::Expiry,
			"hark-leaf" => Self::HarkLeaf,
			"hark-forfeit" => Self::HarkForfeit,
			_ => return Err(format!("unknown VtxoPolicyKind: {}", s)),
		})
	}
}

impl serde::Serialize for VtxoPolicyKind {
	fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
		s.collect_str(self)
	}
}

impl<'de> serde::Deserialize<'de> for VtxoPolicyKind {
	fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		struct Visitor;
		impl<'de> serde::de::Visitor<'de> for Visitor {
			type Value = VtxoPolicyKind;
			fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
				write!(f, "a VtxoPolicyKind")
			}
			fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
				VtxoPolicyKind::from_str(v).map_err(serde::de::Error::custom)
			}
		}
		d.deserialize_str(Visitor)
	}
}

/// Policy enabling VTXO protected with a public key.
///
/// This will build a taproot with 2 spending paths:
/// 1. The keyspend path allows Alice and Server to collaborate to spend
/// the VTXO.
///
/// 2. The script-spend path allows Alice to unilaterally spend the VTXO
/// after a delay.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PubkeyVtxoPolicy {
	pub user_pubkey: PublicKey,
}

impl From<PubkeyVtxoPolicy> for VtxoPolicy {
	fn from(policy: PubkeyVtxoPolicy) -> Self {
		Self::Pubkey(policy)
	}
}

impl PubkeyVtxoPolicy {
	/// Allows Alice to spend the VTXO after a delay.
	pub fn user_pubkey_claim_clause(&self, exit_delta: PolicyBlockDelta) -> DelayedSignClause {
		DelayedSignClause { pubkey: self.user_pubkey, block_delta: exit_delta.to_raw() }
	}

	pub fn clauses(&self, exit_delta: PolicyBlockDelta) -> Vec<VtxoClause> {
		vec![self.user_pubkey_claim_clause(exit_delta).into()]
	}

	pub fn taproot(
		&self,
		server_pubkey: PublicKey,
		exit_delta: PolicyBlockDelta,
	) -> taproot::TaprootSpendInfo {
		let combined_pk = musig::combine_keys([self.user_pubkey, server_pubkey])
			.x_only_public_key().0;

		let user_pubkey_claim_clause = self.user_pubkey_claim_clause(exit_delta);
		taproot::TaprootBuilder::new()
			.add_leaf(0, user_pubkey_claim_clause.tapscript()).unwrap()
			.finalize(&SECP, combined_pk).unwrap()
	}
}

/// Policy enabling server checkpoints
///
/// This will build a taproot with 2 clauses:
/// 1. The keyspend path allows Alice and Server to collaborate to spend
/// the checkpoint.
///
/// 2. The script-spend path allows Server to spend the checkpoint after
/// the expiry height.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CheckpointVtxoPolicy {
	pub user_pubkey: PublicKey,
}

impl From<CheckpointVtxoPolicy> for ServerVtxoPolicy {
	fn from(policy: CheckpointVtxoPolicy) -> Self {
		Self::Checkpoint(policy)
	}
}

impl CheckpointVtxoPolicy {
	/// Allows Server to spend the checkpoint after expiry height.
	pub fn server_sweeping_clause(
		&self,
		expiry_height: PolicyBlockHeight,
		server_pubkey: PublicKey,
	) -> TimelockSignClause {
		TimelockSignClause { pubkey: server_pubkey, timelock_height: expiry_height }
	}

	pub fn clauses(
		&self,
		expiry_height: PolicyBlockHeight,
		server_pubkey: PublicKey,
	) -> Vec<VtxoClause> {
		vec![self.server_sweeping_clause(expiry_height, server_pubkey).into()]
	}

	pub fn taproot(
		&self,
		server_pubkey: PublicKey,
		expiry_height: PolicyBlockHeight,
	) -> taproot::TaprootSpendInfo {
		let combined_pk = musig::combine_keys([self.user_pubkey, server_pubkey])
			.x_only_public_key().0;
		let server_sweeping_clause = self.server_sweeping_clause(expiry_height, server_pubkey);

		taproot::TaprootBuilder::new()
			.add_leaf(0, server_sweeping_clause.tapscript()).unwrap()
			.finalize(&SECP, combined_pk).unwrap()
	}
}

/// Server-only policy where coins can only be swept by the server after expiry.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExpiryVtxoPolicy {
	pub internal_key: bitcoin::secp256k1::XOnlyPublicKey,
}

impl ExpiryVtxoPolicy {
	/// Creates a new expiry policy with the given internal key.
	pub fn new(internal_key: bitcoin::secp256k1::XOnlyPublicKey) -> Self {
		Self { internal_key }
	}

	/// Allows Server to spend after expiry height.
	pub fn server_sweeping_clause(
		&self,
		expiry_height: PolicyBlockHeight,
		server_pubkey: PublicKey,
	) -> TimelockSignClause {
		TimelockSignClause { pubkey: server_pubkey, timelock_height: expiry_height }
	}

	pub fn clauses(
		&self,
		expiry_height: PolicyBlockHeight,
		server_pubkey: PublicKey,
	) -> Vec<VtxoClause> {
		vec![self.server_sweeping_clause(expiry_height, server_pubkey).into()]
	}

	pub fn taproot(
		&self,
		server_pubkey: PublicKey,
		expiry_height: PolicyBlockHeight,
	) -> taproot::TaprootSpendInfo {
		let server_sweeping_clause = self.server_sweeping_clause(expiry_height, server_pubkey);

		taproot::TaprootBuilder::new()
			.add_leaf(0, server_sweeping_clause.tapscript()).unwrap()
			.finalize(&SECP, self.internal_key).unwrap()
	}
}

/// Policy for hArk leaf outputs (intermediate outputs spent by leaf txs).
///
/// These are the outputs that feed into the final leaf transactions in a signed
/// VTXO tree. They are locked by:
/// 1. An expiry clause allowing the server to sweep after expiry
/// 2. An unlock clause requiring a preimage and a signature from user+server
///
/// The internal key is set to the MuSig of user's VTXO key + server pubkey.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HarkLeafVtxoPolicy {
	pub user_pubkey: PublicKey,
	pub unlock_hash: UnlockHash,
}

impl HarkLeafVtxoPolicy {
	/// Creates the expiry clause allowing the server to sweep after expiry.
	pub fn expiry_clause(
		&self,
		expiry_height: PolicyBlockHeight,
		server_pubkey: PublicKey,
	) -> TimelockSignClause {
		TimelockSignClause { pubkey: server_pubkey, timelock_height: expiry_height }
	}

	/// Creates the unlock clause requiring a preimage and aggregate signature.
	pub fn unlock_clause(&self, server_pubkey: PublicKey) -> HashSignClause {
		let agg_pk = musig::combine_keys([self.user_pubkey, server_pubkey]);
		HashSignClause { pubkey: agg_pk, hash: self.unlock_hash }
	}

	/// Returns the clauses for this policy.
	pub fn clauses(
		&self,
		expiry_height: PolicyBlockHeight,
		server_pubkey: PublicKey,
	) -> Vec<VtxoClause> {
		vec![
			self.expiry_clause(expiry_height, server_pubkey).into(),
			self.unlock_clause(server_pubkey).into(),
		]
	}

	/// Build the taproot spend info for this policy.
	pub fn taproot(
		&self,
		server_pubkey: PublicKey,
		expiry_height: PolicyBlockHeight,
	) -> taproot::TaprootSpendInfo {
		let agg_pk = musig::combine_keys([self.user_pubkey, server_pubkey]);
		let expiry_clause = self.expiry_clause(expiry_height, server_pubkey);
		let unlock_clause = self.unlock_clause(server_pubkey);

		taproot::TaprootBuilder::new()
			.add_leaf(1, expiry_clause.tapscript()).unwrap()
			.add_leaf(1, unlock_clause.tapscript()).unwrap()
			.finalize(&SECP, agg_pk.x_only_public_key().0).unwrap()
	}
}

/// Policy enabling outgoing Lightning payments.
///
/// This will build a taproot with 3 clauses:
/// 1. The keyspend path allows Alice and Server to collaborate to spend
/// the HTLC. The Server can use this path to revoke the HTLC if payment
/// failed
///
/// 2. The script-spend path contains one leaf that allows Server to spend
/// the HTLC after the expiry, if it knows the preimage. Server can use
/// this path if Alice tries to spend using her clause.
///
/// 3. The second leaf allows Alice to spend the HTLC after its expiry
/// and with a delay. Alice must use this path if the server fails to
/// provide the preimage and refuse to revoke the HTLC. It will either
/// force the Server to reveal the preimage (by spending using her clause)
/// or give Alice her money back.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ServerHtlcSendVtxoPolicy {
	pub user_pubkey: PublicKey,
	pub payment_hash: PaymentHash,
	pub htlc_expiry: PolicyBlockHeight,
}

impl From<ServerHtlcSendVtxoPolicy> for VtxoPolicy {
	fn from(policy: ServerHtlcSendVtxoPolicy) -> Self {
		Self::ServerHtlcSend(policy)
	}
}

impl ServerHtlcSendVtxoPolicy {
	/// Allows Server to spend the HTLC after the delta, if it knows the
	/// preimage. Server can use this path if Alice tries to spend using her
	/// clause.
	pub fn server_reveals_preimage_clause(
		&self,
		server_pubkey: PublicKey,
		exit_delta: PolicyBlockDelta,
	) -> HashDelaySignClause {
		HashDelaySignClause {
			pubkey: server_pubkey,
			hash: self.payment_hash.to_sha256_hash(),
			block_delta: exit_delta.to_raw(),
		}
	}

	/// Allows Alice to spend the HTLC after its expiry and with a delay.
	/// Alice must use this path if the server fails to provide the preimage
	/// and refuse to revoke the HTLC. It will either force the server to
	/// reveal the preimage (by spending using its clause) or give Alice her
	/// money back.
	pub fn user_claim_after_expiry_clause(
		&self,
		exit_delta: PolicyBlockDelta,
	) -> DelayedTimelockSignClause {
		DelayedTimelockSignClause {
			pubkey: self.user_pubkey,
			timelock_height: self.htlc_expiry,
			block_delta: exit_delta.raw_double(),
		}
	}

	pub fn clauses(&self, exit_delta: PolicyBlockDelta, server_pubkey: PublicKey) -> Vec<VtxoClause> {
		vec![
			self.server_reveals_preimage_clause(server_pubkey, exit_delta).into(),
			self.user_claim_after_expiry_clause(exit_delta).into(),
		]
	}

	pub fn taproot(&self, server_pubkey: PublicKey, exit_delta: PolicyBlockDelta) -> taproot::TaprootSpendInfo {
		let server_reveals_preimage_clause = self.server_reveals_preimage_clause(server_pubkey, exit_delta);
		let user_claim_after_expiry_clause = self.user_claim_after_expiry_clause(exit_delta);

		let combined_pk = musig::combine_keys([self.user_pubkey, server_pubkey])
			.x_only_public_key().0;
		bitcoin::taproot::TaprootBuilder::new()
			.add_leaf(1, server_reveals_preimage_clause.tapscript()).unwrap()
			.add_leaf(1, user_claim_after_expiry_clause.tapscript()).unwrap()
			.finalize(&SECP, combined_pk).unwrap()
	}
}


/// Policy enabling incoming Lightning payments.
///
/// This will build a taproot with 3 clauses:
/// 1. The keyspend path allows Alice and Server to collaborate to spend
/// the HTLC. This is the expected path to be used. Server should only
/// accept to collaborate if Alice reveals the preimage.
///
/// 2. The script-spend path contains one leaf that allows Server to spend
/// the HTLC after the expiry, with an exit delta delay. Server can use
/// this path if Alice tries to spend the HTLC using the 3rd path after
/// the HTLC expiry
///
/// 3. The second leaf allows Alice to spend the HTLC if she knows the
/// preimage, but with a greater exit delta delay than server's clause.
/// Alice must use this path if she revealed the preimage but Server
/// refused to collaborate.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ServerHtlcRecvVtxoPolicy {
	pub user_pubkey: PublicKey,
	pub payment_hash: PaymentHash,
	pub htlc_expiry_delta: PolicyBlockDelta,
	pub htlc_expiry: PolicyBlockHeight,
}

impl ServerHtlcRecvVtxoPolicy {
	/// Allows Alice to spend the HTLC if she knows the preimage, but with a
	/// greater exit delta delay than server's clause. Alice must use this
	/// path if she revealed the preimage but server refused to cosign
	/// claim VTXO.
	pub fn user_reveals_preimage_clause(
		&self,
		exit_delta: PolicyBlockDelta,
	) -> HashDelaySignClause {
		HashDelaySignClause {
			pubkey: self.user_pubkey,
			hash: self.payment_hash.to_sha256_hash(),
			block_delta: self.htlc_expiry_delta.raw_add(exit_delta),
		}
	}

	/// Allows Server to spend the HTLC after the HTLC expiry, with an exit
	/// delta delay. Server can use this path if Alice tries to spend the
	/// HTLC using her clause after the HTLC expiry.
	pub fn server_claim_after_expiry_clause(
		&self,
		server_pubkey: PublicKey,
		exit_delta: PolicyBlockDelta,
	) -> DelayedTimelockSignClause {
		DelayedTimelockSignClause {
			pubkey: server_pubkey,
			timelock_height: self.htlc_expiry,
			block_delta: exit_delta.to_raw(),
		}
	}

	pub fn clauses(
		&self,
		exit_delta: PolicyBlockDelta,
		server_pubkey: PublicKey,
	) -> Vec<VtxoClause> {
		vec![
			self.user_reveals_preimage_clause(exit_delta).into(),
			self.server_claim_after_expiry_clause(server_pubkey, exit_delta).into(),
		]
	}

	pub fn taproot(
		&self,
		server_pubkey: PublicKey,
		exit_delta: PolicyBlockDelta,
	) -> taproot::TaprootSpendInfo {
		let server_claim_after_expiry_clause = self.server_claim_after_expiry_clause(
			server_pubkey, exit_delta,
		);
		let user_reveals_preimage_clause = self.user_reveals_preimage_clause(exit_delta);

		let combined_pk = musig::combine_keys([self.user_pubkey, server_pubkey])
			.x_only_public_key().0;
		bitcoin::taproot::TaprootBuilder::new()
			.add_leaf(1, server_claim_after_expiry_clause.tapscript()).unwrap()
			.add_leaf(1, user_reveals_preimage_clause.tapscript()).unwrap()
			.finalize(&SECP, combined_pk).unwrap()
	}
}

impl From<ServerHtlcRecvVtxoPolicy> for VtxoPolicy {
	fn from(policy: ServerHtlcRecvVtxoPolicy) -> Self {
		Self::ServerHtlcRecv(policy)
	}
}

/// The server-only VTXO policy on hArk forfeit txs
///
/// This policy allows the server to claim the forfeited coins by revealing
/// the hArk unlock preimage or allow the user to recover its money in case
/// the server doesn't.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HarkForfeitVtxoPolicy {
	pub user_pubkey: PublicKey,
	pub unlock_hash: UnlockHash,
}

impl HarkForfeitVtxoPolicy {
	/// Server claims the forfeit revealing the unlock preimage
	pub fn server_claim_clause(
		&self,
		server_pubkey: PublicKey,
	) -> HashSignClause {
		HashSignClause {
			pubkey: server_pubkey,
			hash: self.unlock_hash,
		}
	}

	/// If the server doesn't reveal the preimage, the user can claim the funds
	pub fn user_exit_clause(
		&self,
		exit_delta: PolicyBlockDelta,
	) -> DelayedSignClause {
		DelayedSignClause {
			pubkey: self.user_pubkey,
			block_delta: exit_delta.to_raw(),
		}
	}

	pub fn clauses(&self, exit_delta: PolicyBlockDelta, server_pubkey: PublicKey) -> Vec<VtxoClause> {
		vec![
			self.server_claim_clause(server_pubkey).into(),
			self.user_exit_clause(exit_delta).into(),
		]
	}

	pub fn taproot(
		&self,
		server_pubkey: PublicKey,
		exit_delta: PolicyBlockDelta,
	) -> taproot::TaprootSpendInfo {
		let server_claim_clause = self.server_claim_clause(server_pubkey);
		let user_exit_clause = self.user_exit_clause(exit_delta);

		let combined_pk = musig::combine_keys([self.user_pubkey, server_pubkey])
			.x_only_public_key().0;
		bitcoin::taproot::TaprootBuilder::new()
			.add_leaf(1, server_claim_clause.tapscript()).unwrap()
			.add_leaf(1, user_exit_clause.tapscript()).unwrap()
			.finalize(&SECP, combined_pk).unwrap()
	}
}

impl From<HarkForfeitVtxoPolicy> for ServerVtxoPolicy {
	fn from(v: HarkForfeitVtxoPolicy) -> Self {
	    ServerVtxoPolicy::HarkForfeit(v)
	}
}

/// User-facing VTXO output policy.
///
/// All variants have an associated user public key, accessible via the infallible
/// `user_pubkey()` method. These policies are used in protocol messages and by clients.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VtxoPolicy {
	/// Standard VTXO output protected with a public key.
	///
	/// This can be the result of either:
	/// - a board
	/// - a round
	/// - an arkoor tx
	/// - change from a LN payment
	Pubkey(PubkeyVtxoPolicy),
	/// A VTXO that represents an HTLC with the Ark server to send money.
	ServerHtlcSend(ServerHtlcSendVtxoPolicy),
	/// A VTXO that represents an HTLC with the Ark server to receive money.
	ServerHtlcRecv(ServerHtlcRecvVtxoPolicy),
}

impl VtxoPolicy {
	pub fn new_pubkey(user_pubkey: PublicKey) -> Self {
		Self::Pubkey(PubkeyVtxoPolicy { user_pubkey })
	}

	pub fn new_server_htlc_send(
		user_pubkey: PublicKey,
		payment_hash: PaymentHash,
		htlc_expiry: PolicyBlockHeight,
	) -> Self {
		Self::ServerHtlcSend(ServerHtlcSendVtxoPolicy { user_pubkey, payment_hash, htlc_expiry })
	}

	/// Creates a new htlc from server to client
	/// - user_pubkey: A public key owned by the client
	/// - payment_hash: The payment hash, the client can claim the HTLC
	/// by revealing the corresponding pre-image
	/// - htlc_expiry: An absolute blockheight at which the HTLC expires
	/// - htlc_expiry_delta: A safety margin for the server. If the user
	/// tries to exit after time-out the server will have at-least
	/// `htlc_expiry_delta` blocks to claim the payment
	pub fn new_server_htlc_recv(
		user_pubkey: PublicKey,
		payment_hash: PaymentHash,
		htlc_expiry: PolicyBlockHeight,
		htlc_expiry_delta: PolicyBlockDelta,
	) -> Self {
		Self::ServerHtlcRecv(ServerHtlcRecvVtxoPolicy {
			user_pubkey, payment_hash, htlc_expiry, htlc_expiry_delta,
		})
	}

	pub fn as_pubkey(&self) -> Option<&PubkeyVtxoPolicy> {
		match self {
			Self::Pubkey(v) => Some(v),
			_ => None,
		}
	}

	pub fn as_server_htlc_send(&self) -> Option<&ServerHtlcSendVtxoPolicy> {
		match self {
			Self::ServerHtlcSend(v) => Some(v),
			_ => None,
		}
	}

	pub fn as_server_htlc_recv(&self) -> Option<&ServerHtlcRecvVtxoPolicy> {
		match self {
			Self::ServerHtlcRecv(v) => Some(v),
			_ => None,
		}
	}

	/// The policy type id.
	pub fn policy_type(&self) -> VtxoPolicyKind {
		match self {
			Self::Pubkey { .. } => VtxoPolicyKind::Pubkey,
			Self::ServerHtlcSend { .. } => VtxoPolicyKind::ServerHtlcSend,
			Self::ServerHtlcRecv { .. } => VtxoPolicyKind::ServerHtlcRecv,
		}
	}

	/// Whether a [Vtxo](crate::Vtxo) with this output can be spent in an arkoor tx.
	pub fn is_arkoor_compatible(&self) -> bool {
		match self {
			Self::Pubkey { .. } => true,
			Self::ServerHtlcSend { .. } => false,
			Self::ServerHtlcRecv { .. } => false,
		}
	}

	/// The public key used to cosign arkoor txs spending a [Vtxo](crate::Vtxo)
	/// with this output.
	/// Returns [None] for HTLC policies.
	pub fn arkoor_pubkey(&self) -> Option<PublicKey> {
		match self {
			Self::Pubkey(PubkeyVtxoPolicy { user_pubkey }) => Some(*user_pubkey),
			Self::ServerHtlcSend { .. } => None,
			Self::ServerHtlcRecv { .. } => None,
		}
	}

	/// Returns the user pubkey associated with this policy.
	pub fn user_pubkey(&self) -> PublicKey {
		match self {
			Self::Pubkey(PubkeyVtxoPolicy { user_pubkey }) => *user_pubkey,
			Self::ServerHtlcSend(ServerHtlcSendVtxoPolicy { user_pubkey, .. }) => *user_pubkey,
			Self::ServerHtlcRecv(ServerHtlcRecvVtxoPolicy { user_pubkey, .. }) => *user_pubkey,
		}
	}

	pub fn taproot(
		&self,
		server_pubkey: PublicKey,
		exit_delta: PolicyBlockDelta,
		expiry_height: PolicyBlockHeight,
	) -> taproot::TaprootSpendInfo {
		let _ = expiry_height; // not used by user-facing policies
		match self {
			Self::Pubkey(policy) => policy.taproot(server_pubkey, exit_delta),
			Self::ServerHtlcSend(policy) => policy.taproot(server_pubkey, exit_delta),
			Self::ServerHtlcRecv(policy) => policy.taproot(server_pubkey, exit_delta),
		}
	}

	pub fn script_pubkey(
		&self,
		server_pubkey: PublicKey,
		exit_delta: PolicyBlockDelta,
		expiry_height: PolicyBlockHeight,
	) -> ScriptBuf {
		self.taproot(server_pubkey, exit_delta, expiry_height).script_pubkey()
	}

	pub(crate) fn txout(
		&self,
		amount: Amount,
		server_pubkey: PublicKey,
		exit_delta: PolicyBlockDelta,
		expiry_height: PolicyBlockHeight,
	) -> TxOut {
		TxOut {
			value: amount,
			script_pubkey: self.script_pubkey(server_pubkey, exit_delta, expiry_height),
		}
	}

	pub fn clauses(
		&self,
		exit_delta: PolicyBlockDelta,
		_expiry_height: PolicyBlockHeight,
		server_pubkey: PublicKey,
	) -> Vec<VtxoClause> {
		match self {
			Self::Pubkey(policy) => policy.clauses(exit_delta),
			Self::ServerHtlcSend(policy) => policy.clauses(exit_delta, server_pubkey),
			Self::ServerHtlcRecv(policy) => policy.clauses(exit_delta, server_pubkey),
		}
	}
}

/// Server-internal VTXO policy.
///
/// This is a superset of [VtxoPolicy] used by the server for internal tracking.
/// Includes policies without user public keys.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ServerVtxoPolicy {
	/// Wraps any user-facing policy.
	User(VtxoPolicy),
	/// Simple output owned only by the server key
	ServerOwned,
	/// A policy which returns all coins to the server after expiry.
	Checkpoint(CheckpointVtxoPolicy),
	/// Server-only policy where coins can only be swept by the server after expiry.
	Expiry(ExpiryVtxoPolicy),
	/// hArk leaf output policy (intermediate outputs spent by leaf txs).
	HarkLeaf(HarkLeafVtxoPolicy),
	/// hArk forfeit tx output policy
	HarkForfeit(HarkForfeitVtxoPolicy),
}

impl From<VtxoPolicy> for ServerVtxoPolicy {
	fn from(p: VtxoPolicy) -> Self {
		Self::User(p)
	}
}

impl From<HarkLeafVtxoPolicy> for ServerVtxoPolicy {
	fn from(p: HarkLeafVtxoPolicy) -> Self {
		Self::HarkLeaf(p)
	}
}

impl ServerVtxoPolicy {
	pub fn new_server_owned() -> Self {
		Self::ServerOwned
	}

	pub fn new_checkpoint(user_pubkey: PublicKey) -> Self {
		Self::Checkpoint(CheckpointVtxoPolicy { user_pubkey })
	}

	pub fn new_expiry(internal_key: bitcoin::secp256k1::XOnlyPublicKey) -> Self {
		Self::Expiry(ExpiryVtxoPolicy { internal_key })
	}

	pub fn new_hark_leaf(user_pubkey: PublicKey, unlock_hash: UnlockHash) -> Self {
		Self::HarkLeaf(HarkLeafVtxoPolicy { user_pubkey, unlock_hash })
	}

	pub fn new_hark_forfeit(user_pubkey: PublicKey, unlock_hash: UnlockHash) -> Self {
		Self::HarkForfeit(HarkForfeitVtxoPolicy { user_pubkey, unlock_hash })
	}

	/// The policy type id.
	pub fn policy_type(&self) -> VtxoPolicyKind {
		match self {
			Self::User(p) => p.policy_type(),
			Self::ServerOwned => VtxoPolicyKind::ServerOwned,
			Self::Checkpoint { .. } => VtxoPolicyKind::Checkpoint,
			Self::Expiry { .. } => VtxoPolicyKind::Expiry,
			Self::HarkLeaf { .. } => VtxoPolicyKind::HarkLeaf,
			Self::HarkForfeit { .. } => VtxoPolicyKind::HarkForfeit,
		}
	}

	/// Whether a [Vtxo](crate::Vtxo) with this output can be spent in an arkoor tx.
	pub fn is_arkoor_compatible(&self) -> bool {
		match self {
			Self::User(p) => p.is_arkoor_compatible(),
			Self::ServerOwned => false,
			Self::Checkpoint { .. } => true,
			Self::Expiry { .. } => false,
			Self::HarkLeaf { .. } => false,
			Self::HarkForfeit { .. } => false,
		}
	}

	/// Returns the user pubkey if this policy has one.
	pub fn user_pubkey(&self) -> Option<PublicKey> {
		match self {
			Self::User(p) => Some(p.user_pubkey()),
			Self::ServerOwned => None,
			Self::Checkpoint(CheckpointVtxoPolicy { user_pubkey }) => Some(*user_pubkey),
			Self::Expiry { .. } => None,
			Self::HarkLeaf(HarkLeafVtxoPolicy { user_pubkey, .. }) => Some(*user_pubkey),
			Self::HarkForfeit(HarkForfeitVtxoPolicy { user_pubkey, .. }) => Some(*user_pubkey),
		}
	}

	pub fn taproot(
		&self,
		server_pubkey: PublicKey,
		exit_delta: PolicyBlockDelta,
		expiry_height: PolicyBlockHeight,
	) -> taproot::TaprootSpendInfo {
		match self {
			Self::User(p) => p.taproot(server_pubkey, exit_delta, expiry_height),
			Self::ServerOwned => {
				taproot::TaprootBuilder::new()
					.finalize(&SECP, server_pubkey.x_only_public_key().0).unwrap()
			},
			Self::Checkpoint(policy) => policy.taproot(server_pubkey, expiry_height),
			Self::Expiry(policy) => policy.taproot(server_pubkey, expiry_height),
			Self::HarkLeaf(policy) => policy.taproot(server_pubkey, expiry_height),
			Self::HarkForfeit(policy) => policy.taproot(server_pubkey, exit_delta),
		}
	}

	pub fn script_pubkey(
		&self,
		server_pubkey: PublicKey,
		exit_delta: PolicyBlockDelta,
		expiry_height: PolicyBlockHeight,
	) -> ScriptBuf {
		self.taproot(server_pubkey, exit_delta, expiry_height).script_pubkey()
	}

	pub fn clauses(
		&self,
		exit_delta: PolicyBlockDelta,
		expiry_height: PolicyBlockHeight,
		server_pubkey: PublicKey,
	) -> Vec<VtxoClause> {
		match self {
			Self::User(p) => p.clauses(exit_delta, expiry_height, server_pubkey),
			Self::ServerOwned => vec![], // only keyspend
			Self::Checkpoint(policy) => policy.clauses(expiry_height, server_pubkey),
			Self::Expiry(policy) => policy.clauses(expiry_height, server_pubkey),
			Self::HarkLeaf(policy) => policy.clauses(expiry_height, server_pubkey),
			Self::HarkForfeit(policy) => policy.clauses(exit_delta, server_pubkey),
		}
	}

	/// Check whether this is a user policy
	pub fn is_user_policy(&self) -> bool {
		matches!(self, ServerVtxoPolicy::User(_))
	}

	/// Try to convert to a user policy if it is one
	pub fn into_user_policy(self) -> Option<VtxoPolicy> {
		match self {
			ServerVtxoPolicy::User(p) => Some(p),
			_ => None,
		}
	}
}

impl Policy for VtxoPolicy {
	fn policy_type(&self) -> VtxoPolicyKind {
		VtxoPolicy::policy_type(self)
	}

	fn taproot(
		&self,
		server_pubkey: PublicKey,
		exit_delta: PolicyBlockDelta,
		expiry_height: PolicyBlockHeight,
	) -> taproot::TaprootSpendInfo {
		VtxoPolicy::taproot(self, server_pubkey, exit_delta, expiry_height)
	}

	fn clauses(
		&self,
		exit_delta: PolicyBlockDelta,
		expiry_height: PolicyBlockHeight,
		server_pubkey: PublicKey,
	) -> Vec<VtxoClause> {
		VtxoPolicy::clauses(self, exit_delta, expiry_height, server_pubkey)
	}
}

impl Policy for ServerVtxoPolicy {
	fn policy_type(&self) -> VtxoPolicyKind {
		ServerVtxoPolicy::policy_type(self)
	}

	fn taproot(
		&self,
		server_pubkey: PublicKey,
		exit_delta: PolicyBlockDelta,
		expiry_height: PolicyBlockHeight,
	) -> taproot::TaprootSpendInfo {
		ServerVtxoPolicy::taproot(self, server_pubkey, exit_delta, expiry_height)
	}

	fn clauses(
		&self,
		exit_delta: PolicyBlockDelta,
		expiry_height: PolicyBlockHeight,
		server_pubkey: PublicKey,
	) -> Vec<VtxoClause> {
		ServerVtxoPolicy::clauses(self, exit_delta, expiry_height, server_pubkey)
	}
}

#[cfg(test)]
mod tests {
	use std::str::FromStr;

	use bitcoin::hashes::{sha256, Hash};
	use bitcoin::key::Keypair;
	use bitcoin::sighash::{self, SighashCache};
	use bitcoin::{Amount, OutPoint, ScriptBuf, Sequence, TxIn, TxOut, Txid, Witness};
	use bitcoin::taproot::{self, TapLeafHash};
	use bitcoin_ext::{TaprootSpendInfoExt, fee};

	use crate::{SECP, musig};
	use crate::test_util::verify_tx;
	use crate::vtxo::policy::clause::TapScriptClause;

	use super::*;

	lazy_static! {
		static ref USER_KEYPAIR: Keypair = Keypair::from_str("5255d132d6ec7d4fc2a41c8f0018bb14343489ddd0344025cc60c7aa2b3fda6a").unwrap();
		static ref SERVER_KEYPAIR: Keypair = Keypair::from_str("1fb316e653eec61de11c6b794636d230379509389215df1ceb520b65313e5426").unwrap();
	}

	// The cross-type invariant is asserted at compile time near the constants
	// (see `const _: () = { ... }` above the type definitions). The boundary
	// behavior of the validating constructors is covered by the tests below.

	#[test]
	fn test_policy_block_delta_boundary() {
		PolicyBlockDelta::new(MAX_BLOCK_DELTA).expect("max accepts");
		PolicyBlockDelta::new(MAX_BLOCK_DELTA + 1).expect_err("max+1 rejects");
	}

	#[test]
	fn test_policy_block_height_boundary() {
		PolicyBlockHeight::new(MAX_BLOCK_HEIGHT).expect("max accepts");
		PolicyBlockHeight::new(MAX_BLOCK_HEIGHT + 1).expect_err("max+1 rejects");
	}

	#[test]
	fn test_policy_block_delta_checked_add() {
		let a = PolicyBlockDelta::new(MAX_BLOCK_DELTA / 2).unwrap();
		let b = PolicyBlockDelta::new(MAX_BLOCK_DELTA / 2).unwrap();
		let sum = a.checked_add(b).unwrap();
		assert_eq!(sum.to_raw(), MAX_BLOCK_DELTA - (MAX_BLOCK_DELTA % 2));

		let max = PolicyBlockDelta::MAX;
		let one = PolicyBlockDelta::new(1).unwrap();
		assert!(max.checked_add(one).is_none());
	}

	#[test]
	fn test_policy_block_delta_raw_add_and_raw_double() {
		// 4 * MAX_BLOCK_DELTA <= u16::MAX by const assertion, so up to two
		// maximum-valued policy deltas summed (or doubled) cannot overflow u16.
		let max = PolicyBlockDelta::MAX;
		assert_eq!(max.raw_add(max), 2 * MAX_BLOCK_DELTA);
		assert_eq!(max.raw_double(), 2 * MAX_BLOCK_DELTA);
	}

	#[test]
	fn test_policy_block_height_checked_add() {
		let h = PolicyBlockHeight::new(100).unwrap();
		let d = PolicyBlockDelta::new(50).unwrap();
		assert_eq!(h.checked_add(d).unwrap().to_raw(), 150);

		let near_max = PolicyBlockHeight::new(MAX_BLOCK_HEIGHT - MAX_BLOCK_DELTA as u32).unwrap();
		let max_delta = PolicyBlockDelta::MAX;
		assert_eq!(near_max.checked_add(max_delta).unwrap().to_raw(), MAX_BLOCK_HEIGHT);

		let max_height = PolicyBlockHeight::MAX;
		let one = PolicyBlockDelta::new(1).unwrap();
		assert!(max_height.checked_add(one).is_none());
		assert_eq!(max_height.checked_add(PolicyBlockDelta::ZERO).unwrap(), max_height);
	}

	#[test]
	fn test_policy_block_height_from_chain_tip_plus() {
		let tip: BlockHeight = 800_000;
		let lifetime = PolicyBlockDelta::MAX;
		let h = PolicyBlockHeight::from_chain_tip_plus(tip, lifetime).unwrap();
		assert_eq!(h.to_raw(), tip + MAX_BLOCK_DELTA as BlockHeight);

		// tip just past MAX_BLOCK_HEIGHT minus delta is rejected
		let tip = MAX_BLOCK_HEIGHT - MAX_BLOCK_DELTA as u32 + 1;
		assert!(PolicyBlockHeight::from_chain_tip_plus(tip, lifetime).is_none());

		// u32 overflow on the addition itself
		assert!(PolicyBlockHeight::from_chain_tip_plus(u32::MAX, lifetime).is_none());
	}

	#[test]
	fn test_policy_block_height_from_chain_tip_plus_blocks() {
		// raw_double of MAX delta is the largest in-codebase offset.
		let tip: BlockHeight = 800_000;
		let scaled = PolicyBlockDelta::MAX.raw_double();
		let h = PolicyBlockHeight::from_chain_tip_plus_blocks(tip, scaled).unwrap();
		assert_eq!(h.to_raw(), tip + scaled as BlockHeight);

		// At the policy-height boundary `from_chain_tip_plus_blocks` succeeds
		// for raw offsets up to 4*MAX_BLOCK_DELTA by design (defensive headroom).
		let boundary = MAX_BLOCK_HEIGHT - scaled as u32;
		assert!(PolicyBlockHeight::from_chain_tip_plus_blocks(boundary, scaled).is_some());
		assert!(PolicyBlockHeight::from_chain_tip_plus_blocks(boundary + 1, scaled).is_none());

		// u32 overflow on the addition itself
		assert!(PolicyBlockHeight::from_chain_tip_plus_blocks(u32::MAX, 1).is_none());
	}

	#[test]
	fn test_policy_block_height_blocks_until() {
		let h = PolicyBlockHeight::new(1_000).unwrap();
		assert_eq!(h.blocks_until(900), 100);
		assert_eq!(h.blocks_until(1_000), 0);
		// Saturates when tip is past the height.
		assert_eq!(h.blocks_until(1_500), 0);
	}

	#[test]
	fn test_policy_block_height_partial_ord_blockheight() {
		let h = PolicyBlockHeight::new(1_000).unwrap();
		assert!(h > 999);
		assert!(h >= 1_000);
		assert!(h <= 1_000);
		assert!(h == 1_000);
		assert!(h < 1_001);
	}

	#[test]
	fn test_policy_block_height_max_is_min_reduction_identity() {
		let h = PolicyBlockHeight::new(42).unwrap();
		assert_eq!(PolicyBlockHeight::MAX.min(h), h);
		assert_eq!(h.min(PolicyBlockHeight::MAX), h);
	}

	fn transaction() -> bitcoin::Transaction {
		let address = bitcoin::Address::from_str("tb1q00h5delzqxl7xae8ufmsegghcl4jwfvdnd8530")
			.unwrap().assume_checked();

		bitcoin::Transaction {
			version: bitcoin::transaction::Version(3),
			lock_time: bitcoin::absolute::LockTime::ZERO,
			input: vec![],
			output: vec![TxOut {
				script_pubkey: address.script_pubkey(),
				value: Amount::from_sat(900_000),
			}, fee::fee_anchor()]
		}
	}

	#[test]
	fn test_hark_leaf_vtxo_policy_unlock_clause() {
		let preimage = [0u8; 32];
		let unlock_hash = sha256::Hash::hash(&preimage);

		let policy = HarkLeafVtxoPolicy {
			user_pubkey: USER_KEYPAIR.public_key(),
			unlock_hash,
		};

		let expiry_height = PolicyBlockHeight::new_const(100_000);

		// Build the taproot spend info using the policy
		let taproot = policy.taproot(SERVER_KEYPAIR.public_key(), expiry_height);
		let unlock_clause = policy.unlock_clause(SERVER_KEYPAIR.public_key());

		let tx_in = TxOut {
			script_pubkey: taproot.script_pubkey(),
			value: Amount::from_sat(1_000_000),
		};

		// Build the spending transaction
		let mut tx = transaction();
		tx.input.push(TxIn {
			previous_output: OutPoint::new(Txid::all_zeros(), 0),
			script_sig: ScriptBuf::default(),
			sequence: Sequence::ZERO,
			witness: Witness::new(),
		});

		// Get the control block for the unlock clause
		let cb = taproot
			.control_block(&(unlock_clause.tapscript(), taproot::LeafVersion::TapScript))
			.expect("script is in taproot");

		// Compute sighash
		let leaf_hash = TapLeafHash::from_script(
			&unlock_clause.tapscript(),
			taproot::LeafVersion::TapScript,
		);
		let mut shc = SighashCache::new(&tx);
		let sighash = shc.taproot_script_spend_signature_hash(
			0, &sighash::Prevouts::All(&[tx_in.clone()]), leaf_hash, sighash::TapSighashType::Default,
		).expect("all prevouts provided");

		// Create MuSig signature from user + server
		let (user_sec_nonce, user_pub_nonce) = musig::nonce_pair(&*USER_KEYPAIR);
		let (server_pub_nonce, server_part_sig) = musig::deterministic_partial_sign(
			&*SERVER_KEYPAIR,
			[USER_KEYPAIR.public_key()],
			&[&user_pub_nonce],
			sighash.to_byte_array(),
			None,
		);
		let agg_nonce = musig::nonce_agg(&[&user_pub_nonce, &server_pub_nonce]);

		let (_user_part_sig, final_sig) = musig::partial_sign(
			[USER_KEYPAIR.public_key(), SERVER_KEYPAIR.public_key()],
			agg_nonce,
			&*USER_KEYPAIR,
			user_sec_nonce,
			sighash.to_byte_array(),
			None,
			Some(&[&server_part_sig]),
		);
		let final_sig = final_sig.expect("should have final signature");

		tx.input[0].witness = unlock_clause.witness(&(final_sig, preimage), &cb);

		// Verify the transaction
		verify_tx(&[tx_in], 0, &tx).expect("unlock clause spending should be valid");
	}

	#[test]
	fn test_hark_leaf_vtxo_policy_expiry_clause() {
		let preimage = [0u8; 32];
		let unlock_hash = sha256::Hash::hash(&preimage);

		let policy = HarkLeafVtxoPolicy {
			user_pubkey: USER_KEYPAIR.public_key(),
			unlock_hash,
		};

		let expiry_height = PolicyBlockHeight::new_const(100);

		// Build the taproot spend info using the policy
		let taproot = policy.taproot(SERVER_KEYPAIR.public_key(), expiry_height);
		let expiry_clause = policy.expiry_clause(expiry_height, SERVER_KEYPAIR.public_key());

		let tx_in = TxOut {
			script_pubkey: taproot.script_pubkey(),
			value: Amount::from_sat(1_000_000),
		};

		// Build the spending transaction with locktime
		let mut tx = transaction();
		tx.lock_time = expiry_clause.locktime();
		tx.input.push(TxIn {
			previous_output: OutPoint::new(Txid::all_zeros(), 0),
			script_sig: ScriptBuf::default(),
			sequence: Sequence::ZERO,
			witness: Witness::new(),
		});

		// Get the control block for the expiry clause
		let cb = taproot
			.control_block(&(expiry_clause.tapscript(), taproot::LeafVersion::TapScript))
			.expect("script is in taproot");

		// Compute sighash
		let leaf_hash = TapLeafHash::from_script(
			&expiry_clause.tapscript(),
			taproot::LeafVersion::TapScript,
		);
		let mut shc = SighashCache::new(&tx);
		let sighash = shc.taproot_script_spend_signature_hash(
			0, &sighash::Prevouts::All(&[tx_in.clone()]), leaf_hash, sighash::TapSighashType::Default,
		).expect("all prevouts provided");

		// Server signs
		let signature = SECP.sign_schnorr(&sighash.into(), &*SERVER_KEYPAIR);

		tx.input[0].witness = expiry_clause.witness(&signature, &cb);

		// Verify the transaction
		verify_tx(&[tx_in], 0, &tx).expect("expiry clause spending should be valid");
	}
}
