//!
//! The bridge transaction
//! ======================
//!
//! A Lightning-channel VTXO (the `channel-funding` policy) reaches its
//! Lightning funding output through a single presigned, off-chain **bridge
//! transaction**: the bridge spends the channel VTXO output by the
//! cooperative key path and pays the full VTXO amount to the canonical
//! BOLT-3 2-of-2 funding script. The channel's commitment transactions are
//! built on the bridge's funding output; nothing about the channel touches
//! the chain unless one side exits unilaterally.
//!
//! Two properties of the construction are load-bearing:
//!
//! * **The unilateral-exit delay rides on the bridge input.** The channel
//!   VTXO carries no user exit leaf; the bridge input's relative timelock
//!   (`nSequence = pinned_exit_delta`) is what gives the server its window
//!   to act on a broadcast exit.
//! * **Determinism.** The bridge is fully determined by the channel VTXO
//!   outpoint and amount, the two funding pubkeys, and the pinned exit
//!   delta — construction is witness-independent, so both parties compute
//!   the same `bridge_txid` before any signature exists. The channel's
//!   funding outpoint is `bridge_txid:`[BRIDGE_FUNDING_VOUT].
//!
//! Cosigning happens over one BIP-341 key-spend sighash: the user sends a
//! public nonce, the server answers with [server_cosign_bridge], and the
//! user verifies and aggregates with [finish_bridge_cosign] into the final
//! 64-byte key-spend signature.

use bitcoin::absolute::LockTime;
use bitcoin::hashes::Hash;
use bitcoin::secp256k1::{schnorr, Keypair, PublicKey};
use bitcoin::sighash::{self, SighashCache, TapSighashType};
use bitcoin::taproot::TapTweakHash;
use bitcoin::transaction::Version;
use bitcoin::{
	Amount, OutPoint, ScriptBuf, Sequence, TapSighash, Transaction, TxIn, TxOut, Witness,
};
use lightning::ln::chan_utils::make_funding_redeemscript;

use bitcoin_ext::{fee, BlockDelta};

use crate::{musig, scripts, SECP};

/// The output index of the Lightning funding output in the bridge tx.
pub const BRIDGE_FUNDING_VOUT: u32 = 0;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BridgeCosignError {
	#[error("invalid partial signature on the bridge cosign")]
	InvalidPartialSignature,
	#[error("aggregated bridge signature does not verify against the channel VTXO output key")]
	InvalidFinalSignature,
}

/// The scriptPubkey of the bridge's funding output: the P2WSH of the
/// canonical BOLT-3 2-of-2 funding redeemscript.
///
/// The redeemscript orders the keys itself, so the argument order does not
/// matter.
pub fn bridge_funding_script_pubkey(
	funding_pubkey_1: PublicKey,
	funding_pubkey_2: PublicKey,
) -> ScriptBuf {
	make_funding_redeemscript(&funding_pubkey_1, &funding_pubkey_2).to_p2wsh()
}

/// Construct the bridge transaction.
///
/// One input — the channel VTXO output, spent by key path, carrying the
/// unilateral-exit delay as its relative timelock — and two outputs: the
/// full VTXO amount to the BOLT-3 funding script (fee-less, like every
/// presigned transaction here) and a zero-value P2A fee anchor.
///
/// Construction is witness-independent: both parties derive the same
/// `bridge_txid` from these arguments before any signature exists.
pub fn bridge_tx(
	channel_vtxo_point: OutPoint,
	channel_vtxo_amount: Amount,
	funding_pubkey_1: PublicKey,
	funding_pubkey_2: PublicKey,
	pinned_exit_delta: BlockDelta,
) -> Transaction {
	Transaction {
		version: Version(3),
		lock_time: LockTime::ZERO,
		input: vec![TxIn {
			previous_output: channel_vtxo_point,
			script_sig: ScriptBuf::new(),
			sequence: Sequence::from_height(pinned_exit_delta),
			witness: Witness::new(),
		}],
		output: vec![
			TxOut {
				value: channel_vtxo_amount,
				script_pubkey: bridge_funding_script_pubkey(
					funding_pubkey_1, funding_pubkey_2,
				),
			},
			fee::fee_anchor(),
		],
	}
}

/// The BIP-341 key-spend sighash (`SIGHASH_DEFAULT`) of the bridge's one
/// input.
pub fn bridge_sighash(bridge_tx: &Transaction, channel_vtxo_txout: TxOut) -> TapSighash {
	SighashCache::new(bridge_tx).taproot_key_spend_signature_hash(
		0, &sighash::Prevouts::All(&[channel_vtxo_txout]), TapSighashType::Default,
	).expect("one input with matching prevout")
}

/// The server's half of the bridge cosign: a partial signature over the
/// bridge sighash with a freshly sampled nonce (the first-signer flow,
/// requiring the user's nonce up front), keyed to the channel VTXO
/// taproot's key-spend tweak.
pub fn server_cosign_bridge(
	server_keypair: &Keypair,
	user_pubkey: PublicKey,
	user_pub_nonce: &musig::PublicNonce,
	channel_vtxo_tap_tweak: TapTweakHash,
	sighash: TapSighash,
) -> (musig::PublicNonce, musig::PartialSignature) {
	musig::deterministic_partial_sign(
		server_keypair,
		[user_pubkey],
		&[user_pub_nonce],
		sighash.to_byte_array(),
		Some(channel_vtxo_tap_tweak.to_byte_array()),
	)
}

/// The user's half of the bridge cosign: verify the server's partial
/// signature, add our own, and aggregate into the final 64-byte key-spend
/// signature, verified against the channel VTXO output key.
pub fn finish_bridge_cosign(
	user_keypair: &Keypair,
	user_sec_nonce: musig::SecretNonce,
	user_pub_nonce: &musig::PublicNonce,
	server_pubkey: PublicKey,
	server_pub_nonce: &musig::PublicNonce,
	server_partial_sig: &musig::PartialSignature,
	channel_vtxo_tap_tweak: TapTweakHash,
	sighash: TapSighash,
) -> Result<schnorr::Signature, BridgeCosignError> {
	if !scripts::verify_partial_sig(
		sighash,
		channel_vtxo_tap_tweak,
		(server_pubkey, server_pub_nonce),
		(user_keypair.public_key(), user_pub_nonce),
		server_partial_sig,
	) {
		return Err(BridgeCosignError::InvalidPartialSignature);
	}

	let agg_nonce = musig::nonce_agg(&[user_pub_nonce, server_pub_nonce]);
	let (_own_partial, final_sig) = musig::partial_sign(
		[user_keypair.public_key(), server_pubkey],
		agg_nonce,
		user_keypair,
		user_sec_nonce,
		sighash.to_byte_array(),
		Some(channel_vtxo_tap_tweak.to_byte_array()),
		Some(&[server_partial_sig]),
	);
	let final_sig = final_sig.expect("partial_sign aggregates when other sigs are provided");

	// Belt-and-suspenders: the aggregate must verify against the tweaked
	// output key the bridge actually spends.
	let (_, tweaked_agg_pk) = musig::tweaked_key_agg(
		[user_keypair.public_key(), server_pubkey],
		channel_vtxo_tap_tweak.to_byte_array(),
	);
	let msg = bitcoin::secp256k1::Message::from_digest(sighash.to_byte_array());
	SECP.verify_schnorr(&final_sig, &msg, &tweaked_agg_pk.x_only_public_key().0)
		.map_err(|_| BridgeCosignError::InvalidFinalSignature)?;

	Ok(final_sig)
}

#[cfg(test)]
mod test {
	use std::str::FromStr;

	use bitcoin::consensus::encode::serialize_hex;
	use bitcoin::hex::DisplayHex;
	use bitcoin::taproot::{self, TaprootSpendInfo};
	use bitcoin::Txid;
	use bitcoin_ext::TaprootSpendInfoExt;

	use crate::test_util::verify_tx;
	use crate::vtxo::ChannelFundingVtxoPolicy;

	use super::*;

	lazy_static! {
		static ref USER_KEYPAIR: Keypair = Keypair::from_str("5255d132d6ec7d4fc2a41c8f0018bb14343489ddd0344025cc60c7aa2b3fda6a").unwrap();
		static ref SERVER_KEYPAIR: Keypair = Keypair::from_str("1fb316e653eec61de11c6b794636d230379509389215df1ceb520b65313e5426").unwrap();
		// The BOLT-3 funding keys are ordinary Lightning keys, distinct
		// from the cooperative user/server keys.
		static ref FUNDING_KEYPAIR_1: Keypair = Keypair::from_str("1111111111111111111111111111111111111111111111111111111111111111").unwrap();
		static ref FUNDING_KEYPAIR_2: Keypair = Keypair::from_str("2222222222222222222222222222222222222222222222222222222222222222").unwrap();
	}

	const CHANNEL_AMOUNT: Amount = Amount::from_sat(1_000_000);
	const EXPIRY_HEIGHT: u32 = 100_000;
	const PINNED_EXIT_DELTA: BlockDelta = 144;

	fn channel_vtxo_parts() -> (OutPoint, TxOut, TaprootSpendInfo) {
		let policy = ChannelFundingVtxoPolicy { user_pubkey: USER_KEYPAIR.public_key() };
		let taproot = policy.taproot(SERVER_KEYPAIR.public_key(), EXPIRY_HEIGHT);
		let point = OutPoint::new(Txid::all_zeros(), 0);
		let txout = TxOut {
			value: CHANNEL_AMOUNT,
			script_pubkey: taproot.script_pubkey(),
		};
		(point, txout, taproot)
	}

	fn test_bridge_tx() -> Transaction {
		let (point, _txout, _taproot) = channel_vtxo_parts();
		bridge_tx(
			point,
			CHANNEL_AMOUNT,
			FUNDING_KEYPAIR_1.public_key(),
			FUNDING_KEYPAIR_2.public_key(),
			PINNED_EXIT_DELTA,
		)
	}

	#[test]
	fn test_bridge_tx_shape_and_vector() {
		let tx = test_bridge_tx();

		assert_eq!(tx.version, Version(3));
		assert_eq!(tx.lock_time, LockTime::ZERO);
		assert_eq!(tx.input.len(), 1);
		assert_eq!(tx.input[0].previous_output, OutPoint::new(Txid::all_zeros(), 0));
		assert_eq!(tx.input[0].sequence, Sequence::from_height(PINNED_EXIT_DELTA));
		assert!(tx.input[0].script_sig.is_empty());
		assert!(tx.input[0].witness.is_empty());
		assert_eq!(tx.output.len(), 2);
		// out0: the full VTXO amount to the BOLT-3 funding P2WSH.
		assert_eq!(tx.output[BRIDGE_FUNDING_VOUT as usize].value, CHANNEL_AMOUNT);
		assert_eq!(
			tx.output[BRIDGE_FUNDING_VOUT as usize].script_pubkey,
			bridge_funding_script_pubkey(
				FUNDING_KEYPAIR_1.public_key(),
				FUNDING_KEYPAIR_2.public_key(),
			),
		);
		// out1: a zero-value P2A fee anchor.
		assert_eq!(tx.output[1], fee::fee_anchor());

		// Pinned against an independent implementation of the BOLT-3
		// funding script and transaction serialization.
		assert_eq!(
			tx.output[BRIDGE_FUNDING_VOUT as usize].script_pubkey.as_bytes().as_hex().to_string(),
			"002084611f98ed18d27a42cf403dae0309351d5a9a49d87727e76219456a05cf3088",
		);
		assert_eq!(
			serialize_hex(&tx),
			"030000000100000000000000000000000000000000000000000000000000000000000000000000000000900000000240420f000000000022002084611f98ed18d27a42cf403dae0309351d5a9a49d87727e76219456a05cf308800000000000000000451024e7300000000",
		);
		assert_eq!(
			tx.compute_txid().to_string(),
			"ab9bb18f46343eab42ef7535c0e80eb0921a6626d29208f6b7835118a3624020",
		);

		// Determinism: an identical construction is byte-identical, and the
		// funding key order does not matter (the redeemscript sorts).
		assert_eq!(serialize_hex(&test_bridge_tx()), serialize_hex(&tx));
		let swapped = bridge_tx(
			OutPoint::new(Txid::all_zeros(), 0),
			CHANNEL_AMOUNT,
			FUNDING_KEYPAIR_2.public_key(),
			FUNDING_KEYPAIR_1.public_key(),
			PINNED_EXIT_DELTA,
		);
		assert_eq!(serialize_hex(&swapped), serialize_hex(&tx));
	}

	#[test]
	fn test_bridge_cosign_roundtrip() {
		let (point, txout, taproot) = channel_vtxo_parts();
		let mut tx = bridge_tx(
			point,
			CHANNEL_AMOUNT,
			FUNDING_KEYPAIR_1.public_key(),
			FUNDING_KEYPAIR_2.public_key(),
			PINNED_EXIT_DELTA,
		);
		let sighash = bridge_sighash(&tx, txout.clone());

		// The user opens the session with a nonce…
		let (user_sec_nonce, user_pub_nonce) = musig::nonce_pair_with_msg(
			&USER_KEYPAIR, &sighash.to_byte_array(),
		);

		// …the server cosigns against it…
		let (server_pub_nonce, server_partial_sig) = server_cosign_bridge(
			&SERVER_KEYPAIR,
			USER_KEYPAIR.public_key(),
			&user_pub_nonce,
			taproot.tap_tweak(),
			sighash,
		);

		// …and the user verifies and aggregates.
		let sig = finish_bridge_cosign(
			&USER_KEYPAIR,
			user_sec_nonce,
			&user_pub_nonce,
			SERVER_KEYPAIR.public_key(),
			&server_pub_nonce,
			&server_partial_sig,
			taproot.tap_tweak(),
			sighash,
		).expect("valid cosign");

		// One 64-byte key-spend witness element (SIGHASH_DEFAULT)…
		let witness = Witness::p2tr_key_spend(&taproot::Signature {
			signature: sig,
			sighash_type: TapSighashType::Default,
		});
		assert_eq!(witness.len(), 1);
		assert_eq!(witness[0].len(), 64);

		// …valid for the channel VTXO output key…
		let output_key = taproot.output_key().to_x_only_public_key();
		let msg = bitcoin::secp256k1::Message::from_digest(sighash.to_byte_array());
		assert!(SECP.verify_schnorr(&sig, &msg, &output_key).is_ok());

		// …and the fully signed bridge passes consensus validation.
		tx.input[0].witness = witness;
		verify_tx(&[txout], 0, &tx).expect("bridge spend should be valid");
	}

	#[test]
	fn test_bridge_cosign_rejects_corrupted_partial() {
		let (point, txout, taproot) = channel_vtxo_parts();
		let tx = bridge_tx(
			point,
			CHANNEL_AMOUNT,
			FUNDING_KEYPAIR_1.public_key(),
			FUNDING_KEYPAIR_2.public_key(),
			PINNED_EXIT_DELTA,
		);
		let sighash = bridge_sighash(&tx, txout);

		let (user_sec_nonce, user_pub_nonce) = musig::nonce_pair_with_msg(
			&USER_KEYPAIR, &sighash.to_byte_array(),
		);

		// A partial signature over a different message must be rejected
		// before aggregation.
		let other_sighash = TapSighash::from_byte_array([42u8; 32]);
		let (server_pub_nonce, server_partial_sig) = server_cosign_bridge(
			&SERVER_KEYPAIR,
			USER_KEYPAIR.public_key(),
			&user_pub_nonce,
			taproot.tap_tweak(),
			other_sighash,
		);

		let res = finish_bridge_cosign(
			&USER_KEYPAIR,
			user_sec_nonce,
			&user_pub_nonce,
			SERVER_KEYPAIR.public_key(),
			&server_pub_nonce,
			&server_partial_sig,
			taproot.tap_tweak(),
			sighash,
		);
		assert_eq!(res, Err(BridgeCosignError::InvalidPartialSignature));
	}
}
