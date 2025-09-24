use std::iter;
use std::pin::Pin;
use std::str::FromStr;
use std::time::Duration;

use anyhow::{bail, Context};
use bip39::rand;
use bitcoin::consensus::encode::serialize_hex;
use bitcoin::{bip32, OutPoint, Transaction};
use bitcoin::secp256k1::{Keypair, PublicKey, Scalar};

use log::{error, info, trace, warn};
use futures::{Stream, StreamExt};
use serde::{Deserialize, Serialize};

use ark::SECP;
use ark::musig::{self, AggregatedNonce, SecretNonce};
use ark::rounds::{RoundAttemptChallenge, RoundEvent, MIN_ROUND_TX_OUTPUTS, ROUND_TX_VTXO_TREE_VOUT};
use ark::tree::signed::VtxoTreeSpec;
use server_rpc::{protos, ServerConnection};

/// The path to the authentication key.
const AUTH_KEY_PATH: &str = "m/0/0";

/// The path to the ephemeral key, used for round cosigning.
const EPHEMERAL_KEY_PATH: &str = "m/30'";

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

	pub fn generate_ephemeral_cosign_key(&self) -> anyhow::Result<Keypair> {
		let ephemeral_key_path = bip32::DerivationPath::from_str(EPHEMERAL_KEY_PATH).unwrap();
		let ephemeral_key = self.master_key.derive_priv(&SECP, &ephemeral_key_path).unwrap().to_keypair(&SECP);

		let secret = rand::random::<[u8; 32]>();
		let tweak = Scalar::from_be_bytes(secret).expect("very improbable");
		let seckey = ephemeral_key.secret_key().add_tweak(&tweak).expect("tweak error");

		Ok(Keypair::from_secret_key(&*SECP, &seckey))
	}

	pub async fn provide_cosign_material(&self, challenge: RoundAttemptChallenge) -> anyhow::Result<(Keypair, Vec<SecretNonce>)> {
		let nb_round_nonces = self.server.info.nb_round_nonces;
		let cosign_key = self.generate_ephemeral_cosign_key()?;

		let (secs, pubs) = iter::repeat_with(|| musig::nonce_pair(&cosign_key))
			.take(nb_round_nonces).unzip::<_, _, Vec<_>, Vec<_>>();

		let message = challenge.create_cosigner_auth_message(cosign_key.public_key(), &pubs);
		let sig = SECP.sign_schnorr(&message, &self.auth_keypair());

		// TODO: call `submit_cosign_material`

		Ok((cosign_key, secs))
	}

	pub async fn sign_vtxo_tree(
		&self,
		cosign_key: &Keypair,
		cosign_sec_nonces: Vec<SecretNonce>,
		vtxo_tree: VtxoTreeSpec,
		unsigned_round_tx: Transaction,
		cosign_agg_nonces: &[AggregatedNonce]
	) -> anyhow::Result<()> {
		if unsigned_round_tx.output.len() < MIN_ROUND_TX_OUTPUTS {
			bail!("server sent round tx with less than 2 outputs: {}", serialize_hex(&unsigned_round_tx));
		}

		let vtxos_utxo = OutPoint::new(unsigned_round_tx.compute_txid(), ROUND_TX_VTXO_TREE_VOUT);

		let tree = vtxo_tree.into_unsigned_tree(vtxos_utxo);

		let signatures = tree.cosign_tree(cosign_agg_nonces, &cosign_key, cosign_sec_nonces);

		// TODO: call `provide_tree_signatures`

		Ok(())
	}

	pub async fn poll_rounds(&self)
		-> Pin<Box<dyn Stream<Item = anyhow::Result<ark::rounds::RoundEvent>> + Send>>
	{
		let mut cloned = self.server.client.clone();

		loop {
			match cloned.subscribe_rounds(protos::Empty {}).await {
				Ok(events) => {
					let events = events.into_inner().map(|m| {
						let m = m.context("received error on event stream")?;
						let e = RoundEvent::try_from(m).context("error converting rpc round event")?;
						trace!("Received round event: {}", e);
						Ok::<_, anyhow::Error>(e)
					});

					return events.boxed();
				}
				Err(e) => {
					error!("Could not subscribe to round event stream: {}", e);
					tokio::time::sleep(Duration::from_secs(5)).await;
				}
			}
		}
	}

	async fn inner_start_cosigning_rounds(&self) -> anyhow::Result<()> {
		let mut events = self.poll_rounds().await;

		'round: loop {
			let event = events.next().await.context("event stream broke")??;
			let mut round_info = match event {
				RoundEvent::Start(round_info) => {
					info!("Round {} started: {:?}", round_info.round_seq, round_info);
					round_info
				},
				_ => {
					trace!("Waiting for next round start: {:?}", event);
					continue 'round;
				}
			};

			'attempt: loop {
				let event = events.next().await.context("event stream broke")??;
				let attempt = match event {
					RoundEvent::Attempt(attempt) => {
						if attempt.round_seq != round_info.round_seq {
							warn!("Unexpected different round id");
							continue;
						}

						info!("Round {} attempt: {:?}", round_info.round_seq, attempt);
						attempt
					},
					RoundEvent::Start(e) => {
						info!("Round {} started: {:?}", e.round_seq, e);
						continue 'attempt;
					},
					_ => {
						warn!("Unexpected message: {:?}, expected attempt start. Waiting for next round start", event);
						continue 'round;
					}
				};

				let (cosign_key, cosign_sec_nonces) = self.provide_cosign_material(attempt.challenge).await?;

				let event = events.next().await.context("event stream broke")??;
				let (unsigned_round_tx, vtxos_spec, cosign_agg_nonces) = match event {
					RoundEvent::VtxoProposal(vtxo_proposal) => {
						if vtxo_proposal.round_seq != round_info.round_seq {
							warn!("Unexpected different round id");
							continue 'round;
						}

						info!("VTXO proposal for round {}: {:?}", round_info.round_seq, vtxo_proposal.vtxos_spec);
						(vtxo_proposal.unsigned_round_tx, vtxo_proposal.vtxos_spec, vtxo_proposal.cosign_agg_nonces)
					},
					RoundEvent::Start(e) => {
						info!("Round {} started: {:?}", e.round_seq, e);
						round_info = e;
						continue 'attempt;
					},
					_ => {
						warn!("Unexpected message: {:?}, expected vtxo proposal. Waiting for next round start", event);
						continue 'round;
					}
				};

				self.sign_vtxo_tree(
					&cosign_key,
					cosign_sec_nonces,
					vtxos_spec,
					unsigned_round_tx,
					&cosign_agg_nonces,
				).await?;

				let event = events.next().await.context("event stream broke")??;
				match event {
					RoundEvent::RoundProposal(round_proposal) => {
						if round_proposal.round_seq != round_info.round_seq {
							warn!("Unexpected different round id");
							continue 'round;
						}

						info!("Round proposal for round {}: nothing to do", round_info.round_seq);
					}
					RoundEvent::Start(e) => {
						info!("Round {} started: {:?}", e.round_seq, e);
						round_info = e;
						continue 'attempt;
					},
					_ => {
						warn!("Unexpected message: {:?}, expected round proposal. Waiting for next round start", event);
						continue 'round;
					}
				};

				let event = events.next().await.context("event stream broke")??;
				match event {
					RoundEvent::Finished(round_finished) => {
						if round_finished.round_seq != round_info.round_seq {
							warn!("Unexpected different round id");
							continue 'round;
						}

						info!("Round {} finished: {:?}", round_info.round_seq, serialize_hex(&round_finished.signed_round_tx));
						continue 'round;
					}
					RoundEvent::Start(e) => {
						info!("Round {} started: {:?}", e.round_seq, e);
						round_info = e;
						continue 'attempt;
					},
					_ => {
						warn!("Unexpected message: {:?}, expected round finished. Waiting for next round start", event);
						continue 'round;
					}
				};
			}
		}
	}

	pub async fn start_cosigning_rounds(&self) {
		loop {
			if let Err(e) = self.inner_start_cosigning_rounds().await {
				error!("An error occurred while cosigning rounds: {}", e);
			}

			tokio::time::sleep(Duration::from_secs(5)).await;
		}
	}
}