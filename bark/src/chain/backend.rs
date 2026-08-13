

//! The interface every chain backend implements.
//!
//! [ChainSource](crate::chain::ChainSource) is a thin, caching wrapper around a
//! [ChainBackend]. Everything that actually talks to the network lives behind
//! this trait, so a third party can plug in their own backend (an electrum
//! server, a private indexer, a mock for tests) without bark having to know
//! about it.

use bitcoin::{Block, BlockHash, Network, OutPoint, Transaction, Txid};

use bitcoin_ext::{BlockHeight, BlockRef, TxStatus};

use crate::chain::{BroadcastError, FeeRates, MempoolAncestorInfo, TxsSpendingInputsResult};

#[cfg(feature = "onchain-bdk")]
use bdk_wallet::Wallet as BdkWallet;

/// A source of blockchain data and a sink for transaction broadcasts.
///
/// The methods here are deliberately concrete (no generics) so the trait is
/// dyn-compatible: [ChainSource](crate::chain::ChainSource) holds an
/// `Arc<dyn ChainBackend>` and offers the more ergonomic generic signatures on
/// top.
///
/// Implementors only have to care about transport. Policy (caching, fee
/// fallbacks, which transactions are worth re-fetching) stays in bark.
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
pub trait ChainBackend: Send + Sync + 'static {
	/// Verifies that the backend serves the network the wallet expects.
	///
	/// Called once when the [ChainSource](crate::chain::ChainSource) is
	/// constructed, before any other method, so that a misconfigured URL fails
	/// loudly instead of silently handing out data for the wrong chain.
	async fn check_network(&self, expected: Network) -> anyhow::Result<()>;

	/// Verifies that the backend is recent enough to support everything bark
	/// needs from it.
	///
	/// Backends without a meaningful version requirement can keep the default
	/// no-op. The error message is surfaced to the user, so it should say what
	/// to upgrade and why.
	async fn require_version(&self) -> anyhow::Result<()> {
		Ok(())
	}

	/// The height of the current best block.
	async fn tip(&self) -> anyhow::Result<BlockHeight>;

	/// The block at the given height on the backend's best chain.
	async fn block_ref(&self, height: BlockHeight) -> anyhow::Result<BlockRef>;

	/// The full block, or `None` if the backend doesn't know it.
	async fn block(&self, hash: BlockHash) -> anyhow::Result<Option<Block>>;

	/// The transaction, or `None` if the backend doesn't know it.
	async fn get_tx(&self, txid: &Txid) -> anyhow::Result<Option<Transaction>>;

	/// Whether the tx is confirmed, in the mempool, or unknown.
	async fn tx_status(&self, txid: Txid) -> anyhow::Result<TxStatus>;

	/// Fee and weight of the tx together with all its unconfirmed ancestors,
	/// which is what a CPFP child has to pay for.
	///
	/// Errors if the tx is not in the mempool.
	async fn mempool_ancestor_info(&self, txid: Txid) -> anyhow::Result<MempoolAncestorInfo>;

	/// For each outpoint, the tx that spends it, confirmed or in the mempool.
	///
	/// `block_scan_start` is a hint for backends that have to scan blocks
	/// themselves rather than query an index; it is the lowest height at which
	/// a spend can possibly be found.
	async fn txs_spending_inputs(
		&self,
		outpoints: &[OutPoint],
		block_scan_start: BlockHeight,
	) -> anyhow::Result<TxsSpendingInputsResult>;

	/// Broadcasts a single transaction.
	///
	/// A transaction that is already mined or already in the mempool must be
	/// reported as success: broadcasts are retried freely.
	async fn broadcast_tx(&self, tx: &Transaction) -> anyhow::Result<()>;

	/// Broadcasts a package of transactions, parents before children.
	async fn broadcast_package(&self, txs: &[&Transaction]) -> Result<(), BroadcastError>;

	/// Current fee estimates for the fast, regular and slow confirmation
	/// targets. [ChainSource](crate::chain::ChainSource) caches the result and
	/// applies the user's fallback fee if this fails.
	async fn fee_rates(&self) -> anyhow::Result<FeeRates>;

	/// Brings the given BDK wallet up to date with the chain.
	///
	/// The backend owns the transport strategy here (streaming blocks from a
	/// node versus asking an indexer for the wallet's scripts), while the
	/// wallet keeps ownership of persistence and of the policy decisions
	/// exposed by [BdkSyncTarget].
	#[cfg(feature = "onchain-bdk")]
	async fn sync_bdk_wallet(&self, wallet: &mut dyn BdkSyncTarget) -> anyhow::Result<()> {
		let _ = wallet;
		bail!("this chain backend does not support syncing a BDK wallet");
	}

	/// Recovers the full history of a BDK wallet that has no local state yet.
	///
	/// `start_height` is the height the wallet is known not to have existed
	/// before. Backends that can't start a scan at a given height ignore it.
	#[cfg(feature = "onchain-bdk")]
	async fn scan_bdk_wallet(
		&self,
		wallet: &mut dyn BdkSyncTarget,
		start_height: Option<BlockHeight>,
	) -> anyhow::Result<()> {
		let _ = (wallet, start_height);
		bail!("this chain backend does not support scanning a BDK wallet");
	}
}

/// The BDK wallet a backend syncs into, plus the wallet-side policy the backend
/// has to respect while doing so.
///
/// This is the seam between transport and policy: a backend decides *how* to
/// obtain chain data, this trait decides *what* is worth obtaining and when the
/// result hits storage.
#[cfg(feature = "onchain-bdk")]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
pub trait BdkSyncTarget: Send {
	/// The wallet to apply chain data to.
	fn bdk_wallet(&mut self) -> &mut BdkWallet;

	/// Flushes everything staged in the wallet so far to storage.
	///
	/// Backends that sync incrementally should call this periodically so that a
	/// long scan doesn't lose all its progress when it's interrupted.
	async fn persist(&mut self) -> anyhow::Result<()>;

	/// The lowest block height whose transactions still need refreshing.
	///
	/// Transactions confirmed below this height are deep enough that their
	/// status won't change, so backends may skip re-fetching them.
	fn refresh_from_height(&self) -> BlockHeight;

	/// Whether a locally-known unconfirmed tx may be dropped now that the
	/// backend reports it missing from the mempool.
	///
	/// A backend must not evict a tx for which this returns false, even if its
	/// mempool view says the tx is gone.
	fn may_evict(&self, txid: Txid) -> bool;
}
