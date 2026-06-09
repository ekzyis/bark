//! AEAD-encrypted recovery blobs.
//!
//! The fully-signed [`Vtxo<Full>`] bytes are sensitive: anyone holding them
//! can broadcast the user's unilateral exit transaction. To enable wallet
//! recovery without giving the server that capability, the client encrypts
//! the serialized vtxo under a key derived from its seed and uploads the
//! ciphertext. On recovery, a fresh wallet with the seed can fetch the
//! ciphertext and decrypt it; the server cannot.

use anyhow::Context;
use chacha20poly1305::{aead::{Aead, KeyInit}, ChaCha20Poly1305, Key, Nonce};

use ark::{ProtocolEncoding, Vtxo};
use ark::vtxo::Full;

/// Length of the random nonce prefix (ChaCha20-Poly1305).
pub const NONCE_LEN: usize = 12;
/// Length of the AEAD authentication tag.
pub const TAG_LEN: usize = 16;
/// AEAD overhead added on top of the plaintext.
pub const OVERHEAD: usize = NONCE_LEN + TAG_LEN;
/// Hard upper bound on a single recovery blob.
///
/// Even if the protocol-encoding bounds on `Vtxo<Full>` grow, the server
/// rejects blobs larger than this so storage growth is auditable.
pub const MAX_BLOB_LEN: usize = 64 * 1024;

/// Encrypt a fully-signed VTXO into a recovery blob.
///
/// Layout: `nonce(12) || ciphertext || tag(16)`.
pub fn encrypt(key: &[u8; 32], vtxo: &Vtxo<Full>) -> anyhow::Result<Vec<u8>> {
	let plaintext = vtxo.serialize();
	if plaintext.len() + OVERHEAD > MAX_BLOB_LEN {
		anyhow::bail!(
			"recovery blob would exceed max size: plaintext {} + overhead {} > {}",
			plaintext.len(), OVERHEAD, MAX_BLOB_LEN,
		);
	}
	let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
	// Use rand 0.10 for the nonce — bark already configures it for cross-
	// platform random (incl. wasm via getrandom 0.4 + wasm_js). Avoids
	// pulling in another getrandom version chain through aead's OsRng.
	let mut nonce_bytes = [0u8; NONCE_LEN];
	rand::fill(&mut nonce_bytes[..]);
	let nonce = Nonce::from_slice(&nonce_bytes);
	let ciphertext = cipher.encrypt(nonce, plaintext.as_slice())
		.map_err(|e| anyhow::anyhow!("failed to encrypt recovery blob: {e}"))?;

	let mut out = Vec::with_capacity(NONCE_LEN + ciphertext.len());
	out.extend_from_slice(&nonce_bytes);
	out.extend_from_slice(&ciphertext);
	Ok(out)
}

/// Decrypt a recovery blob produced by [`encrypt`].
pub fn decrypt(key: &[u8; 32], blob: &[u8]) -> anyhow::Result<Vtxo<Full>> {
	if blob.len() < OVERHEAD {
		anyhow::bail!("recovery blob too short: {} bytes", blob.len());
	}
	let (nonce_bytes, ciphertext) = blob.split_at(NONCE_LEN);
	let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
	let nonce = Nonce::from_slice(nonce_bytes);
	let plaintext = cipher.decrypt(nonce, ciphertext)
		.map_err(|e| anyhow::anyhow!("failed to decrypt recovery blob: {e}"))?;
	Vtxo::<Full>::deserialize(&plaintext).context("failed to deserialize decrypted vtxo")
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn roundtrip_layout() {
		// Sanity check the overhead constants. The actual vtxo roundtrip is
		// covered by the broader integration tests.
		assert_eq!(OVERHEAD, NONCE_LEN + TAG_LEN);
		let key = [7u8; 32];
		let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));
		let nonce = Nonce::from_slice(&[0u8; NONCE_LEN]);
		let ct = cipher.encrypt(nonce, b"hello".as_slice()).unwrap();
		assert_eq!(ct.len(), 5 + TAG_LEN);
	}
}
