//! The release half of the confirmation gate: feeding a registered
//! channel's bridge confirmation to the node.
//!
//! Level-triggered, never a one-shot outbox: the release is durable STATE
//! on the channel row (`registered`, with `confirmation_fed_at` as a
//! PER-PROCESS latch), and this reconciler re-derives the unfed rows and
//! feeds them idempotently. There is deliberately no durability barrier
//! against the manager snapshot: boot clears every latch and re-feeds all
//! registered channels against whatever snapshot reloaded — a re-feed of
//! the same confirmation under the same header is idempotent, and a moved
//! anchor is withdrawn by the catch-up's stale-confirmation pass first.
//!
//! The feed obeys the real chain: the bridge "confirms" at the backing
//! VTXO's on-chain anchor — its actual best-chain block, revalidated
//! immediately before feeding and guarded by the chain-generation counter
//! the reorg path bumps. The synthetic part is only the POSITION: a
//! tx_index from the `2500..2²⁴` band (LDK's own aliases occupy below),
//! persisted before the node ever sees it.

use std::str::FromStr;
use std::sync::atomic::Ordering;

use anyhow::Context;
use bitcoin::ScriptBuf;
use bitcoin::hashes::Hash;
use bitcoin::hashes::hex::DisplayHex;

use lightning::chain::Confirm;

use ark::VtxoId;
use bitcoin_ext::{BlockHeight, TxStatus};
use bitcoind_async_client::traits::Reader;

use crate::bitcoind as bcd;
use crate::channels::admission::parse_funding_redeemscript;
use crate::channels::ChannelsSubsystem;
use crate::database::channels::ChannelStateRow;

impl ChannelsSubsystem {
	/// One reconciliation pass: feed every registered-but-not-fed channel
	/// whose anchor is canonical. Failures skip the channel (retried on
	/// the next nudge); a chain-generation change aborts the pass.
	pub(super) async fn reconcile_confirmation_feed(&self) -> anyhow::Result<()> {
		let rows = self.db
			.read(async |t| t.channels_awaiting_confirmation_feed().await)
			.await?;
		for row in rows {
			let generation = self.chain_generation.load(Ordering::SeqCst);
			match self.feed_channel_confirmation(&row, generation).await {
				Ok(true) => {},
				Ok(false) => {
					// The chain moved under the pass; the next nudge
					// re-derives the whole work list.
					return Ok(());
				},
				Err(e) => tracing::warn!(
					"channels: feeding channel {} failed (retried on the next pass): {:#}",
					row.channel_id, e,
				),
			}
		}
		Ok(())
	}

	/// Feeds one channel's bridge confirmation. Returns false if the
	/// chain generation moved (abort the pass); errors are per-channel.
	async fn feed_channel_confirmation(
		&self,
		row: &ChannelStateRow,
		generation: u64,
	) -> anyhow::Result<bool> {
		// Everything fed derives from the server's own records: the
		// backing VTXO (reconstructing the bridge exactly as admission
		// did) and the real chain (the anchor block).
		let backing = VtxoId::from_str(row.backing_vtxo.as_deref().context("registered row without backing")?)
			.context("stored backing vtxo id")?;
		let vtxo = self.db.read(async |t| t.get_user_vtxo_by_id(backing).await).await
			.context("loading the backing vtxo")?;
		let redeem_hex = row.funding_redeem_script.as_deref()
			.context("registered row without a funding script")?;
		let redeem = ScriptBuf::from_hex(redeem_hex).context("stored funding script")?;
		let (funding_pk_1, funding_pk_2) = parse_funding_redeemscript(&redeem)
			.context("recorded funding script is not the canonical 2-of-2")?;
		let pinned_delta = u16::try_from(
			row.pinned_exit_delta.context("registered row without pinned delta")?,
		).context("pinned delta out of range")?;
		let bridge = ark::channel::bridge_tx(
			vtxo.vtxo.point(),
			vtxo.vtxo.amount(),
			funding_pk_1,
			funding_pk_2,
			pinned_delta,
		);
		let bridge_txid = bridge.compute_txid();
		anyhow::ensure!(
			row.funding_txid.as_deref() == Some(bridge_txid.to_string().as_str()),
			"reconstructed bridge {} != the recorded funding txid", bridge_txid,
		);

		// The anchor: the backing's on-chain ancestor, at its REAL
		// best-chain position — an unconfirmed (reorged-out) anchor just
		// waits.
		let anchor = vtxo.vtxo.chain_anchor();
		let anchor_ref = match bcd::tx_status(&self.bitcoind, anchor.txid).await? {
			TxStatus::Confirmed(block_ref) => block_ref,
			status => {
				tracing::warn!(
					"channels: channel {} anchor {} not confirmed ({:?}); feed deferred",
					row.channel_id, anchor.txid, status,
				);
				return Ok(true);
			},
		};

		// The persisted-before-fed synthetic position.
		let base_index = i32::from_be_bytes([
			0, bridge_txid.as_byte_array()[0], bridge_txid.as_byte_array()[1],
			bridge_txid.as_byte_array()[2],
		]);
		let channel_id = row.channel_id.clone();
		let anchor_hash_hex = anchor_ref.hash.to_string();
		let anchor_height = i32::try_from(anchor_ref.height).context("anchor height")?;
		let (height, tx_index) = self.db.write(async move |t| {
			t.get_or_allocate_channel_scid(
				&channel_id, &anchor_hash_hex, anchor_height, base_index,
			).await
		}).await?;

		// LDK panics on an SCID collision (real or alias) rather than
		// refusing it; assert the fatality away synchronously.
		let scid = ((height as u64) << 40) | ((tx_index as u64) << 16);
		for details in self.handles.channel_manager.list_channels() {
			let taken = details.short_channel_id.into_iter()
				.chain(details.outbound_scid_alias)
				.chain(details.inbound_scid_alias)
				.any(|other| other == scid);
			anyhow::ensure!(
				!taken || details.channel_id.0.as_hex().to_string() == row.channel_id,
				"synthetic SCID {} collides with channel {}", scid, details.channel_id,
			);
		}

		// The critical section: revalidation and BOTH component feeds
		// under the chain lock — the reorg path holds the same lock for
		// its whole withdrawal sequence, so the feed can neither ride a
		// header a reorg is withdrawing nor interleave between the
		// manager and the monitors. The generation re-check (inside the
		// lock) catches a reorg that ran while this pass waited.
		let _chain = self.chain_lock.lock().await;
		// The worklist is a snapshot: a block processed while this pass
		// waited may have walked the row terminal. Re-read the release
		// state under the lock before feeding anything.
		{
			let channel_id = row.channel_id.clone();
			let current = self.db
				.read(async move |t| t.get_channel_state(&channel_id).await)
				.await?;
			let still_due = current
				.map(|c| c.open_state == "registered")
				.unwrap_or(false);
			if !still_due {
				tracing::info!(
					"channels: channel {} left the release set under the feed; skipped",
					row.channel_id,
				);
				return Ok(true);
			}
		}
		if self.chain_generation.load(Ordering::SeqCst) != generation {
			tracing::info!(
				"channels: chain moved under the feed of channel {}; deferred",
				row.channel_id,
			);
			return Ok(false);
		}
		let canonical = self.bitcoind.get_block_hash(anchor_ref.height as u64).await
			.context("revalidating the anchor block")?;
		if canonical != anchor_ref.hash {
			tracing::info!(
				"channels: chain moved under the feed of channel {}; deferred",
				row.channel_id,
			);
			return Ok(false);
		}
		let header = self.bitcoind.get_block(&anchor_ref.hash).await
			.context("fetching the anchor block")?
			.header;

		// The feed: both components, at the anchor's real height. The
		// withheld-funding filter is NOT lifted — this direct call is the
		// one sanctioned confirmation; a later real confirmation of the
		// same bridge in some other block must stay invisible (re-feeding
		// a confirmed transaction under a new block is the ordering LDK
		// forbids).
		let txdata: Vec<(usize, &bitcoin::Transaction)> = vec![(tx_index as usize, &bridge)];
		self.handles.channel_manager
			.transactions_confirmed(&header, &txdata, anchor_ref.height as BlockHeight);
		self.handles.chain_monitor
			.transactions_confirmed(&header, &txdata, anchor_ref.height as BlockHeight);
		drop(_chain);

		// No durability barrier — deliberately: gating the mark on manager
		// persistence needs an ordering proof against the driver's encode
		// times, and every scheme for one was found wanting. Instead the
		// mark is a WITHIN-PROCESS latch only; boot clears every mark and
		// re-feeds all registered channels, which is safe because a
		// re-feed of the same confirmation under the same header is
		// idempotent, and a moved anchor is withdrawn by the catch-up's
		// stale-confirmation pass first.
		let channel_id = row.channel_id.clone();
		let marked = self.db
			.write(async move |t| t.mark_channel_confirmation_fed(&channel_id).await)
			.await?;
		if marked {
			tracing::info!(
				"channels: channel {} confirmation fed at height {} (scid {}x{}x0)",
				row.channel_id, anchor_ref.height, height, tx_index,
			);
		}
		Ok(true)
	}
}
