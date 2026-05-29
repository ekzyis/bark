use anyhow::Context;
use bdk_bitcoind_rpc::{Emitter, NO_EXPECTED_MEMPOOL_TXS};
use bitcoin::bip32;
use tracing::info;

use bitcoin_ext::rpc::BitcoinRpcClient;

use crate::bitcoind as bcd;
use crate::config::Config;
use crate::database::Db;
use crate::wallet::{PersistedWallet, WalletKind, read_mnemonic_from_datadir};

/// Catches the watchman wallet up to bitcoind tip. Fixes the 0.2.0 upgrade
/// gap where SyncManager can't bridge from the wallet's old checkpoint.
/// Blocks only.
pub async fn run(db: &Db, cfg: &Config) -> anyhow::Result<()> {
	let bitcoind = bcd::build_client(&cfg.bitcoind.url, cfg.bitcoind.auth())?;
	let bitcoind_sync = BitcoinRpcClient::new(&cfg.bitcoind.url, cfg.bitcoind.auth())
		.context("failed to create sync bitcoind client")?;

	let seed = read_mnemonic_from_datadir(&cfg.data_dir)?.to_seed("");
	let master_xpriv = bip32::Xpriv::new_master(cfg.network, &seed).unwrap();
	let deep_tip = bcd::deep_tip(&bitcoind).await
		.context("failed to query node for deep tip")?;

	let mut wallet = PersistedWallet::load_derive_from_master_xpriv(
		db.clone(), cfg.network, &master_xpriv, WalletKind::Watchman,
		deep_tip, cfg.min_trusted_confs,
	).await.context("error loading watchman wallet")?;

	let prev_tip = wallet.latest_checkpoint();
	info!("catching up watchman wallet from height {}", prev_tip.height());

	// NB start_height=0 so the Emitter never skips blocks after a deep reorg.
	tokio::task::block_in_place(|| -> anyhow::Result<()> {
		let mut emitter = Emitter::new(&bitcoind_sync, prev_tip, 0, NO_EXPECTED_MEMPOOL_TXS);
		while let Some(ev) = emitter.next_block()? {
			let height = ev.block_height();
			wallet.apply_block_connected_to(&ev.block, height, ev.connected_to())
				.with_context(|| format!(
					"failed applying block {} to watchman wallet", height,
				))?;
		}
		Ok(())
	})?;

	wallet.persist().await.context("persisting wallet after catchup")?;

	info!("watchman wallet caught up to height {}", wallet.latest_checkpoint().height());
	Ok(())
}
