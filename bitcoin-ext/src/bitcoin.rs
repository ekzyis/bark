
use std::borrow::Borrow;
use std::collections::BTreeMap;

use cbitcoin::{Amount, Denomination, FeeRate, OutPoint, ScriptBuf, Transaction, Weight};
use cbitcoin::consensus::encode::Encodable;
use cbitcoin::hashes::{sha256, Hash, HashEngine};
use cbitcoin::taproot::{self, ControlBlock};
use cbitcoin::secp256k1::{self, Keypair, Secp256k1};

use crate::fee;

bitcoin::hashes::hash_newtype! {
    /// CTV template hash
    pub struct TemplateHash(pub sha256::Hash);
}

/// Extension trait for [Keypair].
pub trait KeypairExt: Borrow<Keypair> {
	/// Adapt this key pair to be used in a key-spend-only taproot.
	fn for_keyspend(&self, secp: &Secp256k1<impl secp256k1::Verification>) -> Keypair {
		let tweak = taproot::TapTweakHash::from_key_and_tweak(
			self.borrow().x_only_public_key().0,
			None, // keyspend has no script merkle root
		);
		self.borrow().add_xonly_tweak(secp, &tweak.to_scalar()).expect("hashed values")
	}
}
impl KeypairExt for Keypair {}


/// Extension trait for [Transaction].
pub trait TransactionExt: Borrow<Transaction> {
	/// Check if this tx has a dust fee anchor output and return the outpoint of it.
	fn fee_anchor(&self) -> Option<OutPoint> {
		for (i, out) in self.borrow().output.iter().enumerate() {
			if *out == fee::dust_anchor() {
				return Some(OutPoint::new(self.borrow().compute_txid(), i as u32));
			}
		}
		None
	}

	/// Returns total output value of the transaction.
	fn output_value(&self) -> Amount {
		self.borrow().output.iter().map(|o| o.value).sum()
	}

	fn template_hash(&self, input_index: usize) -> TemplateHash {
		let tx = self.borrow();

		let sequences_hash = {
			let mut eng = sha256::Hash::engine();
			for txin in &tx.input {
				txin.sequence.consensus_encode(&mut eng).unwrap();
			}
			sha256::Hash::from_engine(eng)
		};
		let outputs_hash = {
			let mut eng = sha256::Hash::engine();
			for txout in &tx.output {
				txout.consensus_encode(&mut eng).unwrap();
			}
			sha256::Hash::from_engine(eng)
		};

		let mut engine = sha256::Hash::engine();
		tx.version.consensus_encode(&mut engine).unwrap();
		tx.lock_time.consensus_encode(&mut engine).unwrap();
		if tx.input.iter().any(|i| !i.script_sig.is_empty()) {
			let mut scriptsigs = sha256::Hash::engine();
			for inp in &tx.input {
				inp.script_sig.consensus_encode(&mut scriptsigs).unwrap();
			}
			engine.input(&sha256::Hash::from_engine(scriptsigs)[..]);
		}
		u32::consensus_encode(&(tx.input.len() as u32), &mut engine).unwrap();
		engine.input(&sequences_hash[..]);
		u32::consensus_encode(&(tx.output.len() as u32), &mut engine).unwrap();
		engine.input(&outputs_hash[..]);
		u32::consensus_encode(&(input_index as u32), &mut engine).unwrap();
		sha256::Hash::from_engine(engine).into()
	}
}
impl TransactionExt for Transaction {}


/// An extension trait for [taproot::TaprootSpendInfo].
pub trait TaprootSpendInfoExt: Borrow<taproot::TaprootSpendInfo> {
	/// Return the existing tapscripts in the format that PSBT expects.
	fn psbt_tap_scripts(&self) -> BTreeMap<ControlBlock, (ScriptBuf, taproot::LeafVersion)> {
		let s = self.borrow();
		s.script_map().keys().map(|pair| {
			let cb = s.control_block(pair).unwrap();
			let (ref script, leaf_version) = pair;
			(cb, (script.clone(), *leaf_version))
		}).collect()
	}
}
impl TaprootSpendInfoExt for taproot::TaprootSpendInfo {}


/// Extension trait for [FeeRate].
pub trait FeeRateExt: Borrow<FeeRate> {
	fn to_btc_per_kvb(&self) -> String {
		(*self.borrow() * Weight::from_vb(1000).unwrap()).to_string_in(Denomination::Bitcoin)
	}
}
impl FeeRateExt for FeeRate {}

