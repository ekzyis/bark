//! The bark CLI: a thin client driving barkd over its REST API.
//!
//! Every wallet command talks to the barkd running on the shared datadir
//! (at its default listen address, or an explicit --url), authenticates
//! with the datadir's bearer token and prints the same bark-json models
//! the in-process CLI printed. The in-process wallet lives on as
//! `bark-inproc` for the existing test suite.

#[macro_use] extern crate anyhow;

mod cli;
mod connect;
mod daemon;
mod dispatch;

use std::path::PathBuf;
use std::process;
use std::str::FromStr;

use anyhow::Context;
use clap::Parser;
use log::{info, warn};

use bark_cli::VERSION_DIRTY;
use bark_cli::log::init_logging;
use bark_rest_client::apis::wallet_api;
use bark_rest_client::models;

use crate::cli::{Cli, Command, CreateOpts};
use crate::connect::RestResultExt;

/// Client identity sent as the User-Agent header on every request.
pub const USER_AGENT: &str = concat!("bark/", env!("BARK_VERSION"));

fn create_opts_to_request(opts: CreateOpts) -> anyhow::Result<models::CreateWalletRequest> {
	let network = match (opts.mainnet, opts.signet, opts.regtest, opts.mutinynet) {
		(true,  false, false, false) => models::BarkNetwork::Mainnet,
		(false, true,  false, false) => models::BarkNetwork::Signet,
		(false, false, true,  false) => models::BarkNetwork::Regtest,
		(false, false, false, true ) => models::BarkNetwork::Mutinynet,
		_ => bail!("Specify exactly one of --mainnet, --signet, --regtest or --mutinynet"),
	};

	let chain_source = match (opts.esplora, opts.bitcoind) {
		(Some(url), None) => Some(models::ChainSourceConfig::Esplora { url }),
		(None, Some(bitcoind)) => {
			let auth = match (opts.bitcoind_cookie, opts.bitcoind_user, opts.bitcoind_pass) {
				(Some(cookie), None, None) => models::BitcoindAuth::Cookie { cookie },
				(None, Some(user), Some(pass)) => models::BitcoindAuth::UserPass { user, pass },
				_ => bail!("provide either --bitcoind-cookie or both \
					--bitcoind-user and --bitcoind-pass"),
			};
			Some(models::ChainSourceConfig::Bitcoind { bitcoind, bitcoind_auth: auth })
		},
		(None, None) => None,
		(Some(_), Some(_)) => bail!("provide either --esplora or --bitcoind, not both"),
	};

	#[allow(deprecated)]
	Ok(models::CreateWalletRequest {
		ark_server: opts.ark,
		ark_server_access_token: None,
		chain_source,
		mnemonic: opts.mnemonic,
		network,
		birthday_height: opts.birthday_height,
		force: opts.force,
	})
}

async fn inner_main(cli: Cli) -> anyhow::Result<()> {
	let datadir = PathBuf::from_str(&cli.datadir).unwrap();

	init_logging(cli.verbose, cli.quiet, &datadir);

	if env!("BARK_VERSION") == VERSION_DIRTY {
		warn!("You're running a custom build of bark, which might cause unexpected issues. \
			Consider building at one of the tagged versions or using the release builds.");
	}

	// The barkd lifecycle commands work without an authenticated client.
	match cli.command {
		Command::Status => return daemon::status(&datadir),
		Command::Stop => return daemon::stop(&datadir).await,
		_ => {},
	}

	// Talk to the default listen address unless --url overrides; either
	// way the bearer token comes from --token or the datadir.
	let url = match &cli.url {
		Some(url) => url.clone(),
		None => {
			daemon::require_up(&datadir)?;
			connect::default_base_url(&datadir)?
		},
	};
	let token = match cli.token.clone() {
		Some(token) => Some(token),
		None => connect::load_token(&datadir)?,
	};
	if token.is_none() {
		info!("No auth token in the datadir; assuming barkd runs without auth");
	}
	let config = connect::configuration(&url, token)?;

	if let Command::Create(opts) = cli.command {
		let req = create_opts_to_request(opts)?;
		// barkd refuses to create over a loaded wallet, so --force means
		// deleting that wallet first.
		if req.force {
			let existing = wallet_api::wallet_exists(&config).await.rest()
				.context("failed to check for an existing wallet")?;
			if let Some(fingerprint) = existing.fingerprint {
				warn!("Deleting the existing wallet (fingerprint {}); \
					any funds in it will be lost", fingerprint);
				let delete = models::WalletDeleteRequest { dangerous: true, fingerprint };
				wallet_api::wallet_delete(&config, delete).await.rest()
					.context("failed to delete the existing wallet")?;
			}
		}
		let resp = wallet_api::create_wallet(&config, req).await.rest()
			.context("failed to create wallet")?;
		info!("Wallet created (fingerprint {})", resp.fingerprint);
		return Ok(());
	}

	dispatch::execute_command(cli.command, &config).await
}

#[tokio::main]
async fn main() {
	let cli = Cli::parse();
	let verbose = cli.verbose;

	if let Err(e) = inner_main(cli).await {
		eprintln!("An error occurred: {}", e);

		// this is taken from anyhow code because it's not exposed
		if let Some(cause) = e.source() {
			eprintln!("Caused by:");
			for error in anyhow::Chain::new(cause) {
				eprintln!("	{}", error);
			}
		}

		if verbose {
			eprintln!();
			eprintln!("Stack backtrace:");
			eprintln!("{}", e.backtrace());
		}
		process::exit(1);
	}
}
