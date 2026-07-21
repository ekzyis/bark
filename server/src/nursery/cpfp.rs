//!
//! CPFP fee bumping of stuck nursery txs.
//!
//! Nursery txs (round funding, offboard, vtxo pool issuance and internal
//! wallet txs) have protocol-committed txids, so a stuck one can't be
//! RBF'd. The bumper builds a child spending the wallet-owned output at
//! the tip of the stuck tx's unconfirmed descendant chain, lifting the
//! whole chain's effective feerate. A previous bump child is wallet-only
//! and is itself replaced via RBF when fees rise further.
//!

use std::borrow::Borrow;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context;
use bitcoin::{Amount, FeeRate, OutPoint, Transaction, Txid};
use bitcoind_async_client::Client as BitcoindClient;
use serde::{Deserialize, Serialize};
use tracing::warn;

use bitcoin_ext::{BlockHeight, FeeRateExt};
use bitcoin_ext::bdk::WalletExt;
use bitcoin_ext::cpfp::MakeCpfpFees;

use crate::bitcoind as bcd;
use crate::database::nursery::NurseryTx;
use crate::fee_estimator::FeeEstimator;
use crate::nursery::NurseryTxKind;
use crate::utils::InstrumentedLock;
use crate::wallet::{BdkWalletExt, PersistedWallet, WalletUtxosGuard};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Config {
	/// Automatically fee bump nursery txs that risk missing their
	/// confirmation deadline. The manual bump admin RPC works either way.
	pub enabled: bool,
	/// Bump a tx once it is this close to (or past) its confirmation
	/// deadline, and again every so many blocks while it stays
	/// unconfirmed.
	pub deadline_lead_blocks: BlockHeight,
	/// The feerate improvement below which a (re)bump isn't worth it.
	#[serde(with = "crate::utils::serde::fee_rate")]
	pub incremental_fee_rate: FeeRate,
	/// Minimum trusted wallet balance required to attempt a bump.
	#[serde(with = "crate::utils::serde::string")]
	pub min_wallet_amount: Amount,
	/// Hard ceiling on the fee of a single CPFP child.
	#[serde(with = "crate::utils::serde::string")]
	pub max_child_fee: Amount,
}

impl Default for Config {
	fn default() -> Self {
		Config {
			enabled: true,
			deadline_lead_blocks: 3,
			incremental_fee_rate: FeeRate::from_sat_per_vb(1).unwrap(),
			min_wallet_amount: Amount::from_sat(10_000),
			max_child_fee: Amount::from_sat(100_000),
		}
	}
}

/// A successfully broadcast fee bump, to be recorded on the nursery row.
pub struct BumpRecord {
	pub child: Transaction,
	/// Total fee of the package: unconfirmed ancestors plus the child.
	pub package_fee: Amount,
	pub package_feerate: FeeRate,
}

pub struct CpfpBumper {
	wallet: InstrumentedLock<PersistedWallet>,
	bitcoind: BitcoindClient,
	fee_estimator: Arc<FeeEstimator>,
	config: Config,
	/// Wallet outputs of nursery txs currently missing from the mempool,
	/// locked so that no new wallet tx chains onto an unrelayable parent
	/// (`submitpackage` can't express packages deeper than parent+child).
	unrelayed: parking_lot::Mutex<HashMap<Txid, WalletUtxosGuard>>,
}

impl CpfpBumper {
	pub fn new(
		wallet: InstrumentedLock<PersistedWallet>,
		bitcoind: BitcoindClient,
		fee_estimator: Arc<FeeEstimator>,
		config: Config,
	) -> CpfpBumper {
		CpfpBumper {
			wallet, bitcoind, fee_estimator, config,
			unrelayed: parking_lot::Mutex::new(HashMap::new()),
		}
	}

	pub fn auto_bump_enabled(&self) -> bool {
		self.config.enabled
	}

	/// The feerate a tx of this kind should confirm at, matching the
	/// urgency class it was built with.
	fn target_feerate(&self, kind: NurseryTxKind) -> FeeRate {
		match kind {
			NurseryTxKind::Round => self.fee_estimator.fast(),
			NurseryTxKind::Offboard => self.fee_estimator.regular(),
			NurseryTxKind::VtxoPool | NurseryTxKind::Internal => self.fee_estimator.slow(),
		}
	}

	/// Whether the automatic follow-up should bump this tx now.
	pub async fn should_bump(&self, tx: &NurseryTx, tip: BlockHeight) -> bool {
		if !self.config.enabled {
			return false;
		}
		// Give the tx time to confirm on its own first.
		if tip + self.config.deadline_lead_blocks < tx.must_confirm_before_height {
			return false;
		}
		// Pace rebumps.
		if let Some(h) = tx.last_bump_height {
			if tip < h + self.config.deadline_lead_blocks {
				return false;
			}
		}
		// Only bump when the improvement is worth it. A tx missing from
		// the mempool always is.
		match bcd::estimate_mempool_feerate(&self.bitcoind, tx.txid).await {
			Ok(Some(current)) => {
				let step_up = current.to_sat_per_kwu()
					+ self.config.incremental_fee_rate.to_sat_per_kwu();
				step_up <= self.target_feerate(tx.kind).to_sat_per_kwu()
			},
			Ok(None) => true,
			Err(e) => {
				warn!("Can't estimate mempool feerate of {}: {:#}", tx.txid, e);
				false
			},
		}
	}

	/// Build, sign, commit and broadcast a CPFP bump for this nursery tx.
	///
	/// Returns None when bumping is impossible right now; the reason is
	/// logged. On success the caller records the bump on the nursery row.
	pub async fn bump(
		&self,
		tx: &NurseryTx,
		feerate_override: Option<FeeRate>,
	) -> anyhow::Result<Option<BumpRecord>> {
		let mut target = feerate_override.unwrap_or_else(|| self.target_feerate(tx.kind));

		// A tx that can't even enter the mempool needs at least the
		// node's current floor, or the package will bounce again.
		let in_mempool = bcd::estimate_mempool_feerate(&self.bitcoind, tx.txid).await
			.ok().flatten().is_some();
		if !in_mempool {
			match bcd::mempool_min_feerate(&self.bitcoind).await {
				Ok(min) => {
					let floor = min.to_sat_per_kwu()
						+ self.config.incremental_fee_rate.to_sat_per_kwu();
					target = FeeRate::from_sat_per_kwu(target.to_sat_per_kwu().max(floor));
				},
				Err(e) => warn!("Can't fetch mempool min feerate: {:#}", e),
			}
		}

		let mut wallet = self.wallet.lock().await;
		if !wallet.has_trusted_balance(self.config.min_wallet_amount) {
			slog!(NurseryTxCpfpFailure, txid: tx.txid, kind: tx.kind.name().into(),
				error: "insufficient trusted wallet balance".into(),
			);
			return Ok(None);
		}

		// Evict the previous child from the wallet view so the anchor
		// reads unspent and the RBF replacement can be built. It is
		// restored when no replacement makes it out.
		let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
		let evicted_child = tx.last_bump_txid.zip(tx.last_bump_tx.as_ref());
		if let Some((old_txid, _)) = evicted_child {
			wallet.apply_evicted_txs([(old_txid, now)]);
		}
		let restore = |wallet: &mut PersistedWallet| {
			if let Some((_, old_tx)) = evicted_child {
				wallet.apply_unconfirmed_txs([(old_tx.clone(), now)]);
			}
		};

		let anchor = match wallet.resolve_cpfp_anchor(tx.txid)? {
			Some(anchor) => anchor,
			None => {
				restore(&mut wallet);
				slog!(NurseryTxCpfpFailure, txid: tx.txid, kind: tx.kind.name().into(),
					error: "no CPFP anchor: tx is confirmed or has no spendable change".into(),
				);
				return Ok(None);
			},
		};

		let fees = match tx.last_bump_package_fee {
			Some(fee) => MakeCpfpFees::Rbf {
				min_effective_fee_rate: target,
				current_package_fee: fee,
			},
			None => MakeCpfpFees::Effective(target),
		};

		let child = match wallet.make_signed_cpfp_spending(&anchor, fees) {
			Ok(child) => child,
			Err(e) => {
				restore(&mut wallet);
				slog!(NurseryTxCpfpFailure, txid: tx.txid, kind: tx.kind.name().into(),
					error: e.to_string(),
				);
				return Ok(None);
			},
		};

		let child_fee = wallet.calculate_fee(&child)
			.context("can't calculate fee of our own cpfp child")?;
		if child_fee > self.config.max_child_fee {
			wallet.mark_output_keys_unused(&child);
			restore(&mut wallet);
			slog!(NurseryTxCpfpFailure, txid: tx.txid, kind: tx.kind.name().into(),
				error: format!("child fee {} exceeds ceiling {}",
					child_fee, self.config.max_child_fee,
				),
			);
			return Ok(None);
		}

		// Committing the child makes its inputs unavailable to concurrent
		// wallet users (rounds, offboards) before the lock is released.
		wallet.commit_tx(&child);
		wallet.persist().await.context("persisting wallet after cpfp")?;
		drop(wallet);

		// Broadcast parent and child as a package; a parent already in
		// the mempool is fine.
		let package = [&*anchor.tip_tx, &child];
		submit_package_logged(&self.bitcoind, &package).await;

		let package_fee = anchor.package.package_fee + child_fee;
		let total_weight = anchor.package.package_weight + child.weight();
		let package_feerate = FeeRate::from_amount_and_weight_ceil(package_fee, total_weight)
			.unwrap_or(FeeRate::ZERO);
		Ok(Some(BumpRecord { child, package_fee, package_feerate }))
	}

	/// Rebroadcast an existing bump child together with its unconfirmed
	/// parents, e.g. after the package fell out of the mempool.
	pub async fn rebroadcast_bump(&self, child: &Transaction) -> anyhow::Result<()> {
		let parents = {
			let wallet = self.wallet.lock().await;
			child.input.iter()
				.filter_map(|input| wallet.get_tx(input.previous_output.txid))
				.filter(|tx| tx.chain_position.is_unconfirmed())
				.map(|tx| (*tx.tx_node.tx).clone())
				.collect::<Vec<_>>()
		};

		let mut package = parents;
		package.push(child.clone());
		if package.len() == 1 {
			// All parents confirmed; the child can go alone.
			if let Err(e) = bcd::broadcast_tx(&self.bitcoind, child).await {
				warn!("Error rebroadcasting cpfp child {}: {:#}", child.compute_txid(), e);
			}
		} else {
			submit_package_logged(&self.bitcoind, &package).await;
		}
		Ok(())
	}

	/// Lock the wallet-owned outputs of a nursery tx that is missing
	/// from the mempool, so no new wallet tx chains onto an unrelayable
	/// parent. Released again once the tx is seen.
	pub async fn guard_unrelayed(&self, txid: Txid, raw_tx: &Transaction) {
		if self.unrelayed.lock().contains_key(&txid) {
			return;
		}
		let wallet = self.wallet.lock().await;
		let owned = raw_tx.output.iter().enumerate()
			.filter(|(_, out)| wallet.is_mine(out.script_pubkey.clone()))
			.map(|(vout, _)| OutPoint::new(txid, vout as u32))
			.collect::<Vec<_>>();
		if owned.is_empty() {
			return;
		}
		// Already locked by someone else means the outputs are
		// unavailable either way.
		if let Ok(guard) = wallet.lock_wallet_utxos(owned) {
			self.unrelayed.lock().insert(txid, guard);
		}
	}

	/// Release the unrelayed-outputs lock of a tx that made it into the
	/// mempool or a block.
	pub fn release_unrelayed(&self, txid: &Txid) {
		self.unrelayed.lock().remove(txid);
	}
}

/// Submit a package and log per-tx errors the same way the nursery does
/// for single broadcasts.
async fn submit_package_logged<T: Borrow<Transaction>>(bitcoind: &BitcoindClient, package: &[T]) {
	match bcd::submit_package(bitcoind, package).await {
		Ok(res) if res.package_msg != "success" => {
			let errors = res.tx_results.values().map(|tx| {
				let error = tx.error.as_deref().unwrap_or("(no error)");
				format!("tx {}: {}", tx.txid, error)
			}).collect::<Vec<_>>();
			warn!("Error broadcasting cpfp package: msg: '{}', errors: {:?}",
				res.package_msg, errors,
			);
		},
		Err(e) => warn!("Error broadcasting cpfp package: {:#}", e),
		Ok(_) => {},
	}
}
