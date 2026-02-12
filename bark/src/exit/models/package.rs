use bdk_esplora::esplora_client::Amount;
use bitcoin::{FeeRate, Transaction, Txid};

use crate::exit::models::states::ExitTxOrigin;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExitTransactionPackage {
	/// The actual unilateral exit transaction containing an anchor output and a spendable amount
	pub exit: TransactionInfo,
	/// The child transaction used to spend, and thus confirm, the exit anchor output
	pub child: Option<ChildTransactionInfo>,
}

/// An information struct used to pair the ID of a transaction with the full transaction for ease
/// of use and readability for the user
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionInfo {
	pub txid: Txid,
	pub tx: Transaction,
}

/// Represents a child transaction for an exit transaction package with information about the origin
/// of the transaction
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChildTransactionInfo {
	pub info: TransactionInfo,
	pub origin: ExitTxOrigin,
	pub fee_info: Option<FeeInfo>,
}

/// Contains the data required to bump the fee for a given transaction (including ancestors).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct FeeInfo {
	/// This is the effective fee rate of the transaction (including CPFP ancestors).
	#[serde(rename = "fee_rate_kwu")]
	pub fee_rate: FeeRate,
	/// This is the sum of each unconfirmed ancestor's fee amount and the fee of the transaction
	/// being queried. To replace this transaction, you must add this amount to value of
	/// `mintxrelayfee` (typically 0.1 sat/vB) multiplied by the weight of the replacement
	/// transaction.
	#[serde(rename = "total_fee_sat", with = "bitcoin::amount::serde::as_sat")]
	pub total_fee: Amount,
}
