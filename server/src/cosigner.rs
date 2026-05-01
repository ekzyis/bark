use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use anyhow::Context;
use bitcoin::secp256k1::{self, PublicKey};

use ark::attestations::{Challenge, CosignerHealthCheckAttestation, CosignerRegistrationAttestation};

use crate::utils::TimedEntryMap;


/// How long a challenge remains valid after being issued.
const CHALLENGE_TTL: Duration = Duration::from_secs(60);

pub struct CosignerInfo {
	pub pubkey: PublicKey,
	pub challenge: Challenge,
	pub version: Option<String>,
	pub registered_at: SystemTime,
	pub last_health_check: SystemTime,
	/// `None` until the first health check succeeds after registration.
	pub last_hc_timestamp: Option<u64>,
}

pub struct CosignerRegistry {
	/// Registered cosigners.
	cosigners: HashMap<PublicKey, CosignerInfo>,
	/// Pending challenges awaiting registration, keyed by pubkey. Entries auto-expire after
	/// `CHALLENGE_TTL`.
	pending_challenges: TimedEntryMap<PublicKey, Challenge>,
}

impl CosignerRegistry {
	pub fn new() -> Self {
		Self {
			cosigners: HashMap::new(),
			pending_challenges: TimedEntryMap::new(),
		}
	}

	/// Return the pending challenge for the given pubkey, generating and storing a fresh one if
	/// none is valid. Idempotent within [CHALLENGE_TTL] so that a malicious actor racing
	/// `request_cosigner_challenge` calls cannot clobber an honest cosigner's challenge — both
	/// parties see the same bytes; only the key holder can produce a valid signature.
	pub fn get_or_insert_challenge(&mut self, pubkey: &PublicKey) -> Challenge {
		self.pending_challenges.remove_older(CHALLENGE_TTL);
		if let Some(existing) = self.pending_challenges.get(&pubkey) {
			return *existing;
		}
		let challenge = Challenge::new(secp256k1::rand::random());
		self.pending_challenges.insert(*pubkey, challenge);
		challenge
	}

	pub fn register(
		&mut self,
		pubkey: &PublicKey,
		attestation: &CosignerRegistrationAttestation,
		version: Option<String>,
	) -> anyhow::Result<()> {
		let challenge = self.get_or_insert_challenge(pubkey);
		attestation.verify(challenge, &pubkey).context("attestation verification failed")?;

		let now = SystemTime::now();
		self.cosigners.insert(*pubkey, CosignerInfo {
			pubkey: *pubkey,
			challenge,
			version,
			registered_at: now,
			last_health_check: now,
			last_hc_timestamp: None,
		});
		self.pending_challenges.remove(&pubkey);
		Ok(())
	}

	pub fn is_registered(&self, pubkey: &PublicKey) -> bool {
		self.cosigners.contains_key(pubkey)
	}

	pub fn try_update_health_check(
		&mut self,
		pubkey: &PublicKey,
		timestamp_secs: u64,
		attestation: &CosignerHealthCheckAttestation,
	) -> anyhow::Result<()> {
		let Some(info) = self.cosigners.get_mut(pubkey) else {
			bail!("cosigner not registered");
		};
		attestation.verify(info.challenge, timestamp_secs, pubkey).context("invalid attestation")?;
		if let Some(prev) = info.last_hc_timestamp {
			if timestamp_secs <= prev {
				bail!("health-check timestamp is not newer than the last accepted one");
			}
		}
		info.last_health_check = SystemTime::now();
		info.last_hc_timestamp = Some(timestamp_secs);
		Ok(())
	}
}
