use bitcoin::{TapSighash, TapTweakHash, Weight, Witness};
use bitcoin::secp256k1::schnorr;

pub trait Clause {

	type WitnessData;

	fn relative_locktime(&self) -> Option<bitcoin::relative::LockTime>;

	fn absolute_locktime(&self) -> Option<bitcoin::absolute::LockTime>;

	fn make_witness(&self, data: Self::WitnessData) -> Witness;

	fn witness_weight(&self) -> Weight;
}

pub struct SignInfo {
	pub sighash: TapSighash,
	pub taptweak: TapTweakHash,
}

pub struct KeyspendClause;

impl Clause for KeyspendClause {

	type WitnessData = schnorr::Signature;

	fn relative_locktime(&self) -> Option<bitcoin::relative::LockTime> {
		None
	}

	fn absolute_locktime(&self) -> Option<bitcoin::absolute::LockTime> {
		None
  }

	fn make_witness(&self, signature: schnorr::Signature) -> Witness {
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

