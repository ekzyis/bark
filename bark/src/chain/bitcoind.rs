

//! Chain backend talking to a Bitcoin Core node over JSON-RPC.

use std::collections::HashSet;

use anyhow::Context;
use bdk_core::{BlockId, CheckPoint};
use bitcoin::{Block, BlockHash, FeeRate, Network, OutPoint, Transaction, Txid, Weight};
use bitcoind_async_client::Client as BitcoindClient;
use bitcoind_async_client::error::ClientError as BitcoindClientError;
use bitcoind_async_client::traits::{Broadcaster, Reader};
use log::{debug, info};

use bitcoin_ext::{BlockHeight, BlockRef, FeeRateExt, TxStatus};
use bitcoin_ext::rpc;
use bitcoin_ext::rpc::{
	BitcoinRpcClient, RPC_INVALID_ADDRESS_OR_KEY, RPC_VERIFY_ALREADY_IN_UTXO_SET,
};

use crate::chain::{
	BroadcastError, ChainBackend, FeeRates, MempoolAncestorInfo, TxsSpendingInputsResult,
	classify_submit_package_errors, FEE_RATE_TARGET_CONF_FAST, FEE_RATE_TARGET_CONF_REGULAR,
	FEE_RATE_TARGET_CONF_SLOW,
};

#[cfg(feature = "onchain-bdk")]
use bitcoin_ext::bdk::WalletExt;
#[cfg(feature = "onchain-bdk")]
use crate::chain::BdkSyncTarget;

/// First Bitcoin Core version that considers 0-fee anchors standard, which the
/// unilateral exit flow depends on.
const MIN_BITCOIND_VERSION: usize = 290000;

/// Bitcoin Core-backed [ChainBackend].
///
/// Carries an async client for everything the wallet does asynchronously and a
/// sync companion for `bdk_bitcoind_rpc::Emitter`, which is sync-only upstream
/// and runs inside `tokio::task::spawn_blocking`.
pub struct BitcoindBackend {
	rpc: BitcoindClient,
	sync: BitcoinRpcClient,
}

impl BitcoindBackend {
	/// Connects to the Bitcoin Core node at `url`.
	///
	/// Authentication is required: Core's RPC interface is never anonymous.
	pub fn new(url: String, auth: rpc::Auth) -> anyhow::Result<Self> {
		// `BitcoinRpcClient` (rather than the bare `bitcoincore_rpc::Client`)
		// is required so the `spawn_blocking` closure can take an owned,
		// `Clone` value.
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
		Ok(Self { rpc, sync })
	}

	/// The async JSON-RPC client.
	pub fn rpc(&self) -> &BitcoindClient {
		&self.rpc
	}

	/// Applies blocks from the node to the wallet until it is at the tip.
	///
	/// `prev_tip` is the checkpoint the emitter has to find agreement with.
	#[cfg(feature = "onchain-bdk")]
	async fn emit_blocks_to_wallet(
		&self,
		wallet: &mut dyn BdkSyncTarget,
		prev_tip: CheckPoint,
	) -> anyhow::Result<()> {
		debug!("Syncing with bitcoind, starting at block height {}...", prev_tip.height());
		// `bdk_bitcoind_rpc::Emitter` is sync-only upstream. Run it on a
		// blocking thread and stream blocks back over a channel so we can
		// persist progress incrementally and yield to the runtime.
		// NB We pass start_height=0 so the Emitter never skips blocks.
		// Using prev_tip.height() would cause the Emitter to jump from the
		// agreement point directly to prev_tip on the new chain after a deep
		// reorg, producing a gap that BDK cannot merge.
		let sync_rpc = self.sync.clone();
		// Materialize the unconfirmed-tx iterator before crossing the thread
		// boundary; bdk's iterator borrows wallet state and is not Send.
		let unconfirmed: Vec<_> = wallet.bdk_wallet().unconfirmed_txs().collect();
		let (block_tx, mut block_rx) =
			tokio::sync::mpsc::channel::<bdk_bitcoind_rpc::BlockEvent<Block>>(8);
		let (mempool_tx, mempool_rx) =
			tokio::sync::oneshot::channel::<bdk_bitcoind_rpc::MempoolEvent>();
		let emitter_handle = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
			let mut emitter = bdk_bitcoind_rpc::Emitter::new(
				&sync_rpc, prev_tip, 0, unconfirmed,
			);
			while let Some(em) = emitter.next_block()? {
				if block_tx.blocking_send(em).is_err() {
					return Ok(());
				}
			}
			drop(block_tx);
			let _ = mempool_tx.send(emitter.mempool()?);
			Ok(())
		});

		let mut count = 0;
		while let Some(em) = block_rx.recv().await {
			wallet.bdk_wallet().apply_block_connected_to(
				&em.block, em.block_height(), em.connected_to(),
			)?;
			count += 1;

			if count % 10_000 == 0 {
				wallet.persist().await?;
				info!("Synced until block height {}", em.block_height());
			}
		}
		emitter_handle.await.context("wallet sync blocking task panicked")??;

		if let Ok(mempool) = mempool_rx.await {
			let evicted = mempool.evicted.into_iter().filter(|(txid, _)| {
				if wallet.may_evict(*txid) {
					true
				} else {
					debug!("Not evicting tx {} the wallet asked us to keep", txid);
					false
				}
			}).collect::<Vec<_>>();
			let bdk = wallet.bdk_wallet();
			bdk.apply_evicted_txs(evicted);
			bdk.apply_unconfirmed_txs(mempool.update);
		}
		wallet.persist().await?;
		debug!("Finished syncing with bitcoind");

		Ok(())
	}
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl ChainBackend for BitcoindBackend {
	async fn check_network(&self, expected: Network) -> anyhow::Result<()> {
		let network = self.rpc.network().await?;
		if expected != network {
			bail!("Network mismatch: expected {:?}, got {:?}", expected, network);
		}
		Ok(())
	}

	async fn require_version(&self) -> anyhow::Result<()> {
		#[derive(Debug, serde::Deserialize)]
		struct NetworkInfo { version: usize }
		let info: NetworkInfo = self.rpc.call_raw("getnetworkinfo", &[]).await?;
		if info.version < MIN_BITCOIND_VERSION {
			bail!("Bitcoin Core version is too old, you can participate in rounds but won't be able to unilaterally exit. Please upgrade to 29.0 or higher.");
		}
		Ok(())
	}

	async fn tip(&self) -> anyhow::Result<BlockHeight> {
		Ok(self.rpc.get_block_count().await? as BlockHeight)
	}

	async fn block_ref(&self, height: BlockHeight) -> anyhow::Result<BlockRef> {
		let hash = self.rpc.get_block_hash(height as u64).await?;
		Ok(BlockRef { height, hash })
	}

	async fn block(&self, hash: BlockHash) -> anyhow::Result<Option<Block>> {
		match self.rpc.get_block(&hash).await {
			Ok(block) => Ok(Some(block)),
			Err(e) if is_not_found(&e) => Ok(None),
			Err(e) => Err(e.into()),
		}
	}

	async fn get_tx(&self, txid: &Txid) -> anyhow::Result<Option<Transaction>> {
		match self.rpc.get_raw_transaction_verbosity_zero(txid).await {
			Ok(tx) => Ok(Some(tx.0)),
			Err(e) if is_not_found(&e) => Ok(None),
			Err(e) => Err(e.into()),
		}
	}

	async fn tx_status(&self, txid: Txid) -> anyhow::Result<TxStatus> {
		let res: Result<rpc::GetRawTransactionResult, _> = self.rpc.call_raw(
			"getrawtransaction",
			&[serde_json::to_value(txid).expect("serializable"), true.into()],
		).await;
		let info = match res {
			Ok(info) => info,
			Err(e) if is_not_found(&e) => return Ok(TxStatus::NotFound),
			Err(e) => return Err(e.into()),
		};
		let Some(hash) = info.blockhash else {
			return Ok(TxStatus::Mempool);
		};
		let header: rpc::json::GetBlockHeaderResult = self.rpc.call_raw(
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

	async fn mempool_ancestor_info(&self, txid: Txid) -> anyhow::Result<MempoolAncestorInfo> {
		let entry: rpc::json::GetMempoolEntryResult = self.rpc.call_raw(
			"getmempoolentry", &[serde_json::to_value(txid).expect("serializable")],
		).await?;
		let err = || anyhow!("missing weight parameter from getmempoolentry");

		let mut result = MempoolAncestorInfo::new(txid);
		result.total_fee = entry.fees.ancestor;
		result.total_weight = Weight::from_wu(entry.weight.ok_or_else(err)?) +
			Weight::from_vb(entry.ancestor_size).ok_or_else(err)?;
		Ok(result)
	}

	async fn txs_spending_inputs(
		&self,
		outpoints: &[OutPoint],
		block_scan_start: BlockHeight,
	) -> anyhow::Result<TxsSpendingInputsResult> {
		// Core has no index of spends, so we replay the chain ourselves from
		// the first height at which a spend could exist.
		// We must offset the height to account for the fact we iterate using next_block()
		let start = block_scan_start.saturating_sub(1);
		let block_ref = self.block_ref(start).await?;
		let cp = CheckPoint::new(BlockId {
			height: block_ref.height,
			hash: block_ref.hash,
		});

		debug!("Scanning blocks for spent outpoints with bitcoind, starting at block height {}...", block_scan_start);
		let outpoint_set = outpoints.iter().cloned().collect::<HashSet<_>>();

		// `bdk_bitcoind_rpc::Emitter` is sync-only upstream, so the
		// scan loop runs inside `spawn_blocking` with the sync companion.
		let sync_client = self.sync.clone();
		tokio::task::spawn_blocking(move || -> anyhow::Result<TxsSpendingInputsResult> {
			let mut res = TxsSpendingInputsResult::new();
			let mut emitter = bdk_bitcoind_rpc::Emitter::new(
				&sync_client,
				cp.clone(),
				cp.height(),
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
		}).await.context("Emitter scan task panicked")?
	}

	async fn broadcast_tx(&self, tx: &Transaction) -> anyhow::Result<()> {
		match self.rpc.send_raw_transaction(tx, None).await {
			Ok(_) => Ok(()),
			Err(e) if is_in_utxo_set(&e) => Ok(()),
			Err(e) => Err(e.into()),
		}
	}

	async fn broadcast_package(&self, txs: &[&Transaction]) -> Result<(), BroadcastError> {
		let hexes: Vec<String> = txs.iter()
			.map(|t| bitcoin::consensus::encode::serialize_hex(*t))
			.collect();
		let res: rpc::SubmitPackageResult = self.rpc.call_raw("submitpackage", &[hexes.into()])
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
		let get_fee_rate = async |target: u16| -> anyhow::Result<FeeRate> {
			let fee: rpc::json::EstimateSmartFeeResult = self.rpc.call_raw(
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
	}

	#[cfg(feature = "onchain-bdk")]
	async fn sync_bdk_wallet(&self, wallet: &mut dyn BdkSyncTarget) -> anyhow::Result<()> {
		let prev_tip = wallet.bdk_wallet().latest_checkpoint();
		self.emit_blocks_to_wallet(wallet, prev_tip).await
	}

	#[cfg(feature = "onchain-bdk")]
	async fn scan_bdk_wallet(
		&self,
		wallet: &mut dyn BdkSyncTarget,
		start_height: Option<BlockHeight>,
	) -> anyhow::Result<()> {
		// Make sure we include the given start_height in the scan
		let height = start_height.unwrap_or(0).saturating_sub(1);
		let block_hash = self.rpc.get_block_hash(height as u64).await?;
		let prev_tip = {
			let bdk = wallet.bdk_wallet();
			bdk.set_checkpoint(height, block_hash);
			bdk.latest_checkpoint()
		};
		self.emit_blocks_to_wallet(wallet, prev_tip).await
	}
}

/// Inspect upstream `bitcoind-async-client` JSON-RPC errors for the
/// "transaction not found" code. Mirrors the sync-side `BitcoinRpcErrorExt`
/// in `bitcoin_ext::rpc`.
fn is_not_found(e: &BitcoindClientError) -> bool {
	matches!(e, BitcoindClientError::Server(c, _) if *c == RPC_INVALID_ADDRESS_OR_KEY)
}

/// Inspect upstream errors for the "already in utxo set" code.
fn is_in_utxo_set(e: &BitcoindClientError) -> bool {
	matches!(e, BitcoindClientError::Server(c, _) if *c == RPC_VERIFY_ALREADY_IN_UTXO_SET)
}
