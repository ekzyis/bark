use bitcoin::{Amount, FeeRate};
#[cfg(feature = "utoipa")]
use utoipa::ToSchema;

use crate::exit::states::ExitTxOrigin;
use crate::primitives::TransactionInfo;

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub struct ExitTransactionPackage {
	/// The actual unilateral exit transaction containing an anchor output and a spendable amount
	pub exit: TransactionInfo,
	/// The child transaction used to spend, and thus confirm, the exit anchor output
	pub child: Option<ChildTransactionInfo>,
}

impl From<bark::exit::ExitTransactionPackage> for ExitTransactionPackage {
	fn from(v: bark::exit::ExitTransactionPackage) -> Self {
		ExitTransactionPackage {
			exit: v.exit.into(),
			child: v.child.map(|x| x.into()),
		}
	}
}

/// Represents a child transaction for an exit transaction package with information about the origin
/// of the transaction
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub struct ChildTransactionInfo {
	pub info: TransactionInfo,
	pub origin: ExitTxOrigin,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub fee_info: Option<FeeInfo>,
}

impl From<bark::exit::ChildTransactionInfo> for ChildTransactionInfo {
	fn from(v: bark::exit::ChildTransactionInfo) -> Self {
		ChildTransactionInfo {
			info: v.info.into(),
			origin: v.origin.into(),
			fee_info: v.fee_info.map(|x| x.into()),
		}
	}
}

/// Contains the data required to bump the fee for a given transaction (including ancestors).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub struct FeeInfo {
	/// This is the effective fee rate of the transaction (including CPFP ancestors).
	#[serde(rename = "fee_rate_kwu")]
	#[cfg_attr(feature = "utoipa", schema(value_type = u64))]
	pub fee_rate: FeeRate,
	/// This is the sum of each unconfirmed ancestor's fee amount and the fee of the transaction
	/// being queried. To replace this transaction, you must add this amount to value of
	/// `mintxrelayfee` (typically 0.1 sat/vB) multiplied by the weight of the replacement
	/// transaction.
	#[serde(rename = "total_fee_sat", with = "bitcoin::amount::serde::as_sat")]
	#[cfg_attr(feature = "utoipa", schema(value_type = u64))]
	pub total_fee: Amount,
}

impl From<bark::exit::FeeInfo> for FeeInfo {
	fn from(v: bark::exit::FeeInfo) -> Self {
		FeeInfo {
			fee_rate: v.fee_rate,
			total_fee: v.total_fee,
		}
	}
}