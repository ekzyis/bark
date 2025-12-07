use std::borrow::Borrow;

use bitcoin::relative;
use bitcoin::secp256k1::{schnorr, PublicKey};
use bitcoin::sighash;
use bitcoin::taproot;
use bitcoin::{Transaction, TxOut, ScriptBuf, Weight, Witness};


use bitcoin_ext::{BlockDelta, TaprootSpendInfoExt};
use crate::vtxo::VtxoContext;
use crate::vtxo::policy::VtxoPolicy;
use crate::vtxo::policy::clause::{Clause, TaprootSignableClause};
use crate::scripts;
use crate::musig;
use crate::SECP;


/// This policy corresponds has two clauses
/// key_spend_clause: A + S (used for arkoor)
/// user_exit_clause: A + delta (used by the client for unilateral exit)
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PubkeyVtxoPolicy {
	pub user_pubkey: PublicKey,
}

impl PubkeyVtxoPolicy {

	pub fn new(user_pubkey: PublicKey) -> Self {
		Self { user_pubkey }
	}

	/// Computes the [TaprootSpendInfo] that corresponds to the output
	pub fn taproot(&self, ctx: &VtxoContext) -> taproot::TaprootSpendInfo {
		exit_taproot(self.user_pubkey, ctx.server_pubkey, ctx.exit_delta)
	}

  /// An output that implements this policy will encode
  /// this `ScriptBuf` in the `TxOut`.
	pub fn script_pubkey(&self, ctx: &VtxoContext) -> ScriptBuf {
		self.taproot(&ctx).script_pubkey()
	}

	/// Returns the keyspend clause that can be
	/// used to spend transaction out-of-round

	/// This clause can be used by the user to exit
	/// their bitcoin back unilaterally
	pub fn user_exit_clause(&self, ctx: &VtxoContext) -> UserExitClause {
		UserExitClause {
			user_pubkey: self.user_pubkey,
			server_pubkey: ctx.server_pubkey,
			exit_delta: ctx.exit_delta,
		}
	}
}

impl From<PubkeyVtxoPolicy> for VtxoPolicy {
	fn from(policy: PubkeyVtxoPolicy) -> Self {
		Self::Pubkey(policy)
	}
}

pub struct UserExitClause {
	user_pubkey: PublicKey,
	server_pubkey: PublicKey,
	exit_delta: BlockDelta,
}

impl Clause for UserExitClause {

	type WitnessData = schnorr::Signature;

	fn relative_locktime(&self) -> Option<relative::LockTime> {
		Some(relative::LockTime::from_height(self.exit_delta))
	}

	fn absolute_locktime(&self) -> Option<bitcoin::absolute::LockTime> {
		None
	}

	fn make_witness(&self, sig: &schnorr::Signature) -> Witness {
		let exit_tapscript = exit_clause(self.user_pubkey, self.exit_delta);
		let taproot = exit_taproot(self.user_pubkey, self.server_pubkey, self.exit_delta);
		let control_block = taproot.control_block(
			&(exit_tapscript.clone(), taproot::LeafVersion::TapScript)
		).expect("Script in control block");

		let witness= Witness::from_slice(
			&[&sig[..], exit_tapscript.as_bytes(), &control_block.serialize()]);

		debug_assert_eq!(
			witness.size() as u64,
			self.witness_weight().to_wu(),
			"The witness is {:#?}", witness
		);

		witness
	}

	fn witness_weight(&self) -> Weight {
		// The length might depend on the value of the witness count
		// remember that bitcoin uses VarInt
		let exit_tapscript = exit_clause(self.user_pubkey, self.exit_delta);

		Weight::from_wu(
			1    // witness count
			+ 1  // witness element size
			+ 64 // the actual signature
			+ 1  // witness element size
		  + exit_tapscript.into_bytes().len() as u64
		  + 1  //witness element size
		  + 33 // control block merkle root
		  + 0  // We don't need a merkle-path
		)
	}
}

impl TaprootSignableClause for UserExitClause {

	fn pubkey(&self) -> PublicKey {
		self.user_pubkey
	}

	fn sighash(
		&self,
		shc: &mut sighash::SighashCache<impl Borrow<Transaction>>,
		input_idx: usize,
		prevouts: &sighash::Prevouts<impl Borrow<TxOut>>,
	) -> Result<bitcoin::TapSighash, bitcoin::sighash::TaprootError> {
		let tapscript: ScriptBuf = exit_clause(self.user_pubkey, self.exit_delta);
		let leaf_hash = taproot::TapLeafHash::from_script(
			&tapscript, taproot::LeafVersion::TapScript);

		shc.taproot_script_spend_signature_hash(
			input_idx, prevouts, leaf_hash, sighash::TapSighashType::Default)
  }
}

pub(crate) fn exit_taproot(
	user_pubkey: PublicKey,
	server_pubkey: PublicKey,
	exit_delta: BlockDelta,
) -> taproot::TaprootSpendInfo {
		let combined_pk = musig::combine_keys([user_pubkey, server_pubkey]);
	taproot::TaprootBuilder::new()
		.add_leaf(0, exit_clause(user_pubkey, exit_delta)).unwrap()
		.finalize(&SECP, combined_pk).unwrap()
}


/// Returns the clause to unilaterally spend a VTXO
pub(crate) fn exit_clause(
	user_pubkey: PublicKey,
	exit_delta: BlockDelta,
) -> ScriptBuf {
	scripts::delayed_sign(exit_delta, user_pubkey.x_only_public_key().0)
}

#[cfg(test)]
mod test{
	use std::str::FromStr;
	use bitcoin::{Amount, OutPoint, Sequence, Transaction, Txid};
	use bitcoin::transaction::{Version, TxIn, TxOut};
	use bitcoin::secp256k1::Keypair;

	use crate::test::verify_tx;

	use super::*;

	#[test]
	fn user_exit_clause() {
		// Construct some keypairs
		let user_keypair = Keypair::from_str("9b4382c8985f12e4bd8d1b51e63615bf0187843630829f4c5e9c45ef2cf994a4").expect("Invalid key");
		let server_keypair = Keypair::from_str("f7a2a5d150afb575e98fff9caeebf6fbebbaeacfdfa7433307b208b39f1155f2").expect("Invalid key");

		let ctx = VtxoContext {
			server_pubkey: server_keypair.public_key(),
			exit_delta: 50,
			expiry_height: 1024,
		};

		// Create the policy and the corresponding clause
		let policy = PubkeyVtxoPolicy::new(user_keypair.public_key());
		let exit_clause = policy.user_exit_clause(&ctx);

		// Let's construct a transaction that spends
		// from this policy.
		// We are going to yolo 8 BTC in a p2a output
		let prevout = vec![
			TxOut {
				value: Amount::from_int_btc(10),
				script_pubkey: policy.script_pubkey(&ctx),
			},
		];

		// Let's yolo 10 bitcoin into a p2a output
		let mut tx = Transaction {
			version: Version::non_standard(3),
			lock_time: bitcoin::absolute::LockTime::ZERO,
			input: vec![
				TxIn {
					previous_output: OutPoint::new(Txid::from_str("0000000000000000000000000000000000000000000000000000000000000000").unwrap(), 4),
					script_sig: ScriptBuf::new(), // empty since segwit
					sequence: exit_clause.relative_locktime().unwrap().to_sequence(),
					witness:  Witness::new(),
				}
			],
			output: vec![
				TxOut {
					value: Amount::from_int_btc(8),
					script_pubkey: ScriptBuf::new_p2a(),
				},
			],
		};

		// Verify that the correct user key is known
		assert_eq!(exit_clause.pubkey(), user_keypair.public_key(), "Mismatched pubkey");

		let mut shc = sighash::SighashCache::new(&tx);
		let sighash = exit_clause.sighash(&mut shc, 0, &sighash::Prevouts::All(&prevout))
			.expect("Failed to compute sighash");

		let sig = SECP.sign_schnorr(&sighash.into(), &user_keypair);
		let witness = exit_clause.make_witness(&sig);

		// We can now build a the full transaction
		tx.input[0].witness = witness;

		// Verify that the transaction is consensus valid
		verify_tx(&prevout, 0, &tx).expect("Consensus invalid");

		// Let's verify that the transaction would be invalid
		// if the sequence number is too small
		tx.input[0].sequence = Sequence::from_height(5);


		let mut shc = sighash::SighashCache::new(&tx);
		let sighash = exit_clause.sighash(&mut shc, 0, &sighash::Prevouts::All(&prevout))
			.expect("Failed to compute sighash");

		let sig = SECP.sign_schnorr(&sighash.into(), &user_keypair);
		let witness = exit_clause.make_witness(&sig);

		// We can now build a the full transaction
		tx.input[0].witness = witness;

		// Verify that the transaction is consensus valid
		verify_tx(&prevout, 0, &tx).expect_err("Consensus invalid");
	}
}
