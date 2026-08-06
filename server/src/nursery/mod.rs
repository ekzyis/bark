//!
//! The TxNursery makes sure that every tx handed to it makes it onchain.
//!
//! Txs enter the nursery with a deadline: the block height before which
//! they are expected to confirm. The nursery persists them and follows
//! up on chain events from the SyncManager:
//!
//! - On every new block it records the confirmations found in the block
//!   and warns the operator about every tx whose deadline has passed
//!   without confirmation.
//! - On every mempool update it rebroadcasts the unconfirmed txs that
//!   are missing from the mempool.
//! - On a reorg it clears the confirmations recorded in evicted blocks,
//!   so the txs are followed up again.
//!
//! The warnings only stop once the tx confirms or the operator
//! explicitly admits defeat via the admin RPC.
//!
//! Every nursery tx today is broadcast by captaind, and fee bumping a
//! stuck tx spends from the rounds wallet that only captaind holds, so
//! captaind runs the follow-up for all of them. Should watchmand ever
//! broadcast nursery txs of its own, follow-up must be split by kind so
//! that each row still has exactly one process following it up.
//!

pub mod cpfp;

use std::collections::HashSet;
use std::sync::Arc;

use anyhow::Context;
use bitcoin::{Transaction, Txid};
use bitcoin::consensus::encode::serialize;
use bitcoind_async_client::Client as BitcoindClient;
use bitcoind_async_client::traits::Reader;
use tracing::warn;

use bitcoin_ext::{BlockHeight, BlockRef, DEEPLY_CONFIRMED};

use crate::bitcoind as bcd;
use crate::database::Db;
use crate::database::nursery::NurseryTx;
use crate::nursery::cpfp::CpfpBumper;
use crate::sync::{BlockData, ChainEventListener, RawMempool};

/// What a nursery tx is for.
///
/// Stored with the tx so the operator's report shows why each tx
/// matters, and so follow-up responsibilities can be assigned per kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NurseryTxKind {
	/// A round funding tx; the signed vtxo tree commits to its txid.
	Round,
	/// A collaborative offboard tx.
	Offboard,
	/// A vtxo pool issuance funding tx.
	VtxoPool,
	/// An internal wallet tx, e.g. a rounds-to-watchman wallet top-up.
	Internal,
}

impl NurseryTxKind {
	pub fn name(&self) -> &'static str {
		match self {
			Self::Round => "round",
			Self::Offboard => "offboard",
			Self::VtxoPool => "vtxopool",
			Self::Internal => "internal",
		}
	}
}

impl std::str::FromStr for NurseryTxKind {
	type Err = anyhow::Error;
	fn from_str(s: &str) -> Result<Self, Self::Err> {
		match s {
			"round" => Ok(Self::Round),
			"offboard" => Ok(Self::Offboard),
			"vtxopool" => Ok(Self::VtxoPool),
			"internal" => Ok(Self::Internal),
			other => Err(anyhow::anyhow!("unknown nursery tx kind: {}", other)),
		}
	}
}

impl std::fmt::Display for NurseryTxKind {
	fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
		f.write_str(self.name())
	}
}

#[derive(Clone)]
pub struct TxNursery {
	db: Db,
	bitcoind: BitcoindClient,
	/// Fee bumps stuck txs; present only in captaind, which holds the
	/// rounds wallet the bumps spend from.
	bumper: Option<Arc<CpfpBumper>>,
}

impl TxNursery {
	/// Create a new nursery.
	///
	/// The nursery follows up on its txs through chain events, so it
	/// must be registered as a [ChainEventListener] with the
	/// SyncManager.
	pub fn new(db: Db, bitcoind: BitcoindClient, bumper: Option<Arc<CpfpBumper>>) -> TxNursery {
		TxNursery { db, bitcoind, bumper }
	}

	/// Broadcast a tx that must confirm before the given block height.
	///
	/// The tx is persisted before the broadcast attempt, so once this
	/// method returns successfully the nursery guarantees follow-up: the
	/// tx is rebroadcast until it confirms and the operator is warned
	/// when it doesn't confirm before the deadline.
	///
	/// An error from the actual broadcast is not fatal and not returned:
	/// the nursery retries on every mempool update.
	#[tracing::instrument(skip(self, tx))]
	pub async fn broadcast_tx(
		&self,
		tx: Transaction,
		kind: NurseryTxKind,
		must_confirm_before: BlockHeight,
	) -> anyhow::Result<()> {
		let txid = tx.compute_txid();
		self.db.write(async |t| {
			t.upsert_nursery_tx(&tx, kind, must_confirm_before).await
		}).await.context("failed to store tx in nursery")?;

		slog!(BroadcastingTx, txid, raw_tx: serialize(&tx));
		if let Err(e) = bcd::broadcast_tx(&self.bitcoind, &tx).await {
			// The nursery will keep retrying on every mempool update.
			slog!(TxBroadcastError, txid, raw_tx: serialize(&tx), error: e.to_string());
		}

		Ok(())
	}

	/// Fee bump a nursery tx right now at the given feerate (or its
	/// kind's target feerate when omitted), regardless of the automatic
	/// bump heuristic. Used by the admin RPC.
	///
	/// Returns false when the bump is impossible right now; the reason
	/// is logged. Errors when this process can't bump at all.
	pub async fn bump_tx(
		&self,
		tx: &NurseryTx,
		feerate: Option<bitcoin::FeeRate>,
	) -> anyhow::Result<bool> {
		let bumper = self.bumper.as_ref()
			.context("fee bumping is not available on this process")?;
		let tip = bcd::tip(&self.bitcoind).await
			.context("failed to fetch chain tip")?
			.height;
		match bumper.bump(tx, feerate).await? {
			Some(bump) => {
				self.record_bump(tx, tip, &bump).await?;
				Ok(true)
			},
			None => Ok(false),
		}
	}

	/// Get a nursery tx by txid.
	pub async fn get_tx(&self, txid: Txid) -> anyhow::Result<Option<NurseryTx>> {
		self.db.read(async |t| t.get_nursery_tx(txid).await).await
	}

	/// List nursery txs with their current mempool presence, for the
	/// operator's report. By default only unconfirmed, non-abandoned
	/// txs are returned.
	pub async fn list_txs(
		&self,
		include_confirmed: bool,
		include_abandoned: bool,
	) -> anyhow::Result<Vec<(NurseryTx, bool)>> {
		let txs = self.db.read(async |t| {
			t.list_nursery_txs(include_confirmed, include_abandoned).await
		}).await?;
		let mempool = self.bitcoind.get_raw_mempool().await
			.context("failed to fetch mempool")?
			.0.into_iter().collect::<HashSet<_>>();
		Ok(txs.into_iter()
			.map(|tx| {
				let in_mempool = mempool.contains(&tx.txid);
				(tx, in_mempool)
			})
			.collect())
	}

	/// Admit defeat on a nursery tx: stop following it up and stop
	/// warning the operator about it.
	///
	/// Returns false when the txid is not in the nursery or defeat was
	/// already admitted.
	pub async fn admit_defeat(&self, txid: Txid) -> anyhow::Result<bool> {
		let abandoned = self.db.write(async |t| t.abandon_nursery_tx(txid).await).await?;
		if abandoned {
			if let Some(ref bumper) = self.bumper {
				bumper.release_unrelayed(&txid);
			}
			slog!(NurseryTxAbandoned, txid);
		}
		Ok(abandoned)
	}

	/// Record the confirmations found in the new block and warn about
	/// every tx that missed its confirmation deadline.
	async fn process_block(&self, block: &BlockData) -> anyhow::Result<()> {
		let tip_height = block.block_ref.height;
		let deeply_confirmed = tip_height.saturating_sub(DEEPLY_CONFIRMED);
		let txs = self.db.read(async |t| {
			t.get_active_nursery_txs(deeply_confirmed).await
		}).await.context("failed to fetch active nursery txs")?;

		if txs.is_empty() {
			return Ok(());
		}

		let block_txids = block.block.txdata.iter()
			.map(|tx| tx.compute_txid())
			.collect::<HashSet<_>>();

		for tx in &txs {
			if block_txids.contains(&tx.txid) {
				self.register_confirmation(tx.txid, tip_height).await?;
			} else if tx.confirmed_at_height.is_none()
				&& tip_height >= tx.must_confirm_before_height
			{
				// Keep warning the operator, once per block, until either
				// the tx confirms or the operator admits defeat.
				slog!(NurseryTxMissedDeadline, txid: tx.txid,
					must_confirm_before_height: tx.must_confirm_before_height,
					current_height: tip_height,
				);
			}
		}

		// Fee bump the txs that risk missing their deadline. A bump of
		// one tx lifts its whole unconfirmed chain, which the next tx's
		// mempool feerate estimate sees, so chained stuck txs don't each
		// get their own child.
		if let Some(ref bumper) = self.bumper {
			for tx in &txs {
				if tx.confirmed_at_height.is_some()
					|| block_txids.contains(&tx.txid)
					|| !bumper.should_bump(tx, tip_height).await
				{
					continue;
				}
				match bumper.bump(tx, None).await {
					Ok(Some(bump)) => self.record_bump(tx, tip_height, &bump).await?,
					Ok(None) => {},
					Err(e) => warn!("Error fee bumping nursery tx {}: {:#}", tx.txid, e),
				}
			}
		}

		Ok(())
	}

	async fn record_bump(
		&self,
		tx: &NurseryTx,
		tip_height: BlockHeight,
		bump: &cpfp::BumpRecord,
	) -> anyhow::Result<()> {
		self.db.write(async |t| {
			t.record_nursery_bump(
				tx.txid, &bump.child, tip_height, bump.package_fee, bump.package_feerate,
			).await
		}).await.context("failed to record nursery bump")?;
		slog!(NurseryTxCpfp, txid: tx.txid, kind: tx.kind.name().into(),
			child_txid: bump.child.compute_txid(),
			package_fee: bump.package_fee,
			package_feerate_kwu: bump.package_feerate.to_sat_per_kwu(),
			bump_count: tx.bump_count + 1,
		);
		Ok(())
	}

	/// Rebroadcast all unconfirmed nursery txs that are missing from the
	/// mempool.
	async fn process_mempool(&self, mempool: &RawMempool) -> anyhow::Result<()> {
		let txids = self.db.read(async |t| t.get_unconfirmed_nursery_txids().await).await
			.context("failed to fetch unconfirmed nursery txs")?;

		if txids.is_empty() {
			return Ok(());
		}

		let mempool_txids = mempool.txids.iter().collect::<HashSet<_>>();

		for txid in txids {
			if mempool_txids.contains(&txid) {
				// The tx made it into the mempool; new wallet txs may
				// chain onto its change again.
				if let Some(ref bumper) = self.bumper {
					bumper.release_unrelayed(&txid);
				}
				continue;
			}

			// Only fetch the raw tx of the (rare) tx that actually needs
			// a rebroadcast, to avoid keeping all of them in memory.
			let tx = self.db.read(async |t| t.get_nursery_raw_tx(txid).await).await
				.with_context(|| format!("failed to fetch raw tx {}", txid))?
				.with_context(|| format!("corrupt db: missing raw tx {}", txid))?;

			slog!(BroadcastingTx, txid, raw_tx: serialize(&tx));
			if let Err(e) = bcd::broadcast_tx(&self.bitcoind, &tx).await {
				slog!(TxBroadcastError, txid, raw_tx: serialize(&tx), error: e.to_string());
			}

			if let Some(ref bumper) = self.bumper {
				// While the tx can't be relayed, keep new wallet txs off
				// its change: a package can only be parent+child deep.
				bumper.guard_unrelayed(txid, &tx).await;

				// A missing tx that was already bumped rides back in
				// with its fee-bump package.
				let row = self.db.read(async |t| t.get_nursery_tx(txid).await).await?
					.with_context(|| format!("corrupt db: missing nursery tx {}", txid))?;
				if let Some(ref child) = row.last_bump_tx {
					if let Err(e) = bumper.rebroadcast_bump(child).await {
						warn!("Error rebroadcasting cpfp package of {}: {:#}", txid, e);
					}
				}
			}
		}

		Ok(())
	}

	async fn register_confirmation(
		&self,
		txid: Txid,
		height: BlockHeight,
	) -> anyhow::Result<()> {
		let updated = self.db.write(async |t| {
			t.set_nursery_tx_confirmed(txid, height).await
		}).await?;
		if updated {
			if let Some(ref bumper) = self.bumper {
				bumper.release_unrelayed(&txid);
			}
			slog!(NurseryTxConfirmed, txid, blockheight: height);
		}
		Ok(())
	}
}

#[async_trait]
impl ChainEventListener for TxNursery {
	async fn on_block_added(&self, block: &BlockData) -> anyhow::Result<()> {
		// Errors are swallowed on purpose: a nursery hiccup must not
		// stall the sync loop. A missed confirmation is recovered by the
		// rebroadcast path in process_mempool.
		if let Err(e) = self.process_block(block).await {
			warn!("Error processing block in nursery: {:#}", e);
		}
		Ok(())
	}

	async fn on_reorg(&self, block_ref: BlockRef) -> anyhow::Result<()> {
		// NB errors are propagated here: they make the SyncManager
		// re-deliver the reorg, which is important because a missed
		// eviction would leave txs marked confirmed in orphaned blocks.
		let reorged = self.db.write(async |t| {
			t.clear_nursery_confirmations_after(block_ref.height).await
		}).await.context("failed to clear reorged nursery confirmations")?;

		for (txid, previous_height) in reorged {
			slog!(NurseryTxReorged, txid, previous_height);
		}
		Ok(())
	}

	async fn on_mempool_update(&self, mempool: &RawMempool) -> anyhow::Result<()> {
		// Errors are swallowed on purpose: we retry on the next update.
		if let Err(e) = self.process_mempool(mempool).await {
			warn!("Error processing mempool in nursery: {:#}", e);
		}
		Ok(())
	}
}
