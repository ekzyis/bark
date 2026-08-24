//! Discreet Log Contracts on Ark.
//!
//! DLCs are settled between a user and the Ark server (the server is the counterparty) by spending
//! a dedicated tap leaf on the funding VTXO:
//!
//! ```text
//!   <user> OP_CHECKSIGVERIFY <server> OP_CHECKSIG
//! ```
//!
//! Each party contributes a BIP340 Schnorr adaptor signature over the CET leaf sighash, locked to
//! the oracle's outcome point `T`. When the oracle attests an outcome it reveals the scalar `t`
//! (with `t*G == T`), which completes both adaptor signatures into ordinary BIP340 signatures — but
//! only for the CET of the attested outcome. A separate `OP_CLTV` refund leaf, cosigned 2-of-2 by
//! user+server, is the "oracle never attests" safety valve and must sit before the VTXO's expiry
//! height.

use bitcoin::hashes::{sha256, Hash, HashEngine};
use bitcoin::secp256k1::{
	schnorr, Keypair, Parity, PublicKey, Scalar, SecretKey, XOnlyPublicKey,
};
use bitcoin::sighash::{Prevouts, SighashCache, TapSighashType};
use bitcoin::taproot::{ControlBlock, LeafVersion, TapLeafHash, TaprootSpendInfo, TaprootBuilder};
use bitcoin::{opcodes, ScriptBuf, TapSighash, Transaction, TxOut};

use bitcoin_ext::BlockHeight;

use crate::musig::{self, PartialSignature, PublicNonce};
use crate::SECP;

/// Serialized size of an [AdaptorSignature]: compressed nonce point `R` (33) + `s'` (32).
pub const ADAPTOR_SIGNATURE_SIZE: usize = 65;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DlcError {
	#[error("adaptor signature does not verify against the signer key and adaptor point")]
	InvalidAdaptorSignature,
	#[error("malformed adaptor signature encoding")]
	MalformedAdaptorSignature,
}

/// Reduce a secret key to a scalar usable as an EC tweak.
fn to_scalar(sk: &SecretKey) -> Scalar {
	Scalar::from_be_bytes(sk.secret_bytes()).expect("secret key is a valid scalar")
}

/// The even-Y x-only pubkey of a secret key, plus the secret adjusted so that
/// `d_eff * G == lift_x(P)` — i.e. the BIP340 signing secret.
fn even_key(secret: &SecretKey) -> (SecretKey, XOnlyPublicKey) {
	let (xonly, parity) = PublicKey::from_secret_key(&SECP, secret).x_only_public_key();
	let d_eff = if parity == Parity::Even { *secret } else { secret.negate() };
	(d_eff, xonly)
}

/// BIP340 challenge `e = H_tag("BIP0340/challenge", R_x || P_x || m)` as a scalar.
fn bip340_challenge(r_x: &XOnlyPublicKey, p_x: &XOnlyPublicKey, msg: &[u8; 32]) -> Scalar {
	let tag = sha256::Hash::hash(b"BIP0340/challenge");
	let mut eng = sha256::Hash::engine();
	eng.input(tag.as_ref());
	eng.input(tag.as_ref());
	eng.input(&r_x.serialize());
	eng.input(&p_x.serialize());
	eng.input(&msg[..]);
	let e = sha256::Hash::from_engine(eng);
	Scalar::from_be_bytes(e.to_byte_array()).expect("challenge is a valid scalar")
}

/// A BIP340 single-key Schnorr adaptor signature: the signer's nonce point `R = r*G`
/// and the adaptor scalar `s' = r + e*x`. It becomes a valid BIP340 signature once
/// completed with the oracle scalar `t` (see [adaptor_complete]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdaptorSignature {
	r: PublicKey,
	s_prime: SecretKey,
}

impl AdaptorSignature {
	/// The signer's nonce point `R`.
	pub fn nonce(&self) -> PublicKey {
		self.r
	}

	pub fn serialize(&self) -> [u8; ADAPTOR_SIGNATURE_SIZE] {
		let mut buf = [0u8; ADAPTOR_SIGNATURE_SIZE];
		buf[..33].copy_from_slice(&self.r.serialize());
		buf[33..].copy_from_slice(&self.s_prime.secret_bytes());
		buf
	}

	pub fn from_slice(bytes: &[u8]) -> Result<Self, DlcError> {
		if bytes.len() != ADAPTOR_SIGNATURE_SIZE {
			return Err(DlcError::MalformedAdaptorSignature);
		}
		let r = PublicKey::from_slice(&bytes[..33])
			.map_err(|_| DlcError::MalformedAdaptorSignature)?;
		let s_prime = SecretKey::from_slice(&bytes[33..])
			.map_err(|_| DlcError::MalformedAdaptorSignature)?;
		Ok(Self { r, s_prime })
	}
}

/// Produce an adaptor signature on `msg` under `secret`, locked to `adaptor_point`.
///
/// The nonce is ground so that the completed signature's nonce point `R + T` is even-Y,
/// as BIP340 requires.
pub fn adaptor_sign(
	secret: &SecretKey,
	msg: &[u8; 32],
	adaptor_point: &PublicKey,
) -> AdaptorSignature {
	let (d_eff, p_xonly) = even_key(secret);
	loop {
		let r_sk = SecretKey::new(&mut bitcoin::secp256k1::rand::thread_rng());
		let r_point = PublicKey::from_secret_key(&SECP, &r_sk);
		let r_a = r_point.combine(adaptor_point).expect("R + T is not infinity");
		let (r_a_xonly, r_a_parity) = r_a.x_only_public_key();
		if r_a_parity != Parity::Even {
			continue;
		}

		let e = bip340_challenge(&r_a_xonly, &p_xonly, msg);
		let s_prime = d_eff.mul_tweak(&e).expect("e*x valid")
			.add_tweak(&to_scalar(&r_sk)).expect("r + e*x valid");
		return AdaptorSignature { r: r_point, s_prime };
	}
}

/// Verify an adaptor signature *before* the oracle attests: checks `s'*G == R + e*P` and
/// that `R + T` is even-Y (so completion yields a valid BIP340 signature). `signer` is
/// the x-only key the completed signature will verify under.
pub fn adaptor_verify(
	sig: &AdaptorSignature,
	signer: &XOnlyPublicKey,
	msg: &[u8; 32],
	adaptor_point: &PublicKey,
) -> bool {
	let r_a = sig.r.combine(adaptor_point).expect("R + T is not infinity");
	let (r_a_xonly, r_a_parity) = r_a.x_only_public_key();
	if r_a_parity != Parity::Even {
		return false;
	}
	let e = bip340_challenge(&r_a_xonly, signer, msg);
	let lhs = PublicKey::from_secret_key(&SECP, &sig.s_prime);
	let p_even = signer.public_key(Parity::Even);
	let ep = p_even.mul_tweak(&SECP, &e).expect("e*P valid");
	let rhs = sig.r.combine(&ep).expect("R + e*P is not infinity");
	lhs == rhs
}

/// Complete an adaptor signature into a valid BIP340 signature with the oracle scalar `t`.
pub fn adaptor_complete(sig: &AdaptorSignature, t: &SecretKey) -> schnorr::Signature {
	let t_point = PublicKey::from_secret_key(&SECP, t);
	let r_a = sig.r.combine(&t_point).expect("R + T is not infinity");
	let s = sig.s_prime.add_tweak(&to_scalar(t)).expect("s' + t valid");

	let mut bytes = [0u8; 64];
	bytes[..32].copy_from_slice(&r_a.x_only_public_key().0.serialize());
	bytes[32..].copy_from_slice(&s.secret_bytes());
	schnorr::Signature::from_slice(&bytes).expect("well-formed signature bytes")
}

/// Recover the oracle scalar `t` from an adaptor signature and its completion: `t = s - s'`.
pub fn adaptor_extract(sig: &AdaptorSignature, completed: &schnorr::Signature) -> SecretKey {
	let s = SecretKey::from_slice(&completed.serialize()[32..]).expect("valid s");
	s.add_tweak(&to_scalar(&sig.s_prime.negate())).expect("s - s' valid")
}

/// The oracle's attestation point for `outcome`: `T = R_o + e_o*P_o` (even lifts), where
/// `e_o = H_BIP340(x(R_o) || x(P_o) || outcome)`. This is the adaptor point CETs for
/// `outcome` are locked to; the oracle later reveals a scalar `t` with `t*G == T`.
pub fn oracle_attestation_point(
	oracle: &XOnlyPublicKey,
	oracle_nonce: &XOnlyPublicKey,
	outcome: &[u8; 32],
) -> PublicKey {
	let e = bip340_challenge(oracle_nonce, oracle, outcome);
	let r_even = oracle_nonce.public_key(Parity::Even);
	let p_even = oracle.public_key(Parity::Even);
	r_even.combine(&p_even.mul_tweak(&SECP, &e).expect("e*P_o valid"))
		.expect("R_o + e*P_o is not infinity")
}

/// The Construction L funding output: a taproot with the user+server MuSig aggregate as
/// internal key, a CET leaf (`<user> CHECKSIGVERIFY <server> CHECKSIG`) and a refund leaf
/// (`CLTV` under the aggregate key).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DlcFunding {
	pub user_pubkey: PublicKey,
	pub server_pubkey: PublicKey,
	/// Absolute block height after which the refund leaf becomes spendable. Must be less
	/// than the funding VTXO's expiry height.
	pub refund_height: BlockHeight,
}

impl DlcFunding {
	pub fn new(user_pubkey: PublicKey, server_pubkey: PublicKey, refund_height: BlockHeight) -> Self {
		Self { user_pubkey, server_pubkey, refund_height }
	}

	/// The internal (key-path) key: the user+server MuSig aggregate. Also the key that
	/// signs the refund leaf.
	pub fn internal_key(&self) -> XOnlyPublicKey {
		musig::combine_keys([self.user_pubkey, self.server_pubkey]).x_only_public_key().0
	}

	pub fn user_xonly(&self) -> XOnlyPublicKey {
		self.user_pubkey.x_only_public_key().0
	}

	pub fn server_xonly(&self) -> XOnlyPublicKey {
		self.server_pubkey.x_only_public_key().0
	}

	/// The CET leaf: `<user> OP_CHECKSIGVERIFY <server> OP_CHECKSIG`.
	pub fn cet_leaf(&self) -> ScriptBuf {
		bitcoin::Script::builder()
			.push_x_only_key(&self.user_xonly())
			.push_opcode(opcodes::all::OP_CHECKSIGVERIFY)
			.push_x_only_key(&self.server_xonly())
			.push_opcode(opcodes::all::OP_CHECKSIG)
			.into_script()
	}

	/// The refund leaf: `CLTV(refund_height)` then a checksig under the aggregate key.
	pub fn refund_leaf(&self) -> ScriptBuf {
		crate::scripts::timelock_sign(self.refund_height, self.internal_key())
	}

	pub fn taproot(&self) -> TaprootSpendInfo {
		TaprootBuilder::new()
			.add_leaf(1, self.cet_leaf()).expect("valid cet leaf")
			.add_leaf(1, self.refund_leaf()).expect("valid refund leaf")
			.finalize(&SECP, self.internal_key()).expect("valid taproot")
	}

	pub fn script_pubkey(&self) -> ScriptBuf {
		ScriptBuf::new_p2tr_tweaked(self.taproot().output_key())
	}

	pub fn cet_control_block(&self) -> ControlBlock {
		self.taproot()
			.control_block(&(self.cet_leaf(), LeafVersion::TapScript))
			.expect("cet leaf in tree")
	}

	pub fn refund_control_block(&self) -> ControlBlock {
		self.taproot()
			.control_block(&(self.refund_leaf(), LeafVersion::TapScript))
			.expect("refund leaf in tree")
	}

	/// The sighash for spending `funding` (this output) via `leaf` in `tx` at `input_idx`.
	fn leaf_sighash(
		&self,
		tx: &Transaction,
		funding: &TxOut,
		input_idx: usize,
		leaf: &ScriptBuf,
	) -> TapSighash {
		let leaf_hash = TapLeafHash::from_script(leaf, LeafVersion::TapScript);
		SighashCache::new(tx).taproot_script_spend_signature_hash(
			input_idx, &Prevouts::All(std::slice::from_ref(funding)),
			leaf_hash, TapSighashType::Default,
		).expect("all prevouts provided")
	}

	/// Sighash for a CET spending the funding output via the CET leaf.
	pub fn cet_sighash(&self, funding: &TxOut, cet_tx: &Transaction, input_idx: usize) -> TapSighash {
		self.leaf_sighash(cet_tx, funding, input_idx, &self.cet_leaf())
	}

	/// Sighash for a refund tx spending the funding output via the refund leaf.
	pub fn refund_sighash(&self, funding: &TxOut, refund_tx: &Transaction, input_idx: usize) -> TapSighash {
		self.leaf_sighash(refund_tx, funding, input_idx, &self.refund_leaf())
	}
}

/// The server's adaptor signature on a CET leaf sighash, locked to the oracle outcome
/// point. The server holds only its own key; this is a single-key BIP340 adaptor sig.
pub fn server_adaptor_sign(
	server_keypair: &Keypair,
	cet_sighash: TapSighash,
	oracle_point: &PublicKey,
) -> AdaptorSignature {
	adaptor_sign(&server_keypair.secret_key(), &cet_sighash.to_byte_array(), oracle_point)
}

/// Verify the user's adaptor signature on a CET leaf sighash before the server commits
/// its own. `user` is the x-only key from the CET leaf.
pub fn verify_user_adaptor_sig(
	user: &XOnlyPublicKey,
	cet_sighash: TapSighash,
	oracle_point: &PublicKey,
	sig: &AdaptorSignature,
) -> Result<(), DlcError> {
	if adaptor_verify(sig, user, &cet_sighash.to_byte_array(), oracle_point) {
		Ok(())
	} else {
		Err(DlcError::InvalidAdaptorSignature)
	}
}

/// The server's MuSig partial signature on the refund leaf sighash, given the user's
/// public nonce. The refund leaf is a plain checksig under the aggregate key (no oracle,
/// no adaptor, no taptweak — it is a script-path spend), so this is standard 2-of-2
/// MuSig cosigning, mirroring [`crate::arkoor::ArkoorBuilder::server_cosign`].
pub fn server_refund_cosign(
	server_keypair: &Keypair,
	funding: &DlcFunding,
	refund_sighash: TapSighash,
	user_pub_nonce: &PublicNonce,
) -> (PublicNonce, PartialSignature) {
	musig::deterministic_partial_sign(
		server_keypair,
		[funding.user_pubkey],
		&[user_pub_nonce],
		refund_sighash.to_byte_array(),
		None,
	)
}

#[cfg(test)]
mod test {
	use super::*;

	use bitcoin::secp256k1::{rand, Message};
	use bitcoin::{absolute, Amount, OutPoint, Sequence, Txid, TxIn, Witness};
	use bitcoin::transaction::Version;

	fn spend_tx(prev: OutPoint, locktime: absolute::LockTime, sequence: Sequence, pay_to: XOnlyPublicKey) -> Transaction {
		Transaction {
			version: Version::TWO,
			lock_time: locktime,
			input: vec![TxIn {
				previous_output: prev,
				script_sig: ScriptBuf::new(),
				sequence,
				witness: Witness::new(),
			}],
			output: vec![TxOut {
				value: Amount::from_sat(99_000),
				script_pubkey: ScriptBuf::new_p2tr(&SECP, pay_to, None),
			}],
		}
	}

	#[test]
	fn adaptor_roundtrip_and_extract() {
		let signer = SecretKey::new(&mut rand::thread_rng());
		let (_, signer_x) = even_key(&signer);
		let oracle = SecretKey::new(&mut rand::thread_rng());
		let oracle_nonce = SecretKey::new(&mut rand::thread_rng());
		let (_, oracle_x) = even_key(&oracle);
		let (_, oracle_nonce_x) = even_key(&oracle_nonce);
		let outcome = *b"team-A-wins.....................";

		let t_point = oracle_attestation_point(&oracle_x, &oracle_nonce_x, &outcome);
		// The oracle's attestation scalar opens the point (this is the oracle's role).
		let t = {
			let (d_eff, p_x) = even_key(&oracle);
			let (k_eff, r_x) = even_key(&oracle_nonce);
			let e = bip340_challenge(&r_x, &p_x, &outcome);
			d_eff.mul_tweak(&e).unwrap().add_tweak(&to_scalar(&k_eff)).unwrap()
		};
		assert_eq!(PublicKey::from_secret_key(&SECP, &t), t_point, "t*G == T");

		let msg = [0x42u8; 32];
		let sig = adaptor_sign(&signer, &msg, &t_point);
		assert!(adaptor_verify(&sig, &signer_x, &msg, &t_point));

		// Serialization round-trips.
		assert_eq!(AdaptorSignature::from_slice(&sig.serialize()).unwrap(), sig);

		let completed = adaptor_complete(&sig, &t);
		SECP.verify_schnorr(&completed, &Message::from_digest(msg), &signer_x)
			.expect("completed adaptor is a valid BIP340 signature");
		assert_eq!(adaptor_extract(&sig, &completed).secret_bytes(), t.secret_bytes());
	}

	/// The server's role: verify the user's adaptor sig, produce its own, and only the
	/// matching oracle attestation completes both into a valid CET witness.
	#[test]
	fn server_settles_cet_on_attestation() {
		let user = Keypair::new(&SECP, &mut rand::thread_rng());
		let server = Keypair::new(&SECP, &mut rand::thread_rng());
		let funding_desc = DlcFunding::new(user.public_key(), server.public_key(), 700_000);

		let funding = TxOut {
			value: Amount::from_sat(100_000),
			script_pubkey: funding_desc.script_pubkey(),
		};
		let outpoint = OutPoint::new(Txid::from_byte_array([0x11; 32]), 0);

		let oracle = SecretKey::new(&mut rand::thread_rng());
		let oracle_nonce = SecretKey::new(&mut rand::thread_rng());
		let (_, oracle_x) = even_key(&oracle);
		let (_, oracle_nonce_x) = even_key(&oracle_nonce);
		let win = *b"team-A-wins.....................";
		let t_win = oracle_attestation_point(&oracle_x, &oracle_nonce_x, &win);

		let cet_tx = spend_tx(
			outpoint, absolute::LockTime::ZERO, Sequence::ENABLE_RBF_NO_LOCKTIME,
			funding_desc.user_xonly(),
		);
		let sighash = funding_desc.cet_sighash(&funding, &cet_tx, 0);

		// User adaptor-signs; server verifies before committing its own.
		let user_sig = adaptor_sign(&user.secret_key(), &sighash.to_byte_array(), &t_win);
		verify_user_adaptor_sig(&funding_desc.user_xonly(), sighash, &t_win, &user_sig)
			.expect("user adaptor sig valid");
		let server_sig = server_adaptor_sign(&server, sighash, &t_win);

		// Oracle attests "win": both complete into valid BIP340 signatures.
		let t = {
			let (d_eff, p_x) = even_key(&oracle);
			let (k_eff, r_x) = even_key(&oracle_nonce);
			let e = bip340_challenge(&r_x, &p_x, &win);
			d_eff.mul_tweak(&e).unwrap().add_tweak(&to_scalar(&k_eff)).unwrap()
		};
		let user_final = adaptor_complete(&user_sig, &t);
		let server_final = adaptor_complete(&server_sig, &t);
		let msg = Message::from_digest(sighash.to_byte_array());
		SECP.verify_schnorr(&user_final, &msg, &funding_desc.user_xonly()).unwrap();
		SECP.verify_schnorr(&server_final, &msg, &funding_desc.server_xonly()).unwrap();

		// Witness in CHECKSIG order: bottom..top = [server_sig, user_sig].
		let mut witness = Witness::new();
		witness.push(server_final.serialize());
		witness.push(user_final.serialize());
		witness.push(funding_desc.cet_leaf().as_bytes());
		witness.push(funding_desc.cet_control_block().serialize());
		assert_eq!(witness.len(), 4);

		// A wrong-outcome attestation cannot complete this CET.
		let lose = *b"team-B-wins.....................";
		let t_wrong = {
			let (d_eff, p_x) = even_key(&oracle);
			let (k_eff, r_x) = even_key(&oracle_nonce);
			let e = bip340_challenge(&r_x, &p_x, &lose);
			d_eff.mul_tweak(&e).unwrap().add_tweak(&to_scalar(&k_eff)).unwrap()
		};
		let bad = adaptor_complete(&user_sig, &t_wrong);
		assert!(SECP.verify_schnorr(&bad, &msg, &funding_desc.user_xonly()).is_err());
	}

	/// A tampered user adaptor sig is rejected by the server.
	#[test]
	fn server_rejects_bad_user_adaptor_sig() {
		let user = Keypair::new(&SECP, &mut rand::thread_rng());
		let attacker = Keypair::new(&SECP, &mut rand::thread_rng());
		let server = Keypair::new(&SECP, &mut rand::thread_rng());
		let funding_desc = DlcFunding::new(user.public_key(), server.public_key(), 700_000);
		let funding = TxOut { value: Amount::from_sat(100_000), script_pubkey: funding_desc.script_pubkey() };
		let outpoint = OutPoint::new(Txid::from_byte_array([0x33; 32]), 0);
		let t_point = oracle_attestation_point(
			&even_key(&SecretKey::new(&mut rand::thread_rng())).1,
			&even_key(&SecretKey::new(&mut rand::thread_rng())).1,
			b"x...............................",
		);
		let cet_tx = spend_tx(outpoint, absolute::LockTime::ZERO, Sequence::ENABLE_RBF_NO_LOCKTIME, funding_desc.user_xonly());
		let sighash = funding_desc.cet_sighash(&funding, &cet_tx, 0);

		// Signed by the attacker's key, not the user's.
		let forged = adaptor_sign(&attacker.secret_key(), &sighash.to_byte_array(), &t_point);
		assert_eq!(
			verify_user_adaptor_sig(&funding_desc.user_xonly(), sighash, &t_point, &forged),
			Err(DlcError::InvalidAdaptorSignature),
		);
	}

	/// The refund path: after the CLTV height, the server cosigns the refund leaf 2-of-2
	/// with the user — no oracle involved.
	#[test]
	fn server_cosigns_refund_without_oracle() {
		let user = Keypair::new(&SECP, &mut rand::thread_rng());
		let server = Keypair::new(&SECP, &mut rand::thread_rng());
		let refund_height = 700_000;
		let funding_desc = DlcFunding::new(user.public_key(), server.public_key(), refund_height);
		let funding = TxOut { value: Amount::from_sat(100_000), script_pubkey: funding_desc.script_pubkey() };
		let outpoint = OutPoint::new(Txid::from_byte_array([0x22; 32]), 0);

		let refund_tx = spend_tx(
			outpoint, absolute::LockTime::from_height(refund_height).unwrap(),
			Sequence::ENABLE_LOCKTIME_NO_RBF, funding_desc.user_xonly(),
		);
		let sighash = funding_desc.refund_sighash(&funding, &refund_tx, 0);

		// User generates a nonce; server cosigns; user completes.
		let (user_sec_nonce, user_pub_nonce) =
			musig::nonce_pair_with_msg(&user, &sighash.to_byte_array());
		let (server_pub_nonce, server_partial) =
			server_refund_cosign(&server, &funding_desc, sighash, &user_pub_nonce);

		let agg_nonce = musig::nonce_agg(&[&user_pub_nonce, &server_pub_nonce]);
		let (_partial, full) = musig::partial_sign(
			[user.public_key(), server.public_key()],
			agg_nonce, &user, user_sec_nonce, sighash.to_byte_array(), None,
			Some(&[&server_partial]),
		);
		let sig = full.expect("server signed first, full sig exists");
		SECP.verify_schnorr(&sig, &Message::from_digest(sighash.to_byte_array()), &funding_desc.internal_key())
			.expect("refund cosigned by user+server is valid without any oracle");
	}
}
