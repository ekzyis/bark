/// Backfill the `virtual_transaction` table from existing VTXOs.
///
/// Iterates all VTXOs in the database, extracts their transaction chains,
/// and upserts each transaction into `virtual_transaction`. Signed VTXOs
/// produce signed entries; unsigned VTXOs produce unsigned entries.
///
/// Also fetches each VTXO's chain anchor transaction from bitcoind and
/// upserts it as a funding transaction.
///
/// The upsert is idempotent (ON CONFLICT with COALESCE) — a signed tx
/// will not overwrite an existing signed tx.

use std::collections::HashSet;
use std::time::Instant;

use anyhow::Context;
use bitcoin_ext::rpc::{BitcoinRpcClient, RpcApi};
use tracing::{info, warn};

use ark::ServerVtxoPolicy;

use crate::database::Db;
use crate::database::model::VtxoState;
use crate::database::query;

pub async fn run(db: &Db, bitcoind: &BitcoinRpcClient) -> anyhow::Result<()> {
	let conn = db.get_conn().await?;

	let rows = conn.query(
		"SELECT id, vtxo_id, vtxo, expiry, oor_spent_txid, spent_in_round, offboarded_in,
			created_at, updated_at
		FROM vtxo",
		&[],
	).await.context("failed to query vtxos")?;

	let total = rows.len();
	info!("Starting backfill of virtual_transaction table for {total} vtxos");

	let mut last_log = Instant::now();
	let mut fetched_anchors = HashSet::new();

	for (i, row) in rows.into_iter().enumerate() {
		let vtxo_state: VtxoState<ServerVtxoPolicy> = row.try_into()
			.context("failed to deserialize vtxo")?;

		let signed = vtxo_state.vtxo.has_all_witnesses();

		for item in vtxo_state.vtxo.transactions() {
			let txid = item.tx.compute_txid();
			let signed_tx = if signed { Some(&item.tx) } else { None };
			query::upsert_virtual_transaction(&*conn, txid, signed_tx, false, None).await?;
		}

		// Fetch the chain anchor (funding) tx from bitcoind if we haven't already.
		let anchor_txid = vtxo_state.vtxo.chain_anchor().txid;
		if fetched_anchors.insert(anchor_txid) {
			match bitcoind.get_raw_transaction(&anchor_txid, None) {
				Ok(tx) => {
					query::upsert_virtual_transaction(
						&*conn, anchor_txid, Some(&tx), true, None,
					).await?;
				}
				Err(e) => {
					warn!("Could not fetch chain anchor tx {anchor_txid} from bitcoind: {e}");
				}
			}
		}

		if last_log.elapsed().as_secs() >= 1 {
			info!("Processed {} out of {} vtxos", i + 1, total);
			last_log = Instant::now();
		}
	}

	info!("Backfill complete: processed {total} vtxos");
	Ok(())
}
