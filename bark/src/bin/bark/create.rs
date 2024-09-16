
use std::path::Path;
use std::str::FromStr;

use anyhow::Context;
use bdk_bitcoind_rpc::bitcoincore_rpc::RpcApi;
use bdk_esplora::esplora_client;
use clap::Args;
use tonic::transport::Uri;
use tokio::fs;

use bark::{Config, Wallet};

use crate::ConfigOpts;

/// Ping an espora URL, returning if it works.
async fn ping_esplora(url: &str) -> anyhow::Result<()> {
	let client = esplora_client::Builder::new(url).build_async()?;
	let _ = client.get_tip_hash().await?;
	Ok(())
}

/// Find working esplora path from the base url.
async fn find_esplora_path(mut url: Uri) -> anyhow::Result<Url> {
	if url.cannot_be_a_base() {
		bail!("faulty url, 'cannot be a base'");
	}
	match ping_esplora(&url.to_string()).await {
		Ok(()) => Ok(url),
		Err(e) => {
			// try add /api in the end
			let mut path = url.path_segments_mut().expect("not cannot be a base");
			path.push("api");
			drop(path);
			if ping_esplora(&url.to_string()).await.is_ok() {
				Ok(url)
			} else {
				Err(e) // return the original error on the base url
			}
		},
	}
}

/// Find a working and valid esplora endpoint from the user's input.
async fn find_esplora_url(input: &str) -> anyhow::Result<Url> {
	if input.starts_with("http") {
		// full url
		let url = Url::from_str(input)?;
		Ok(find_esplora_path(url).await?)
	} else {
		// try both http and https
		let https = Url::from_str(&format!("https://{}", input))?;
		if let Ok(ret) = find_esplora_path(https).await {
			return Ok(ret);
		}
		let http = Url::from_str(&format!("http://{}", input))?;
		if let Ok(ret) = find_esplora_path(http).await {
			return Ok(ret);
		}

		bail!("no scheme present and no working scheme found");
	}
}

#[derive(Args)]
pub struct CreateOpts {
	/// Force re-create the wallet even if it already exists.
	/// Any funds in the old wallet will be lost
	#[arg(long)]
	force: bool,

	/// Use regtest network.
	#[arg(long)]
	regtest: bool,
	/// Use signet network.
	#[arg(long)]
	signet: bool,
	/// Use bitcoin mainnet
	#[arg(long)]
	bitcoin: bool,

	/// Don't test or try patch the endpoints provided for ASP, esplora, bitcoind, ...
	#[arg(long)]
	force_endpoints: bool,

	#[command(flatten)]
	config: ConfigOpts,
}

pub async fn create_wallet(datadir: &Path, opts: CreateOpts) -> anyhow::Result<()> {
	if opts.force && datadir.exists() {
		fs::remove_dir_all(datadir).await?;
	}

	if datadir.exists() {
		bail!("Directory {} already exists", datadir.display());
	}

	match try_create_wallet(&datadir, opts).await {
		Ok(ok) => Ok(ok),
		Err(err) => {
			if datadir.exists() {
				if let Err(e) = fs::remove_dir_all(datadir).await {
					warn!("Failed to clean up wallet dir '{}' after failed creation: {}",
						datadir.display(), e);
				}
			}
			Err(err)
		}
	}
}

async fn try_create_wallet(datadir: &Path, opts: CreateOpts) -> anyhow::Result<()> {
	let net = if opts.regtest && !opts.signet && !opts.bitcoin{
		bitcoin::Network::Regtest
	} else if opts.signet && !opts.regtest && !opts.bitcoin{
		bitcoin::Network::Signet
	} else if opts.bitcoin && !opts.regtest && !opts.signet {
		warn!("bark is experimental and not yet suited for usage in production");
		bitcoin::Network::Bitcoin
	} else {
		bail!("Need to user either --signet, --regtest or --bitcoin");
	};

	let mut cfg = Config {
		network: net,
		// required args
		asp_address: opts.config.asp.clone().context("ASP address missing, use --asp")?,
		..Default::default()
	};
	opts.config.merge_into(&mut cfg).context("invalid configuration")?;

	if !opts.force_endpoints {
		// test esplora
		if let Some(ref s) = cfg.esplora_address {
			match find_esplora_url(s).await.map(|u| u.to_string()) {
				Ok(url) if url == *s => {}, // nothing to do
				Ok(url) => {
					info!("Using esplora URL {}", url);
					cfg.esplora_address = Some(url)
				}
				Err(e) => bail!("can't find a working esplora URL for '{}': {}", s, e),
			}
		}

		// test bitcoind
		if let Some(ref url) = cfg.bitcoind_address {
			let auth = if let Some(ref c) = cfg.bitcoind_cookiefile {
				bdk_bitcoind_rpc::bitcoincore_rpc::Auth::CookieFile(c.clone())
			} else {
				bdk_bitcoind_rpc::bitcoincore_rpc::Auth::UserPass(
					cfg.bitcoind_user.clone().context("missing bitcoind auth config")?,
					cfg.bitcoind_pass.clone().context("missing bitcoind auth config")?,
				)
			};
			let client = bdk_bitcoind_rpc::bitcoincore_rpc::Client::new(&url, auth)
				.context("failed to create bitcoind rpc client")?;
			if let Err(e) = client.get_block_count() {
				bail!("Failed to connect to bitcoind: {}", e);
			}
		}

		// test asp
		let mut asp = Wallet::connect_to_asp(&cfg.asp_address).await
			.context("asp connection failed")?;
		let info = asp.get_ark_info(aspd_rpc_client::Empty {})
			.await.context("ark info request failed")?.into_inner();
		if cfg.network != info.network.parse().context("invalid network from asp")? {
			bail!("ASP is for net {} while we are on net {}", info.network, cfg.network);
		}
	}

	Wallet::create(&datadir, cfg).await.context("error creating wallet")?;

	return Ok(())
}

#[cfg(test)]
mod test {
	#[test]
	fn test() {
		assert_eq!(true, false);
	}
}
