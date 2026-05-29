use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::Context;
use bitcoin::{OutPoint, Txid, Witness};
use tokio::sync::RwLock;
use tracing::{error, trace, warn};

use ark::{ServerVtxo, ServerVtxoPolicy, VtxoId, VtxoPolicy};
use ark::vtxo::policy::clause::HashDelaySignClause;
use bitcoin_ext::BlockHeight;

use crate::database::{Db, Tx};
use crate::ln::settler::HtlcSettler;
use crate::sync::{BlockData, ChainEventListener, RawMempool};


/// A structure to keep track of partially exited VTXOs across the Ark
///
/// All VTXOs consist of off-chain transactions. This structure tracks when
/// any of these transactions got confirmed onchain.
pub struct VtxoExitFrontier {
	htlc_settler: Arc<HtlcSettler>,
	frontier: BTreeMap<VtxoId, (Option<BlockHeight>, ServerVtxo)>,
	/// Timestamp of the last sync from the DB frontier table.
	/// Used to query only recently-added entries on each block.
	last_db_sync: chrono::DateTime<chrono::Utc>,
}

impl VtxoExitFrontier {
	pub async fn init(db: Db, htlc_settler: Arc<HtlcSettler>) -> anyhow::Result<Self> {
		let frontier = db.read(async |t| t.get_frontier().await).await?;
		Ok(VtxoExitFrontier {
			htlc_settler, frontier,
			last_db_sync: chrono::Utc::now(),
		})
	}

	/// Sync new VTXOs recently added to the DB frontier into the in-memory frontier.
	///
	/// Should not be used for initial sync.
	async fn sync_new_vtxos_from_db(&mut self, tx: &Tx<'_>) -> anyhow::Result<()> {
		let since = self.last_db_sync - chrono::Duration::seconds(60);
		let vtxos = tx.get_frontier_vtxos_since(since).await?;
		if !vtxos.is_empty() {
			trace!("Syncing {} new frontier vtxos from DB", vtxos.len());
			for (vtxo, db_confirmed_height) in vtxos {
				self.register(tx, vtxo, db_confirmed_height).await?;
			}
		}
		self.last_db_sync = chrono::Utc::now();
		Ok(())
	}

	/// Register a vtxo in the frontier only if it is not already present in memory.
	///
	/// The DB insert is idempotent (ON CONFLICT DO NOTHING), so this is safe
	/// to call even if the vtxo was pre-inserted by finish_round.
	pub async fn register(
		&mut self,
		tx: &Tx<'_>,
		vtxo: ServerVtxo,
		confirmed_height: Option<BlockHeight>,
	) -> anyhow::Result<()> {
		let vtxo_id = vtxo.id();
		if !self.frontier.contains_key(&vtxo_id) {
			self.frontier.insert(vtxo_id, (confirmed_height, vtxo));
			tx.add_vtxo_to_frontier(vtxo_id).await?;
			if let Some(height) = confirmed_height {
				tx.register_vtxo_confirmation(vtxo_id, height).await?;
			}

			slog!(WatchmanAddedVtxo, id: vtxo_id);
		}

		Ok(())
	}

	pub async fn spend(
		&mut self,
		tx: &Tx<'_>,
		vtxo_id: VtxoId,
		spent_height: BlockHeight,
		spent_txid: Txid,
		witness: &Witness,
	) -> anyhow::Result<bool> {
		if let Some((_height, vtxo)) = self.frontier.remove(&vtxo_id) {
			// Try to extract a preimage from the spending witness if this is an HTLC vtxo.
			// This must succeed before we proceed — if persisting the preimage fails,
			// block processing will error and the sync manager will retry. On retry the
			// in-memory frontier is rebuilt from the DB, restoring this VTXO entry.
			// If the HTLC tx gets unconfirmed and re-confirmed in a reorg, settle()
			// is called again but the DB insert is idempotent (ON CONFLICT DO NOTHING).
			//
			// settle() uses its own transaction: preimages on-chain are public
			// information, so even if the surrounding block tx rolls back the
			// preimage can stay persisted (the comment in `persist_reorg` makes
			// the same observation for reorgs).
			if let Some(preimage) = try_extract_preimage(&vtxo, witness) {
				self.htlc_settler.settle(preimage).await
					.context("failed to record HTLC settlement from on-chain spend")?;
			}

			tx.register_vtxo_spend(vtxo_id, spent_height, spent_txid).await?;
			Ok(true)
		} else {
			Ok(false)
		}
	}

	/// Mark all VTXOs with the given txid in their point as confirmed on this height
	pub async fn confirm_txid(
		&mut self,
		tx: &Tx<'_>,
		txid: Txid,
		height: BlockHeight,
	) -> anyhow::Result<()> {
		// Since we use a BTreeMap, entries are ordered by VtxoId.
		// Since a VtxoId is an outpoint, we can get all points with the
		// same txid by iterating over a range.
		let first = VtxoId::from(OutPoint::new(txid, 0));
		let last = VtxoId::from(OutPoint::new(txid, u32::MAX));
		for (id, h) in self.frontier.range_mut(first..last).map(|(id, (h, _v))| (id, h)) {
			if h.is_some() {
				error!("Unexpected re-org or duplicate block from SyncManager?");
			}
			*h = Some(height);
			tx.register_vtxo_confirmation(*id, height).await?;
		}
		Ok(())
	}

	pub async fn reload(&mut self, tx: &Tx<'_>) -> anyhow::Result<()> {
		self.frontier = tx.get_frontier().await?;
		Ok(())
	}

	/// Returns an iterator over the current frontier with confirmation heights.
	///
	/// Each item is a reference to a VTXO paired with its confirmation height
	/// (None if unconfirmed).
	pub fn get(&self) -> impl Iterator<Item = (&ServerVtxo, Option<BlockHeight>)> {
		self.frontier.values().map(|(h, v)| (v, *h))
	}

	#[cfg(test)]
	pub async fn check_frontier_matches_db(&self, tx: &Tx<'_>) -> anyhow::Result<()> {
		let db_frontier = tx.get_frontier().await?;

		let mut local = self.frontier.keys().collect::<Vec<_>>();
		let mut db = db_frontier.keys().collect::<Vec<_>>();
		local.sort();
		db.sort();

		if local != db {
			bail!("frontier doesn't match db");
		}
		Ok(())
	}
}

/// Try to extract a preimage from the witness of a spent HTLC-recv vtxo.
///
/// Only relevant for ServerHtlcRecv: the user reveals the preimage on-chain
/// to claim their incoming Lightning payment. The server needs this preimage
/// to settle the corresponding CLN hold invoice.
///
/// ServerHtlcSend is not checked because the server already learns the
/// preimage from the downstream Lightning node when the payment succeeds.
fn try_extract_preimage(vtxo: &ServerVtxo, witness: &Witness) -> Option<ark::lightning::Preimage> {
	let payment_hash = match vtxo.policy() {
		ServerVtxoPolicy::User(VtxoPolicy::ServerHtlcRecv(p)) => p.payment_hash,
		_ => return None,
	};
	let preimage = HashDelaySignClause::extract_preimage_from_witness(witness, payment_hash);
	if preimage.is_none() {
		// Not necessarily an error: the VTXO may have been spent via the
		// arkoor path by its next owner after the HTLC was settled between
		// user and server.
		warn!(
			"HTLC-recv VTXO {} spent on-chain without preimage in witness \
			(witness len={}). Hold invoice for {} will not be settled from \
			this spend.",
			vtxo.id(), witness.len(), payment_hash,
		);
	}
	preimage
}

/// [ChainEventListener] for the watchman's VTXO exit frontier.
///
/// All DB writes run inside the SyncManager's shared transaction (phase 2),
/// so the frontier table and `block_table` advance — or roll back — together.
///
/// In-memory state may be partially mutated by a phase-2 attempt that gets
/// rolled back. To recover, every `persist_block` and `persist_reorg` call
/// reloads the in-memory frontier from the database at the start, so each
/// attempt begins from a state that matches what's actually persisted.
#[async_trait::async_trait]
impl ChainEventListener for Arc<RwLock<VtxoExitFrontier>> {
	async fn on_block_added(&self, _block: &BlockData) -> anyhow::Result<()> {
		// Frontier work happens in `persist_block` so DB writes commit
		// atomically with `block_table`.
		Ok(())
	}

	async fn persist_block(&self, block: &BlockData, tx: &Tx<'_>) -> anyhow::Result<()> {
		let mut frontier = self.write().await;
		let height = block.block_ref.height;

		// Refresh in-memory state from the transaction's view of the DB.
		// If a previous attempt's tx rolled back mid-work the in-memory
		// frontier may be ahead of the persisted state; reloading here
		// keeps every attempt starting from a consistent baseline.
		frontier.reload(tx).await?;

		// Sync any vtxos added to the DB frontier since the last block
		// (e.g. by finish_round, register_board, vtxopool) so that spend
		// detection below works correctly for all frontier entries.
		frontier.sync_new_vtxos_from_db(tx).await?;

		for blk_tx in &block.block.txdata {
			let txid = blk_tx.compute_txid();

			// Check if any unconfirmed VTXOs in frontier have this txid as their funding tx
			frontier.confirm_txid(tx, txid, height).await?;

			// Find vtxos in the frontier that are spent by this tx
			let mut removed_any = false;
			for input in &blk_tx.input {
				if frontier.spend(
					tx, input.previous_output.into(), height, txid, &input.witness,
				).await? {
					removed_any = true;
				}
			}

			// Find new vtxos originating from this tx and add to frontier
			if removed_any {
				let new_vtxos = tx.get_vtxos_by_txid(txid).await?;
				for vtxo in new_vtxos {
					// Only add if not already in frontier
					if !frontier.frontier.contains_key(&vtxo.id()) {
						frontier.register(tx, vtxo, Some(height)).await?;
					}
				}
			}
		}

		#[cfg(test)]
		frontier.check_frontier_matches_db(tx).await?;

		Ok(())
	}

	async fn on_reorg(&self, _block_ref: bitcoin_ext::BlockRef) -> anyhow::Result<()> {
		// Reorg work happens in `persist_reorg` so DB writes commit atomically
		// with `block_table`'s prune.
		Ok(())
	}

	async fn persist_reorg(
		&self, block_ref: bitcoin_ext::BlockRef, tx: &Tx<'_>,
	) -> anyhow::Result<()> {
		let mut frontier = self.write().await;

		// Sync any vtxos added to the DB frontier since the last block
		// (e.g. by finish_round, register_board, vtxopool) so that spend
		// detection works correctly for all frontier entries.
		frontier.sync_new_vtxos_from_db(tx).await?;

		// Rollback DB state above fork point.
		//
		// htlc_settlement entries are intentionally NOT rolled back: once a
		// preimage appears on-chain (even in a block that is later reorged),
		// it is public knowledge. Settling the CLN hold invoice is still
		// correct — the receiver already knows the preimage and could
		// re-broadcast the claiming tx at any time.
		tx.reorg_frontier(block_ref.height).await?;

		// Reload in-memory frontier from the rolled-back DB state visible
		// through this transaction.
		frontier.reload(tx).await?;

		Ok(())
	}

	async fn on_mempool_update(&self, _mempool: &RawMempool) -> anyhow::Result<()> {
		// We only care about transactions confirmed in blocks
		Ok(())
	}
}
