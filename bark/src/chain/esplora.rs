

//! Chain backend talking to an [esplora-electrs](https://github.com/Blockstream/electrs) HTTP API.

use std::collections::{HashMap, HashSet};
use std::str::FromStr as _;

use anyhow::Context;
use bdk_esplora::esplora_client;
use bitcoin::constants::genesis_block;
use bitcoin::{Block, BlockHash, FeeRate, Network, OutPoint, Transaction, Txid};

use bitcoin_ext::{BlockHeight, BlockRef, FeeRateExt, TxStatus};

use crate::chain::{
	BroadcastError, ChainBackend, FeeRates, MempoolAncestorInfo, TxsSpendingInputsResult,
	classify_submit_package_errors, FEE_RATE_TARGET_CONF_FAST, FEE_RATE_TARGET_CONF_REGULAR,
	FEE_RATE_TARGET_CONF_SLOW,
};

#[cfg(feature = "onchain-bdk")]
use bdk_esplora::EsploraAsyncExt;
#[cfg(feature = "onchain-bdk")]
use bdk_wallet::chain::ChainPosition;
#[cfg(feature = "onchain-bdk")]
use log::debug;
#[cfg(feature = "onchain-bdk")]
use crate::chain::BdkSyncTarget;
#[cfg(feature = "onchain-bdk")]
use crate::utils::time::timestamp_secs;

/// Number of unused addresses to look past before a full scan concludes the
/// wallet has no more history.
#[cfg(feature = "onchain-bdk")]
const STOP_GAP: usize = 50;

/// How many requests the esplora client is allowed to have in flight at once.
#[cfg(feature = "onchain-bdk")]
const PARALLEL_REQS: usize = 4;

/// Esplora-backed [ChainBackend].
pub struct EsploraBackend {
	client: esplora_client::AsyncClient,
}

impl EsploraBackend {
	/// Connects to the esplora instance at `url`.
	///
	/// The scheme may be omitted, in which case https is assumed.
	pub fn new(
		url: &str,
		#[cfg(feature = "socks5-proxy")] proxy: Option<&str>,
	) -> anyhow::Result<Self> {
		let url = crate::utils::url_with_default_https_scheme(url);
		// the esplora client doesn't deal well with trailing slash in url
		let url = url.strip_suffix("/").unwrap_or(&url);
		#[cfg_attr(not(feature = "socks5-proxy"), allow(unused_mut))]
		let mut builder = esplora_client::Builder::new(url);
		#[cfg(feature = "socks5-proxy")]
		if let Some(proxy) = proxy {
			builder = builder.proxy(proxy);
		}
		let client = builder.build_async()
			.with_context(|| format!("failed to create esplora client for url {}", url))?;
		Ok(Self::from_client(client))
	}

	/// Uses an esplora client that was configured elsewhere.
	pub fn from_client(client: esplora_client::AsyncClient) -> Self {
		Self { client }
	}

	/// The underlying esplora client.
	pub fn client(&self) -> &esplora_client::AsyncClient {
		&self.client
	}
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl ChainBackend for EsploraBackend {
	async fn check_network(&self, expected: Network) -> anyhow::Result<()> {
		let res = self.client.client()
			.get(format!("{}/block-height/0", self.client.url()))
			.send().await?.text().await?;
		let genesis_hash = BlockHash::from_str(&res)
			.context("bad response from server (not a blockhash). Esplora client possibly misconfigured")?;
		if genesis_hash != genesis_block(expected).block_hash() {
			bail!("Network mismatch: expected {:?}, got {:?}", expected, genesis_hash);
		}
		Ok(())
	}

	async fn tip(&self) -> anyhow::Result<BlockHeight> {
		Ok(self.client.get_height().await?)
	}

	async fn block_ref(&self, height: BlockHeight) -> anyhow::Result<BlockRef> {
		let hash = self.client.get_block_hash(height).await?;
		Ok(BlockRef { height, hash })
	}

	async fn block(&self, hash: BlockHash) -> anyhow::Result<Option<Block>> {
		Ok(self.client.get_block_by_hash(&hash).await?)
	}

	async fn get_tx(&self, txid: &Txid) -> anyhow::Result<Option<Transaction>> {
		Ok(self.client.get_tx(txid).await?)
	}

	async fn tx_status(&self, txid: Txid) -> anyhow::Result<TxStatus> {
		match self.client.get_tx_info(&txid).await? {
			Some(info) => match (info.status.block_height, info.status.block_hash) {
				(Some(block_height), Some(block_hash)) => Ok(TxStatus::Confirmed(BlockRef {
					height: block_height,
					hash: block_hash,
				})),
				_ => Ok(TxStatus::Mempool),
			},
			None => Ok(TxStatus::NotFound),
		}
	}

	async fn mempool_ancestor_info(&self, txid: Txid) -> anyhow::Result<MempoolAncestorInfo> {
		// We should first verify the transaction is in the mempool to maintain the same
		// behavior as Bitcoin Core
		let status = self.tx_status(txid).await?;
		if !matches!(status, TxStatus::Mempool) {
			return Err(anyhow!("{} is not in the mempool, status is {:?}", txid, status));
		}

		// Esplora has no ancestor index, so we walk the unconfirmed ancestry ourselves.
		let mut info_map: HashMap<Txid, esplora_client::Tx> = HashMap::new();
		let mut set = HashSet::from([txid]);
		while !set.is_empty() {
			// Start requests asynchronously
			let requests = set.iter().filter_map(|txid| if info_map.contains_key(txid) {
				None
			} else {
				Some((txid, self.client.get_tx_info(&txid)))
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
		let mut result = MempoolAncestorInfo::new(txid);
		for info in info_map.into_values().filter(|info| !info.status.confirmed) {
			result.total_fee += info.fee();
			result.total_weight += info.weight();
		}
		Ok(result)
	}

	async fn txs_spending_inputs(
		&self,
		outpoints: &[OutPoint],
		_block_scan_start: BlockHeight,
	) -> anyhow::Result<TxsSpendingInputsResult> {
		let mut res = TxsSpendingInputsResult::new();
		for outpoint in outpoints {
			let output_status = self.client
				.get_output_status(&outpoint.txid, outpoint.vout.into()).await?;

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
					res.add(*outpoint, txid, tx_status);
				}
			}
		}
		Ok(res)
	}

	async fn broadcast_tx(&self, tx: &Transaction) -> anyhow::Result<()> {
		self.client.broadcast(tx).await?;
		Ok(())
	}

	async fn broadcast_package(&self, txs: &[&Transaction]) -> Result<(), BroadcastError> {
		let txs = txs.iter().map(|t| (*t).clone()).collect::<Vec<_>>();
		let res = self.client.submit_package(&txs, None, None)
			.await
			.map_err(|e| BroadcastError::Other(e.to_string()))?;
		if res.package_msg != "success" {
			return Err(classify_submit_package_errors(
				&res.package_msg,
				res.tx_results.values().map(|t| (t.txid, t.error.as_deref())),
			));
		}
		Ok(())
	}

	async fn fee_rates(&self) -> anyhow::Result<FeeRates> {
		// The API should return rates for targets 1-25, 144 and 1008
		let estimates = self.client.get_fee_estimates().await?;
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
	}

	#[cfg(feature = "onchain-bdk")]
	async fn sync_bdk_wallet(&self, wallet: &mut dyn BdkSyncTarget) -> anyhow::Result<()> {
		debug!("Syncing with esplora...");

		// Don't sync the entire transaction history of the wallet: the wallet
		// tells us how far back its transactions can still change.
		let min_height = wallet.refresh_from_height();
		let bdk = wallet.bdk_wallet();
		let outpoints = bdk.list_unspent().map(|o| o.outpoint).collect::<Vec<_>>();
		let txids = bdk.transactions().filter_map(|tx| {
			let fresh = match tx.chain_position {
				ChainPosition::Unconfirmed { .. } => true,
				ChainPosition::Confirmed { anchor, .. } => {
					anchor.block_id.height >= min_height
				},
			};
			if fresh {
				Some(tx.tx_node.txid)
			} else {
				None
			}
		}).collect::<Vec<_>>();
		let request = bdk.start_sync_with_revealed_spks_at(timestamp_secs())
			.outpoints(outpoints)
			.txids(txids);

		let update = self.client.sync(request, PARALLEL_REQS).await?;
		wallet.bdk_wallet().apply_update(update)?;
		wallet.persist().await?;
		debug!("Finished syncing with esplora");
		Ok(())
	}

	#[cfg(feature = "onchain-bdk")]
	async fn scan_bdk_wallet(
		&self,
		wallet: &mut dyn BdkSyncTarget,
		// Esplora can't start a full scan at a given block height
		_start_height: Option<BlockHeight>,
	) -> anyhow::Result<()> {
		debug!("Starting full scan with esplora...");
		let request = wallet.bdk_wallet().start_full_scan_at(timestamp_secs());
		let update = self.client.full_scan(request, STOP_GAP, PARALLEL_REQS).await?;
		wallet.bdk_wallet().apply_update(update)?;
		wallet.persist().await?;
		debug!("Finished scanning with esplora");
		Ok(())
	}
}
