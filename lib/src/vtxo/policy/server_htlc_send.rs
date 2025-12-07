use bitcoin::{absolute, relative, sighash, ScriptBuf, Witness, Weight};
use bitcoin::taproot;
use bitcoin::secp256k1::{schnorr, PublicKey};

use bitcoin_ext::{BlockDelta, BlockHeight,TaprootSpendInfoExt};

use crate::lightning::Preimage;
use crate::vtxo::{VtxoContext, VtxoPolicy};
use crate::SECP;
use crate::scripts;
use crate::musig;

use crate::lightning::PaymentHash;
use crate::vtxo::policy::clause::{Clause, TaprootSignableClause};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ServerHtlcSendVtxoPolicy {
	pub user_pubkey: PublicKey,
	pub payment_hash: PaymentHash,
	pub htlc_expiry: BlockHeight,
}

impl ServerHtlcSendVtxoPolicy {
	/// Construct taproot spending information for a VTXO that enables outgoing
	/// Lightning payments.
	///
	/// This will build a taproot with 3 clauses:
	/// 1. The keyspend path allows Alice and Server to collaborate to spend
	/// the HTLC. The Server can use this path to revoke the HTLC if payment
	/// failed
	///
	/// 2. One leaf of the tree allows Server to spend the HTLC after the
	/// expiry, if it knows the preimage. Server can use this path if Alice
	/// tries to spend using 3rd path.
	///
	/// 3. The other leaf allows Alice to spend the HTLC after its expiry
	/// and with a delay. Alice must use this path if the server fails to
	/// provide the preimage and refuse to revoke the HTLC. It will either
	/// force the Server to reveal the preimage (by spending using 2nd path)
	/// or give Alice her money back.
	pub fn taproot(&self, ctx: &VtxoContext) -> taproot::TaprootSpendInfo {
		let combined_pk = musig::combine_keys([self.user_pubkey, ctx.server_pubkey]);

		let server_branch = ServerPreimageRevealClause::tapscript(
			ctx.server_pubkey, ctx.exit_delta, self.payment_hash);
		let user_branch = UserExpiryClause::tapscript(
			self.user_pubkey, ctx.exit_delta, self.htlc_expiry);

		bitcoin::taproot::TaprootBuilder::new()
			.add_leaf(1, server_branch).unwrap()
			.add_leaf(1, user_branch).unwrap()
			.finalize(&SECP, combined_pk).unwrap()
	}

	pub fn script_pubkey(&self, ctx: &VtxoContext) -> ScriptBuf {
		self.taproot(&ctx).script_pubkey()
	}

	pub fn user_htlc_expiry_clause(&self, ctx: &VtxoContext) -> UserExpiryClause {
		UserExpiryClause {
			exit_delta: ctx.exit_delta,
			htlc_expiry: self.htlc_expiry,
			user_pubkey: self.user_pubkey,
			taproot: self.taproot(&ctx),
		}
	}

	pub fn server_preimage_reveal_clause(&self, ctx: &VtxoContext) -> ServerPreimageRevealClause {
		ServerPreimageRevealClause {
			server_pubkey:  ctx.server_pubkey,
			exit_delta: ctx.exit_delta,
			payment_hash: self.payment_hash,
			taproot: self.taproot(&ctx),
		}
	}
}

impl From<ServerHtlcSendVtxoPolicy> for VtxoPolicy {
	fn from(policy: ServerHtlcSendVtxoPolicy) -> Self {
		Self::ServerHtlcSend(policy)
	}
}

pub struct UserExpiryClause {
	exit_delta: BlockDelta,
	htlc_expiry: BlockHeight,
	user_pubkey : PublicKey,
	taproot: taproot::TaprootSpendInfo,
}

impl UserExpiryClause {

	/// Implement the tapsscript associated to this policy
	fn tapscript(user_pubkey: PublicKey, exit_delta: BlockDelta, htlc_expiry: BlockHeight, ) -> ScriptBuf {
		scripts::delay_timelock_sign(
			2 * exit_delta, htlc_expiry, user_pubkey.x_only_public_key().0,
		)
	}
}

impl Clause for UserExpiryClause {

	type WitnessData = schnorr::Signature;

	fn relative_locktime(&self) -> Option<relative::LockTime> {
		Some(relative::LockTime::from_height(2*self.exit_delta))
	}

	fn absolute_locktime(&self) -> Option<absolute::LockTime> {
		Some(absolute::LockTime::from_height(self.htlc_expiry).unwrap())
	}

	fn make_witness(&self, sig: &schnorr::Signature) -> Witness {
		let tapscript = Self::tapscript(self.user_pubkey, self.exit_delta, self.htlc_expiry);

		let control_block = self.taproot.control_block(
			&(tapscript.clone(), taproot::LeafVersion::TapScript)
		).expect("Script in control block");

		let witness= Witness::from_slice(
			&[&sig[..], tapscript.as_bytes(), &control_block.serialize()]);

		debug_assert_eq!(
			witness.size() as u64,
			self.witness_weight().to_wu(),
			"The witness is {:#?}", witness
		);

		witness
	}

	fn witness_weight(&self) -> Weight {
		// Length can depend on the varints
		let tapscript = Self::tapscript(self.user_pubkey, self.exit_delta, self.htlc_expiry);

		Weight::from_wu(
			1    // witness count
			+ 1  // witness element size
			+ 64 // the actual signature
			+ 1  // witness element size
		  + tapscript.into_bytes().len() as u64
		  + 1  //witness element size
		  + 33 // control block merkle root
		  + 32*1  // The merkle path has length 1
		)
	}
}

impl TaprootSignableClause for UserExpiryClause {

	fn pubkey(&self) -> PublicKey {
		self.user_pubkey
  }

  fn sighash(
			&self,
			shc: &mut bitcoin::sighash::SighashCache<impl std::borrow::Borrow<bitcoin::Transaction>>,
			input_idx: usize,
			prevouts: &bitcoin::sighash::Prevouts<impl std::borrow::Borrow<bitcoin::TxOut>>
		) -> Result<bitcoin::sighash::TapSighash, bitcoin::sighash::TaprootError> {
		let tapscript: ScriptBuf = Self::tapscript(self.user_pubkey, self.exit_delta, self.htlc_expiry);
		let leaf_hash = taproot::TapLeafHash::from_script(
			&tapscript, taproot::LeafVersion::TapScript);

		shc.taproot_script_spend_signature_hash(
			input_idx, prevouts, leaf_hash, sighash::TapSighashType::Default)
	}
}

pub struct ServerPreimageRevealClause {
	server_pubkey: PublicKey,
	exit_delta: BlockDelta,
	payment_hash: PaymentHash,
	taproot: taproot::TaprootSpendInfo,
}

impl ServerPreimageRevealClause {

	fn tapscript_self(&self) -> ScriptBuf {
		Self::tapscript(self.server_pubkey, self.exit_delta, self.payment_hash)
	}

	fn tapscript(
		server_pubkey: PublicKey,
		exit_delta: BlockDelta,
		payment_hash: PaymentHash,
	) -> ScriptBuf {
		scripts::hash_delay_sign(
			payment_hash.to_sha256_hash(), exit_delta, server_pubkey.x_only_public_key().0,
		)
	}
}


impl Clause for ServerPreimageRevealClause {

	type WitnessData = (schnorr::Signature, Preimage);

	fn relative_locktime(&self) -> Option<relative::LockTime> {
		Some(relative::LockTime::from_height(self.exit_delta))
	}

	fn absolute_locktime(&self) -> Option<absolute::LockTime> {
		None
	}

	fn make_witness(&self, (sig, preimage): &Self::WitnessData) -> Witness {
		let tapscript = self.tapscript_self();
		let control_block = self.taproot.control_block(
			&(tapscript.clone(), taproot::LeafVersion::TapScript)
		).expect("Script in control block");

		let witness= Witness::from_slice(
			&[preimage.as_ref(), &sig[..], tapscript.as_bytes(), &control_block.serialize()]);

		debug_assert_eq!(
			witness.size() as u64,
			self.witness_weight().to_wu(),
			"The witness is {:#?}", witness
		);

		witness
	}

	fn witness_weight(&self) -> Weight {
		// Length can depend on the varints
		let tapscript = self.tapscript_self();

		Weight::from_wu(
			1    // witness count
			+ 1   // The size of the witness element
			+ 32  // the preimage
			+ 1  // witness element size
			+ 64 // the actual signature
			+ 1  // witness element size
		  + tapscript.into_bytes().len() as u64
		  + 1  //witness element size
		  + 33 // control block merkle root
		  + 32*1  // The merkle path has length 1
		)
	}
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
	fn user_htlc_expiry_clause() {
		// Construct some keypairs
		let user_keypair = Keypair::from_str("9b4382c8985f12e4bd8d1b51e63615bf0187843630829f4c5e9c45ef2cf994a4").expect("Invalid key");
		let server_keypair = Keypair::from_str("f7a2a5d150afb575e98fff9caeebf6fbebbaeacfdfa7433307b208b39f1155f2").expect("Invalid key");
		let preimage = Preimage::random();
		let payment_hash = preimage.compute_payment_hash();

		let ctx = VtxoContext {
			server_pubkey: server_keypair.public_key(),
			exit_delta: 50,
			expiry_height: 5000,
		};

		// Create the policy and the corresponding clause
		let policy = ServerHtlcSendVtxoPolicy {
			user_pubkey: user_keypair.public_key(),
			payment_hash: payment_hash,
			htlc_expiry: 4000,
		};

		let exit_clause = policy.user_htlc_expiry_clause(&ctx);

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
			lock_time: exit_clause.absolute_locktime().unwrap(),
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
		let witness = exit_clause.make_witness(sig);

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
		let witness = exit_clause.make_witness(sig);

		// We can now build a the full transaction
		tx.input[0].witness = witness;

		// Verify that the transaction is consensus valid
		verify_tx(&prevout, 0, &tx).expect_err("Consensus invalid");
	}


	#[test]
	fn server_preimage_clause() {
		// Construct some keypairs
		let user_keypair = Keypair::from_str("9b4382c8985f12e4bd8d1b51e63615bf0187843630829f4c5e9c45ef2cf994a4").expect("Invalid key");
		let server_keypair = Keypair::from_str("f7a2a5d150afb575e98fff9caeebf6fbebbaeacfdfa7433307b208b39f1155f2").expect("Invalid key");
		let preimage = Preimage::random();
		let payment_hash = preimage.compute_payment_hash();

		let ctx = VtxoContext {
			server_pubkey: server_keypair.public_key(),
			exit_delta: 50,
			expiry_height: 5000,
		};

		// Create the policy and the corresponding clause
		let policy = ServerHtlcSendVtxoPolicy {
			user_pubkey: user_keypair.public_key(),
			payment_hash: payment_hash,
			htlc_expiry: 4000,
		};

		let clause = policy.server_preimage_reveal_clause(&ctx);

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
			lock_time: clause.absolute_locktime().unwrap_or(absolute::LockTime::ZERO),
			input: vec![
				TxIn {
					previous_output: OutPoint::new(Txid::from_str("0000000000000000000000000000000000000000000000000000000000000000").unwrap(), 4),
					script_sig: ScriptBuf::new(), // empty since segwit
					sequence: clause.relative_locktime().unwrap_or(relative::LockTime::ZERO).to_sequence(),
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
		assert_eq!(clause.pubkey(), user_keypair.public_key(), "Mismatched pubkey");

		let mut shc = sighash::SighashCache::new(&tx);
		let sighash = clause.sighash(&mut shc, 0, &sighash::Prevouts::All(&prevout))
			.expect("Failed to compute sighash");

		let sig = SECP.sign_schnorr(&sighash.into(), &user_keypair);
		let witness = clause.make_witness((sig, preimage));

		// We can now build a the full transaction
		tx.input[0].witness = witness;

		// Verify that the transaction is consensus valid
		verify_tx(&prevout, 0, &tx).expect("Consensus invalid");

		// Let's verify that the transaction would be invalid
		// if the sequence number is too small
		tx.input[0].sequence = Sequence::from_height(5);


		let mut shc = sighash::SighashCache::new(&tx);
		let sighash = clause.sighash(&mut shc, 0, &sighash::Prevouts::All(&prevout))
			.expect("Failed to compute sighash");

		let sig = SECP.sign_schnorr(&sighash.into(), &user_keypair);
		let witness = clause.make_witness(sig);

		// We can now build a the full transaction
		tx.input[0].witness = witness;

		// Verify that the transaction is consensus valid
		verify_tx(&prevout, 0, &tx).expect_err("Consensus invalid");
	}
}
