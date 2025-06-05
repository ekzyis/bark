//! For many tests it is useful to create some VTXOs.
//!
//! In many cases, these VTXOs don't need to be consensus valid
//! and it doesn't matter if any of the signatures are valid.
//!
//! Constructing these VTXOs manually can be cumbersome. This module
//! creates some utilities that should allow you to quickly generate
//! some dummy VTXOs.
//!
//! The module is only available if the test-util feature is used.
//!


use bitcoin::hashes::{sha256, Hash};
use bitcoin::key::TapTweak;
use bitcoin::{Amount, OutPoint, ScriptBuf, TxOut, Txid};
use bitcoin::secp256k1::{schnorr, Keypair, PublicKey};
use bitcoin_ext::BlockHeight;

use crate::arkoor::ArkoorBuilder;
use crate::vtxo::{GenesisItem, GenesisTransition};
use crate::{musig, Vtxo, VtxoPolicy, VtxoRequest};
use crate::board::BoardBuilder;
use crate::util::SECP;

/// Returns a dummy signature
pub fn dummy_signature() -> schnorr::Signature {
	"cc8b93e9f6fbc2506bb85ae8bbb530b178daac49704f5ce2e3ab69c266fd59320b28d028eef212e3b9fdc42cfd2e0760a0359d3ea7d2e9e8cfe2040e3f1b71ea".parse().unwrap()
}

/// Returns a dummy outpoint.
/// You can use the index to make the outpoints unique
pub fn dummy_outpoint(idx: u32) -> OutPoint {
	let txid = "0000000000000000000000000000000000000000000000000000000000000000"
		.parse::<Txid>()
		.expect("Valid transaction id");
	OutPoint::new(txid, idx)
}

pub fn dummy_asp_keypair() -> Keypair {
	Keypair::from_secret_key(
		&SECP, &"8cd07e251eaf4f79b670690b251ca11e9fb1c4a0dde4b3c94d5ccfe925872384".parse().unwrap(),
	)
}

pub fn dummy_asp_pubkey() -> PublicKey {
	dummy_asp_keypair().public_key()
}

pub fn dummy_user_keypair() -> Keypair {
	Keypair::from_secret_key(
		&SECP, &"b651ac78f5daa479c7d0c4ec4dc997d5c830782a9a7605a7a6868395fcd46bb1".parse().unwrap(),
	)
}

pub fn dummy_user_pubkey() -> PublicKey {
	dummy_user_keypair().public_key()
}

pub struct DummyVtxoBuilder {
	nonce: u32,
	/// incrementor to generate new keys
	key_idx: u8,

	amount: Amount,
	expiry_height: BlockHeight,
	asp_key: Keypair,
	exit_delta: u16,
	chain_anchor: OutPoint,
	user_key: Option<Keypair>,

	last_build: Option<Vtxo>,
	last_user_key: Option<Keypair>,
}

impl DummyVtxoBuilder {
	pub fn new(nonce: u32) -> Self {
		Self {
			nonce,
			key_idx: 0,
			amount: Amount::from_btc(3.5).unwrap(),
			expiry_height: 12345,
			asp_key: dummy_asp_keypair(),
			exit_delta: 24,
			chain_anchor: dummy_outpoint(nonce),
			user_key: None,
			last_build: None,
			last_user_key: None,
		}
	}

	fn gen_key(&mut self) -> Keypair {
		let nonce = (self.nonce as u64) << 8 | self.key_idx as u64;
		self.key_idx += 1;
		Keypair::from_seckey_slice(&SECP, &sha256::Hash::hash(&nonce.to_be_bytes())[..]).unwrap()
	}

	fn get_user_key(&mut self) -> Keypair {
		let ret = self.user_key.take().unwrap_or_else(|| self.gen_key());
		self.last_user_key = Some(ret);
		ret
	}

	pub fn build_board(&mut self) -> Vtxo {
		let user_key = self.get_user_key();
		let builder = BoardBuilder::new(
			self.amount,
			user_key.public_key(),
			self.expiry_height,
			self.asp_key.public_key(),
			self.exit_delta,
		)
			.set_funding_utxo(self.chain_anchor)
			.generate_user_nonces();
		let cosign = {
			let server_builder = BoardBuilder::new_for_cosign(
				builder.amount,
				builder.user_pubkey,
				builder.expiry_height,
				builder.asp_pubkey,
				builder.exit_delta,
				self.chain_anchor,
				builder.user_pub_nonce(),
			);
			server_builder.server_cosign(&self.asp_key)
		};
		assert!(builder.verify_partial_sig(&cosign));
		let ret = builder.build_vtxo(&cosign, &user_key);
		self.last_build = Some(ret.clone());
		ret
	}

	pub fn build_round(&mut self) -> Vtxo {
		let extra_cosigner = Keypair::new(&SECP, &mut bitcoin::secp256k1::rand::thread_rng());
		let user_key = self.get_user_key();
		let genesis = vec![
			GenesisItem {
				transition: GenesisTransition::Cosigned {
					pubkeys: vec![user_key.public_key(), extra_cosigner.public_key()],
					signature: dummy_signature(),
				},
				output_idx: 0,
				other_outputs: vec![TxOut {
					value: Amount::from_sat(1),
					script_pubkey: ScriptBuf::new_p2tr_tweaked(
						extra_cosigner.tap_tweak(&SECP, None).public_parts().0
					),
				}],
			}
		];
		let ret = Vtxo {
			amount: self.amount,
			expiry_height: self.expiry_height,
			asp_pubkey: self.asp_key.public_key(),
			exit_delta: self.exit_delta,
			anchor_point: self.chain_anchor,
			genesis: genesis,
			policy: VtxoPolicy::Pubkey { user_pubkey: user_key.public_key() },
			point: dummy_outpoint(self.nonce | 1 << 31),
		};
		self.last_build = Some(ret.clone());
		ret
	}

	/// Build an arkoor on top of the last built vtxo.
	///
	/// It will have two outputs, both just [VtxoPolicy::Pubkey] outputs.
	pub fn build_arkoor(&mut self) -> (Vtxo, Vtxo) {
		let input_amount = self.last_build.as_ref()
			.expect("can't build dummy arkoor without parent")
			.amount();
		let most = Amount::from_sat((input_amount.to_sat() * 80) / 100);
		let change = input_amount - most;
		let outputs = vec![
			VtxoRequest {
				amount: most,
				policy: VtxoPolicy::Pubkey { user_pubkey: self.get_user_key().public_key() },
			},
			VtxoRequest {
				amount: change,
				policy: VtxoPolicy::Pubkey { user_pubkey: self.gen_key().public_key() },
			},
		];

		let input = self.last_build.as_ref().expect("can't build dummy arkoor without parent");
		let builder = ArkoorBuilder::new(input, outputs).unwrap();
		let (sec_nonce, pub_nonce) = musig::nonce_pair(&self.last_user_key.unwrap());

		let cosign_resp = builder.server_cosign(&dummy_asp_keypair(), pub_nonce);

		let [v1, v2] = builder.build_vtxos(
			sec_nonce, pub_nonce, &self.last_user_key.unwrap(), &cosign_resp,
		).try_into().unwrap();
		(v1, v2)
	}

	pub fn user_key(&mut self, user_key: Keypair) -> &mut Self {
		self.user_key = Some(user_key);
		self
	}

	pub fn asp_key(&mut self, asp_key: Keypair) -> &mut Self {
		self.asp_key = asp_key;
		self
	}

	pub fn expiry_height(&mut self, expiry_height: BlockHeight) -> &mut Self {
		self.expiry_height = expiry_height;
		self
	}

	pub fn exit_delta(&mut self, exit_delta: u16) -> &mut Self {
		self.exit_delta = exit_delta;
		self
	}

	pub fn chain_anchor(&mut self, point: OutPoint) -> &mut Self {
		self.chain_anchor = point;
		self
	}

	pub fn amount(&mut self, amount: Amount) -> &mut Self {
		self.amount = amount;
		self
	}
}

