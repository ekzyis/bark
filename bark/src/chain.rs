

use std::borrow::Borrow;
use std::collections::{HashMap, HashSet};
use std::str::FromStr as _;
#[cfg(feature = "electrum")]
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use bdk_core::{BlockId, CheckPoint};
#[cfg(feature = "electrum")]
use bdk_electrum::BdkElectrumClient;
use bdk_esplora::esplora_client;
#[cfg(feature = "electrum")]
use electrum_client::{ElectrumApi, GetHistoryRes};
use bitcoin::constants::genesis_block;
use bitcoin::{
	Amount, BlockHash, FeeRate, Network, OutPoint, Transaction, Txid, Weight,
};
#[cfg(feature = "electrum")]
use bitcoin::ScriptBuf;
use log::{debug, info, warn};
use tokio::sync::RwLock;

use crate::utils::time::Instant;

use bitcoin_ext::{BlockHeight, BlockRef, FeeRateExt, TxStatus};
use bitcoin_ext::rpc;
#[cfg(feature = "bitcoind-rpc")]
use bitcoin_ext::rpc::{
	BitcoinRpcClient, RPC_INVALID_ADDRESS_OR_KEY, RPC_VERIFY_ALREADY_IN_UTXO_SET,
};
#[cfg(feature = "bitcoind-rpc")]
use bitcoind_async_client::Client as BitcoindClient;
#[cfg(feature = "bitcoind-rpc")]
use bitcoind_async_client::error::ClientError as BitcoindClientError;
#[cfg(feature = "bitcoind-rpc")]
use bitcoind_async_client::traits::{Broadcaster, Reader};

const FEE_RATE_TARGET_CONF_FAST: u16 = 1;
const FEE_RATE_TARGET_CONF_REGULAR: u16 = 3;
const FEE_RATE_TARGET_CONF_SLOW: u16 = 6;

/// Coalesce bursts of `tip()` calls within the same `Wallet::sync()` cycle
/// (parallel sub-syncs each fetch tip, and the exit progress state machine
/// fetches it twice per iteration). Short enough to be invisible to tests
/// and UI; long enough to dedupe within a single sync burst.
const TIP_CACHE_TTL: Duration = Duration::from_secs(1);

/// Fee estimates change on the scale of minutes, so refreshing more often
/// than this buys nothing while costing one HTTP round trip per sync tick.
const FEE_RATES_CACHE_TTL: Duration = Duration::from_secs(30);

#[cfg(feature = "bitcoind-rpc")]
const MIN_BITCOIND_VERSION: usize = 290000;

#[cfg(feature = "electrum")]
const ELECTRUM_TIMEOUT: Duration = Duration::from_secs(30);
#[cfg(feature = "electrum")]
const ELECTRUM_TX_BATCH_SIZE: usize = 100;

/// Configuration for the onchain data source.
///
/// [ChainSource] selects which backend to use for blockchain data and transaction broadcasting:
/// - Bitcoind: uses a Bitcoin Core node via JSON-RPC
/// - Esplora: uses the HTTP API endpoint of [esplora-electrs](https://github.com/Blockstream/electrs)
/// - Electrum: uses the electrum JSON-RPC protocol over TCP or SSL
///
/// Typical usage is to construct a ChainSource from configuration and pass it to
/// [ChainSource::new] along with the expected [Network].
///
/// Notes:
/// - For [ChainSourceSpec::Bitcoind], authentication must be provided (cookie file or user/pass).
#[derive(Clone, Debug)]
pub enum ChainSourceSpec {
	Bitcoind {
		/// RPC URL of the Bitcoin Core node (e.g. <http://127.0.0.1:8332>).
		url: String,
		/// Authentication method for JSON-RPC (cookie file or user/pass).
		auth: rpc::Auth,
	},
	Esplora {
		/// Base URL of the esplora-electrs instance (e.g. <https://esplora.signet.2nd.dev>).
		url: String,
	},
	Electrum {
		/// URL of the electrum server (e.g. <ssl://electrum.example.com:50002> or
		/// <tcp://127.0.0.1:50001>). Defaults to ssl:// when no scheme is given.
		url: String,
	},
}

impl ChainSourceSpec {
	pub(crate) fn url(&self) -> &String {
		match self {
			ChainSourceSpec::Bitcoind { url, .. } => url,
			ChainSourceSpec::Esplora { url } => url,
			ChainSourceSpec::Electrum { url } => url,
		}
	}
}

pub enum ChainSourceClient {
	/// Native bitcoind backend.
	///
	/// Carries an async client for everything the wallet does asynchronously
	/// and a sync companion for `bdk_bitcoind_rpc::Emitter`, which is sync-only
	/// upstream and runs inside `tokio::task::spawn_blocking`.
	#[cfg(feature = "bitcoind-rpc")]
	Bitcoind {
		rpc: BitcoindClient,
		sync: BitcoinRpcClient,
	},
	Esplora(esplora_client::AsyncClient),
	/// Electrum backend. A single blocking client shared by chain queries and
	/// bdk sync; calls run inside `tokio::task::spawn_blocking`.
	#[cfg(feature = "electrum")]
	Electrum(Arc<BdkElectrumClient<electrum_client::Client>>),
}

impl ChainSourceClient {
	async fn check_network(&self, expected: Network) -> anyhow::Result<()> {
		match self {
			#[cfg(feature = "bitcoind-rpc")]
			ChainSourceClient::Bitcoind { rpc, .. } => {
				let network = rpc.network().await?;
				if expected != network {
					bail!("Network mismatch: expected {:?}, got {:?}", expected, network);
				}
			},
			ChainSourceClient::Esplora(client) => {
				let res = client.client().get(format!("{}/block-height/0", client.url()))
					.send().await?.text().await?;
				let genesis_hash = BlockHash::from_str(&res)
					.context("bad response from server (not a blockhash). Esplora client possibly misconfigured")?;
				if genesis_hash != genesis_block(expected).block_hash() {
					bail!("Network mismatch: expected {:?}, got {:?}", expected, genesis_hash);
				}
			},
			#[cfg(feature = "electrum")]
			ChainSourceClient::Electrum(client) => {
				let header = electrum_blocking(client, |c| Ok(c.inner.block_header(0)?)).await?;
				if header.block_hash() != genesis_block(expected).block_hash() {
					bail!("Network mismatch: expected {:?}, got {:?}", expected, header.block_hash());
				}
			},
		};

		Ok(())
	}
}

/// Client for interacting with the configured on-chain backend.
///
/// [ChainSource] abstracts over multiple backends using [ChainSourceSpec] to provide:
/// - Chain queries (tip, block headers/blocks, transaction status and fetching)
/// - Mempool-related utilities (ancestor fee/weight, spending lookups)
/// - Broadcasting single transactions or packages (RBF/CPFP workflows)
/// - Fee estimation and caching with optional fallback values
///
/// Behavior notes:
/// - [ChainSource::update_fee_rates] refreshes internal fee estimates; if backend estimates
///   fail and a fallback fee is provided, it will be used for all tiers.
/// - [ChainSource::fee_rates] returns the last cached [FeeRates].
///
/// Examples:
///
/// ```rust
/// # async fn func() {
/// use bark::chain::{ChainSource, ChainSourceSpec};
/// use bdk_bitcoind_rpc::bitcoincore_rpc::Auth;
/// use bitcoin::{FeeRate, Network};
///
/// let spec = ChainSourceSpec::Bitcoind {
///     url: "http://localhost:8332".into(),
///     auth: Auth::UserPass("user".into(), "password".into()),
/// };
/// let network = Network::Bitcoin;
/// let fallback_fee = FeeRate::from_sat_per_vb(5);
/// #[cfg(feature = "socks5-proxy")]
/// let socks5 = Some("socks5h://127.0.0.1:9050");
///
/// let instance = ChainSource::new(spec, network, fallback_fee, socks5).await.unwrap();
/// # }
/// ```
pub struct ChainSource {
	inner: ChainSourceClient,
	network: Network,
	fee_rates: RwLock<FeeRates>,
	/// `None` until the first successful (or fallback) `update_fee_rates`.
	/// `Some(t)` makes subsequent calls within `FEE_RATES_CACHE_TTL` a no-op.
	fee_rates_fetched_at: RwLock<Option<Instant>>,
	/// Last observed tip height with the time it was fetched, used to
	/// short-circuit repeat `tip()` calls within `TIP_CACHE_TTL`.
	tip_cache: RwLock<Option<(BlockHeight, Instant)>>,
}

impl ChainSource {
	/// Checks that the version of the chain source is compatible with Bark.
	///
	/// For bitcoind, it checks if the version is at least 29.0
	/// This is the first version for which 0 fee-anchors are considered standard
	///
	/// Electrum servers are checked at connect time in [ChainSource::new], as
	/// `server.version` must be the first message on the connection.
	pub async fn require_version(&self) -> anyhow::Result<()> {
		#[cfg(feature = "bitcoind-rpc")]
		if let ChainSourceClient::Bitcoind { rpc, .. } = self.inner() {
			#[derive(Debug, serde::Deserialize)]
			struct NetworkInfo { version: usize }
			let info: NetworkInfo = rpc.call_raw("getnetworkinfo", &[]).await?;
			if info.version < MIN_BITCOIND_VERSION {
				bail!("Bitcoin Core version is too old, you can participate in rounds but won't be able to unilaterally exit. Please upgrade to 29.0 or higher.");
			}
		}

		Ok(())
	}

	pub(crate) fn inner(&self) -> &ChainSourceClient {
		&self.inner
	}

	/// Gets a cached copy of the calculated network [FeeRates]
	pub async fn fee_rates(&self) -> FeeRates {
		self.fee_rates.read().await.clone()
	}

	/// Gets the network that the [ChainSource] was validated against.
	pub fn network(&self) -> Network {
		self.network
	}

	/// Creates a new instance of the object with the specified chain source, network, and optional
	/// fallback fee rate.
	///
	/// This function initializes the internal chain source client based on the provided `chain_source`:
	/// - If `chain_source` is of type [ChainSourceSpec::Bitcoind], it creates a Bitcoin Core RPC client
	///   using the provided URL and authentication parameters.
	/// - If `chain_source` is of type [ChainSourceSpec::Esplora], it creates an Esplora client with the
	///   given URL.
	///
	/// Both clients are initialized asynchronously, and any errors encountered during their
	/// creation will be returned as part of the [anyhow::Result].
	///
	/// Additionally, the function performs a network consistency check to ensure the specified
	/// network (e.g., `mainnet` or `signet`) matches the network configuration of the initialized
	/// chain source client.
	///
	/// The `fallback_fee` parameter is optional. If provided, it is used as the default fee rate
	/// for transactions. If not specified, the `FeeRate::BROADCAST_MIN` is used as the default fee
	/// rate.
	///
	/// # Arguments
	///
	/// * `chain_source` - Specifies the backend to use for blockchain data.
	/// * `network` - The Bitcoin network to operate on (e.g., `mainnet`, `testnet`, `regtest`).
	/// * `fallback_fee` - An optional fallback fee rate to use for transaction fee estimation. If
	///   not provided, a default fee rate of [FeeRate::BROADCAST_MIN] will be used.
	///
	/// # Returns
	///
	/// * `Ok(Self)` - If the object is successfully created with all necessary configurations.
	/// * `Err(anyhow::Error)` - If there is an error in initializing the chain source client or
	///   verifying the network.
	pub async fn new(
		spec: ChainSourceSpec,
		network: Network,
		fallback_fee: Option<FeeRate>,
		#[cfg(feature = "socks5-proxy")] proxy: Option<&str>,
	) -> anyhow::Result<Self> {
		let inner = match spec {
			#[cfg(feature = "bitcoind-rpc")]
			ChainSourceSpec::Bitcoind { url, auth } => {
				// `bdk_bitcoind_rpc::Emitter` is sync-only upstream, so we keep
				// a sync companion to drive it inside `spawn_blocking`. The async
				// client is used everywhere else. `BitcoinRpcClient` (rather
				// than the bare `bitcoincore_rpc::Client`) is required so the
				// `spawn_blocking` closure can take an owned, `Clone` value.
				//
				// The sync companion currently does not honour `socks5-proxy`;
				// SOCKS5 is supported on the Esplora backend, where it is the
				// realistic Tor-via-bitcoind use case.
				let sync = BitcoinRpcClient::new(&url, auth.clone())
					.context("failed to create sync bitcoind rpc client")?;
				let async_auth = match auth {
					rpc::Auth::None => bail!(
						"bitcoind RPC auth is required (cookie file or user/pass)",
					),
					rpc::Auth::UserPass(u, p) => bitcoind_async_client::Auth::UserPass(u, p),
					rpc::Auth::CookieFile(p) => bitcoind_async_client::Auth::CookieFile(p),
				};
				let rpc = BitcoindClient::new(url, async_auth, None, None, None)
					.context("failed to create async bitcoind rpc client")?;
				ChainSourceClient::Bitcoind { rpc, sync }
			},
			#[cfg(not(feature = "bitcoind-rpc"))]
			ChainSourceSpec::Bitcoind { .. } => bail!(
				"bitcoind RPC backend is not available: this build was compiled without \
				 the `bitcoind-rpc` feature (notably the wasm-web build)",
			),
			ChainSourceSpec::Esplora { url } => ChainSourceClient::Esplora({
				let url = crate::utils::url_with_default_https_scheme(&url);
				// the esplora client doesn't deal well with trailing slash in url
				let url = url.strip_suffix("/").unwrap_or(&url);
				let mut builder = esplora_client::Builder::new(url);
				#[cfg(feature = "socks5-proxy")]
				if let Some(proxy) = proxy {
					builder = builder.proxy(proxy);
				}
				builder.build_async()
					.with_context(|| format!("failed to create esplora client for url {}", url))?
			}),
			#[cfg(feature = "electrum")]
			ChainSourceSpec::Electrum { url } => {
				let url = if url.contains("://") { url } else { format!("ssl://{}", url) };
				let mut config = electrum_client::ConfigBuilder::new();
				#[cfg(feature = "socks5-proxy")]
				let proxied = proxy.is_some();
				#[cfg(not(feature = "socks5-proxy"))]
				let proxied = false;
				#[cfg(feature = "socks5-proxy")]
				if let Some(proxy) = proxy {
					let addr = proxy.strip_prefix("socks5h://").unwrap_or(proxy);
					config = config.socks5(Some(electrum_client::Socks5Config::new(addr)));
				}
				if !proxied {
					// electrum-client rejects a socket timeout combined with socks5
					config = config.timeout(Some(ELECTRUM_TIMEOUT));
				}
				let config = config.build();
				// from_config opens the TCP connection, so off the async runtime
				let client = tokio::task::spawn_blocking(move || {
					let client = electrum_client::Client::from_config(&url, config)
						.with_context(|| format!("failed to create electrum client for url {}", url))?;
					electrum_require_version(&client)?;
					Ok::<_, anyhow::Error>(client)
				}).await.context("electrum client task panicked")??;
				ChainSourceClient::Electrum(Arc::new(BdkElectrumClient::new(client)))
			},
			#[cfg(not(feature = "electrum"))]
			ChainSourceSpec::Electrum { .. } => bail!(
				"electrum backend is not available: this build was compiled without \
				 the `electrum` feature (notably the wasm-web build)",
			),
		};

		inner.check_network(network).await?;

		let fee = fallback_fee.unwrap_or(FeeRate::BROADCAST_MIN);
		let fee_rates = RwLock::new(FeeRates { fast: fee, regular: fee, slow: fee });

		Ok(Self {
			inner,
			network,
			fee_rates,
			fee_rates_fetched_at: RwLock::new(None),
			tip_cache: RwLock::new(None),
		})
	}

	async fn fetch_fee_rates(&self) -> anyhow::Result<FeeRates> {
		match self.inner() {
			#[cfg(feature = "bitcoind-rpc")]
			ChainSourceClient::Bitcoind { rpc, .. } => {
				let get_fee_rate = async |target: u16| -> anyhow::Result<FeeRate> {
					let fee: rpc::json::EstimateSmartFeeResult = rpc.call_raw(
						"estimatesmartfee",
						&[
							target.into(),
							serde_json::to_value(rpc::json::EstimateMode::Economical)
								.expect("serializable"),
						],
					).await?;
					if let Some(fee_rate) = fee.fee_rate {
						Ok(FeeRate::from_amount_per_kvb_ceil(fee_rate))
					} else {
						Err(anyhow!("No rate returned from estimate_smart_fee for a {} confirmation target", target))
					}
				};
				Ok(FeeRates {
					fast: get_fee_rate(FEE_RATE_TARGET_CONF_FAST).await?,
					regular: get_fee_rate(FEE_RATE_TARGET_CONF_REGULAR).await.expect("should exist"),
					slow: get_fee_rate(FEE_RATE_TARGET_CONF_SLOW).await.expect("should exist"),
				})
			},
			ChainSourceClient::Esplora(client) => {
				// The API should return rates for targets 1-25, 144 and 1008
				let estimates = client.get_fee_estimates().await?;
				let get_fee_rate = |target| {
					let fee = estimates.get(&target).with_context(||
						format!("No rate returned from get_fee_estimates for a {} confirmation target", target)
					)?;
					FeeRate::from_sat_per_vb_decimal_checked_ceil(*fee).with_context(||
						format!("Invalid rate returned from get_fee_estimates {} for a {} confirmation target", fee, target)
					)
				};
				Ok(FeeRates {
					fast: get_fee_rate(FEE_RATE_TARGET_CONF_FAST)?,
					regular: get_fee_rate(FEE_RATE_TARGET_CONF_REGULAR)?,
					slow: get_fee_rate(FEE_RATE_TARGET_CONF_SLOW)?,
				})
			},
			#[cfg(feature = "electrum")]
			ChainSourceClient::Electrum(client) => {
				let targets = [
					FEE_RATE_TARGET_CONF_FAST, FEE_RATE_TARGET_CONF_REGULAR, FEE_RATE_TARGET_CONF_SLOW,
				];
				let estimates = electrum_blocking(client, move |c| {
					Ok(c.inner.batch_estimate_fee(targets.iter().map(|t| *t as usize))?)
				}).await?;
				// estimate_fee returns BTC/kvB, or a negative value without an estimate
				let get_fee_rate = |target: u16, est: Option<&f64>| {
					let est = est.copied().unwrap_or(-1.0);
					if est <= 0.0 {
						bail!("No rate returned from estimate_fee for a {} confirmation target", target);
					}
					Ok(FeeRate::from_amount_per_kvb_ceil(Amount::from_btc(est)?))
				};
				Ok(FeeRates {
					fast: get_fee_rate(FEE_RATE_TARGET_CONF_FAST, estimates.get(0))?,
					regular: get_fee_rate(FEE_RATE_TARGET_CONF_REGULAR, estimates.get(1))?,
					slow: get_fee_rate(FEE_RATE_TARGET_CONF_SLOW, estimates.get(2))?,
				})
			},
		}
	}

	pub async fn tip(&self) -> anyhow::Result<BlockHeight> {
		if let Some((height, fetched_at)) = *self.tip_cache.read().await {
			if fetched_at.elapsed() < TIP_CACHE_TTL {
				return Ok(height);
			}
		}
		let height = match self.inner() {
			#[cfg(feature = "bitcoind-rpc")]
			ChainSourceClient::Bitcoind { rpc, .. } => {
				rpc.get_block_count().await? as BlockHeight
			},
			ChainSourceClient::Esplora(client) => {
				client.get_height().await?
			},
			#[cfg(feature = "electrum")]
			ChainSourceClient::Electrum(client) => {
				// re-subscribing is idempotent and returns the current tip
				let sub = electrum_blocking(client, |c| Ok(c.inner.block_headers_subscribe()?)).await?;
				u32::try_from(sub.height).context("electrum tip height overflow")?
			},
		};
		*self.tip_cache.write().await = Some((height, Instant::now()));
		Ok(height)
	}

	/// Drop the cached tip and fee-rate values, forcing the next call to
	/// `tip()` or `update_fee_rates()` to round-trip the backend. Useful
	/// in tests that fabricate chain changes faster than the TTL so the
	/// next observation is deterministic without sleeping.
	pub async fn invalidate_caches(&self) {
		*self.tip_cache.write().await = None;
		*self.fee_rates_fetched_at.write().await = None;
	}

	pub async fn tip_ref(&self) -> anyhow::Result<BlockRef> {
		self.block_ref(self.tip().await?).await
	}

	pub async fn block_ref(&self, height: BlockHeight) -> anyhow::Result<BlockRef> {
		match self.inner() {
			#[cfg(feature = "bitcoind-rpc")]
			ChainSourceClient::Bitcoind { rpc, .. } => {
				let hash = rpc.get_block_hash(height as u64).await?;
				Ok(BlockRef { height, hash })
			},
			ChainSourceClient::Esplora(client) => {
				let hash = client.get_block_hash(height).await?;
				Ok(BlockRef { height, hash })
			},
			#[cfg(feature = "electrum")]
			ChainSourceClient::Electrum(client) => {
				let header = electrum_blocking(client, move |c| {
					Ok(c.inner.block_header(height as usize)?)
				}).await?;
				Ok(BlockRef { height, hash: header.block_hash() })
			},
		}
	}

	/// Retrieves basic CPFP ancestry information of the given transaction. Confirmed transactions
	/// are ignored as they are not relevant to CPFP.
	pub async fn mempool_ancestor_info(&self, txid: Txid) -> anyhow::Result<MempoolAncestorInfo> {
		let mut result = MempoolAncestorInfo::new(txid);

		// TODO: Determine if any line of descendant transactions increase the effective fee rate
		//		 of the target txid.
		match self.inner() {
			#[cfg(feature = "bitcoind-rpc")]
			ChainSourceClient::Bitcoind { rpc, .. } => {
				let entry: rpc::json::GetMempoolEntryResult = rpc.call_raw(
					"getmempoolentry", &[serde_json::to_value(txid).expect("serializable")],
				).await?;
				let err = || anyhow!("missing weight parameter from getmempoolentry");

				result.total_fee = entry.fees.ancestor;
				result.total_weight = Weight::from_wu(entry.weight.ok_or_else(err)?) +
					Weight::from_vb(entry.ancestor_size).ok_or_else(err)?;
			},
			ChainSourceClient::Esplora(client) => {
				// We should first verify the transaction is in the mempool to maintain the same
				// behavior as Bitcoin Core
				let status = self.tx_status(txid).await?;
				if !matches!(status, TxStatus::Mempool) {
					return Err(anyhow!("{} is not in the mempool, status is {:?}", txid, status));
				}

				let mut info_map: HashMap<Txid, esplora_client::Tx> = HashMap::new();
				let mut set = HashSet::from([txid]);
				while !set.is_empty() {
					// Start requests asynchronously
					let requests = set.iter().filter_map(|txid| if info_map.contains_key(txid) {
						None
					} else {
						Some((txid, client.get_tx_info(&txid)))
					}).collect::<Vec<_>>();

					// Collect txids to be added to the set
					let mut next_set = HashSet::new();

					// Process each request, ignoring parents of confirmed transactions
					for (txid, request) in requests {
						let info = request.await?
							.ok_or_else(|| anyhow!("unable to retrieve tx info for {}", txid))?;
						if !info.status.confirmed {
							for vin in info.vin.iter() {
								next_set.insert(vin.txid);
							}
						}
						info_map.insert(*txid, info);
					}
					set = next_set;
				}
				// Calculate the total weight and fee of the unconfirmed ancestry
				for info in info_map.into_values().filter(|info| !info.status.confirmed) {
					result.total_fee += info.fee();
					result.total_weight += info.weight();
				}
			},
			#[cfg(feature = "electrum")]
			ChainSourceClient::Electrum(client) => {
				let status = self.tx_status(txid).await?;
				if !matches!(status, TxStatus::Mempool) {
					return Err(anyhow!("{} is not in the mempool, status is {:?}", txid, status));
				}

				result = electrum_blocking(client, move |c| {
					let mut result = result;
					// Walk the unconfirmed ancestry one generation per batch
					// round; parents fetched for the status checks double as
					// the prevouts needed for fee computation below.
					let mut txs = HashMap::<Txid, Arc<Transaction>>::new();
					let mut unconfirmed = HashSet::<Txid>::new();
					let mut frontier = vec![txid];
					while !frontier.is_empty() {
						unconfirmed.extend(frontier.iter().copied());
						let missing = frontier.iter()
							.filter(|t| !txs.contains_key(*t))
							.copied()
							.collect::<Vec<_>>();
						let fetched = electrum_batch_fetch_txs(c, missing.iter().copied())?;
						for txid in &missing {
							if !fetched.contains_key(txid) {
								bail!("mempool tx {} not found", txid);
							}
						}
						txs.extend(fetched);
						let parents = frontier.iter()
							.flat_map(|t| txs[t].input.iter().map(|i| i.previous_output.txid))
							.filter(|p| !txs.contains_key(p) && !unconfirmed.contains(p))
							.collect::<HashSet<_>>();
						let parent_txs = electrum_batch_fetch_txs(c, parents.iter().copied())?;
						for parent in &parents {
							if !parent_txs.contains_key(parent) {
								bail!("prevout tx {} not found", parent);
							}
						}
						let statuses = electrum_batch_tx_status_of(c, &parent_txs)?;
						txs.extend(parent_txs);
						frontier = parents.into_iter()
							.filter(|p| matches!(statuses.get(p), Some(TxStatus::Mempool)))
							.collect();
					}
					// The protocol doesn't expose fees, so sum prevouts minus outputs
					for txid in &unconfirmed {
						let tx = &txs[txid];
						let mut input_value = Amount::ZERO;
						for vin in tx.input.iter() {
							let prev = txs.get(&vin.previous_output.txid)
								.context("missing prevout tx")?;
							input_value += prev.output.get(vin.previous_output.vout as usize)
								.context("prevout index out of range")?.value;
						}
						let output_value = tx.output.iter().map(|o| o.value).sum::<Amount>();
						result.total_fee += input_value.checked_sub(output_value)
							.context("tx outputs exceed inputs")?;
						result.total_weight += tx.weight();
					}
					Ok(result)
				}).await?;
			},
		}
		// Now calculate the effective fee rate of the package
		Ok(result)
	}

	/// For each provided outpoint, fetches the ID of any confirmed or unconfirmed in which the
	/// outpoint is spent.
	pub async fn txs_spending_inputs<T: IntoIterator<Item = OutPoint>>(
		&self,
		outpoints: T,
		#[cfg_attr(not(feature = "bitcoind-rpc"), allow(unused_variables))]
		block_scan_start: BlockHeight,
	) -> anyhow::Result<TxsSpendingInputsResult> {
		let mut res = TxsSpendingInputsResult::new();
		match self.inner() {
			#[cfg(feature = "bitcoind-rpc")]
			ChainSourceClient::Bitcoind { sync, .. } => {
				// We must offset the height to account for the fact we iterate using next_block()
				let start = block_scan_start.saturating_sub(1);
				let block_ref = self.block_ref(start).await?;
				let cp = CheckPoint::new(BlockId {
					height: block_ref.height,
					hash: block_ref.hash,
				});

				debug!("Scanning blocks for spent outpoints with bitcoind, starting at block height {}...", block_scan_start);
				let outpoint_set = outpoints.into_iter().collect::<HashSet<_>>();

				// `bdk_bitcoind_rpc::Emitter` is sync-only upstream, so the
				// scan loop runs inside `spawn_blocking` with the sync companion.
				let sync_client = sync.clone();
				let cp_for_blocking = cp.clone();
				res = tokio::task::spawn_blocking(move || -> anyhow::Result<TxsSpendingInputsResult> {
					let mut res = res;
					let mut emitter = bdk_bitcoind_rpc::Emitter::new(
						&sync_client,
						cp_for_blocking.clone(),
						cp_for_blocking.height(),
						bdk_bitcoind_rpc::NO_EXPECTED_MEMPOOL_TXS,
					);
					while let Some(em) = emitter.next_block()? {
						if em.block_height() % 1000 == 0 {
							info!("Scanned for spent outpoints until block height {}", em.block_height());
						}
						for tx in &em.block.txdata {
							for txin in tx.input.iter() {
								if outpoint_set.contains(&txin.previous_output) {
									res.add(
										txin.previous_output.clone(),
										tx.compute_txid(),
										TxStatus::Confirmed(BlockRef {
											height: em.block_height(),
											hash: em.block.block_hash().clone(),
										}),
									);
									if res.map.len() == outpoint_set.len() {
										return Ok(res);
									}
								}
							}
						}
					}

					debug!("Finished scanning blocks for spent outpoints, now checking the mempool...");
					let mempool = emitter.mempool()?;
					for (tx, _last_seen) in &mempool.update {
						for txin in tx.input.iter() {
							if outpoint_set.contains(&txin.previous_output) {
								res.add(
									txin.previous_output.clone(),
									tx.compute_txid(),
									TxStatus::Mempool,
								);
								if res.map.len() == outpoint_set.len() {
									return Ok(res);
								}
							}
						}
					}
					debug!("Finished checking the mempool for spent outpoints");
					Ok(res)
				}).await.context("Emitter scan task panicked")??;
			},
			ChainSourceClient::Esplora(client) => {
				for outpoint in outpoints {
					let output_status = client.get_output_status(&outpoint.txid, outpoint.vout.into()).await?;

					if let Some(output_status) = output_status {
						if output_status.spent {
							let tx_status = {
								let status = output_status.status.expect("Status should be valid if an outpoint is spent");
								if status.confirmed {
									TxStatus::Confirmed(BlockRef {
										height: status.block_height.expect("Confirmed transaction missing block_height"),
										hash: status.block_hash.expect("Confirmed transaction missing block_hash"),
									})
								} else {
									TxStatus::Mempool
								}
							};
							let txid = output_status.txid.expect("Txid should be valid if an outpoint is spent");
							res.add(outpoint, txid, tx_status);
						}
					}
				}
			},
			#[cfg(feature = "electrum")]
			ChainSourceClient::Electrum(client) => {
				let outpoints = outpoints.into_iter().collect::<Vec<_>>();
				res = electrum_blocking(client, move |c| {
					let mut res = res;

					// A spending tx appears in the history of the script it spends from, but
					// entries only carry (txid, height) so candidates must be fetched first by
					// querying the history of the SPK for each outpoint.
					let mut txs = electrum_batch_fetch_txs(
						c,
						outpoints.iter().map(|o| o.txid).collect::<HashSet<_>>()
					)?;

					let funding_script = |txs: &HashMap<Txid, Arc<Transaction>>, o: &OutPoint| {
						Some(txs.get(&o.txid)?.output.get(o.vout as usize)?.script_pubkey.clone())
					};
					let spk_history = electrum_batch_histories(
						c,
						outpoints.iter().filter_map(|o| funding_script(&txs, o))
					)?;

					// Spending candidates must have a history entry which excludes the txid of the
					// outpoint.
					let candidates = spk_history.values().flatten()
						.map(|e| e.tx_hash)
						.filter(|t| !txs.contains_key(t))
						.collect::<HashSet<_>>();
					txs.extend(electrum_batch_fetch_txs(c, candidates)?);

					// Resolve each outpoint's spender, if one exists.
					let mut found = Vec::new();
					for outpoint in outpoints {
						let Some(script) = funding_script(&txs, &outpoint) else {
							continue;
						};
						let Some(history) = spk_history.get(&script) else {
							continue;
						};
						let entry = history.iter()
							.filter(|e| e.tx_hash != outpoint.txid)
							.find(|e| txs.get(&e.tx_hash).is_some_and(|tx|
								tx.input.iter().any(|i| i.previous_output == outpoint)
							));
						if let Some(entry) = entry {
							found.push((outpoint, entry.tx_hash, entry.height));
						}
					}
					// Now get each required header so we can confirm the status of each tx.
					let headers = electrum_batch_headers(
						c,
						found.iter()
							.filter(|(_, _, h)| *h > 0)
							.map(|(_, _, h)| *h as BlockHeight))?;
					for (outpoint, txid, height) in found {
						let status = if height > 0 {
							let height = height as BlockHeight;
							let hash = *headers.get(&height).context("missing block header")?;
							TxStatus::Confirmed(BlockRef { height, hash })
						} else {
							TxStatus::Mempool
						};
						res.add(outpoint, txid, status);
					}
					Ok(res)
				}).await?;
			},
		}

		Ok(res)
	}

	pub async fn broadcast_tx(&self, tx: &Transaction) -> anyhow::Result<()> {
		match self.inner() {
			#[cfg(feature = "bitcoind-rpc")]
			ChainSourceClient::Bitcoind { rpc, .. } => {
				match rpc.send_raw_transaction(tx, None).await {
					Ok(_) => Ok(()),
					Err(e) if is_in_utxo_set(&e) => Ok(()),
					Err(e) => Err(e.into()),
				}
			},
			ChainSourceClient::Esplora(client) => {
				client.broadcast(tx).await?;
				Ok(())
			},
			#[cfg(feature = "electrum")]
			ChainSourceClient::Electrum(client) => {
				let tx = tx.clone();
				electrum_blocking(client, move |c| Ok(c.transaction_broadcast(&tx)?)).await?;
				Ok(())
			},
		}
	}

	pub async fn broadcast_package(&self, txs: &[impl Borrow<Transaction>]) -> Result<(), BroadcastError> {
		match self.inner() {
			#[cfg(feature = "bitcoind-rpc")]
			ChainSourceClient::Bitcoind { rpc, .. } => {
				let hexes: Vec<String> = txs.iter()
					.map(|t| bitcoin::consensus::encode::serialize_hex(t.borrow()))
					.collect();
				let res: rpc::SubmitPackageResult = rpc.call_raw("submitpackage", &[hexes.into()])
					.await
					.map_err(|e| BroadcastError::Other(e.to_string()))?;
				if res.package_msg != "success" {
					return Err(classify_submit_package_errors(
						&res.package_msg,
						res.tx_results.values().map(|t| (t.txid, t.error.as_deref())),
					));
				}
				Ok(())
			},
			ChainSourceClient::Esplora(client) => {
				let txs = txs.iter().map(|t| t.borrow().clone()).collect::<Vec<_>>();
				let res = client.submit_package(&txs, None, None)
					.await
					.map_err(|e| BroadcastError::Other(e.to_string()))?;
				if res.package_msg != "success" {
					return Err(classify_submit_package_errors(
						&res.package_msg,
						res.tx_results.values().map(|t| (t.txid, t.error.as_deref())),
					));
				}

				Ok(())
			},
			#[cfg(feature = "electrum")]
			ChainSourceClient::Electrum(client) => {
				let txs = txs.iter().map(|t| t.borrow().clone()).collect::<Vec<_>>();
				let client = client.clone();
				let res = tokio::task::spawn_blocking(move || {
					client.inner.transaction_broadcast_package(&txs)
				}).await
					.map_err(|e| BroadcastError::Other(e.to_string()))?
					.map_err(|e| {
						let msg = e.to_string();
						if msg.contains("unknown method") {
							BroadcastError::Other(format!(
								"electrum server doesn't support broadcast_package (protocol 1.6): {}",
								msg,
							))
						} else {
							BroadcastError::Other(msg)
						}
					})?;
				if !res.success {
					return Err(classify_submit_package_errors(
						"electrum package broadcast failed",
						res.errors.iter().map(|e| (e.txid, Some(e.error.as_str()))),
					));
				}

				Ok(())
			},
		}
	}

	pub async fn get_tx(&self, txid: &Txid) -> anyhow::Result<Option<Transaction>> {
		match self.inner() {
			#[cfg(feature = "bitcoind-rpc")]
			ChainSourceClient::Bitcoind { rpc, .. } => {
				match rpc.get_raw_transaction_verbosity_zero(txid).await {
					Ok(tx) => Ok(Some(tx.0)),
					Err(e) if is_not_found(&e) => Ok(None),
					Err(e) => Err(e.into()),
				}
			},
			ChainSourceClient::Esplora(client) => {
				Ok(client.get_tx(txid).await?)
			},
			#[cfg(feature = "electrum")]
			ChainSourceClient::Electrum(client) => {
				let txid = *txid;
				// bypass the tx cache so a dead server surfaces as an error
				electrum_blocking(client, move |c| {
					match c.inner.transaction_get(&txid) {
						Ok(tx) => Ok(Some(tx)),
						Err(e) if electrum_tx_not_found(&e) => Ok(None),
						Err(e) => Err(e.into()),
					}
				}).await
			},
		}
	}

	/// Returns the block height the tx is confirmed in, if any.
	pub async fn tx_confirmed(&self, txid: Txid) -> anyhow::Result<Option<BlockHeight>> {
		Ok(self.tx_status(txid).await?.confirmed_height())
	}

	/// Returns the status of the given transaction, including the block height if it is confirmed
	pub async fn tx_status(&self, txid: Txid) -> anyhow::Result<TxStatus> {
		match self.inner() {
			#[cfg(feature = "bitcoind-rpc")]
			ChainSourceClient::Bitcoind { rpc, .. } => Ok(bitcoind_tx_status(rpc, txid).await?),
			ChainSourceClient::Esplora(esplora) => {
				match esplora.get_tx_info(&txid).await? {
					Some(info) => match (info.status.block_height, info.status.block_hash) {
						(Some(block_height), Some(block_hash)) => Ok(TxStatus::Confirmed(BlockRef {
							height: block_height,
							hash: block_hash,
						} )),
						_ => Ok(TxStatus::Mempool),
					},
					None => Ok(TxStatus::NotFound),
				}
			},
			#[cfg(feature = "electrum")]
			ChainSourceClient::Electrum(client) => {
				electrum_blocking(client, move |c| electrum_tx_status(c, txid)).await
			},
		}
	}

	#[allow(unused)]
	pub async fn txout_value(&self, outpoint: &OutPoint) -> anyhow::Result<Amount> {
		let tx = match self.inner() {
			#[cfg(feature = "bitcoind-rpc")]
			ChainSourceClient::Bitcoind { rpc, .. } => {
				rpc.get_raw_transaction_verbosity_zero(&outpoint.txid).await
					.with_context(|| format!("tx {} unknown", outpoint.txid))?
					.0
			},
			ChainSourceClient::Esplora(client) => {
				client.get_tx(&outpoint.txid).await?
					.with_context(|| format!("tx {} unknown", outpoint.txid))?
			},
			#[cfg(feature = "electrum")]
			ChainSourceClient::Electrum(client) => {
				let txid = outpoint.txid;
				// bypass the tx cache so a dead server surfaces as an error
				electrum_blocking(client, move |c| Ok(c.inner.transaction_get(&txid)?)).await
					.with_context(|| format!("tx {} unknown", outpoint.txid))?
			},
		};
		Ok(tx.output.get(outpoint.vout as usize).context("outpoint vout out of range")?.value)
	}

	/// Gets the current fee rates from the chain source, falling back to user-specified values if
	/// necessary.
	///
	/// No-ops if a previous successful call ran within `FEE_RATES_CACHE_TTL`.
	/// The fallback path overwrites the cached rates but deliberately does
	/// not advance the cache timestamp, so the next call retries the backend
	/// instead of serving the fallback for another full TTL.
	pub async fn update_fee_rates(
		&self,
		fallback_fee: Option<FeeRate>,
		force_fallback: bool,
	) -> anyhow::Result<()> {
		if let Some(fetched_at) = *self.fee_rates_fetched_at.read().await {
			if fetched_at.elapsed() < FEE_RATES_CACHE_TTL {
				return Ok(());
			}
		}
		let (fee_rates, used_fallback) = if force_fallback {
			let fallback = fallback_fee
				.ok_or_else(|| anyhow!("force_fallback_fee_rate requires fallback_fee_rate"))?;
			(FeeRates { fast: fallback, regular: fallback, slow: fallback }, true)
		} else {
			match (self.fetch_fee_rates().await, fallback_fee) {
				(Ok(fee_rates), _) => (fee_rates, false),
				(Err(e), None) => return Err(e),
				(Err(e), Some(fallback)) => {
					warn!("Error getting fee rates, falling back to {} sat/kvB: {}",
						fallback.to_btc_per_kvb(), e,
					);
					(FeeRates { fast: fallback, regular: fallback, slow: fallback }, true)
				}
			}
		};

		*self.fee_rates.write().await = fee_rates;
		if !used_fallback {
			*self.fee_rates_fetched_at.write().await = Some(Instant::now());
		}
		Ok(())
	}
}

// ----- bitcoind-rpc feature-gated helpers ---------------------------------

/// Inspect upstream `bitcoind-async-client` JSON-RPC errors for the
/// "transaction not found" code. Mirrors the sync-side `BitcoinRpcErrorExt`
/// in `bitcoin_ext::rpc`.
#[cfg(feature = "bitcoind-rpc")]
fn is_not_found(e: &BitcoindClientError) -> bool {
	matches!(e, BitcoindClientError::Server(c, _) if *c == RPC_INVALID_ADDRESS_OR_KEY)
}

/// Inspect upstream errors for the "already in utxo set" code.
#[cfg(feature = "bitcoind-rpc")]
fn is_in_utxo_set(e: &BitcoindClientError) -> bool {
	matches!(e, BitcoindClientError::Server(c, _) if *c == RPC_VERIFY_ALREADY_IN_UTXO_SET)
}

/// Two-step `getrawtransaction` + `getblockheader` to determine whether a
/// txid is confirmed, in the mempool, or unknown.
#[cfg(feature = "bitcoind-rpc")]
async fn bitcoind_tx_status(
	rpc: &BitcoindClient, txid: Txid,
) -> Result<TxStatus, BitcoindClientError> {
	let res: Result<rpc::GetRawTransactionResult, _> = rpc.call_raw(
		"getrawtransaction",
		&[serde_json::to_value(txid).expect("serializable"), true.into()],
	).await;
	let info = match res {
		Ok(info) => info,
		Err(e) if is_not_found(&e) => return Ok(TxStatus::NotFound),
		Err(e) => return Err(e),
	};
	let Some(hash) = info.blockhash else {
		return Ok(TxStatus::Mempool);
	};
	let header: rpc::json::GetBlockHeaderResult = rpc.call_raw(
		"getblockheader",
		&[serde_json::to_value(hash).expect("serializable"), true.into()],
	).await?;
	if header.confirmations > 0 {
		Ok(TxStatus::Confirmed(BlockRef {
			height: header.height as BlockHeight,
			hash: header.hash,
		}))
	} else {
		Ok(TxStatus::Mempool)
	}
}

// ----- electrum feature-gated helpers --------------------------------------

/// Runs a blocking electrum call on a blocking thread.
#[cfg(feature = "electrum")]
async fn electrum_blocking<T, F>(
	client: &Arc<BdkElectrumClient<electrum_client::Client>>,
	f: F,
) -> anyhow::Result<T>
where
	T: Send + 'static,
	F: FnOnce(&BdkElectrumClient<electrum_client::Client>) -> anyhow::Result<T> + Send + 'static,
{
	let client = client.clone();
	tokio::task::spawn_blocking(move || f(&client)).await
		.context("electrum blocking task panicked")?
}

/// Negotiates `server.version`. Requires protocol 1.4, warns below 1.6:
/// esplora-electrs advertises 1.4 even though it implements the 1.6
/// broadcast_package method, so 1.6 can't be a hard requirement.
#[cfg(feature = "electrum")]
fn electrum_require_version(client: &electrum_client::Client) -> anyhow::Result<()> {
	let res = client.raw_call("server.version", vec![
		electrum_client::Param::String(format!("bark/{}", env!("CARGO_PKG_VERSION"))),
		electrum_client::Param::String("1.6".into()),
	]).context("server.version failed")?;
	let version = res.get(1).and_then(|v| v.as_str())
		.with_context(|| format!("unexpected server.version response: {}", res))?;
	let (major, minor) = version.split_once('.')
		.with_context(|| format!("invalid electrum protocol version {}", version))?;
	let version_tuple = (
		major.parse::<u32>().with_context(|| format!("invalid protocol version {}", version))?,
		minor.parse::<u32>().with_context(|| format!("invalid protocol version {}", version))?,
	);
	if version_tuple < (1, 4) {
		bail!("electrum server protocol version {} is too old, bark requires at least 1.4", version);
	}
	if version_tuple < (1, 6) {
		warn!("electrum server protocol version {} is below 1.6: package relay may be \
			unavailable, in which case unilateral exit won't work", version);
	}
	Ok(())
}

#[cfg(feature = "electrum")]
fn electrum_tx_not_found(e: &electrum_client::Error) -> bool {
	match e {
		// electrs: "missing transaction",
		// electrumx/fulcrum: "No such mempool or blockchain transaction"
		electrum_client::Error::Protocol(v) => {
			let msg = v.to_string().to_lowercase();
			msg.contains("missing transaction")
				|| msg.contains("no such mempool or blockchain transaction")
		},
		_ => false,
	}
}

/// Fetches txs in chunked batches, tolerating unknown txids: a batch call
/// errors wholesale when any tx is missing, so retry that chunk per-txid to
/// find the gaps. Missing txids are absent from the result. Fetched txs
/// populate the BDK tx cache.
#[cfg(feature = "electrum")]
fn electrum_batch_fetch_txs(
	client: &BdkElectrumClient<electrum_client::Client>,
	txids: impl IntoIterator<Item = Txid>,
) -> anyhow::Result<HashMap<Txid, Arc<Transaction>>> {
	let txids = txids.into_iter().collect::<Vec<_>>();
	let mut map = HashMap::with_capacity(txids.len());
	for chunk in txids.chunks(ELECTRUM_TX_BATCH_SIZE) {
		// single txs go through fetch_tx for its cache read
		if chunk.len() > 1 {
			match client.inner.batch_transaction_get(chunk) {
				Ok(txs) => {
					let txs = txs.into_iter().map(Arc::new).collect::<Vec<_>>();
					client.populate_tx_cache(txs.iter().cloned());
					map.extend(chunk.iter().copied().zip(txs));
					continue;
				},
				// fall through to find the gaps per-txid
				Err(e) if electrum_tx_not_found(&e) => {},
				Err(e) => return Err(e.into()),
			}
		}
		for txid in chunk {
			match client.fetch_tx(*txid) {
				Ok(tx) => { map.insert(*txid, tx); },
				Err(e) if electrum_tx_not_found(&e) => {},
				Err(e) => return Err(e.into()),
			}
		}
	}
	Ok(map)
}

/// One chunked scripthash.get_history batch over deduplicated scripts.
#[cfg(feature = "electrum")]
fn electrum_batch_histories(
	client: &BdkElectrumClient<electrum_client::Client>,
	scripts: impl IntoIterator<Item = ScriptBuf>,
) -> anyhow::Result<HashMap<ScriptBuf, Vec<GetHistoryRes>>> {
	let mut unique = Vec::new();
	let mut seen = HashSet::new();
	for script in scripts {
		if seen.insert(script.clone()) {
			unique.push(script);
		}
	}
	let mut map = HashMap::with_capacity(unique.len());
	for chunk in unique.chunks(ELECTRUM_TX_BATCH_SIZE) {
		let hist = client.inner.batch_script_get_history(chunk.iter().map(|s| s.as_script()))?;
		map.extend(chunk.iter().cloned().zip(hist));
	}
	Ok(map)
}

/// One chunked block.header batch over deduplicated heights, mapped to hashes.
#[cfg(feature = "electrum")]
fn electrum_batch_headers(
	client: &BdkElectrumClient<electrum_client::Client>,
	heights: impl IntoIterator<Item = BlockHeight>,
) -> anyhow::Result<HashMap<BlockHeight, BlockHash>> {
	let unique = heights.into_iter().collect::<HashSet<_>>().into_iter().collect::<Vec<_>>();
	let mut map = HashMap::with_capacity(unique.len());
	for chunk in unique.chunks(ELECTRUM_TX_BATCH_SIZE) {
		let headers = client.inner.batch_block_header(chunk.iter().copied())?;
		map.extend(chunk.iter().copied().zip(headers.iter().map(|h| h.block_hash())));
	}
	Ok(map)
}

/// The electrum protocol has no direct tx-status query: `transaction.get`
/// verbose is unsupported by electrs and `get_merkle` requires the height
/// we're after. Instead, find the txid in the scripthash history of a script
/// the tx touches.
#[cfg(feature = "electrum")]
fn electrum_tx_status(
	client: &BdkElectrumClient<electrum_client::Client>,
	txid: Txid,
) -> anyhow::Result<TxStatus> {
	let tx = match client.fetch_tx(txid) {
		Ok(tx) => tx,
		Err(e) if electrum_tx_not_found(&e) => return Ok(TxStatus::NotFound),
		Err(e) => return Err(e.into()),
	};
	let txs = HashMap::from([(txid, tx)]);
	let mut statuses = electrum_batch_tx_status_of(client, &txs)?;
	statuses.remove(&txid).context("no status for queried txid")
}

/// Resolves the status of already-fetched txs with batched lookups: a tx
/// appears in the history of every script it touches. Scripts are queried
/// one output (then input prevout) index per round so a shared, huge-history
/// script (e.g. a P2A fee anchor) is only consulted when no other script
/// resolves the tx, matching the sequential short-circuit of a per-tx scan.
#[cfg(feature = "electrum")]
fn electrum_batch_tx_status_of(
	client: &BdkElectrumClient<electrum_client::Client>,
	txs: &HashMap<Txid, Arc<Transaction>>,
) -> anyhow::Result<HashMap<Txid, TxStatus>> {
	let mut status = HashMap::with_capacity(txs.len());
	let mut confirmed = HashMap::<Txid, BlockHeight>::new();
	let mut unresolved = txs.keys().copied().collect::<Vec<_>>();

	let max_outputs = txs.values().map(|tx| tx.output.len()).max().unwrap_or(0);
	for idx in 0..max_outputs {
		if unresolved.is_empty() {
			break;
		}
		electrum_status_round(client, &mut unresolved, &mut confirmed, &mut status,
			|txid| Some(txs[txid].output.get(idx)?.script_pubkey.clone()),
		)?;
	}

	// Fallback for txs with only unindexed outputs: a tx also appears in the
	// history of every script it spends from.
	if !unresolved.is_empty() {
		let prev_txids = unresolved.iter()
			.flat_map(|t| txs[t].input.iter().map(|i| i.previous_output))
			.filter(|op| !op.is_null())
			.map(|op| op.txid)
			.filter(|t| !txs.contains_key(t))
			.collect::<HashSet<_>>();
		let prev_txs = electrum_batch_fetch_txs(client, prev_txids)?;
		let max_inputs = unresolved.iter().map(|t| txs[t].input.len()).max().unwrap_or(0);
		for idx in 0..max_inputs {
			if unresolved.is_empty() {
				break;
			}
			electrum_status_round(client, &mut unresolved, &mut confirmed, &mut status,
				|txid| {
					let op = txs[txid].input.get(idx)?.previous_output;
					let prev = txs.get(&op.txid).or_else(|| prev_txs.get(&op.txid))?;
					Some(prev.output.get(op.vout as usize)?.script_pubkey.clone())
				},
			)?;
		}
		// The server knows these txs but they're in no history yet; confirmed
		// txs always have history entries, so they must be unconfirmed.
		for txid in unresolved.drain(..) {
			status.insert(txid, TxStatus::Mempool);
		}
	}

	let headers = electrum_batch_headers(client, confirmed.values().copied())?;
	for (txid, height) in confirmed {
		let hash = *headers.get(&height).context("missing block header")?;
		status.insert(txid, TxStatus::Confirmed(BlockRef { height, hash }));
	}
	Ok(status)
}

/// One round of [electrum_batch_tx_status_of]: batch the round's script per
/// unresolved tx, resolve txs found in their script's history. History entry
/// heights: > 0 confirmed at that height, 0 in the mempool, -1 in the mempool
/// with unconfirmed parents.
#[cfg(feature = "electrum")]
fn electrum_status_round(
	client: &BdkElectrumClient<electrum_client::Client>,
	unresolved: &mut Vec<Txid>,
	confirmed: &mut HashMap<Txid, BlockHeight>,
	status: &mut HashMap<Txid, TxStatus>,
	script_of: impl Fn(&Txid) -> Option<ScriptBuf>,
) -> anyhow::Result<()> {
	let hist = electrum_batch_histories(
		client, unresolved.iter().filter_map(|t| script_of(t)),
	)?;
	unresolved.retain(|txid| {
		let entry = script_of(txid)
			.and_then(|s| hist.get(&s)?.iter().find(|e| e.tx_hash == *txid).map(|e| e.height));
		match entry {
			Some(height) if height > 0 => {
				confirmed.insert(*txid, height as BlockHeight);
				false
			},
			Some(_) => {
				status.insert(*txid, TxStatus::Mempool);
				false
			},
			None => true,
		}
	});
	Ok(())
}

/// The [FeeRates] struct represents the fee rates for transactions categorized by speed or urgency.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FeeRates {
	/// The fee for fast transactions (higher cost, lower time delay).
	pub fast: FeeRate,
	/// The fee for standard-priority transactions.
	pub regular: FeeRate,
	/// The fee for slower transactions (lower cost, higher time delay).
	pub slow: FeeRate,
}

/// Contains the fee information for an unconfirmed transaction found in the mempool.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MempoolAncestorInfo {
	/// The ID of the transaction that was queried.
	pub txid: Txid,
	/// The total fee of this transaction and all of its unconfirmed ancestors. If the transaction
	/// is to be replaced, the total fees of the published package MUST exceed this.
	pub total_fee: Amount,
	/// The total weight of this transaction and all of its unconfirmed ancestors.
	pub total_weight: Weight,
}

impl MempoolAncestorInfo {
	pub fn new(txid: Txid) -> Self {
		Self {
			txid,
			total_fee: Amount::ZERO,
			total_weight: Weight::ZERO,
		}
	}

	pub fn effective_fee_rate(&self) -> Option<FeeRate> {
		FeeRate::from_amount_and_weight_ceil(self.total_fee, self.total_weight)
	}
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TxsSpendingInputsResult {
	pub map: HashMap<OutPoint, (Txid, TxStatus)>,
}

impl TxsSpendingInputsResult {
	pub fn new() -> Self {
		Self { map: HashMap::new() }
	}

	pub fn add(&mut self, outpoint: OutPoint, txid: Txid, status: TxStatus) {
		self.map.insert(outpoint, (txid, status));
	}

	pub fn get(&self, outpoint: &OutPoint) -> Option<&(Txid, TxStatus)> {
		self.map.get(outpoint)
	}

	pub fn confirmed_txids(&self) -> impl Iterator<Item = (Txid, BlockRef)> + '_ {
		self.map
			.iter()
			.filter_map(|(_, (txid, status))| {
				match status {
					TxStatus::Confirmed(block) => Some((*txid, *block)),
					_ => None,
				}
			})
	}

	pub fn mempool_txids(&self) -> impl Iterator<Item = Txid> + '_ {
		self.map
			.iter()
			.filter(|(_, (_, status))| matches!(status, TxStatus::Mempool))
			.map(|(_, (txid, _))| *txid)
	}
}

/// Classified failure modes when broadcasting a transaction package.
///
/// The reject reasons covered by the typed variants are stable Bitcoin Core mempool policy
/// constants (`txn-already-known`, `bad-txns-inputs-missingorspent`, `insufficient fee, rejecting
/// replacement`). Esplora forwards bitcoind's reject reasons verbatim, so the same matching works
/// for both backends.
#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub enum BroadcastError {
	/// The transaction is already in the mempool. Treated as success for retry-safety.
	#[error("transaction already known to the mempool")]
	AlreadyKnown,
	/// Inputs are missing or already spent — typically a conflicting replacement is in the mempool.
	#[error("transaction inputs are missing or already spent")]
	MissingOrSpentInputs,
	/// The replacement fee is insufficient under RBF policy.
	#[error("insufficient fee, rejecting replacement")]
	InsufficientReplacementFee,
	/// Any other failure (unrecognized reject reason, RPC/transport error, etc.).
	#[error("{0}")]
	Other(String),
}

impl BroadcastError {
	/// True if the error means the transaction (or an equivalent one) is already known to the
	/// network — i.e., not a sign that our transaction is invalid.
	pub fn is_mempool_conflict(&self) -> bool {
		matches!(
			self,
			BroadcastError::AlreadyKnown
				| BroadcastError::MissingOrSpentInputs
				| BroadcastError::InsufficientReplacementFee,
		)
	}
}

fn classify_submit_package_errors<'a>(
	package_msg: &str,
	tx_results: impl Iterator<Item = (Txid, Option<&'a str>)>,
) -> BroadcastError {
	let errors: Vec<String> = tx_results
		.map(|(txid, err)| format!("tx {}: {}", txid, err.unwrap_or("(no error)")))
		.collect();
	let combined = errors.join(", ");
	if combined.contains("txn-already-known") {
		BroadcastError::AlreadyKnown
	} else if combined.contains("bad-txns-inputs-missingorspent") {
		BroadcastError::MissingOrSpentInputs
	} else if combined.contains("insufficient fee, rejecting replacement") {
		BroadcastError::InsufficientReplacementFee
	} else {
		BroadcastError::Other(format!("msg: '{}', errors: [{}]", package_msg, combined))
	}
}
