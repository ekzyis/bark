use bitcoin::{Transaction, Txid};

use ark::VtxoId;

#[cfg(feature = "utoipa")]
use utoipa::ToSchema;

use crate::exit::package::FeeInfo;
use crate::primitives::TransactionInfo;

/// How much of a [PresignedExit]'s remaining broadcast work could be funded and signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub enum PresignedExitStatus {
	/// Every package has a signed child (or nothing is left to broadcast).
	FullySigned,
	/// Confirmed funds ran out mid-chain; only a leading run of packages is signed.
	PartiallySigned,
	/// No package could be funded.
	Unsigned,
}

impl From<bark::exit::PresignedExitStatus> for PresignedExitStatus {
	fn from(v: bark::exit::PresignedExitStatus) -> Self {
		match v {
			bark::exit::PresignedExitStatus::FullySigned => PresignedExitStatus::FullySigned,
			bark::exit::PresignedExitStatus::PartiallySigned => PresignedExitStatus::PartiallySigned,
			bark::exit::PresignedExitStatus::Unsigned => PresignedExitStatus::Unsigned,
		}
	}
}

/// An `(exit, child)` transaction package of a presigned exit, to be broadcast as one unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub struct PresignedExitPackage {
	/// The zero-fee exit transaction.
	pub exit: TransactionInfo,
	/// The signed CPFP child paying for `exit`; absent when confirmed funds ran out.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub child: Option<PresignedExitChildInfo>,
}

impl From<bark::exit::PresignedExitPackage> for PresignedExitPackage {
	fn from(v: bark::exit::PresignedExitPackage) -> Self {
		PresignedExitPackage {
			exit: v.exit.into(),
			child: v.child.map(Into::into),
		}
	}
}

/// A signed CPFP child transaction and the fee it commits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub struct PresignedExitChildInfo {
	#[cfg_attr(feature = "utoipa", schema(value_type = String))]
	pub txid: Txid,
	#[serde(with = "bitcoin::consensus::serde::With::<bitcoin::consensus::serde::Hex>")]
	#[cfg_attr(feature = "utoipa", schema(value_type = String))]
	pub tx: Transaction,
	/// The exit transaction is zero-fee, so this is the fee of the whole package.
	pub fee_info: FeeInfo,
}

impl From<bark::exit::PresignedExitChildInfo> for PresignedExitChildInfo {
	fn from(v: bark::exit::PresignedExitChildInfo) -> Self {
		PresignedExitChildInfo {
			txid: v.txid,
			tx: v.tx,
			fee_info: v.fee_info.into(),
		}
	}
}

/// The presigned broadcast work for one VTXO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub struct PresignedExit {
	#[cfg_attr(feature = "utoipa", schema(value_type = String))]
	pub vtxo_id: VtxoId,
	pub status: PresignedExitStatus,
	/// The packages still needing broadcast, in order. Omits transactions already confirmed and
	/// those listed under an earlier exit in the same result (shared ancestry).
	pub transactions: Vec<PresignedExitPackage>,
	/// Total fee committed by this exit's children, over the combined weight of its packages.
	/// Present exactly when `status` is `fully-signed`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub fee_info: Option<FeeInfo>,
}

impl From<bark::exit::PresignedExit> for PresignedExit {
	fn from(v: bark::exit::PresignedExit) -> Self {
		PresignedExit {
			vtxo_id: v.vtxo_id,
			status: v.status.into(),
			transactions: v.transactions.into_iter().map(Into::into).collect(),
			fee_info: v.fee_info.map(Into::into),
		}
	}
}

/// Presigned emergency-exit chains for a set of VTXOs, in requested order.
///
/// The children form one serial chain across the whole result, so packages must be broadcast in
/// order and each child must confirm before the next package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub struct PresignedExits {
	/// One entry per requested VTXO, in request order.
	pub exits: Vec<PresignedExit>,
}

impl From<bark::exit::PresignedExits> for PresignedExits {
	fn from(v: bark::exit::PresignedExits) -> Self {
		PresignedExits {
			exits: v.exits.into_iter().map(Into::into).collect(),
		}
	}
}
