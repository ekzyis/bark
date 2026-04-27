mod register;
mod round;

use std::collections::HashMap;
use std::fs;
use std::str::FromStr;
use std::time::Duration;

use anyhow::{bail, Context};
use bip39::Mnemonic;
use bitcoin::bip32::{DerivationPath, Xpriv};
use bitcoin::secp256k1::{Keypair, PublicKey, Secp256k1};
use tokio::time::interval;
use tonic::transport::Channel;
use tracing::{error, info, warn};

use ark::musig;
use ark::rounds::{RoundSeq, VtxoProposal};
use cosignerd_log::slog;
use server_rpc::{protos, ServerConnection};
use server_rpc::cosigner::CosignerServiceClient;

use crate::config::Config;

/// HD path for the cosigner key (distinct from server key paths).
pub const COSIGNER_KEY_PATH: &str = "m/3'/0'";

/// Contains data relating to a specific round attempt, used to verify that the cosigner
/// successfully participated in a round or whether the server acting maliciously.
#[allow(dead_code)]
struct Participation {
	ephemeral: Keypair,
	sec_nonces: Vec<musig::SecretNonce>,
}

/// Track the state of a round attempt, including our participation in the round as a cosigner.
struct Round {
	participation: Option<Participation>,
	proposal: Option<VtxoProposal>,
}

impl Round {
	fn new() -> Self {
		Self {
			proposal: None,
			participation: None,
		}
	}
}

/// A simple daemon that subscribes to round events and attempts to cosign each round.
pub struct Daemon {
	config: Config,
	keypair: Keypair,
	pubkey: PublicKey,
	server: ServerConnection,
	client: CosignerServiceClient<Channel>,
	rounds: HashMap<(RoundSeq, usize), Round>,
}

impl Daemon {
	/// Initializes the daemon and establishes connections to the server.
	pub async fn init(config: Config) -> anyhow::Result<Self> {
		// Retrieve the private/public key from the mnemonic.
		info!("Loading mnemonic from {}", config.mnemonic_file.display());
		let mnemonic_str = fs::read_to_string(&config.mnemonic_file)
			.context("failed to read mnemonic file")?;
		let mnemonic = Mnemonic::parse_normalized(mnemonic_str.trim())
			.context("invalid mnemonic")?;
		let seed = mnemonic.to_seed("");
		let secp = Secp256k1::new();
		let master = Xpriv::new_master(config.network, &seed)
			.context("failed to derive master key")?;
		let path = DerivationPath::from_str(COSIGNER_KEY_PATH)?;
		let xpriv = master.derive_priv(&secp, &path)?;
		let keypair = Keypair::from_secret_key(&secp, &xpriv.private_key);
		let pubkey = keypair.public_key(); // Dedicated channel for the CosignerService (not wrapped by ServerConnection).

		// Open a cosigner RPC client.
		info!("Connecting to cosigner RPC server at {}", config.server_url);
		let cosigner_channel = Channel::from_shared(config.server_url.clone())
			.context("invalid server URL")?
			.connect()
			.await
			.context("failed to connect to cosigner RPC server")?;
		let cosigner_client = CosignerServiceClient::new(cosigner_channel);

		// Open a connection to the ark server so we can subscribe to round events.
		info!("Connecting to ark server at {}", config.server_url);
		let ark_conn = ServerConnection::builder()
			.address(config.server_url.clone())
			.network(config.network)
			.connect()
			.await
			.context("failed to establish ark server connection")?;

		Ok(Self {
			config,
			keypair,
			pubkey,
			server: ark_conn,
			client: cosigner_client,
			rounds: HashMap::new(),
		})
	}

	pub async fn run(&mut self) -> anyhow::Result<()> {
		slog!(CosignerStarted, pubkey: self.pubkey, server_url: self.config.server_url.clone());

		let mut challenge = self.register().await
			.inspect_err(|e| slog!(CosignerRegistrationFailed, reason: format!("{:#}", e)))?;

		info!("Subscribing to round events...");
		let mut round_events = self.server.client.subscribe_rounds(protos::Empty {}).await
			.context("failed to subscribe to round events")?
			.into_inner();
		info!("Subscribed to round events");

		let mut health_tick = interval(Duration::from_secs(self.config.health_check_interval_secs));
		loop {
			tokio::select! {
				_ = tokio::signal::ctrl_c() => {
					info!("Received shutdown signal, exiting");
					break;
				},
				_ = health_tick.tick() => match self.health_check(challenge).await {
					Ok(()) => (),
					Err(e) => {
						slog!(CosignerHealthCheckFailed, reason: format!("{:#}", e));
						match self.register().await {
							Ok(new_challenge) => challenge = new_challenge,
							Err(e) => {
								error!("Failed to re-register after failed health check: {:#}", e);
								bail!("Failed to re-register after failed health check");
							},
						}
					},
				},
				msg = round_events.message() => match msg {
					Ok(Some(event)) => {
						let ark_info = self.server.ark_info().await
							.context("failed to get ark info")?;
						if let Err(e) = self.handle_round_event(event, &ark_info).await {
							error!("An error occurred while processing a round event: {:#}", e);
						}
					},
					Ok(None) => {
						warn!("Round event stream ended; exiting");
						break;
					},
					Err(e) => {
						error!("Round event stream error: {}; exiting", e);
						break;
					},
				},
			}
		}

		Ok(())
	}
}
