use bitcoin::{Amount, FeeRate, Transaction, Txid};

/// Returned by the bark API when creating a P2A CPFP transaction fails.
#[derive(Debug, thiserror::Error)]
pub enum CpfpError {
	#[error("Unable to create CPFP transaction: {0}")]
	CreateError(String),
	#[error("Unable to finalize CPFP transaction: {0}")]
	FinalizeError(String),
	#[error("You need more confirmations on your on-chain funds, {available} is available but {needed} is needed.")]
	InsufficientConfirmedFunds { needed: Amount, available: Amount },
	#[error("An internal error occurred while creating CPFP: {0}")]
	InternalError(String),
	#[error("Transaction has no fee anchor: {0}")]
	NoFeeAnchor(Txid),
	#[error("Unable to sign CPFP transaction: {0}")]
	SigningError(String),
	#[error("Unable to store CPFP transaction: {0}")]
	StoreError(String),
}

/// Indicates how fees should be handled by when creating a CPFP [Transaction].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MakeCpfpFees {
	/// Create a normal transaction with the given effective fee rate. If the new transaction spends
	/// a P2A (Pay-to-Anchor) output, then this represents the effective fee rate of the package as
	/// a whole, not just the child transaction.
	Effective(FeeRate),
	/// The intent is to replace a transaction already in the mempool so certain fee standards must
	/// be met.
	///
	/// See [BIP125](https://github.com/bitcoin/bips/blob/master/bip-0125.mediawiki#implementation-details)
	/// for more details.
	Rbf {
		/// The transaction ID of the currently broadcast P2A-spending child transaction. This may
		/// or may not belong to the current wallet.
		broadcast_txid: Option<Txid>,
		/// This is the effective fee rate of the transaction (including CPFP ancestors) and must
		/// be exceeded.
		min_effective_fee_rate: FeeRate,
		/// This is the sum of each unconfirmed ancestor's fee amount and the fee of the transaction
		/// being queried. To replace this transaction, you must add this amount to value of
		/// `mintxrelayfee` (typically 0.1 sat/vB) multiplied by the weight of the replacement
		/// transaction.
		current_package_fee: Amount,
	},
}

impl MakeCpfpFees {
	pub fn effective(&self) -> FeeRate {
		match self {
			MakeCpfpFees::Effective(fr) => *fr,
			MakeCpfpFees::Rbf { min_effective_fee_rate, .. } => *min_effective_fee_rate,
		}
	}

	pub fn broadcast_txid(&self) -> Option<Txid> {
		match self {
			MakeCpfpFees::Effective(..) => None,
			MakeCpfpFees::Rbf { broadcast_txid, .. } => *broadcast_txid,
		}
	}
}

/// Represents the result of creating a Child-Pays-For-Parent (CPFP) transaction.
pub struct MakeCpfpResult {
	/// The new child transaction which spends a specific parent transaction.
	pub tx: Transaction,
	/// The total fee paid for the CPFP transaction package, including the parents and child.
	pub package_fee: Amount,
	/// The fee rate for the package as a whole (both parents and the child).
	pub fee_rate: FeeRate,
}
