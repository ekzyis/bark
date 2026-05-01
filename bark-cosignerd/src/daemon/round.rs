use std::mem::swap;

use anyhow::{anyhow, Context};
use bitcoin::OutPoint;
use bitcoin::secp256k1::{self, Keypair, PublicKey, Secp256k1};
use tonic::transport::Channel;
use tracing::{info, warn};

use ark::{musig, ArkInfo, ProtocolEncoding};
use ark::attestations::{CosignerAttemptAttestation, CosignerEphemeralKeyAttestation};
use ark::rounds::{
	RoundAttempt, RoundEvent, RoundFinished, VerifyParticipationError, VtxoProposal,
	ROUND_TX_VTXO_TREE_VOUT,
};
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
			RoundEvent::VtxoProposal(event) => {
				let key = (event.round_seq, event.attempt_seq);
				let participation = match self.rounds.get_mut(&key) {
					Some(round) => {
						round.proposal = Some(event.clone());
						round.participation.as_mut()
					}
					None => None,
				};
				if let Some(participation) = participation {
					Self::process_vtxo_proposal(
						&mut self.client, participation, &self.pubkey, &event,
					).await?
				} else {
					info!("Skipping submission of partial signatures for round {}/{}",
						event.round_seq, event.attempt_seq,
					);
				}
			},
			RoundEvent::Finished(event) => {
				let key = (event.round_seq, event.attempt_seq);
				match self.rounds.get(&key).map(|r| (Some(r), &r.participation, &r.proposal)) {
					Some((Some(_round), Some(participation), Some(proposal))) => {
						Self::process_finished(participation, proposal, &self.pubkey, event).await?;
					},
					Some((Some(_), Some(_), None)) => {
						warn!("We intended to join finished round {:?} but we didn't receive a VTXO proposal", key);
					},
					_ => {
						info!("Received finished event for round we didn't participate in {:?} ", key)
					},
				}
				self.rounds.remove(&key);
			},
			RoundEvent::Failed(event) => {
				self.rounds.retain(|(rs, _), _| *rs != event.round_seq);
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

	async fn process_vtxo_proposal(
		client: &mut CosignerServiceClient<Channel>,
		participation: &mut Participation,
		master_pubkey: &PublicKey,
		event: &VtxoProposal,
	) -> anyhow::Result<()> {
		let round_seq = event.round_seq;
		let attempt_seq = event.attempt_seq;

		// Reconstruct the unsigned vtxo tree the server just built.
		let vtxos_utxo = OutPoint::new(
			event.unsigned_round_tx.compute_txid(),
			ROUND_TX_VTXO_TREE_VOUT,
		);
		let unsigned_vtxo_tree = event.vtxos_spec.clone().into_unsigned_tree(vtxos_utxo);

		// Pre-check: did captaind put our ephemeral pk in the agg-pk input set for this attempt? If
		// not, our partial sigs would be sunk-cost — the server has already excluded us.
		let ephemeral_pubkey = participation.ephemeral.public_key();
		if !unsigned_vtxo_tree.spec.global_cosign_pubkeys.contains(&ephemeral_pubkey) {
			slog!(CosignerExcludedFromAggregation,
				round_seq,
				attempt_seq,
				ephemeral_pubkey
			);
			return Err(anyhow!(
				"Skipping vtxo proposal for ({}/{}) due to our pubkey being dropped from the aggregated set",
				round_seq, attempt_seq,
			));
		}

		// The daemon over-generates `nb_round_nonces` secret nonces on an attempt (since the tree
		// shape isn't known yet). The server aggregates the first `nb_internal_nodes()` of our
		// pub_nonces; drop the matching tail of sec_nonces before signing.
		let nb_internal = unsigned_vtxo_tree.nb_internal_nodes();
		let mut sec_nonces = Vec::new();
		swap(&mut participation.sec_nonces, &mut sec_nonces);
		sec_nonces.truncate(nb_internal);

		// Cosign every internal node; this consumes sec_nonces.
		let partial_sigs = unsigned_vtxo_tree.cosign_tree(
			&event.cosign_agg_nonces,
			&participation.ephemeral,
			sec_nonces,
		);

		let req = protos::SubmitCosignerPartialSigsRequest {
			round_seq: round_seq.inner(),
			attempt_seq: attempt_seq as u64,
			master_pubkey: master_pubkey.serialize().to_vec(),
			ephemeral_pubkey: ephemeral_pubkey.serialize().to_vec(),
			partial_sigs: partial_sigs.iter().map(|s| s.serialize().to_vec()).collect(),
		};
		match client.submit_cosigner_partial_sigs(req).await {
			Ok(_) => {
				slog!(CosignerRoundPartialSigsSubmitted,
					round_seq,
					attempt_seq,
					ephemeral_pubkey,
				);
				Ok(())
			},
			Err(status) => {
				slog!(CosignerRoundPartialSigsRejected,
					round_seq,
					attempt_seq,
					reason: format!("{}: {}", status.code(), status.message()),
				);
				Err(anyhow!(
					"Failed to submit partial sigs for round attempt ({}, {}): {}",
					round_seq, attempt_seq, status.message(),
				))
			},
		}
	}

	async fn process_finished(
		participation: &Participation,
		proposal: &VtxoProposal,
		master_pubkey: &PublicKey,
		event: RoundFinished,
	) -> anyhow::Result<()> {
		let round_seq = event.round_seq;
		let attempt_seq = event.attempt_seq;
		let ephemeral_pubkey = participation.ephemeral.public_key();
		match proposal.verify_cosigner_participation(&event, master_pubkey) {
			Ok(()) => {
				slog!(CosignerRoundSignedSuccessfully,
					round_seq,
					attempt_seq,
					ephemeral_pubkey,
					transaction: event.signed_round_tx,
				);
				return Ok(());
			},
			Err(VerifyParticipationError::EphemeralNotInAggSet { ephemeral_pubkey }) => {
				slog!(CosignerEphemeralExcludedFromBroadcastRound,
					round_seq,
					attempt_seq,
					ephemeral_pubkey,
					transaction: event.signed_round_tx,
				);
			},
			Err(VerifyParticipationError::CosignSigsInvalid { failing_pk }) => {
				slog!(CosignerBroadcastRoundSignaturesInvalid,
					round_seq,
					attempt_seq,
					ephemeral_pubkey,
					failing_pk,
					transaction: event.signed_round_tx,
				);
			},
			Err(e) => {
				slog!(CosignerRoundVerificationError,
					round_seq,
					attempt_seq,
					ephemeral_pubkey,
					transaction: event.signed_round_tx,
					error: format!("{:#}", e),
				);
			},
		}
		Err(anyhow!("Cosigned round ({}/{}) failed to verify", round_seq, attempt_seq))
	}
}
