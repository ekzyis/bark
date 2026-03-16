
use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use bitcoin::{Amount, Network};
use bitcoin::secp256k1::rand::{self, RngCore};
use log::info;
use tokio::process::Command;

use bark_json::cli::{
	ArkInfo, Balance, ExitProgressResponse, ExitTransactionStatus, InvoiceInfo,
	LightningReceiveInfo, Movement, NextRoundStart, OffboardResult, PendingBoardInfo,
};
use bark_json::cli::onchain::{Address, OnchainBalance, Send};
use bark_rest::auth::AuthToken;
use bark_json::primitives::{TransactionInfo, UtxoInfo, WalletVtxoInfo};
use bark_json::web::{
	ArkAddressResponse, BarkNetwork, BitcoindAuth, ChainSourceConfig, ConnectedResponse,
	CreateWalletRequest, EncodedVtxoResponse, ExitClaimResponse, ExitStartResponse,
	LightningPayResponse,
	PendingRoundInfo, SendResponse, TipResponse,
};
use bark_json::web::{FeeEstimateResponse, OnchainFeeRatesResponse};
use bark_rest_client::apis::configuration::Configuration;
use bark_rest_client::apis::{bitcoin_api, boards_api, default_api, exits_api, fees_api, lightning_api, onchain_api, wallet_api};

use crate::{Bitcoind, Daemon, DaemonHelper};
use crate::constants::env::{BARKD_EXEC, BARK_TOKIO_WORKER_THREADS};
use crate::util::resolve_path;

pub type Barkd = Daemon<BarkdHelper>;

const AUTH_TOKEN_FILE: &str = "auth_token";

/// Chain source configuration for barkd.
pub enum BarkdChainSource {
	Esplora(String),
	Bitcoind { url: String, cookie: PathBuf },
}

pub struct BarkdHelper {
	name: String,
	datadir: PathBuf,
	ark_server_url: String,
	chain_source: BarkdChainSource,
	/// Optional dedicated bitcoind kept alive for the duration of the test.
	_bitcoind: Option<Bitcoind>,
	port: u16,
	auth_token: AuthToken,
	/// Extra environment variables passed to the barkd process.
	envs: HashMap<String, String>,
}

impl Barkd {
	pub fn base_cmd() -> Command {
		let e = env::var(BARKD_EXEC).expect("BARKD_EXEC env not set");
		let exec = resolve_path(e).expect("failed to resolve BARKD_EXEC");
		Command::new(exec)
	}

	pub fn new(
		name: impl AsRef<str>,
		datadir: PathBuf,
		ark_server_url: String,
		chain_source: BarkdChainSource,
		bitcoind: Option<Bitcoind>,
	) -> Self {
		let mut secret = [0u8; 32];
		rand::thread_rng().fill_bytes(&mut secret);

		let helper = BarkdHelper {
			name: name.as_ref().to_string(),
			datadir,
			ark_server_url,
			chain_source,
			_bitcoind: bitcoind,
			port: 0,
			auth_token: AuthToken::new(secret),
			envs: HashMap::new(),
		};
		Daemon::wrap(helper)
	}

	/// Set an environment variable that will be passed to the barkd process.
	pub fn set_env(&mut self, key: impl Into<String>, value: impl Into<String>) {
		self.inner.envs.insert(key.into(), value.into());
	}

	pub fn base_url(&self) -> String {
		format!("http://127.0.0.1:{}", self.inner.port)
	}

	pub fn client_config(&self) -> Configuration {
		let mut headers = reqwest::header::HeaderMap::new();
		headers.insert(
			reqwest::header::AUTHORIZATION,
			reqwest::header::HeaderValue::from_str(&format!("Bearer {}", self.inner.auth_token.encode()))
				.expect("invalid auth token header value"),
		);

		let client = reqwest::Client::builder()
			.default_headers(headers)
			.build()
			.expect("failed to build reqwest client");

		Configuration {
			base_path: self.base_url(),
			client,
			..Configuration::default()
		}
	}

	/// Create the barkd wallet via REST. Call this once after the daemon has started.
	pub async fn create_wallet(&self) -> anyhow::Result<()> {
		let chain_source = match &self.inner.chain_source {
			BarkdChainSource::Esplora(url) => ChainSourceConfig::Esplora { url: url.clone() },
			BarkdChainSource::Bitcoind { url, cookie } => ChainSourceConfig::Bitcoind {
				bitcoind: url.clone(),
				bitcoind_auth: BitcoindAuth::Cookie {
					cookie: cookie.to_string_lossy().into_owned(),
				},
			},
		};

		let req = CreateWalletRequest {
			ark_server: self.inner.ark_server_url.clone(),
			chain_source,
			mnemonic: None,
			network: BarkNetwork::Regtest,
			birthday_height: None,
		};

		let config = self.client_config();
		wallet_api::create_wallet(&config, req).await
			.context("failed to create barkd wallet")?;
		Ok(())
	}

	/// Get a new on-chain receiving address from barkd.
	pub async fn onchain_address(&self) -> bitcoin::Address {
		let config = self.client_config();
		let addr: Address = onchain_api::onchain_address(&config).await
			.expect("failed to get barkd onchain address");
		addr.address.require_network(Network::Regtest).unwrap()
	}

	/// Ping the barkd REST server.
	pub async fn ping(&self) {
		let config = self.client_config();
		default_api::ping(&config).await
			.expect("barkd ping failed");
	}

	/// Query the chain source for the current best block height.
	pub async fn tip(&self) -> TipResponse {
		let config = self.client_config();
		bitcoin_api::tip(&config).await
			.expect("failed to get barkd tip")
	}

	/// Return whether the wallet is connected to the Ark server.
	pub async fn connected(&self) -> ConnectedResponse {
		let config = self.client_config();
		wallet_api::connected(&config).await
			.expect("failed to check barkd connection")
	}

	/// Return Ark server configuration parameters.
	pub async fn ark_info(&self) -> ArkInfo {
		let config = self.client_config();
		wallet_api::ark_info(&config).await
			.expect("failed to get barkd ark info")
	}

	/// Return the next scheduled Ark round start time.
	pub async fn next_round(&self) -> NextRoundStart {
		let config = self.client_config();
		wallet_api::next_round(&config).await
			.expect("failed to get barkd next round")
	}

	/// List UTXOs in the on-chain wallet without syncing first.
	pub async fn onchain_utxos(&self) -> Vec<UtxoInfo> {
		let config = self.client_config();
		onchain_api::onchain_utxos(&config).await
			.expect("failed to list barkd onchain utxos")
	}

	/// List transactions in the on-chain wallet without syncing first.
	pub async fn onchain_transactions(&self) -> Vec<TransactionInfo> {
		let config = self.client_config();
		onchain_api::onchain_transactions(&config).await
			.expect("failed to list barkd onchain transactions")
	}

	/// Sync the wallet with the Ark server and chain state.
	pub async fn sync(&self) {
		let config = self.client_config();
		wallet_api::sync(&config).await
			.expect("failed to sync barkd wallet");
	}

	/// Sync the on-chain wallet with the chain source.
	pub async fn onchain_sync(&self) {
		let config = self.client_config();
		onchain_api::onchain_sync(&config).await
			.expect("failed to sync barkd onchain wallet");
	}

	/// Sync the on-chain wallet, then return the balance.
	pub async fn onchain_balance(&self) -> Amount {
		self.onchain_sync().await;
		let config = self.client_config();
		let balance: OnchainBalance = onchain_api::onchain_balance(&config).await
			.expect("failed to get barkd onchain balance");
		balance.total
	}

	/// Sync the wallet then return the bark (off-chain) balance.
	pub async fn bark_balance(&self) -> Balance {
		self.sync().await;
		let config = self.client_config();
		wallet_api::balance(&config).await
			.expect("failed to get barkd bark balance")
	}

	/// Get a single VTXO by id.
	pub async fn get_vtxo(&self, id: &str) -> WalletVtxoInfo {
		let config = self.client_config();
		wallet_api::get_vtxo(&config, id).await
			.expect("failed to get barkd vtxo")
	}

	/// Get the hex-encoded serialization of a VTXO.
	pub async fn get_vtxo_encoded(&self, id: &str) -> EncodedVtxoResponse {
		let config = self.client_config();
		wallet_api::get_vtxo_encoded(&config, id).await
			.expect("failed to get encoded barkd vtxo")
	}

	/// Import VTXOs from hex-encoded strings.
	pub async fn import_vtxo(&self, vtxo_hexes: Vec<String>) -> Vec<WalletVtxoInfo> {
		let config = self.client_config();
		let req = bark_json::web::ImportVtxoRequest { vtxos: vtxo_hexes };
		wallet_api::import_vtxo(&config, req).await
			.expect("failed to import barkd vtxos")
	}

	/// Sync the on-chain wallet then board all funds into Ark.
	pub async fn board_all(&self) -> PendingBoardInfo {
		info!("{}: Boarding all on-chain funds via REST", self.name);
		self.onchain_sync().await;
		let config = self.client_config();
		boards_api::board_all(&config).await
			.expect("barkd board_all failed")
	}

	/// Sync the on-chain wallet then board the specified amount into Ark.
	pub async fn board_amount(&self, amount: Amount) -> PendingBoardInfo {
		use bark_rest_client::models::BoardRequest;
		info!("{}: Boarding {} via REST", self.name, amount);
		self.onchain_sync().await;
		let config = self.client_config();
		boards_api::board_amount(&config, BoardRequest { amount_sat: amount.to_sat() }).await
			.expect("barkd board_amount failed")
	}

	/// Return all pending boards (funding transactions not yet confirmed).
	pub async fn get_pending_boards(&self) -> Vec<PendingBoardInfo> {
		self.sync().await;
		let config = self.client_config();
		boards_api::get_pending_boards(&config).await
			.expect("failed to get barkd pending boards")
	}

	/// Estimate the board fee for the given amount.
	pub async fn board_fee(&self, amount: Amount) -> FeeEstimateResponse {
		let config = self.client_config();
		fees_api::board_fee(&config, amount.to_sat() as i64).await
			.expect("failed to get barkd board fee estimate")
	}

	/// Get on-chain fee rates.
	pub async fn onchain_fee_rates(&self) -> OnchainFeeRatesResponse {
		let config = self.client_config();
		fees_api::onchain_fee_rates(&config).await
			.expect("failed to get barkd onchain fee rates")
	}

	/// Generate a new Ark receiving address.
	pub async fn address(&self) -> ArkAddressResponse {
		let config = self.client_config();
		wallet_api::address(&config).await
			.expect("failed to get barkd ark address")
	}

	/// Peek at the Ark address at the given derivation index without advancing.
	pub async fn peek_address(&self, index: i32) -> ArkAddressResponse {
		let config = self.client_config();
		wallet_api::peek_address(&config, index).await
			.expect("failed to peek barkd ark address")
	}

	/// List wallet VTXOs. Pass `Some(true)` to include spent VTXOs.
	pub async fn vtxos(&self, all: Option<bool>) -> Vec<WalletVtxoInfo> {
		let config = self.client_config();
		wallet_api::vtxos(&config, all).await
			.expect("failed to list barkd vtxos")
	}

	/// Return the wallet movement history.
	pub async fn history(&self) -> Vec<Movement> {
		let config = self.client_config();
		wallet_api::history(&config).await
			.expect("failed to get barkd history")
	}

	/// Send on-chain funds to a single address.
	pub async fn onchain_send(&self, destination: &str, amount: Amount) -> Send {
		use bark_rest_client::models::OnchainSendRequest;
		let config = self.client_config();
		onchain_api::onchain_send(&config, OnchainSendRequest {
			destination: destination.to_string(),
			amount_sat: amount.to_sat(),
		}).await.expect("barkd onchain_send failed")
	}

	/// Send on-chain funds to multiple addresses in one transaction.
	pub async fn onchain_send_many(&self, destinations: Vec<String>) -> Send {
		use bark_rest_client::models::OnchainSendManyRequest;
		let config = self.client_config();
		onchain_api::onchain_send_many(&config, OnchainSendManyRequest {
			destinations,
			immediate: None,
		}).await.expect("barkd onchain_send_many failed")
	}

	/// Send an Ark off-chain (arkoor) payment to a destination.
	pub async fn send(&self, destination: &str, amount: Amount) -> SendResponse {
		use bark_rest_client::models::SendRequest;
		let config = self.client_config();
		wallet_api::send(&config, SendRequest {
			destination: destination.to_string(),
			amount_sat: Some(amount.to_sat()),
			comment: None,
		}).await.expect("barkd send failed")
	}

	/// Drain all on-chain funds to the given address.
	pub async fn onchain_drain(&self, destination: &str) -> Send {
		use bark_rest_client::models::OnchainDrainRequest;
		let config = self.client_config();
		onchain_api::onchain_drain(&config, OnchainDrainRequest {
			destination: destination.to_string(),
		}).await.expect("barkd onchain_drain failed")
	}

	/// Refresh all VTXOs in the next round.
	pub async fn refresh_all(&self) -> PendingRoundInfo {
		let config = self.client_config();
		wallet_api::refresh_all(&config).await
			.expect("barkd refresh_all failed")
	}

	/// Refresh specific VTXOs by ID.
	pub async fn refresh_vtxos(&self, vtxo_ids: Vec<String>) -> PendingRoundInfo {
		use bark_rest_client::models::RefreshRequest;
		let config = self.client_config();
		wallet_api::refresh_vtxos(&config, RefreshRequest {
			vtxos: vtxo_ids,
		}).await.expect("barkd refresh_vtxos failed")
	}

	/// Refresh counterparty VTXOs (received via arkoor).
	pub async fn refresh_counterparty(&self) -> PendingRoundInfo {
		let config = self.client_config();
		wallet_api::refresh_counterparty(&config).await
			.expect("barkd refresh_counterparty failed")
	}

	/// List pending rounds.
	pub async fn pending_rounds(&self) -> Vec<PendingRoundInfo> {
		let config = self.client_config();
		wallet_api::pending_rounds(&config).await
			.expect("failed to get barkd pending rounds")
	}

	/// Offboard all VTXOs to an on-chain address.
	pub async fn offboard_all(&self, address: Option<&str>) -> OffboardResult {
		use bark_rest_client::models::OffboardAllRequest;
		let config = self.client_config();
		wallet_api::offboard_all(&config, OffboardAllRequest {
			address: address.map(|a| a.to_string()),
		}).await.expect("barkd offboard_all failed")
	}

	/// Offboard specific VTXOs to an on-chain address.
	pub async fn offboard_vtxos(&self, address: Option<&str>, vtxo_ids: Vec<String>) -> OffboardResult {
		use bark_rest_client::models::OffboardVtxosRequest;
		let config = self.client_config();
		wallet_api::offboard_vtxos(&config, OffboardVtxosRequest {
			address: address.map(|a| a.to_string()),
			vtxos: vtxo_ids,
		}).await.expect("barkd offboard_vtxos failed")
	}

	/// Send from Ark balance to an on-chain address.
	pub async fn send_onchain(&self, destination: &str, amount: Amount) -> OffboardResult {
		use bark_rest_client::models::SendOnchainRequest;
		let config = self.client_config();
		wallet_api::send_onchain(&config, SendOnchainRequest {
			destination: destination.to_string(),
			amount_sat: amount.to_sat(),
		}).await.expect("barkd send_onchain failed")
	}

	/// Start emergency exit for all VTXOs.
	pub async fn exit_start_all(&self) -> ExitStartResponse {
		let config = self.client_config();
		exits_api::exit_start_all(&config).await
			.expect("barkd exit_start_all failed")
	}

	/// Start emergency exit for specific VTXOs.
	pub async fn exit_start_vtxos(&self, vtxo_ids: Vec<String>) -> ExitStartResponse {
		use bark_rest_client::models::ExitStartRequest;
		let config = self.client_config();
		exits_api::exit_start_vtxos(&config, ExitStartRequest {
			vtxos: vtxo_ids,
		}).await.expect("barkd exit_start_vtxos failed")
	}

	/// Progress all in-flight exits by one step.
	pub async fn exit_progress(&self) -> ExitProgressResponse {
		use bark_rest_client::models::ExitProgressRequest;
		let config = self.client_config();
		exits_api::exit_progress(&config, ExitProgressRequest {
			wait: None,
			fee_rate: None,
		}).await.expect("barkd exit_progress failed")
	}

	/// Return the status of all emergency exits.
	pub async fn get_all_exit_status(&self, history: Option<bool>, transactions: Option<bool>) -> Vec<ExitTransactionStatus> {
		let config = self.client_config();
		exits_api::get_all_exit_status(&config, history, transactions).await
			.expect("failed to get barkd exit status")
	}

	/// Return the status of a specific exit by VTXO ID.
	pub async fn get_exit_status(&self, vtxo_id: &str, history: Option<bool>, transactions: Option<bool>) -> ExitTransactionStatus {
		let config = self.client_config();
		exits_api::get_exit_status_by_vtxo_id(&config, vtxo_id, history, transactions).await
			.expect("failed to get barkd exit status by vtxo id")
	}

	/// Claim all claimable exit outputs to an on-chain address.
	pub async fn exit_claim_all(&self, destination: &str) -> ExitClaimResponse {
		use bark_rest_client::models::ExitClaimAllRequest;
		let config = self.client_config();
		exits_api::exit_claim_all(&config, ExitClaimAllRequest {
			destination: destination.to_string(),
			fee_rate: None,
		}).await.expect("barkd exit_claim_all failed")
	}

	/// Claim specific exit outputs to an on-chain address.
	pub async fn exit_claim_vtxos(&self, destination: &str, vtxo_ids: Vec<String>) -> ExitClaimResponse {
		use bark_rest_client::models::ExitClaimVtxosRequest;
		let config = self.client_config();
		exits_api::exit_claim_vtxos(&config, ExitClaimVtxosRequest {
			destination: destination.to_string(),
			vtxos: vtxo_ids,
			fee_rate: None,
		}).await.expect("barkd exit_claim_vtxos failed")
	}

	/// Generate a Lightning bolt11 invoice for the given amount.
	pub async fn generate_invoice(&self, amount: Amount) -> InvoiceInfo {
		use bark_rest_client::models::LightningInvoiceRequest;
		let config = self.client_config();
		lightning_api::generate_invoice(&config, LightningInvoiceRequest {
			amount_sat: amount.to_sat(),
		}).await.expect("barkd generate_invoice failed")
	}

	/// List all Lightning receive statuses.
	pub async fn list_receive_statuses(&self) -> Vec<LightningReceiveInfo> {
		let config = self.client_config();
		lightning_api::list_receive_statuses(&config).await
			.expect("failed to list barkd lightning receive statuses")
	}

	/// Get the status of a specific Lightning receive by identifier (invoice, payment hash, or preimage).
	pub async fn get_receive_status(&self, identifier: &str) -> LightningReceiveInfo {
		let config = self.client_config();
		lightning_api::get_receive_status(&config, identifier).await
			.expect("failed to get barkd lightning receive status")
	}

	/// Pay a Lightning invoice, offer, or lightning address.
	pub async fn lightning_pay(&self, destination: &str, amount: Option<Amount>) -> LightningPayResponse {
		use bark_rest_client::models::LightningPayRequest;
		let config = self.client_config();
		lightning_api::pay(&config, LightningPayRequest {
			destination: destination.to_string(),
			amount_sat: amount.map(|a| a.to_sat()),
			comment: None,
		}).await.expect("barkd lightning_pay failed")
	}
}

#[async_trait]
impl DaemonHelper for BarkdHelper {
	fn name(&self) -> &str {
		&self.name
	}

	fn datadir(&self) -> PathBuf {
		self.datadir.clone()
	}

	async fn get_command(&self) -> anyhow::Result<Command> {
		let mut cmd = Barkd::base_cmd();

		if let Ok(nb) = env::var(BARK_TOKIO_WORKER_THREADS) {
			cmd.env("TOKIO_WORKER_THREADS", nb);
		}

		cmd.args([
			"--datadir", self.datadir.to_str().expect("non-UTF-8 datadir"),
			"--port", &self.port.to_string(),
			"--verbose",
		]);
		for (k, v) in &self.envs {
			cmd.env(k, v);
		}
		Ok(cmd)
	}

	async fn make_reservations(&mut self) -> anyhow::Result<()> {
		self.port = portpicker::pick_unused_port().expect("No ports free");
		Ok(())
	}

	async fn prepare(&self) -> anyhow::Result<()> {
		std::fs::create_dir_all(&self.datadir)?;
		std::fs::write(
			self.datadir.join(AUTH_TOKEN_FILE),
			self.auth_token.encode(),
		)?;
		Ok(())
	}

	async fn wait_for_init(&self) -> anyhow::Result<()> {
		// `wait_for_init` is on `BarkdHelper`, not the `Barkd` type alias, so
		// `client_config()` is not available here. Construct the config inline.
		let config = Configuration {
			base_path: format!("http://127.0.0.1:{}", self.port),
			..Configuration::default()
		};
		loop {
			if default_api::ping(&config).await.is_ok() {
				return Ok(());
			}
			tokio::time::sleep(Duration::from_millis(100)).await;
		}
	}
}
