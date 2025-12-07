use std::borrow::Borrow;

use bitcoin::{Transaction, TxOut, Witness, Weight};
use bitcoin::sighash;

use bitcoin::secp256k1::{schnorr, PublicKey};

pub trait Clause {

	/// The data that can be used to construct a valid [Witness].
	type WitnessData;

	/// A relative locktime. The spending transaction should
	/// pick an approriate `nsequence` for the corresponding input
	fn relative_locktime(&self) -> Option<bitcoin::relative::LockTime>;

  /// An absolut locktime. The spending transaction should
  /// pick an approriate `nlocktime`.
	fn absolute_locktime(&self) -> Option<bitcoin::absolute::LockTime>;

	fn make_witness(&self, data: &Self::WitnessData) -> Witness;

	fn witness_weight(&self) -> Weight;
}

/// This trait is implemented if this clause is
/// signable by a single party. Typically, you want to
/// 1. call `pubkey` to identify the key which has to sign
/// 2. call `sighash` to compute the sighash
/// 3. sign `sign` to create a signature
///
/// To construct a vaild transaction you must still use `Clause::make_witness`
pub trait TaprootSignableClause {

	fn pubkey(&self) -> PublicKey;

	fn sighash(
		&self,
		shc: &mut sighash::SighashCache<impl Borrow<Transaction>>,
		input_idx: usize,
		prevouts: &sighash::Prevouts<impl Borrow<TxOut>>
	) -> Result<sighash::TapSighash, sighash::TaprootError>;
}

pub struct KeyspendClause;

impl KeyspendClause {

	pub fn sighash(
		&self,
		shc: &mut sighash::SighashCache<impl Borrow<Transaction>>,
		input_idx: usize,
		prevouts: &sighash::Prevouts<impl Borrow<TxOut>>
	) -> Result<sighash::TapSighash, sighash::TaprootError> {
		shc.taproot_key_spend_signature_hash(input_idx, prevouts, sighash::TapSighashType::Default)
	}
}

impl Clause for KeyspendClause {

	type WitnessData = schnorr::Signature;

	fn relative_locktime(&self) -> Option<bitcoin::relative::LockTime> {
		None
	}

	fn absolute_locktime(&self) -> Option<bitcoin::absolute::LockTime> {
		None
  }

	fn make_witness(&self, signature: &schnorr::Signature) -> Witness {
		Witness::from_slice(&[&signature[..]])
	}

	fn witness_weight(&self) -> Weight {
		// The weight can be computed as
		// 1    stack item count
		// 1    stack item size
		// 64   the actual signature
		//
		// This assumes we sign with Sighash::Default
		Weight::from_wu(1 + 1 + 64)
	}
}


