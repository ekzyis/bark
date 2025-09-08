
//! On-chain wallet integration interfaces.
//!
//! This module defines the traits and types that an external on-chain wallet must
//! implement to be used by the library. The goal is to let integrators plug in
//! their own wallet implementation, so features like boarding (moving funds on-chain
//! into Ark) and unilateral exit (claiming VTXOs on-chain without server cooperation)
//! are supported.
//!
//! Key concepts exposed here:
//! - Utxo/LocalUtxo/SpendableExit: lightweight types representing wallet UTXOs and
//!   spendable exit outputs.
//! - SignPsbt/PreparePsbt: funding and signing interfaces for building transactions.
//! - GetBalance/GetWalletTx/GetSpendingTx: read-access to wallet state for balance
//!   and tx lookups required by exit flows.
//! - MakeCpfp: CPFP construction interfaces used to bump fees of pinned/slow exits.
//! - ExitUnilaterally: a convenience trait bound that aggregates the required
//!   capabilities a wallet must provide to support unilateral exit end-to-end.
//!
//! A reference implementation based on BDK is available behind the `onchain_bdk`
//! cargo feature. Enable it to use the provided `OnchainWallet` adapter.

mod chain;
#[cfg(feature = "onchain_bdk")]
mod bdk;

pub use bitcoin_ext::cpfp::{CpfpError, MakeCpfpFees};
pub use crate::onchain::chain::{ChainSource, ChainSourceClient, FeeRates};

/// BDK-backed on-chain wallet adapter and PSBT utilities.
///
/// Available only when the `onchain_bdk` feature is enabled.
#[cfg(feature = "onchain_bdk")]
pub use crate::onchain::bdk::{OnchainWallet, TxBuilderExt};

use std::sync::Arc;

use bitcoin::{
	Address, Amount, FeeRate, OutPoint, Psbt, Transaction, Txid
};

use ark::Vtxo;
use bitcoin_ext::{BlockHeight, BlockRef};

/// Represents an on-chain UTXO known to the wallet.
///
/// This can be either:
/// - `Local`: a standard wallet UTXO
/// - `Exit`: a spendable exit output produced by the Ark exit mechanism
#[derive(Debug, Clone)]
pub enum Utxo {
	Local(LocalUtxo),
	Exit(SpendableExit),
}

/// A standard wallet UTXO owned by the local wallet implementation.
#[derive(Debug, Clone)]
pub struct LocalUtxo {
	/// The outpoint referencing the UTXO.
	pub outpoint: OutPoint,
	/// The amount contained in the UTXO.
	pub amount: Amount,
	/// Optional confirmation height; `None` if unconfirmed.
	pub confirmation_height: Option<BlockHeight>,
}

/// A spendable exit artifact representing an on-chain claim to a VTXO.
///
/// When exiting unilaterally, the wallet may end up with on-chain outputs that
/// correspond to previously-held VTXOs. These can be treated like UTXOs for
/// further spending and fee bumping (e.g., via CPFP).
#[derive(Debug, Clone)]
pub struct SpendableExit {
	/// The VTXO being exited.
	pub vtxo: Vtxo,
	/// The block height associated with the exit’s validity window.
	pub height: BlockHeight,
}

/// Ability to finalize a PSBT into a fully signed transaction.
///
/// Wallets should apply all necessary signatures and finalize inputs according
/// to their internal key management and policies.
pub trait SignPsbt {
	/// Consume a PSBT and return a fully signed and finalized transaction.
	fn finish_tx(&mut self, psbt: Psbt) -> anyhow::Result<Transaction>;
}

/// Ability to query the wallet’s total balance.
///
/// This is used by higher-level flows to decide when on-chain funds are available
/// for boarding or fee bumping, and to present balance information to users.
pub trait GetBalance {
	/// Get the total balance of the wallet.
	fn get_balance(&self) -> Amount;
}

/// Ability to look up transactions known to the wallet.
///
/// Implementations should return wallet-related transactions and, when possible,
/// the block information those transactions confirmed in.
pub trait GetWalletTx {
	/// Retrieve the full wallet transaction for the given txid if any.
	fn get_wallet_tx(&self, txid: Txid) -> Option<Arc<Transaction>>;

	/// Retrieve the information about the block, if any, a given wallet transaction was confirmed
	/// in.
	fn get_wallet_tx_confirmed_block(&self, txid: Txid) -> anyhow::Result<Option<BlockRef>>;
}

/// Ability to construct funded PSBTs for specific destinations or to drain the wallet.
///
/// These methods are used to build transactions for boarding, exits, and fee bumping.
pub trait PreparePsbt {
	/// Prepare a funded tx sending to the given destinations.
	fn prepare_tx<T: IntoIterator<Item = (Address, Amount)>>(
		&mut self,
		destinations: T,
		fee_rate: FeeRate,
	) -> anyhow::Result<Psbt>;

	/// Prepare a funded tx sending all wallet funds to the given destination.
	fn prepare_drain_tx(
		&mut self,
		destination: Address,
		fee_rate: FeeRate,
	) -> anyhow::Result<Psbt>;
}

/// Ability to find wallet-local spends of a specific outpoint.
///
/// This helps identify if an exit or parent has already been spent by the wallet,
/// which is relevant when coordinating CPFP or preventing double-spend attempts.
pub trait GetSpendingTx {
	/// This should search the wallet and look for any transaction that spends the given outpoint.
	/// The intent of the function is to only look at spends which happen in the wallet itself.
	fn get_spending_tx(&self, outpoint: OutPoint) -> Option<Arc<Transaction>>;
}

/// Ability to create and persist CPFP transactions to accelerate confirmation.
///
/// Implementations should construct a child transaction that spends a wallet-owned
/// output (typically one created alongside the parent) in order to pay additional
/// fees on behalf of a slow-confirming parent transaction.
pub trait MakeCpfp {
	fn make_signed_p2a_cpfp(
		&mut self,
		tx: &Transaction,
		fees: MakeCpfpFees,
	) -> Result<Transaction, CpfpError>;

	/// Persist the signed CPFP transaction to the wallet’s storage or mempool
	/// broadcast queue so it can be rebroadcast or tracked as needed.
	fn store_signed_p2a_cpfp(&mut self, tx: &Transaction) -> anyhow::Result<(), CpfpError>;
}

/// Trait alias for wallets that support unilateral exit end-to-end.
///
/// Any wallet type implementing these component traits automatically implements
/// `ExitUnilaterally`. The trait requires Send + Sync because exit flows may be
/// executed from async tasks and across threads.
///
/// Required capabilities:
/// - [GetBalance]: to evaluate available funds
/// - [GetWalletTx]: to query related transactions and their confirmations
/// - [MakeCpfp]: to accelerate slow/pinned exits
/// - [SignPsbt]: to finalize transactions
/// - [GetSpendingTx]: to detect local spends relevant to exit coordination
pub trait ExitUnilaterally:
	GetBalance +
	GetWalletTx +
	MakeCpfp +
	SignPsbt +
	GetSpendingTx +
	Send + Sync + {}

impl <W: GetBalance +
	GetWalletTx +
	MakeCpfp +
	SignPsbt +
	GetSpendingTx +
	Send + Sync> ExitUnilaterally for W {}
