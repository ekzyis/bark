use bitcoin::{Amount, FeeRate};
#[cfg(feature = "utoipa")]
use utoipa::ToSchema;

use ark::VtxoId;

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
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub fee_info: Option<FeeInfo>,
	pub origin: ExitTxOrigin,
}

impl From<bark::exit::ChildTransactionInfo> for ChildTransactionInfo {
	fn from(v: bark::exit::ChildTransactionInfo) -> Self {
		ChildTransactionInfo {
			info: v.info.into(),
			fee_info: v.fee_info.map(Into::into),
			origin: v.origin.into(),
		}
	}
}

/// Contains the data required to bump the fee for a given transaction (including ancestors).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub struct FeeInfo {
	/// The effective fee rate of the transaction (including unconfirmed CPFP ancestors), in
	/// sats per kvB. `kvb` matches the unit used elsewhere in `bark-json`
	/// (e.g. `offboard_feerate_sat_per_kvb`).
	#[serde(rename = "fee_rate_sat_per_kvb", with = "crate::serde_utils::fee_rate_sat_per_kvb")]
	#[cfg_attr(feature = "utoipa", schema(value_type = u64))]
	pub fee_rate: FeeRate,
	/// Sum of the transaction's own fee plus the fee of each of its unconfirmed ancestors.
	#[serde(rename = "total_fee_sat", with = "bitcoin::amount::serde::as_sat")]
	#[cfg_attr(feature = "utoipa", schema(value_type = u64))]
	pub total_fee: Amount,
}

impl From<bark::exit::FeeInfo> for FeeInfo {
	fn from(v: bark::exit::FeeInfo) -> Self {
		FeeInfo { fee_rate: v.fee_rate, total_fee: v.total_fee }
	}
}

/// Constraints a CPFP replacement transaction must satisfy to evict an existing one via
/// RBF. Returned alongside a [RemainingExitTransactions] when the wallet's existing CPFP
/// child for the next exit transaction is already in the mempool and the caller would
/// like to replace it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub struct RbfRequirement {
	/// The effective fee rate of the existing package. A replacement must exceed this.
	#[serde(rename = "min_fee_rate_sat_per_kvb", with = "crate::serde_utils::fee_rate_sat_per_kvb")]
	#[cfg_attr(feature = "utoipa", schema(value_type = u64))]
	pub min_fee_rate: FeeRate,
	/// The total fee paid by the existing package, in sats. A replacement must pay
	/// strictly more.
	#[serde(rename = "current_package_fee_sat", with = "bitcoin::amount::serde::as_sat")]
	#[cfg_attr(feature = "utoipa", schema(value_type = u64))]
	pub current_package_fee: Amount,
}

impl From<bark::exit::RbfRequirement> for RbfRequirement {
	fn from(v: bark::exit::RbfRequirement) -> Self {
		RbfRequirement {
			min_fee_rate: v.min_fee_rate,
			current_package_fee: v.current_package_fee,
		}
	}
}

/// The list of exit transactions that still need to be confirmed on-chain for a single
/// VTXO before the user can claim it. Returned by the `/exits/remaining*` endpoints.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub struct RemainingExitTransactions {
	/// The ID of the VTXO being exited.
	#[cfg_attr(feature = "utoipa", schema(value_type = String))]
	pub vtxo_id: VtxoId,
	/// Each transaction in this list needs a TRUC child that spends its anchor output,
	/// broadcast in order. Empty if the exit chain is fully confirmed (or hasn't reached
	/// the broadcast phase yet).
	pub transactions: Vec<TransactionInfo>,
	/// If set, an existing CPFP child for the first transaction in `transactions` is
	/// already in the mempool; a replacement must satisfy these constraints to evict it
	/// via RBF.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub rbf_requirement: Option<RbfRequirement>,
}

impl From<bark::exit::RemainingExitTransactions> for RemainingExitTransactions {
	fn from(v: bark::exit::RemainingExitTransactions) -> Self {
		RemainingExitTransactions {
			vtxo_id: v.vtxo_id,
			transactions: v.transactions.into_iter().map(Into::into).collect(),
			rbf_requirement: v.rbf_requirement.map(Into::into),
		}
	}
}
