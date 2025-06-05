
mod validation;
pub use self::validation::{Validation, VtxoValidationError};

use std::iter::FusedIterator;
use std::{fmt, io};
use std::str::FromStr;

use bitcoin::{
	taproot, Amount, OutPoint, ScriptBuf, Sequence, Transaction, TxIn, TxOut, Txid, Weight, Witness
};
use bitcoin::absolute::LockTime;
use bitcoin::hashes::{sha256, Hash};
use bitcoin::secp256k1::{schnorr, PublicKey};

use bitcoin_ext::{fee, BlockHeight};

use crate::{musig, util};
use crate::encode::{ProtocolDecodingError, ProtocolEncoding, ReadExt, WriteExt};
use crate::lightning::{htlc_in_taproot, htlc_out_taproot};
use crate::tree::signed::cosign_taproot;



/// The total signed tx weight of a exit tx.
pub const EXIT_TX_WEIGHT: Weight = Weight::from_vb_unchecked(124);

/// The input weight required to claim a VTXO.
const VTXO_CLAIM_INPUT_WEIGHT: Weight = Weight::from_wu(138);

/// The current version of the vtxo encoding.
const VTXO_ENCODING_VERSION: u16 = 1;


#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[error("failed to parse vtxo id, must be 36 bytes")]
pub struct VtxoIdParseError;

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VtxoId([u8; 36]);

impl VtxoId {
	/// Size in bytes of an encoded [VtxoId].
	pub const ENCODE_SIZE: usize = 36;

	pub fn from_slice(b: &[u8]) -> Result<VtxoId, VtxoIdParseError> {
		if b.len() == 36 {
			let mut ret = [0u8; 36];
			ret[..].copy_from_slice(&b[0..36]);
			Ok(Self(ret))
		} else {
			Err(VtxoIdParseError)
		}
	}

	pub fn utxo(self) -> OutPoint {
		let vout = [self.0[32], self.0[33], self.0[34], self.0[35]];
		OutPoint::new(Txid::from_slice(&self.0[0..32]).unwrap(), u32::from_le_bytes(vout))
	}

	pub fn to_bytes(self) -> [u8; 36] {
		self.0
	}
}

impl From<OutPoint> for VtxoId {
	fn from(p: OutPoint) -> VtxoId {
		let mut ret = [0u8; 36];
		ret[0..32].copy_from_slice(&p.txid[..]);
		ret[32..].copy_from_slice(&p.vout.to_le_bytes());
		VtxoId(ret)
	}
}

impl AsRef<[u8]> for VtxoId {
	fn as_ref(&self) -> &[u8] {
		&self.0
	}
}

impl fmt::Display for VtxoId {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		fmt::Display::fmt(&self.utxo(), f)
	}
}

impl fmt::Debug for VtxoId {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		fmt::Display::fmt(self, f)
	}
}

impl FromStr for VtxoId {
	type Err = VtxoIdParseError;
	fn from_str(s: &str) -> Result<Self, Self::Err> {
		Ok(OutPoint::from_str(s).map_err(|_| VtxoIdParseError)?.into())
	}
}

impl serde::Serialize for VtxoId {
	fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
		if s.is_human_readable() {
			s.collect_str(self)
		} else {
			s.serialize_bytes(self.as_ref())
		}
	}
}

impl<'de> serde::Deserialize<'de> for VtxoId {
	fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		struct Visitor;
		impl<'de> serde::de::Visitor<'de> for Visitor {
			type Value = VtxoId;
			fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
				write!(f, "a VtxoId")
			}
			fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<Self::Value, E> {
				VtxoId::from_slice(v).map_err(serde::de::Error::custom)
			}
			fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
				VtxoId::from_str(v).map_err(serde::de::Error::custom)
			}
		}
		if d.is_human_readable() {
			d.deserialize_str(Visitor)
		} else {
			d.deserialize_bytes(Visitor)
		}
	}
}

/// Returns the clause to unilaterally spend a VTXO
fn exit_clause(
	user_pubkey: PublicKey,
	exit_delta: u16,
) -> ScriptBuf {
	util::delayed_sign(exit_delta, user_pubkey.x_only_public_key().0)
}

/// Returns taproot spend info for a regular vtxo exit output.
pub fn exit_taproot(
	user_pubkey: PublicKey,
	asp_pubkey: PublicKey,
	exit_delta: u16,
) -> taproot::TaprootSpendInfo {
	let combined_pk = musig::combine_keys([user_pubkey, asp_pubkey]);
	taproot::TaprootBuilder::new()
		.add_leaf(0, exit_clause(user_pubkey, exit_delta)).unwrap()
		.finalize(&util::SECP, combined_pk).unwrap()
}

/// Returns a scriptPubkey that can be used as a VTXO spk to let user
/// unilaterally exit the Ark
pub fn exit_spk(
	user_pubkey: PublicKey,
	asp_pubkey: PublicKey,
	exit_delta: u16,
) -> ScriptBuf {
	let taproot = exit_taproot(user_pubkey, asp_pubkey, exit_delta);
	ScriptBuf::new_p2tr_tweaked(taproot.output_key())
}

/// Create an exit tx.
///
/// When the `signature` argument is provided,
/// it will be placed in the input witness.
pub fn create_exit_tx(
	prevout: OutPoint,
	output: TxOut,
	signature: Option<&schnorr::Signature>,
) -> Transaction {
	Transaction {
		version: bitcoin::transaction::Version(3),
		lock_time: LockTime::ZERO,
		input: vec![TxIn {
			previous_output: prevout,
			script_sig: ScriptBuf::new(),
			sequence: Sequence::MAX,
			witness: {
				let mut ret = Witness::new();
				if let Some(sig) = signature {
					ret.push(&sig[..]);
				}
				ret
			},
		}],
		output: vec![output, fee::fee_anchor()],
	}
}


/// Type enum of [VtxoPolicy].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VtxoPolicyType {
	/// Standard VTXO output protected with a public key.
	Pubkey,
	/// A VTXO that represents an HTLC with the Ark server to send money.
	ServerHtlcSend,
	/// A VTXO that represents an HTLC with the Ark server to receive money.
	ServerHtlcRecv,
}

impl fmt::Display for VtxoPolicyType {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
	    match self {
			Self::Pubkey => f.write_str("pubkey"),
			Self::ServerHtlcSend => f.write_str("server-htlc-send"),
			Self::ServerHtlcRecv => f.write_str("server-htlc-receive"),
		}
	}
}

//TODO(stevenroose) document
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VtxoPolicy {
	/// Standard VTXO output protected with a public key.
	///
	/// This can be the result of either:
	/// - a board tx
	/// - a round
	/// - an arkoor tx
	/// - change from a LN payment
	Pubkey {
		user_pubkey: PublicKey,
	},
	/// A VTXO that represents an HTLC with the Ark server to send money.
	ServerHtlcSend {
		user_pubkey: PublicKey,
		payment_hash: sha256::Hash,
		htlc_expiry: u32,
	},
	/// A VTXO that represents an HTLC with the Ark server to receive money.
	ServerHtlcRecv {
		user_pubkey: PublicKey,
		payment_hash: sha256::Hash,
		htlc_expiry: u32,
	},
}


impl VtxoPolicy {
	/// Whether a [Vtxo] with this output can be spend in an arkoor tx.
	pub fn is_arkoor_compatible(&self) -> bool {
		match self {
			Self::Pubkey { .. } => true,
			Self::ServerHtlcSend { .. } => false,
			Self::ServerHtlcRecv { .. } => false,
		}
	}

	/// The public key used to cosign arkoor txs spending a [Vtxo] with this output.
	/// This will return [None] if [VtxoOutput::is_arkoor_compatible] returns false.
	pub fn arkoor_pubkey(&self) -> Option<PublicKey> {
		match self {
			Self::Pubkey { user_pubkey } => Some(*user_pubkey),
			Self::ServerHtlcSend { .. } => None,
			Self::ServerHtlcRecv { .. } => None,
		}
	}

	/// Returns the user pubkey associated with a [Vtxo] with this output.
	pub fn user_pubkey(&self) -> PublicKey {
		match self {
			Self::Pubkey { user_pubkey } => *user_pubkey,
			Self::ServerHtlcSend { user_pubkey, .. } => *user_pubkey,
			Self::ServerHtlcRecv { user_pubkey, .. } => *user_pubkey,
		}
	}

	pub(crate) fn taproot(
		&self,
		asp_pubkey: PublicKey,
		exit_delta: u16,
	) -> taproot::TaprootSpendInfo {
		match self {
			Self::Pubkey { user_pubkey } => {
				exit_taproot(*user_pubkey, asp_pubkey, exit_delta)
			},
			Self::ServerHtlcSend { user_pubkey, payment_hash, htlc_expiry } => {
				htlc_out_taproot(*payment_hash, asp_pubkey, *user_pubkey, exit_delta, *htlc_expiry)
			},
			Self::ServerHtlcRecv { user_pubkey, payment_hash, htlc_expiry } => {
				htlc_in_taproot(*payment_hash, asp_pubkey, *user_pubkey, exit_delta, *htlc_expiry)
			},
		}
	}

	pub(crate) fn script_pubkey(
		&self,
		asp_pubkey: PublicKey,
		exit_delta: u16,
	) -> ScriptBuf {
		let taproot = self.taproot(asp_pubkey, exit_delta);
		ScriptBuf::new_p2tr_tweaked(taproot.output_key())
	}

	pub(crate) fn txout(
		&self,
		amount: Amount,
		asp_pubkey: PublicKey,
		exit_delta: u16,
	) -> TxOut {
		TxOut {
			value: amount,
			script_pubkey: self.script_pubkey(asp_pubkey, exit_delta),
		}
	}
}

/// A transition from one genesis tx to the next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GenesisTransition {
	Cosigned {
		/// All the user cosign pubkeys signing the node.
		///
		/// Does not include asp pubkey.
		pubkeys: Vec<PublicKey>,
		signature: schnorr::Signature,
	},
	/// A regular arkoor spend, using the co-signed p2tr key-spend path.
	Arkoor {
		policy: VtxoPolicy,
		signature: Option<schnorr::Signature>,
	},
}

impl GenesisTransition {
	/// Taproot that this transition is satisfying.
	fn taproot(
		&self,
		asp_pubkey: PublicKey,
		expiry_height: BlockHeight,
		exit_delta: u16,
	) -> taproot::TaprootSpendInfo {
		match self {
			Self::Cosigned { pubkeys, .. } => {
				let agg_pk = musig::combine_keys(pubkeys.iter().copied().chain([asp_pubkey]));
				cosign_taproot(agg_pk, asp_pubkey, expiry_height)
			},
			Self::Arkoor { policy, .. } => policy.taproot(asp_pubkey, exit_delta),
		}
	}

	/// Output that this transition is spending.
	fn txout(
		&self,
		amount: Amount,
		asp_pubkey: PublicKey,
		expiry_height: BlockHeight,
		exit_delta: u16,
	) -> TxOut {
		let taproot = self.taproot(asp_pubkey, expiry_height, exit_delta);
		TxOut {
			value: amount,
			script_pubkey: ScriptBuf::new_p2tr_tweaked(taproot.output_key()),
		}
	}

	/// The transaction witness for this transition.
	fn witness(&self) -> Witness {
		match self {
			Self::Cosigned { signature, .. } => Witness::from_slice(&[&signature[..]]),
			Self::Arkoor { signature: Some(sig), .. } => Witness::from_slice(&[&sig[..]]),
			Self::Arkoor { signature: None, .. } => Witness::new(),
		}
	}

	/// Whether this transition is spending a policy that also contains an exit clause.
	fn has_exit(&self) -> bool {
		match self {
			Self::Cosigned { .. } => false,
			Self::Arkoor { .. } => true,
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GenesisItem {
	/// The transition from the previous tx to this one.
	pub(crate) transition: GenesisTransition,
	pub(crate) output_idx: u8,
	// NB empty for the first item
	pub(crate) other_outputs: Vec<TxOut>,
}

impl GenesisItem {
	fn tx(&self, prev: OutPoint, next: TxOut) -> Transaction {
		Transaction {
			version: bitcoin::transaction::Version(3),
			lock_time: bitcoin::absolute::LockTime::ZERO,
			input: vec![TxIn {
				previous_output: prev,
				script_sig: ScriptBuf::new(),
				sequence: Sequence::ZERO, //TODO(stevenroose) verify
				witness: self.transition.witness(),
			}],
			output: {
				let mut out = Vec::with_capacity(self.other_outputs.len() + 2);
				out.extend(self.other_outputs.iter().take(self.output_idx as usize).cloned());
				out.push(next);
				out.extend(self.other_outputs.iter().skip(self.output_idx as usize).cloned());
				out.push(fee::fee_anchor());
				out
			},
		}
	}
}

/// Type of the items yielded by [VtxoTxIter], the iterator returned by
/// [Vtxo::transactions].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct VtxoTxIterItem {
	/// The actual transaction.
	pub tx: Transaction,
	/// Whether this tx is an exit tx, meaning that it contains exit outputs.
	pub is_exit: bool,
}

//TODO(stevenroose) what do you guys think?
// impl std::ops::Deref for VtxoTxIterItem {
// 	type Target = Transaction;
// 	fn deref(&self) -> &Self::Target {
// 	    &self.tx
// 	}
// }

/// Iterator returned by [Vtxo::transactions].
pub struct VtxoTxIter<'a> {
	vtxo: &'a Vtxo,

	prev: OutPoint,
	genesis_idx: usize,
	current_amount: Amount,
	/// We're in the end part of the chain where txs are exit txs.
	/// This can only go from false to true, not back to false.
	exit: bool,
	done: bool,
}

impl<'a> VtxoTxIter<'a> {
	fn new(vtxo: &'a Vtxo) -> VtxoTxIter<'a> {
		// Add all the amounts that go into the other outputs.
		let onchain_amount = vtxo.amount() + vtxo.genesis.iter().map(|i| {
			i.other_outputs.iter().map(|o| o.value).sum()
		}).sum();
		VtxoTxIter {
			prev: vtxo.anchor_point,
			vtxo: vtxo,
			genesis_idx: 0,
			current_amount: onchain_amount,
			exit: false,
			done: false,
		}
	}
}

impl<'a> Iterator for VtxoTxIter<'a> {
	type Item = VtxoTxIterItem;

	fn next(&mut self) -> Option<Self::Item> {
		if self.done {
			return None;
		}

		let item = self.vtxo.genesis.get(self.genesis_idx).expect("broken impl");
		let next_amount = self.current_amount.checked_sub(
			item.other_outputs.iter().map(|o| o.value).sum()
		).expect("we calculated this amount beforehand");

		let next_output = if let Some(item) = self.vtxo.genesis.get(self.genesis_idx + 1) {
			self.exit = self.exit || item.transition.has_exit();
			item.transition.txout(
				next_amount,
				self.vtxo.asp_pubkey,
				self.vtxo.expiry_height,
				self.vtxo.exit_delta,
			)
		} else {
			// when we reach the end of the chain, we take the eventual output of the vtxo
			self.done = true;
			self.exit = true;
			self.vtxo.policy.txout(self.vtxo.amount, self.vtxo.asp_pubkey, self.vtxo.exit_delta)
		};

		let tx = item.tx(self.prev, next_output);
		self.prev = OutPoint::new(tx.compute_txid(), item.output_idx as u32);
		self.genesis_idx += 1;
		self.current_amount = next_amount;
		Some(VtxoTxIterItem { tx, is_exit: self.exit })
	}

	fn size_hint(&self) -> (usize, Option<usize>) {
		let len = self.vtxo.genesis.len().saturating_sub(self.genesis_idx);
		(len, Some(len))
	}
}

impl<'a> ExactSizeIterator for VtxoTxIter<'a> {}
impl<'a> FusedIterator for VtxoTxIter<'a> {}


/// Information that specifies a VTXO, independent of its origin.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VtxoSpec {
	pub policy: VtxoPolicy,
	pub amount: Amount,
	pub expiry_height: BlockHeight,
	pub asp_pubkey: PublicKey,
	pub exit_delta: u16,
}

impl VtxoSpec {
	/// The taproot spend info for the output of this [Vtxo].
	pub fn output_taproot(&self) -> taproot::TaprootSpendInfo {
		self.policy.taproot(self.asp_pubkey, self.exit_delta)
	}

	/// The scriptPubkey of the output of this [Vtxo].
	pub fn output_script_pubkey(&self) -> ScriptBuf {
		self.policy.script_pubkey(self.asp_pubkey, self.exit_delta)
	}

	/// The transaction output (eventual UTXO) of this [Vtxo].
	pub fn txout(&self) -> TxOut {
		self.policy.txout(self.amount, self.asp_pubkey, self.exit_delta)
	}
}

/// Represents a VTXO in the Ark.
///
/// Be mindful of calling [Clone] on a [Vtxo], as they can be of
/// non-negligible size. It is advised to use references where possible
/// or use an [std::rc::Rc] or [std::sync::Arc] if needed.
///
/// Implementations of [PartialEq], [Eq], [PartialOrd], [Ord] and [Hash] are
/// proxied to the implementation on [Vtxo::id].
#[derive(Debug, Clone)]
pub struct Vtxo {
	pub(crate) policy: VtxoPolicy,
	pub(crate) amount: Amount,
	pub(crate) expiry_height: BlockHeight,

	pub(crate) asp_pubkey: PublicKey,
	pub(crate) exit_delta: u16,

	pub(crate) anchor_point: OutPoint,
	pub(crate) genesis: Vec<GenesisItem>,

	// should be possible to calculate from all the rest, but is a good
	// "checksum" and should be fast accessible
	pub(crate) point: OutPoint,
}

impl Vtxo {
	/// This is the same as [Vtxo::point] but encoded as a byte array.
	pub fn id(&self) -> VtxoId {
		self.point.into()
	}

	/// Get the spec for this VTXO.
	pub fn spec(&self) -> VtxoSpec {
		VtxoSpec {
			policy: self.policy.clone(),
			amount: self.amount,
			expiry_height: self.expiry_height,
			asp_pubkey: self.asp_pubkey,
			exit_delta: self.exit_delta,
		}
	}

	/// The outpoint from which to build forfeit or OOR txs.
	///
	/// This can be an on-chain utxo or an off-chain vtxo.
	pub fn point(&self) -> OutPoint {
		self.point
	}

	pub fn amount(&self) -> Amount {
		self.amount
	}

	/// Returns the OOR depth of the vtxo.
	pub fn arkoor_depth(&self) -> u16 {
		self.genesis.iter().rev().take_while(|item| match item.transition {
			GenesisTransition::Cosigned { .. } => false,
			GenesisTransition::Arkoor { .. } => true,
		}).count() as u16
	}

	/// Get the payment hash if this vtxo is an HTLC send arkoor vtxo.
	pub fn server_htlc_out_payment_hash(&self) -> Option<sha256::Hash> {
		match self.policy {
			VtxoPolicy::ServerHtlcSend { payment_hash, .. } => Some(payment_hash),
			VtxoPolicy::ServerHtlcRecv { payment_hash, .. } => Some(payment_hash),
			VtxoPolicy::Pubkey { .. } => None,
		}
	}

	pub fn expiry_height(&self) -> BlockHeight {
		self.expiry_height
	}

	pub fn asp_pubkey(&self) -> PublicKey {
		self.asp_pubkey
	}

	pub fn exit_delta(&self) -> u16 {
		self.exit_delta
	}

	/// The UTXO that should be confirmed for this [Vtxo] to be valid.
	///
	/// It is the very root of the VTXO.
	pub fn chain_anchor(&self) -> OutPoint {
		self.anchor_point
	}

	pub fn policy(&self) -> &VtxoPolicy {
		&self.policy
	}

	/// Whether this [Vtxo] can be spend in an arkoor tx.
	pub fn is_arkoor_compatible(&self) -> bool {
		self.policy.is_arkoor_compatible()
	}

	/// The public key used to cosign arkoor txs spending this [Vtxo].
	/// This will return [None] if [Vtxo::is_arkoor_compatible] returns false.
	pub fn arkoor_pubkey(&self) -> Option<PublicKey> {
		self.policy.arkoor_pubkey()
	}

	/// Iterate over all arkoor pubkeys in the arkoor chain of this vtxo.
	///
	/// This does not include the current arkoor pubkey, for that use
	/// [Vtxo::arkoor_pubkey].
	pub fn past_arkoor_pubkeys(&self) -> impl Iterator<Item = PublicKey> + '_ {
		self.genesis.iter().filter_map(|g| {
			match g.transition {
				// NB in principle, a genesis item's transition MUST have
				// an arkoor pubkey, otherwise the vtxo is invalid
				GenesisTransition::Arkoor { ref policy, .. } => policy.arkoor_pubkey(),
				_ => None,
			}
		})
	}

	/// Returns the user pubkey associated with this [Vtxo].
	pub fn user_pubkey(&self) -> PublicKey {
		self.policy.user_pubkey()
	}

	/// The taproot spend info for the output of this [Vtxo].
	pub fn output_taproot(&self) -> taproot::TaprootSpendInfo {
		self.policy.taproot(self.asp_pubkey, self.exit_delta)
	}

	/// The scriptPubkey of the output of this [Vtxo].
	pub fn output_script_pubkey(&self) -> ScriptBuf {
		self.policy.script_pubkey(self.asp_pubkey, self.exit_delta)
	}

	/// The transaction output (eventual UTXO) of this [Vtxo].
	pub fn txout(&self) -> TxOut {
		self.policy.txout(self.amount, self.asp_pubkey, self.exit_delta)
	}

	/// Whether this VTXO contains our-of-round parts. This is true for both
	/// arkoor and lightning vtxos.
	pub fn is_arkoor(&self) -> bool {
		self.genesis.iter().any(|t| t.transition.has_exit())
	}

	/// Iterator that constructs all the exit txs for this [Vtxo].
	pub fn transactions(&self) -> VtxoTxIter {
		VtxoTxIter::new(self)
	}

	pub fn claim_satisfaction_weight(&self)  -> Weight {
		match self.policy {
			VtxoPolicy::Pubkey { .. } => VTXO_CLAIM_INPUT_WEIGHT,
			//TODO(stevenroose) think about this. it's the same if you use keyspend
			// but it's not the same if you have to use exit spend
			// I guess the same holds for any vtxo
			VtxoPolicy::ServerHtlcSend { .. } => VTXO_CLAIM_INPUT_WEIGHT,
			VtxoPolicy::ServerHtlcRecv { .. } => VTXO_CLAIM_INPUT_WEIGHT,
		}
	}

	/// Fully validate this VTXO.
	//TODO(stevenroose) complete docs, mention anchor etc
	pub fn validate(&self, chain_anchor_tx: &Transaction) -> Result<Validation, VtxoValidationError> {
		self::validation::validate(&self, chain_anchor_tx)
	}
}

impl PartialEq for Vtxo {
	fn eq(&self, other: &Self) -> bool {
		PartialEq::eq(&self.id(), &other.id())
	}
}

impl Eq for Vtxo {}

impl PartialOrd for Vtxo {
	fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
		PartialOrd::partial_cmp(&self.id(), &other.id())
	}
}

impl Ord for Vtxo {
	fn cmp(&self, other: &Self) -> std::cmp::Ordering {
		Ord::cmp(&self.id(), &other.id())
	}
}

impl std::hash::Hash for Vtxo {
	fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
		std::hash::Hash::hash(&self.id(), state)
	}
}

/// The byte used to encode the [VtxoOutput::Regular] output type.
const VTXO_TYPE_REGULAR: u8 = 0x01;

/// The byte used to encode the [VtxoOutput::ServerHtlcSend] output type.
const VTXO_TYPE_SERVER_HTLC_SEND: u8 = 0x02;

/// The byte used to encode the [VtxoOutput::ServerHtlcRecv] output type.
const VTXO_TYPE_SERVER_HTLC_RECV: u8 = 0x03;

impl ProtocolEncoding for VtxoPolicy {
	fn encode<W: io::Write + ?Sized>(&self, w: &mut W) -> Result<(), io::Error> {
		match self {
			Self::Pubkey { user_pubkey } => {
				w.emit_u8(VTXO_TYPE_REGULAR)?;
				user_pubkey.encode(w)?;
			},
			Self::ServerHtlcSend { user_pubkey, payment_hash, htlc_expiry } => {
				w.emit_u8(VTXO_TYPE_SERVER_HTLC_SEND)?;
				user_pubkey.encode(w)?;
				payment_hash.encode(w)?;
				w.emit_u32(*htlc_expiry)?;
			},
			Self::ServerHtlcRecv { user_pubkey, payment_hash, htlc_expiry } => {
				w.emit_u8(VTXO_TYPE_SERVER_HTLC_RECV)?;
				user_pubkey.encode(w)?;
				payment_hash.encode(w)?;
				w.emit_u32(*htlc_expiry)?;
			},
		}
		Ok(())
	}

	fn decode<R: io::Read + ?Sized>(r: &mut R) -> Result<Self, ProtocolDecodingError> {
		match r.read_u8()? {
			VTXO_TYPE_REGULAR => {
				let user_pubkey = PublicKey::decode(r)?;
				Ok(Self::Pubkey { user_pubkey })
			},
			VTXO_TYPE_SERVER_HTLC_SEND => {
				let user_pubkey = PublicKey::decode(r)?;
				let payment_hash = sha256::Hash::decode(r)?;
				let htlc_expiry = r.read_u32()?;
				Ok(Self::ServerHtlcSend { user_pubkey, payment_hash, htlc_expiry })
			},
			VTXO_TYPE_SERVER_HTLC_RECV => {
				let user_pubkey = PublicKey::decode(r)?;
				let payment_hash = sha256::Hash::decode(r)?;
				let htlc_expiry = r.read_u32()?;
				Ok(Self::ServerHtlcSend { user_pubkey, payment_hash, htlc_expiry })
			},
			v => Err(ProtocolDecodingError::invalid(format_args!(
				"invalid VtxoType type byte: {v:x}",
			))),
		}
	}
}

impl ProtocolEncoding for GenesisTransition {
	fn encode<W: io::Write + ?Sized>(&self, w: &mut W) -> Result<(), io::Error> {
		match self {
			Self::Cosigned { pubkeys, signature } => {
				w.emit_u8(1)?;
				w.emit_u16(pubkeys.len().try_into().expect("cosign pubkey length overflow"))?;
				for pk in pubkeys {
					pk.encode(w)?;
				}
				signature.encode(w)?;
			},
			Self::Arkoor { policy, signature } => {
				w.emit_u8(2)?;
				policy.encode(w)?;
				signature.encode(w)?;
			},
		}
		Ok(())
	}

	fn decode<R: io::Read + ?Sized>(r: &mut R) -> Result<Self, ProtocolDecodingError> {
		match r.read_u8()? {
			1 => {
				let nb_pubkeys = r.read_u16()? as usize;
				let mut pubkeys = Vec::with_capacity(nb_pubkeys);
				for _ in 0..nb_pubkeys {
					pubkeys.push(PublicKey::decode(r)?);
				}
				let signature = schnorr::Signature::decode(r)?;
				Ok(Self::Cosigned { pubkeys, signature })
			},
			2 => {
				let policy = VtxoPolicy::decode(r)?;
				let signature = Option::<schnorr::Signature>::decode(r)?;
				Ok(Self::Arkoor { policy, signature })
			},
			v => Err(ProtocolDecodingError::invalid(format_args!(
				"invalid GenesisTransistion type byte: {v:x}",
			))),
		}
	}
}

impl ProtocolEncoding for Vtxo {
	fn encode<W: io::Write + ?Sized>(&self, w: &mut W) -> Result<(), io::Error> {
		w.emit_u16(VTXO_ENCODING_VERSION)?;
		w.emit_u64(self.amount.to_sat())?;
		w.emit_u32(self.expiry_height)?;
		self.asp_pubkey.encode(w)?;
		w.emit_u16(self.exit_delta)?;
		self.anchor_point.encode(w)?;

		w.emit_u8(self.genesis.len().try_into().expect("genesis length overflow"))?;
		for item in &self.genesis {
			item.transition.encode(w)?;
			let nb_outputs = item.other_outputs.len() + 1;
			w.emit_u8(nb_outputs.try_into().expect("genesis item output length overflow"))?;
			w.emit_u8(item.output_idx)?;
			for txout in &item.other_outputs {
				txout.encode(w)?;
			}
		}

		self.policy.encode(w)?;
		self.point.encode(w)?;
		Ok(())
	}

	fn decode<R: io::Read + ?Sized>(r: &mut R) -> Result<Self, ProtocolDecodingError> {
		let version = r.read_u16()?;
		if version != VTXO_ENCODING_VERSION {
			return Err(ProtocolDecodingError::invalid(format_args!(
				"invalid Vtxo encoding version byte: {version:x}",
			)));
		}

		let amount = Amount::from_sat(r.read_u64()?);
		let expiry_height = r.read_u32()?;
		let asp_pubkey = PublicKey::decode(r)?;
		let exit_delta = r.read_u16()?;
		let anchor_point = OutPoint::decode(r)?;

		let nb_genesis_items = r.read_u8()? as usize;
		let mut genesis = Vec::with_capacity(nb_genesis_items);
		for _ in 0..nb_genesis_items {
			let transition = GenesisTransition::decode(r)?;
			let nb_outputs = r.read_u8()? as usize;
			let output_idx = r.read_u8()?;
			let nb_other = nb_outputs.checked_sub(1)
				.ok_or_else(|| ProtocolDecodingError::invalid("genesis item with 0 outputs"))?;
			let mut other_outputs = Vec::with_capacity(nb_other);
			for _ in 0..nb_other {
				other_outputs.push(TxOut::decode(r)?);
			}
			genesis.push(GenesisItem { transition, output_idx, other_outputs });
		}

		let output = VtxoPolicy::decode(r)?;
		let point = OutPoint::decode(r)?;

		Ok(Self {
			amount, expiry_height, asp_pubkey, exit_delta, anchor_point, genesis, policy: output, point,
		})
	}
}


#[cfg(test)]
pub mod test {
	use bitcoin::consensus::encode::serialize_hex;
	use bitcoin::key::Keypair;
	use bitcoin::CompressedPublicKey;
	use crate::encode::test::encoding_roundtrip;
	use crate::test::dummy::{self, dummy_outpoint, DummyVtxoBuilder};

use super::*;

	#[test]
	fn vtxo_roundtrips() {
		let pk = "034b56997a369b627dae1621c603bbf2466b8369b37724cc902c5f1b434fc6a38a".parse().unwrap();
		let txout = TxOut {
			value: Amount::from_sat(5_000),
			script_pubkey: ScriptBuf::new_p2wpkh(
				&CompressedPublicKey::try_from(bitcoin::PublicKey::new(pk)).unwrap()
					.wpubkey_hash(),
			),
		};

		let mut vtxo = Vtxo {
			amount: Amount::from_sat(10_111),
			expiry_height: 1234,
			asp_pubkey: dummy::dummy_asp_pubkey(),
			exit_delta: 24,
			anchor_point: dummy::dummy_outpoint(1),
			genesis: vec![
				GenesisItem {
					transition: GenesisTransition::Cosigned {
						pubkeys: vec![pk],
						signature: dummy::dummy_signature(),
					},
					output_idx: 1,
					other_outputs: vec![txout.clone()],
				},
			],
			policy: VtxoPolicy::Pubkey { user_pubkey: dummy::dummy_user_pubkey() },
			point: dummy_outpoint(2),
		};
		encoding_roundtrip(&vtxo);

		// add genesis item
		vtxo.genesis.push(GenesisItem {
			transition: GenesisTransition::Arkoor {
				policy: VtxoPolicy::Pubkey { user_pubkey: dummy::dummy_user_pubkey() },
				signature: None,
			},
			output_idx: 0,
			other_outputs: vec![],
		});
		encoding_roundtrip(&vtxo);

		// add other output
		vtxo.genesis[1].other_outputs.push(txout);
		encoding_roundtrip(&vtxo);

		// put signature
		match vtxo.genesis.get_mut(1).unwrap().transition {
			GenesisTransition::Arkoor { ref mut signature, .. } => {
				*signature = Some(dummy::dummy_signature());
			},
			_ => unreachable!(),
		}
		encoding_roundtrip(&vtxo);

		// change output
		vtxo.policy = VtxoPolicy::ServerHtlcSend {
			user_pubkey: dummy::dummy_user_pubkey(),
			payment_hash: sha256::Hash::hash(&[4, 5]),
			htlc_expiry: 56789,
		};
		encoding_roundtrip(&vtxo);
	}


	#[test]
	fn arkoor_depth() {
		// board
		assert_eq!(DummyVtxoBuilder::new(1).build_board().arkoor_depth(), 0);

		// round
		assert_eq!(DummyVtxoBuilder::new(2).build_round().arkoor_depth(), 0);

		// arkoor
		let mut builder = DummyVtxoBuilder::new(3);
		builder.build_round();
		let (v1, v2) = builder.build_arkoor();
		assert_eq!(v1.arkoor_depth(), 1);
		assert_eq!(v2.arkoor_depth(), 1);

		let (v1, v2) = builder.build_arkoor();
		assert_eq!(v1.arkoor_depth(), 2);
		assert_eq!(v2.arkoor_depth(), 2);
	}

	#[test]
	fn vtxo_examples() {
		//! Naive enumeration of the different constructions and assertions that
		//! the resulting transactions don't change.

		let asp_key = Keypair::from_str("916da686cedaee9a9bfb731b77439f2a3f1df8664e16488fba46b8d2bfe15e92").unwrap();
		let anchor = OutPoint::new(Txid::hash(&[1]), 1);

		let trans_cosigned_key = Keypair::from_str("234a9ec74ab6e64818d6f18f1bb28136ffd9f475e2ddab42d68852b6e2f7c448").unwrap();
		//TODO(stevenroose) fix sig and validate
		let trans_cosigned_sig = schnorr::Signature::from_str("f0d38fc6f9c83d77451ddb9e35efd7534c1704570d4316674a4db19289d455ed1fca8d128758ad32d7e7020e7ea0906fca73de72092c6da1ca058cca7d244195").unwrap();
		let trans_cosigned = GenesisTransition::Cosigned {
			pubkeys: vec![trans_cosigned_key.public_key(), asp_key.public_key()],
			signature: trans_cosigned_sig,
		};
		let item_cosigned_other_1 = TxOut {
			value: Amount::from_sat(1000),
			script_pubkey: ScriptBuf::from_hex("76a9143000122995744cb3a6ba10bed0f77fb1531bfc7988ac").unwrap(),
		};
		let item_cosigned_other_2 = TxOut {
			value: Amount::from_sat(2000),
			script_pubkey: ScriptBuf::from_hex("76a914ee7772dc0f9d62b5a637e5f95244846ad405681888ac").unwrap(),
		};
		let item_cosigned = GenesisItem {
			transition: trans_cosigned,
			output_idx: 2,
			other_outputs: vec![item_cosigned_other_1, item_cosigned_other_2],
		};

		let user_key1 = Keypair::from_str("8a3fbb36efb8b6bc205a2e67dbc2a7a17e6e7764219fc7bbfd0bf910a3c181d1").unwrap();
		let vtxo1 = Vtxo {
			policy: VtxoPolicy::Pubkey { user_pubkey: user_key1.public_key() },
			amount: Amount::from_sat(5000),
			expiry_height: 101_010,
			asp_pubkey: asp_key.public_key(),
			exit_delta: 2016,
			anchor_point: anchor,
			genesis: vec![item_cosigned],
			point: "03ba805baa1afa377e7302cfd7df400165686211ea365fee466c37f95f3dae50:2".parse().unwrap(),
		};

		let tx1 = "030000000001019c12cfdc04c74584d787ac3d23772132c18524bc7ab28dec4219b8fc5b425f7001000000000000000004e8030000000000001976a9143000122995744cb3a6ba10bed0f77fb1531bfc7988acd0070000000000001976a914ee7772dc0f9d62b5a637e5f95244846ad405681888ac8813000000000000225120f9f84daf79bc2baf46cb3fa2750918c95b4cc89f9d90871489a48291292fe41c00000000000000000451024e730140f0d38fc6f9c83d77451ddb9e35efd7534c1704570d4316674a4db19289d455ed1fca8d128758ad32d7e7020e7ea0906fca73de72092c6da1ca058cca7d24419500000000";
		let mut txs = vtxo1.transactions();
		assert_eq!(serialize_hex(&txs.next().unwrap().tx), tx1);
		assert!(txs.next().is_none());
		encoding_roundtrip(&vtxo1);

		//
		// ADD ARKOOR TRANSITION
		//

		//TODO(stevenroose) fix sig and validate
		let trans_arkoor1_sig = schnorr::Signature::from_str("1b89a725feddbd673d4cd8e5a54a421b3538ecd45052c47ee4bec82600b87b17380734359e14bc3f8cb6a8fccf1bfbabdb6164107103b20fe35099efad14f071").unwrap();
		let trans_arkoor1 = GenesisTransition::Arkoor {
			policy: vtxo1.policy.clone(),
			signature: Some(trans_arkoor1_sig),
		};
		let item_arkoor1_other1 = TxOut {
			value: Amount::from_sat(1000),
			script_pubkey: ScriptBuf::from_hex("76a914ee7772dc0f9d62b5a637e5f95244846ad405681888ac").unwrap(),
		};
		let item_arkoor1 = GenesisItem {
			transition: trans_arkoor1,
			output_idx: 0,
			other_outputs: vec![item_arkoor1_other1],
		};

		let user_key2 = Keypair::from_str("320300548830af56f08d502cad5eb556b1c58138ccd13127dbe1d9c94d9fd362").unwrap();
		let mut vtxo2 = vtxo1;
		vtxo2.amount = Amount::from_sat(4000);
		vtxo2.policy = VtxoPolicy::Pubkey { user_pubkey: user_key2.public_key() };
		vtxo2.genesis.push(item_arkoor1);
		let tx2 = "03000000000101f72213327a0ef20d4b53b0f3a596532112c092814b69bc25567f012e843889b002000000000000000003a00f000000000000225120dd79b62266ef497eabe3fa3f38258392b37cc6ea70ded9fe8c48933b008edbf9e8030000000000001976a914ee7772dc0f9d62b5a637e5f95244846ad405681888ac00000000000000000451024e7301401b89a725feddbd673d4cd8e5a54a421b3538ecd45052c47ee4bec82600b87b17380734359e14bc3f8cb6a8fccf1bfbabdb6164107103b20fe35099efad14f07100000000";
		let mut txs = vtxo2.transactions();
		assert_eq!(serialize_hex(&txs.next().unwrap().tx), tx1);
		assert_eq!(serialize_hex(&txs.next().unwrap().tx), tx2);
		assert!(txs.next().is_none());
		encoding_roundtrip(&vtxo2);

		//
		// ADD HTLC_OUT TRANSITION
		//

		let trans_arkoor2_sig = schnorr::Signature::from_str("76c1afb5d1ef46618684a7c4e97b39c5eb4751a1c3ccc35f3dd7f947b2a1fe8f2e969b40bd51f3341b0bb1ff61c77031788301524b799f80efede99bae81aa8b").unwrap();
		let trans_arkoor2 = GenesisTransition::Arkoor {
			policy: vtxo2.policy.clone(),
			signature: Some(trans_arkoor2_sig),
		};
		let item_arkoor2_other1 = TxOut {
			value: Amount::from_sat(500),
			script_pubkey: ScriptBuf::from_hex("5120484f64ec686809024c5e3cc623849d4302a2b23633ff30544996b02822f556ae").unwrap(),
		};
		let item_arkoor2 = GenesisItem {
			transition: trans_arkoor2,
			output_idx: 1,
			other_outputs: vec![item_arkoor2_other1],
		};
		let htlc_out_key = Keypair::from_str("1dfe8e234ecab3fd073f02fb1ab0782161311f4b0f1c1cd88dbe70b0f760b96d").unwrap();
		let htlc_out_payment_hash = sha256::Hash::hash("payment".as_bytes());
		let mut vtxo3 = vtxo2;
		vtxo3.amount = Amount::from_sat(3500);
		vtxo3.policy = VtxoPolicy::ServerHtlcSend {
			user_pubkey: htlc_out_key.public_key(),
			payment_hash: htlc_out_payment_hash,
			htlc_expiry: 100999,
		};
		vtxo3.genesis.push(item_arkoor2);
		let tx3 = "03000000000101ac661ff7d0017e5e0ff3f08eb7f0342df8e267c60fd4b11bca3d99a841d7b42800000000000000000003f401000000000000225120484f64ec686809024c5e3cc623849d4302a2b23633ff30544996b02822f556aeac0d000000000000225120123bd1718d0bd1d886d0b54c02a0b37c28cb04cce8f9631e0111ceb89ce92c7800000000000000000451024e73014076c1afb5d1ef46618684a7c4e97b39c5eb4751a1c3ccc35f3dd7f947b2a1fe8f2e969b40bd51f3341b0bb1ff61c77031788301524b799f80efede99bae81aa8b00000000";
		let mut txs = vtxo3.transactions();
		assert_eq!(serialize_hex(&txs.next().unwrap().tx), tx1);
		assert_eq!(serialize_hex(&txs.next().unwrap().tx), tx2);
		assert_eq!(serialize_hex(&txs.next().unwrap().tx), tx3);
		assert!(txs.next().is_none());
		encoding_roundtrip(&vtxo3);
	}
}
