use anyhow::{anyhow, Context};
use bitcoin::secp256k1::{self, Keypair, Secp256k1};
use tonic::transport::Channel;
use tracing::warn;

use ark::{musig, ArkInfo, ProtocolEncoding};
use ark::attestations::{CosignerAttemptAttestation, CosignerEphemeralKeyAttestation};
use ark::rounds::{RoundAttempt, RoundEvent};
use cosignerd_log::slog;
use server_rpc::cosigner::CosignerServiceClient;
use server_rpc::protos;

use crate::Daemon;
use crate::daemon::{Participation, Round};

impl Daemon {
	pub(crate) async fn handle_round_event(
		&mut self,
		event: protos::RoundEvent,
		ark_info: &ArkInfo,
	) -> anyhow::Result<()> {
		let event = RoundEvent::try_from(event)
			.context("failed to parse round event")
			.inspect_err(|e| warn!("Received unparseable round event: {:#}", e))?;
		slog!(CosignerRoundEventObserved, kind: event.kind().to_string());

		match event {
			RoundEvent::Attempt(event) => {
				let key = (event.round_seq, event.attempt_seq);
				self.rounds.insert(key, Round::new());

				let p = Self::process_attempt(
					&mut self.client, &self.keypair, ark_info, &event,
				).await?;
				let round = self.rounds.get_mut(&key).expect("we just added it");
				round.participation = Some(p);
			},
			RoundEvent::VtxoProposal(_) => {
				// Provide partial-sigs in the next commit.
			},
			RoundEvent::Finished(f) => {
				self.rounds.remove(&(f.round_seq, f.attempt_seq));
			},
			RoundEvent::Failed(f) => {
				self.rounds.retain(|(rs, _), _| *rs != f.round_seq);
			},
		}
		Ok(())
	}

	async fn process_attempt(
		client: &mut CosignerServiceClient<Channel>,
		master_keypair: &Keypair,
		ark_info: &ArkInfo,
		event: &RoundAttempt,
	) -> anyhow::Result<Participation> {
		let round_seq = event.round_seq;
		let attempt_seq = event.attempt_seq;

		// Derive the per-attempt ephemeral keypair by tweaking the master
		// key with a fresh 32-byte scalar.
		let tweak_bytes = rand::random::<[u8; 32]>();
		let tweak = secp256k1::Scalar::from_be_bytes(tweak_bytes)
			.context("couldn't calculate a tweak scalar")?;
		let ephemeral_seckey = master_keypair.secret_key().add_tweak(&tweak)
			.context("couldn't derive ephemeral key")?;
		let ephemeral = Keypair::from_secret_key(&Secp256k1::new(), &ephemeral_seckey);
		let ephemeral_pubkey = ephemeral.public_key();

		// Prove that the ephemeral key came from the master key.
		let binding_attestation = CosignerEphemeralKeyAttestation::new(master_keypair, &ephemeral);

		// Generate the nonces so we can join the round.
		let (sec_nonces, pub_nonces) : (Vec<_>, Vec<_>) = (0..ark_info.nb_round_nonces)
			.map(|_| musig::nonce_pair(&ephemeral))
			.unzip();
		let attempt_attestation = CosignerAttemptAttestation::new(
			round_seq,
			attempt_seq,
			event.challenge,
			&pub_nonces,
			&ephemeral.public_key(),
			master_keypair,
		);

		// Finally, submit our desire to join the round to the server.
		let req = protos::SubmitCosignerAttemptRequest {
			master_pubkey: master_keypair.public_key().serialize().to_vec(),
			round_seq: round_seq.inner(),
			attempt_seq: attempt_seq as u64,
			ephemeral_pubkey: ephemeral_pubkey.serialize().to_vec(),
			pub_nonces: pub_nonces.iter().map(|n| n.serialize().to_vec()).collect(),
			attempt_attestation: attempt_attestation.serialize().to_vec(),
			binding_attestation: binding_attestation.serialize().to_vec(),
		};
		match client.submit_cosigner_attempt(req).await {
			Ok(_) => {
				slog!(CosignerRoundAttemptSubmitted,
					round_seq,
					attempt_seq,
					ephemeral_pubkey,
				);
				Ok(Participation { ephemeral, sec_nonces })
			},
			Err(status) => {
				slog!(CosignerRoundAttemptRejected,
					attempt_seq,
					round_seq,
					reason: format!("{}: {}", status.code(), status.message()),
				);
				Err(anyhow!(
					"Failed to join round attempt ({}, {}): {}",
					round_seq, attempt_seq, status.message(),
				))
			},
		}
	}
}
