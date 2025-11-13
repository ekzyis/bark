

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use anyhow::Context;
use clap;
use log::{debug, info};

use ark::{ArkInfo, Vtxo, VtxoId};
use ark::encode::ProtocolEncoding;
use bark_json::primitives::VtxoInfo;
use server_rpc as rpc;

use bark_cli::wallet::open_wallet;

use crate::util::{self, output_json};

#[derive(clap::Subcommand)]
pub enum DevCommand {
	// ** some general static dev commands

	/// play with vtxos
	#[command(subcommand)]
	Vtxo(VtxoCommand),

	/// inspect the `ArkInfo` of the given server (defaults to wallet server)
	#[command()]
	ArkInfo {
		/// the address of the Ark server to inspect (defaults to wallet server)
		ark_address: String,
	},
}

pub async fn execute_dev_command(
	command: DevCommand,
	datadir: PathBuf,
) -> anyhow::Result<()> {
	match command {
		DevCommand::Vtxo(c) => execute_vtxo_command(&datadir, c).await?,
		DevCommand::ArkInfo { ark_address } => {
			let mut srv = connect_server(ark_address).await
				.context("failed to connect to server")?;
			let res = srv.get_ark_info(rpc::protos::Empty {}).await
				.context("ark_info request failed")?;
			let info = ArkInfo::try_from(res.into_inner())
				.context("invalid ark info from ark server")?;
			output_json(&bark_json::cli::ArkInfo::from(info));
		},
	}
	Ok(())
}

#[derive(clap::Subcommand)]
pub enum VtxoCommand {
	/// decode a serialized VTXO
	#[command()]
	Decode {
		/// VTXO encoded in hex
		vtxo: String,
	},

	/// Drops a vtxo from the database (dangerous)
	#[command()]
	Drop {
		/// You must use this flag to acknowledge the danger of running this command
		#[arg(long = "dangerous")]
		dangerous: bool,
		/// Drop all vtxos
		#[arg(long = "all")]
		all: bool,
		/// Mention a specific vtxo. You can use it multiple times
		#[arg(long= "vtxo")]
		vtxo: Vec<VtxoId>,
	},

	/// Query the status of a VTXO from the server
	#[command()]
	Status {
		/// VTXO ID to query
		vtxo_id: String,
	}
}

async fn execute_vtxo_command(datadir: &Path, command: VtxoCommand) -> anyhow::Result<()> {
	match command {
		VtxoCommand::Decode { vtxo } => {
			let vtxo = Vtxo::deserialize_hex(&vtxo).context("invalid vtxo")?;
			// for --verbose print the debug format as well
			debug!("{:#?}", vtxo);
			let info = VtxoInfo::from(vtxo);
			output_json(&info);
		},
		VtxoCommand::Drop { dangerous, all, vtxo} => {
			if !dangerous {
				bail!("You must acknowledge the danger. Run again with --dangerous")
			}

			let (wallet, _onchain) = open_wallet(&datadir).await
				.context("Failed to open wallet")?;

			if all {
				log::info!("Dropping all vtxos");
				wallet.dangerous_drop_all_vtxos().await
					.context("Failed to drop vtxos")?;
			}

			for v in vtxo {
				log::info!("Dropping vtxo {}", v);
				wallet.dangerous_drop_vtxo(v).await
					.context("Failed to drop vtxo")?;
			}
		},
		VtxoCommand::Status { vtxo_id } => {
			let vtxo_id = VtxoId::from_str(&vtxo_id)
				.context("invalid vtxo_id")?;

			let (wallet, _onchain) = open_wallet(&datadir).await
				.context("Failed to open wallet")?;

			// Get the VTXO from the wallet to get the keypair for signing
			let vtxo = wallet.get_vtxo_by_id(vtxo_id)
				.context("VTXO not found in wallet")?;

			// Get the keypair for this VTXO's user pubkey
			let user_pubkey = vtxo.vtxo.user_pubkey();
			let (_index, keypair) = wallet.pubkey_keypair(&user_pubkey)?
				.context("VTXO user pubkey not found in wallet")?;

			// Create the ownership proof signature
			let challenge = ark::challenges::VtxoStatusChallenge::new();
			let ownership_proof = challenge.sign_with(vtxo_id, keypair);

			// Get server connection
			let server_addr = wallet.config().server_address.clone();
			let mut srv = connect_server(server_addr).await
				.context("failed to connect to server")?;

			// Call the vtxo_status RPC
			info!("Querying status for VTXO {}", vtxo_id);
			let response = srv.vtxo_status(rpc::protos::VtxoStatusRequest {
				vtxo: Some(rpc::protos::InputVtxo {
					vtxo_id: vtxo_id.to_bytes().to_vec(),
					ownership_proof: ownership_proof.serialize().to_vec(),
				}),
			}).await
				.context("vtxo_status request failed")?
				.into_inner();

			// Convert to JSON output
			output_json(&convert_vtxo_status_response(response)?);
		}
	}
	Ok(())
}

/// Build a tonic endpoint from a server address, configuring timeouts and TLS if required.
///
/// - Supports `http` and `https` URIs. Any other scheme results in an error.
/// - Uses a 10-minute keep-alive and overall request timeout to accommodate long-running RPCs.
/// - When `https` is used, the crate-configured root CAs are enabled and the SNI domain is set.
fn create_server_endpoint(address: &str) -> anyhow::Result<tonic::transport::Endpoint> {
	let uri = tonic::transport::Uri::from_str(address)
		.context("failed to parse Ark server as a URI")?;

	let scheme = uri.scheme_str().unwrap_or("");
	if scheme != "http" && scheme != "https" {
		bail!("Ark server scheme must be either http or https. Found: {}", scheme);
	}

	let mut endpoint = tonic::transport::Channel::builder(uri.clone())
		.keep_alive_timeout(Duration::from_secs(600))
		.timeout(Duration::from_secs(600));

	if scheme == "https" {
		info!("Connecting to Ark server using TLS...");
		let uri_auth = uri.clone().into_parts().authority
			.context("Ark server URI is missing an authority part")?;
		let domain = uri_auth.host();

		let tls_config = tonic::transport::ClientTlsConfig::new()
			.with_enabled_roots()
			.domain_name(domain);
		endpoint = endpoint.tls_config(tls_config)?
	} else {
		info!("Connecting to Ark server without TLS...");
	};
	Ok(endpoint)
}

/// connect to an Ark server
pub async fn connect_server(
	address: String,
) -> anyhow::Result<rpc::ArkServiceClient<tonic::transport::Channel>> {
	let address = util::default_scheme("https", address)?;
	let endpoint = create_server_endpoint(&address)?;
	let channel = endpoint.connect().await
		.context("couldn't connect to Ark server")?;
	Ok(rpc::ArkServiceClient::new(channel))
}

/// Convert a VtxoStatusResponse protobuf to JSON
fn convert_vtxo_status_response(
	v: rpc::protos::VtxoStatusResponse
) -> anyhow::Result<bark_json::cli::VtxoStatus> {
	use bitcoin::hashes::Hash;
	use rpc::protos::{VtxoStatusKind, vtxo_status_response};
	use ark::encode::ProtocolEncoding;

	let status_str = match VtxoStatusKind::try_from(v.status).unwrap_or(VtxoStatusKind::Normal) {
		VtxoStatusKind::Normal => "normal",
		VtxoStatusKind::Expired => "expired",
		VtxoStatusKind::Reissued => "reissued",
		VtxoStatusKind::SpentOor => "spent_oor",
		VtxoStatusKind::SpentLn => "spent_ln",
		VtxoStatusKind::Exited => "exited",
	};

	let vtxo = Vtxo::deserialize(&v.vtxo[..])
		.context("server returned invalid vtxo")?;

	let recovery_hint = v.recovery_hint.and_then(|hint| match hint {
		vtxo_status_response::RecoveryHint::RoundTxid(bytes) => {
			bitcoin::Txid::from_slice(&bytes).ok().map(|txid| {
				bark_json::cli::VtxoRecoveryHint::RoundTxid { txid }
			})
		},
		vtxo_status_response::RecoveryHint::OorVtxoId(bytes) => {
			VtxoId::from_slice(&bytes).ok().map(|vtxo_id| {
				bark_json::cli::VtxoRecoveryHint::OorVtxoId { vtxo_id }
			})
		},
		vtxo_status_response::RecoveryHint::PaymentHash(bytes) => {
			if bytes.len() == 32 {
				let mut hash_bytes = [0u8; 32];
				hash_bytes.copy_from_slice(&bytes);
				Some(bark_json::cli::VtxoRecoveryHint::PaymentHash {
					hash: ark::lightning::PaymentHash::from_byte_array(hash_bytes)
				})
			} else {
				None
			}
		},
		vtxo_status_response::RecoveryHint::ExitTxid(bytes) => {
			bitcoin::Txid::from_slice(&bytes).ok().map(|txid| {
				bark_json::cli::VtxoRecoveryHint::ExitTxid { txid }
			})
		},
	});

	Ok(bark_json::cli::VtxoStatus {
		status: status_str.to_string(),
		vtxo: VtxoInfo::from(vtxo),
		expiry_height: v.expiry_height,
		recovery_hint,
	})
}
