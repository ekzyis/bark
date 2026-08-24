//! Feasibility spike: oracle-gated adaptor-signed CETs on an Ark VTXO (user <-> server).
//!
//! This is a throwaway de-risking exercise, NOT a protocol implementation. It proves
//! that a DLC Contract Execution Transaction (CET) spending a VTXO-style funding output
//! can be adaptor-signed by both the user and the server and completed *only* when a
//! mock oracle attests the matching outcome, using primitives available in this repo
//! today. See the plan in `modular-fluttering-badger.md`.
//!
//! # Construction L (what this spike builds)
//!
//! The CET spends a dedicated tap leaf `<user> CHECKSIGVERIFY <server> CHECKSIG`. Each
//! party contributes a BIP340 *single-key* Schnorr adaptor signature locked to the
//! oracle outcome point `T`. This needs only `bitcoin::secp256k1` and keeps
//! oracle-conditionality off-chain, at the cost of a bigger witness than a key-path
//! spend.
//!
//! # Construction K (why we did NOT build it) — the go/no-go finding
//!
//! The production funding key is the user+server MuSig aggregate
//! ([`crate::musig::combine_keys`]). Settling via the taproot *key-path* would need a
//! MuSig2 *adaptor* signature. The vendored `secp256k1-musig` exposes no adaptor
//! primitive: [`crate::musig::secpm::musig::Session::new`] takes only
//! `(key_agg_cache, agg_nonce, msg)` — there is no adaptor point and no `adapt`/
//! `extract`. So Construction K is blocked until that FFI is vendored/patched. See
//! `construction_k_musig_adaptor_gap` below.
//!
//! # BIP340 adaptor scheme used here
//!
//! Signer holds key `x` with even-Y x-only pubkey `P`. For adaptor point `T = t*G`:
//! - pick nonce `r`, `R = r*G`; grind `r` until `R + T` has even Y (~2 tries)
//! - `e = H_BIP340(x(R+T) || x(P) || m)`
//! - adaptor scalar `s' = r + e*x`; adaptor sig is `(R, s')` (commits to even `R+T`)
//! - verify (pre-attest): `s'*G == R + e*P`
//! - complete with `t`: `s = s' + t` => `(x(R+T), s)` is a valid BIP340 signature
//! - extract: `t = s - s'`
//!
//! The mock oracle's attestation for outcome `o` is exactly a fixed-nonce BIP340
//! signature scalar `t = k + H(x(R_o) || x(P_o) || o)*d_o`, with `t*G == T`.

use bitcoin::{
	absolute, opcodes, Amount, OutPoint, ScriptBuf, Sequence, Transaction, TxIn, TxOut,
	Txid, Witness,
};
use bitcoin::hashes::{sha256, Hash, HashEngine};
use bitcoin::secp256k1::{
	rand, schnorr, Keypair, Message, Parity, PublicKey, Scalar, SecretKey, XOnlyPublicKey,
};
use bitcoin::sighash::{Prevouts, SighashCache, TapSighashType};
use bitcoin::taproot::{LeafVersion, TapLeafHash, TaprootBuilder};
use bitcoin::transaction::Version;

use crate::{musig, SECP};

/// Reduce a secret key to a musig-independent scalar for use as a tweak.
fn to_scalar(sk: &SecretKey) -> Scalar {
	Scalar::from_be_bytes(sk.secret_bytes()).expect("secret key is a valid scalar")
}

/// The even-Y x-only pubkey of a secret key, plus the secret adjusted so that
/// `d_eff * G == lift_x(P)` (i.e. the BIP340 signing secret).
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

/// A BIP340 single-key Schnorr adaptor signature.
struct AdaptorSig {
	/// The signer's own nonce point `R = r*G`.
	r: PublicKey,
	/// Adaptor scalar `s' = r + e*x`.
	s_prime: SecretKey,
	/// `x(R + T)`, the even nonce x-coordinate the completed signature will carry.
	r_a_xonly: XOnlyPublicKey,
	/// The signer's even-Y x-only pubkey (message is checked against this).
	p_xonly: XOnlyPublicKey,
}

/// Produce an adaptor signature on `msg` under `secret`, locked to adaptor point `t_point`.
fn adaptor_sign(secret: &SecretKey, msg: &[u8; 32], t_point: &PublicKey) -> AdaptorSig {
	let (d_eff, p_xonly) = even_key(secret);
	loop {
		let r_sk = SecretKey::new(&mut rand::thread_rng());
		let r_point = PublicKey::from_secret_key(&SECP, &r_sk);
		let r_a = r_point.combine(t_point).expect("R + T is not infinity");
		let (r_a_xonly, r_a_parity) = r_a.x_only_public_key();
		if r_a_parity != Parity::Even {
			// Grind the nonce so the completed signature's nonce point (R+T) is even-Y,
			// which BIP340 requires. ~50% acceptance per iteration.
			continue;
		}

		let e = bip340_challenge(&r_a_xonly, &p_xonly, msg);
		let s_prime = d_eff.mul_tweak(&e).expect("e*x valid")
			.add_tweak(&to_scalar(&r_sk)).expect("r + e*x valid");
		return AdaptorSig { r: r_point, s_prime, r_a_xonly, p_xonly };
	}
}

/// Verify an adaptor signature *before* the oracle attests: `s'*G == R + e*P`, and
/// that the committed even nonce really is `x(R + T)`.
fn adaptor_verify(sig: &AdaptorSig, msg: &[u8; 32], t_point: &PublicKey) -> bool {
	let recomputed = sig.r.combine(t_point).expect("R + T is not infinity");
	if recomputed.x_only_public_key().0 != sig.r_a_xonly {
		return false;
	}
	let e = bip340_challenge(&sig.r_a_xonly, &sig.p_xonly, msg);
	let lhs = PublicKey::from_secret_key(&SECP, &sig.s_prime);
	let p_even = PublicKey::from_x_only_public_key(sig.p_xonly, Parity::Even);
	let ep = p_even.mul_tweak(&SECP, &e).expect("e*P valid");
	let rhs = sig.r.combine(&ep).expect("R + e*P is not infinity");
	lhs == rhs
}

/// Complete an adaptor signature into a valid BIP340 signature given the oracle scalar `t`.
fn adaptor_complete(sig: &AdaptorSig, t: &SecretKey) -> schnorr::Signature {
	let s = sig.s_prime.add_tweak(&to_scalar(t)).expect("s' + t valid");
	let mut bytes = [0u8; 64];
	bytes[..32].copy_from_slice(&sig.r_a_xonly.serialize());
	bytes[32..].copy_from_slice(&s.secret_bytes());
	schnorr::Signature::from_slice(&bytes).expect("well-formed signature bytes")
}

/// Recover the oracle scalar `t` from an adaptor signature and its completion: `t = s - s'`.
fn adaptor_extract(sig: &AdaptorSig, completed: &schnorr::Signature) -> SecretKey {
	let s = SecretKey::from_slice(&completed.serialize()[32..]).expect("valid s");
	s.add_tweak(&to_scalar(&sig.s_prime.negate())).expect("s - s' valid")
}

/// The oracle's attestation point for `outcome`: `T = R_o + e_o*P_o` (even lifts).
fn oracle_point(
	oracle_pk: &XOnlyPublicKey,
	oracle_nonce_pk: &XOnlyPublicKey,
	outcome: &[u8; 32],
) -> PublicKey {
	let e = bip340_challenge(oracle_nonce_pk, oracle_pk, outcome);
	let r_even = PublicKey::from_x_only_public_key(*oracle_nonce_pk, Parity::Even);
	let p_even = PublicKey::from_x_only_public_key(*oracle_pk, Parity::Even);
	r_even.combine(&p_even.mul_tweak(&SECP, &e).expect("e*P_o valid"))
		.expect("R_o + e*P_o is not infinity")
}

/// The oracle's attestation scalar for `outcome`: `t = k + e_o*d_o` (even-adjusted),
/// satisfying `t*G == oracle_point(...)`.
fn oracle_attest(
	oracle_secret: &SecretKey,
	oracle_nonce: &SecretKey,
	outcome: &[u8; 32],
) -> SecretKey {
	let (d_eff, p_xonly) = even_key(oracle_secret);
	let (k_eff, r_xonly) = even_key(oracle_nonce);
	let e = bip340_challenge(&r_xonly, &p_xonly, outcome);
	d_eff.mul_tweak(&e).expect("e*d_o valid")
		.add_tweak(&to_scalar(&k_eff)).expect("k + e*d_o valid")
}

/// The `<user> CHECKSIGVERIFY <server> CHECKSIG` CET leaf.
fn cet_leaf(user: &XOnlyPublicKey, server: &XOnlyPublicKey) -> ScriptBuf {
	bitcoin::Script::builder()
		.push_x_only_key(user)
		.push_opcode(opcodes::all::OP_CHECKSIGVERIFY)
		.push_x_only_key(server)
		.push_opcode(opcodes::all::OP_CHECKSIG)
		.into_script()
}

/// Compute the taproot script-spend sighash for spending `funding` via `leaf` in `tx`.
fn leaf_sighash(tx: &Transaction, funding: &TxOut, leaf: &ScriptBuf) -> [u8; 32] {
	let leaf_hash = TapLeafHash::from_script(leaf, LeafVersion::TapScript);
	let mut cache = SighashCache::new(tx);
	cache.taproot_script_spend_signature_hash(
		0, &Prevouts::All(std::slice::from_ref(funding)), leaf_hash, TapSighashType::Default,
	).expect("all prevouts provided").to_byte_array()
}

#[cfg(test)]
mod test {
	use super::*;

	/// One party, isolated: adaptor sign -> verify -> attest -> complete -> BIP340 valid,
	/// plus the extract property. This nails the core crypto before wiring a transaction.
	#[test]
	fn single_key_adaptor_roundtrip() {
		let signer = SecretKey::new(&mut rand::thread_rng());
		let (_, signer_x) = even_key(&signer);

		let oracle = SecretKey::new(&mut rand::thread_rng());
		let oracle_nonce = SecretKey::new(&mut rand::thread_rng());
		let (_, oracle_x) = even_key(&oracle);
		let (_, oracle_nonce_x) = even_key(&oracle_nonce);

		let outcome = *b"team-A-wins.....................";
		let t_point = oracle_point(&oracle_x, &oracle_nonce_x, &outcome);
		// Sanity: the attestation scalar really opens the point.
		let t = oracle_attest(&oracle, &oracle_nonce, &outcome);
		assert_eq!(PublicKey::from_secret_key(&SECP, &t), t_point, "t*G == T");

		let msg = [0x42u8; 32];
		let adaptor = adaptor_sign(&signer, &msg, &t_point);
		assert!(adaptor_verify(&adaptor, &msg, &t_point), "adaptor verifies pre-attest");

		let sig = adaptor_complete(&adaptor, &t);
		SECP.verify_schnorr(&sig, &Message::from_digest(msg), &signer_x)
			.expect("completed adaptor is a valid BIP340 signature");

		// The counterparty can recover the oracle secret from the published signature.
		let recovered = adaptor_extract(&adaptor, &sig);
		assert_eq!(recovered.secret_bytes(), t.secret_bytes(), "extract recovers t");
	}

	/// The full Construction L flow on a real funding taproot + CET transaction:
	/// user and server each adaptor-sign the CET leaf sighash; only the matching
	/// oracle attestation completes both into valid BIP340 signatures.
	#[test]
	fn dual_checksig_cet_settles_on_attestation() {
		let user = Keypair::new(&SECP, &mut rand::thread_rng());
		let server = Keypair::new(&SECP, &mut rand::thread_rng());
		let user_x = user.x_only_public_key().0;
		let server_x = server.x_only_public_key().0;

		// Funding output: internal key = user+server MuSig aggregate (the real VTXO key
		// structure), with the CET leaf and a refund (CLTV) leaf.
		let internal = musig::combine_keys([user.public_key(), server.public_key()])
			.x_only_public_key().0;
		let cet = cet_leaf(&user_x, &server_x);

		let refund_height: u32 = 700_000;
		let expiry_height: u32 = 800_000;
		// The "oracle never attests" safety valve must fire before the VTXO expiry.
		assert!(refund_height < expiry_height, "refund must precede VTXO expiry");
		let refund = crate::scripts::timelock_sign(refund_height, internal);

		let spend_info = TaprootBuilder::new()
			.add_leaf(1, cet.clone()).unwrap()
			.add_leaf(1, refund.clone()).unwrap()
			.finalize(&SECP, internal).unwrap();
		let funding = TxOut {
			value: Amount::from_sat(100_000),
			script_pubkey: ScriptBuf::new_p2tr_tweaked(spend_info.output_key()),
		};
		let funding_outpoint = OutPoint::new(Txid::from_byte_array([0x11; 32]), 0);

		// Oracle with two outcomes.
		let oracle = SecretKey::new(&mut rand::thread_rng());
		let oracle_nonce = SecretKey::new(&mut rand::thread_rng());
		let (_, oracle_x) = even_key(&oracle);
		let (_, oracle_nonce_x) = even_key(&oracle_nonce);
		let win = *b"team-A-wins.....................";
		let lose = *b"team-B-wins.....................";
		let t_win = oracle_point(&oracle_x, &oracle_nonce_x, &win);
		let t_lose = oracle_point(&oracle_x, &oracle_nonce_x, &lose);

		// The CET for the "win" outcome pays the user.
		let cet_tx = Transaction {
			version: Version::TWO,
			lock_time: absolute::LockTime::ZERO,
			input: vec![TxIn {
				previous_output: funding_outpoint,
				script_sig: ScriptBuf::new(),
				sequence: Sequence::ENABLE_RBF_NO_LOCKTIME,
				witness: Witness::new(),
			}],
			output: vec![TxOut {
				value: Amount::from_sat(99_000),
				script_pubkey: ScriptBuf::new_p2tr(&SECP, user_x, None),
			}],
		};
		let msg = leaf_sighash(&cet_tx, &funding, &cet);

		// Both parties adaptor-sign the SAME leaf sighash, locked to the "win" point.
		let user_adaptor = adaptor_sign(&user.secret_key(), &msg, &t_win);
		let server_adaptor = adaptor_sign(&server.secret_key(), &msg, &t_win);
		assert!(adaptor_verify(&user_adaptor, &msg, &t_win));
		assert!(adaptor_verify(&server_adaptor, &msg, &t_win));

		// Negative: before any attestation, the adaptor scalar alone is not a valid sig.
		let premature = {
			let mut bytes = [0u8; 64];
			bytes[..32].copy_from_slice(&user_adaptor.r_a_xonly.serialize());
			bytes[32..].copy_from_slice(&user_adaptor.s_prime.secret_bytes());
			schnorr::Signature::from_slice(&bytes).unwrap()
		};
		assert!(
			SECP.verify_schnorr(&premature, &Message::from_digest(msg), &user_x).is_err(),
			"no valid CET signature exists before attestation",
		);

		// Oracle attests "win": both complete into valid BIP340 signatures.
		let t = oracle_attest(&oracle, &oracle_nonce, &win);
		let user_sig = adaptor_complete(&user_adaptor, &t);
		let server_sig = adaptor_complete(&server_adaptor, &t);
		SECP.verify_schnorr(&user_sig, &Message::from_digest(msg), &user_x)
			.expect("user CET sig valid");
		SECP.verify_schnorr(&server_sig, &Message::from_digest(msg), &server_x)
			.expect("server CET sig valid");

		// Assemble the witness in CHECKSIG order: bottom..top = [server_sig, user_sig].
		let control_block = spend_info
			.control_block(&(cet.clone(), LeafVersion::TapScript))
			.expect("cet leaf in tree");
		let mut witness = Witness::new();
		witness.push(server_sig.serialize());
		witness.push(user_sig.serialize());
		witness.push(cet.as_bytes());
		witness.push(control_block.serialize());
		assert_eq!(witness.len(), 4, "sig, sig, script, control block");

		// Negative: completing with the WRONG outcome's scalar yields invalid sigs.
		let t_wrong = oracle_attest(&oracle, &oracle_nonce, &lose);
		let _ = t_lose; // t_lose*G == t_wrong*G, kept for documentation of the point form.
		let bad = adaptor_complete(&user_adaptor, &t_wrong);
		assert!(
			SECP.verify_schnorr(&bad, &Message::from_digest(msg), &user_x).is_err(),
			"wrong-outcome attestation cannot complete this CET",
		);
	}

	/// The "oracle never attests" fallback: after the refund CLTV height, user+server
	/// cosign the refund leaf with a plain MuSig signature (no oracle involved).
	#[test]
	fn refund_path_spendable_without_oracle() {
		let user = Keypair::new(&SECP, &mut rand::thread_rng());
		let server = Keypair::new(&SECP, &mut rand::thread_rng());
		let user_x = user.x_only_public_key().0;
		let server_x = server.x_only_public_key().0;

		let internal = musig::combine_keys([user.public_key(), server.public_key()])
			.x_only_public_key().0;
		let cet = cet_leaf(&user_x, &server_x);
		let refund_height: u32 = 700_000;
		let refund = crate::scripts::timelock_sign(refund_height, internal);

		let spend_info = TaprootBuilder::new()
			.add_leaf(1, cet.clone()).unwrap()
			.add_leaf(1, refund.clone()).unwrap()
			.finalize(&SECP, internal).unwrap();
		let funding = TxOut {
			value: Amount::from_sat(100_000),
			script_pubkey: ScriptBuf::new_p2tr_tweaked(spend_info.output_key()),
		};
		let funding_outpoint = OutPoint::new(Txid::from_byte_array([0x22; 32]), 0);

		// Refund tx spends after the CLTV height (locktime enabled on the input).
		let refund_tx = Transaction {
			version: Version::TWO,
			lock_time: absolute::LockTime::from_height(refund_height).unwrap(),
			input: vec![TxIn {
				previous_output: funding_outpoint,
				script_sig: ScriptBuf::new(),
				sequence: Sequence::ENABLE_LOCKTIME_NO_RBF,
				witness: Witness::new(),
			}],
			output: vec![TxOut {
				value: Amount::from_sat(99_000),
				script_pubkey: ScriptBuf::new_p2tr(&SECP, user_x, None),
			}],
		};
		let msg = leaf_sighash(&refund_tx, &funding, &refund);

		// The refund leaf is a single CHECKSIG under the aggregate key: cosign it 2-of-2.
		let sig = musig::cosign_both(&user, &server, msg, None);
		SECP.verify_schnorr(&sig, &Message::from_digest(msg), &internal)
			.expect("refund cosigned by user+server is valid without any oracle");
	}

	/// Construction K probe / documentation: the vendored MuSig2 API has no adaptor
	/// hook. `Session::new` takes only `(key_agg_cache, agg_nonce, msg)`; there is no
	/// way to bind an adaptor point or to `adapt`/`extract`. This test exercises the
	/// available (non-adaptor) MuSig path to make the API shape explicit — the
	/// go/no-go evidence that key-path adaptor CETs need FFI work first.
	#[test]
	fn construction_k_musig_adaptor_gap() {
		let user = Keypair::new(&SECP, &mut rand::thread_rng());
		let server = Keypair::new(&SECP, &mut rand::thread_rng());

		// A plain 2-of-2 MuSig signature is expressible today...
		let msg = [0x7fu8; 32];
		let sig = musig::cosign_both(&user, &server, msg, None);
		let agg = musig::combine_keys([user.public_key(), server.public_key()])
			.x_only_public_key().0;
		SECP.verify_schnorr(&sig, &Message::from_digest(msg), &agg).unwrap();

		// ...but an *adaptor* MuSig signature is not: `Session::new` exposes no adaptor
		// point and there is no `adapt`/`extract`. Hence this spike uses Construction L
		// (per-key BIP340 adaptor over a tap leaf) instead of key-path Construction K.
	}
}
