use std::str::FromStr;

use bitcoin::bip32;
use bitcoin::secp256k1::{Keypair, PublicKey};

use serde::{Deserialize, Serialize};

use ark::SECP;
use server_rpc::ServerConnection;

/// The path to the authentication key.
const AUTH_KEY_PATH: &str = "m/0/0";

#[derive(Serialize, Deserialize)]
pub struct CosignerConfig {
	pub ark: String,
	pub network: bitcoin::Network,
}

pub struct Cosigner {
	master_key: bip32::Xpriv,
	server: ServerConnection,
}

impl Cosigner {
	pub fn new(master_key: bip32::Xpriv, server: ServerConnection) -> Self {
		Self { master_key, server }
	}

	pub fn auth_keypair(&self) -> Keypair {
		let auth_key_path = bip32::DerivationPath::from_str(AUTH_KEY_PATH).unwrap();
		self.master_key.derive_priv(&SECP, &auth_key_path).unwrap().to_keypair(&SECP)
	}

	pub fn auth_pubkey(&self) -> PublicKey {
		self.auth_keypair().public_key()
	}
}