pub mod error;
pub mod package;
pub mod states;

#[cfg(feature = "utoipa")]
use utoipa::ToSchema;

use crate::exit::states::{
	ExitAwaitingDeltaState, ExitProcessingState, ExitClaimInProgressState, ExitClaimableState,
	ExitClaimedState, ExitStartState, ExitTx, ExitVtxoAlreadySpentState, ExitCanceledState,
};
use crate::primitives::BlockRef;

/// A utility type to wrap ExitState children so they can be easily serialized. This also helps with
/// debugging a lot!
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ExitState {
	Start(ExitStartState),
	Processing(ExitProcessingState),
	AwaitingDelta(ExitAwaitingDeltaState),
	Claimable(ExitClaimableState),
	ClaimInProgress(ExitClaimInProgressState),
	Claimed(ExitClaimedState),
	VtxoAlreadySpent(ExitVtxoAlreadySpentState),
	Canceled(ExitCanceledState),
	ChannelBridge(ExitChannelBridgeState),
	ChannelCommitment(ExitChannelCommitmentState),
	ChannelSwept(ExitChannelSweptState),
	ChannelClaimed(ExitChannelClaimedState),
}

/// A channel exit's bridge state: broadcasting and confirming the bridge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub struct ExitChannelBridgeState {
	pub tip_height: u32,
	#[cfg_attr(feature = "utoipa", schema(value_type = String))]
	pub bridge_txid: bitcoin::Txid,
	pub confirmed: Option<BlockRef>,
}

/// One sweep of a channel exit's commitment state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub struct ChannelSweep {
	#[cfg_attr(feature = "utoipa", schema(value_type = String))]
	pub txid: bitcoin::Txid,
	pub kind: String,
	pub confirmed: Option<BlockRef>,
}

/// A channel exit's commitment state: confirming the commitment and
/// sweeping its outputs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub struct ExitChannelCommitmentState {
	pub tip_height: u32,
	#[cfg_attr(feature = "utoipa", schema(value_type = String))]
	pub commitment_txid: bitcoin::Txid,
	pub confirmed: Option<BlockRef>,
	pub sweeps: Vec<ChannelSweep>,
}

/// A channel exit with everything swept, awaiting finality depth.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub struct ExitChannelSweptState {
	pub tip_height: u32,
	#[cfg_attr(feature = "utoipa", schema(value_type = String))]
	pub commitment_txid: bitcoin::Txid,
	pub commitment_confirmed: BlockRef,
	pub sweeps: Vec<ChannelSweep>,
}

/// A completed channel exit: everything finality-deep.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub struct ExitChannelClaimedState {
	pub tip_height: u32,
	#[cfg_attr(feature = "utoipa", schema(value_type = String))]
	pub commitment_txid: bitcoin::Txid,
	pub commitment_confirmed: BlockRef,
	pub sweeps: Vec<ChannelSweep>,
	/// The total value the sweeps delivered, in sat.
	pub claimed_sat: u64,
}

impl From<bark::exit::ExitState> for ExitState {
	fn from(v: bark::exit::ExitState) -> Self {
		match v {
			bark::exit::ExitState::Start(s) => ExitState::Start(ExitStartState {
				tip_height: s.tip_height,
			}),
			bark::exit::ExitState::Processing(s) => ExitState::Processing(ExitProcessingState {
				tip_height: s.tip_height,
				transactions: s.transactions.into_iter().map(|t| ExitTx { txid: t.txid, status: t.status.into() }).collect(),
			}),
			bark::exit::ExitState::AwaitingDelta(s) => ExitState::AwaitingDelta(ExitAwaitingDeltaState {
				tip_height: s.tip_height,
				confirmed_block: s.confirmed_block.into(),
				claimable_height: s.claimable_height,
			}),
			bark::exit::ExitState::Claimable(s) => ExitState::Claimable(ExitClaimableState {
				tip_height: s.tip_height,
				claimable_since: s.claimable_since.into(),
				last_scanned_block: s.last_scanned_block.map(Into::into),
			}),
			bark::exit::ExitState::ClaimInProgress(s) => ExitState::ClaimInProgress(ExitClaimInProgressState {
				tip_height: s.tip_height,
				claimable_since: s.claimable_since.into(),
				claim_txid: s.claim_txid,
			}),
			bark::exit::ExitState::Claimed(s) => ExitState::Claimed(ExitClaimedState {
				tip_height: s.tip_height,
				txid: s.txid,
				block: s.block.into(),
			}),
			bark::exit::ExitState::VtxoAlreadySpent(s) => ExitState::VtxoAlreadySpent(
				ExitVtxoAlreadySpentState { tip_height: s.tip_height },
			),
			bark::exit::ExitState::Canceled(s) => ExitState::Canceled(
				ExitCanceledState { tip_height: s.tip_height },
			),
			bark::exit::ExitState::ChannelBridge(s) => ExitState::ChannelBridge(
				ExitChannelBridgeState {
					tip_height: s.tip_height,
					bridge_txid: s.bridge_txid,
					confirmed: s.confirmed.map(Into::into),
				},
			),
			bark::exit::ExitState::ChannelCommitment(s) => ExitState::ChannelCommitment(
				ExitChannelCommitmentState {
					tip_height: s.tip_height,
					commitment_txid: s.commitment_txid,
					confirmed: s.confirmed.map(Into::into),
					sweeps: s.sweeps.into_iter().map(channel_sweep).collect(),
				},
			),
			bark::exit::ExitState::ChannelSwept(s) => ExitState::ChannelSwept(
				ExitChannelSweptState {
					tip_height: s.tip_height,
					commitment_txid: s.commitment_txid,
					commitment_confirmed: s.commitment_confirmed.into(),
					sweeps: s.sweeps.into_iter().map(channel_sweep).collect(),
				},
			),
			bark::exit::ExitState::ChannelClaimed(s) => ExitState::ChannelClaimed(
				ExitChannelClaimedState {
					tip_height: s.tip_height,
					commitment_txid: s.commitment.0,
					commitment_confirmed: s.commitment.1.into(),
					claimed_sat: s.claimed_sat,
					sweeps: s.sweeps.into_iter()
						.map(|(txid, block)| ChannelSweep {
							txid,
							kind: "confirmed".to_owned(),
							confirmed: Some(block.into()),
						})
						.collect(),
				},
			),
		}
	}
}

fn channel_sweep(sweep: bark::exit::ChannelSweepEntry) -> ChannelSweep {
	ChannelSweep {
		txid: sweep.txid,
		kind: match sweep.kind {
			bark::exit::ChannelSweepKind::ToLocal => "to-local".to_owned(),
			bark::exit::ChannelSweepKind::StaticPayment => "static-payment".to_owned(),
			bark::exit::ChannelSweepKind::Justice => "justice".to_owned(),
		},
		confirmed: sweep.confirmed.map(Into::into),
	}
}

/// A flat, data-free discriminator for [ExitState]. The serde representation matches
/// [ExitState]'s `type` tag (kebab-case).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
#[serde(rename_all = "kebab-case")]
pub enum ExitStateKind {
	Start,
	Processing,
	AwaitingDelta,
	Claimable,
	ClaimInProgress,
	Claimed,
	VtxoAlreadySpent,
	Canceled,
	ChannelBridge,
	ChannelCommitment,
	ChannelSwept,
	ChannelClaimed,
}

impl From<bark::exit::ExitStateKind> for ExitStateKind {
	fn from(v: bark::exit::ExitStateKind) -> Self {
		match v {
			bark::exit::ExitStateKind::Start => ExitStateKind::Start,
			bark::exit::ExitStateKind::Processing => ExitStateKind::Processing,
			bark::exit::ExitStateKind::AwaitingDelta => ExitStateKind::AwaitingDelta,
			bark::exit::ExitStateKind::Claimable => ExitStateKind::Claimable,
			bark::exit::ExitStateKind::ClaimInProgress => ExitStateKind::ClaimInProgress,
			bark::exit::ExitStateKind::Claimed => ExitStateKind::Claimed,
			bark::exit::ExitStateKind::VtxoAlreadySpent => ExitStateKind::VtxoAlreadySpent,
			bark::exit::ExitStateKind::Canceled => ExitStateKind::Canceled,
			bark::exit::ExitStateKind::ChannelBridge => ExitStateKind::ChannelBridge,
			bark::exit::ExitStateKind::ChannelCommitment => ExitStateKind::ChannelCommitment,
			bark::exit::ExitStateKind::ChannelSwept => ExitStateKind::ChannelSwept,
			bark::exit::ExitStateKind::ChannelClaimed => ExitStateKind::ChannelClaimed,
		}
	}
}

impl std::fmt::Display for ExitStateKind {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		let s = match self {
			ExitStateKind::Start => "start",
			ExitStateKind::Processing => "processing",
			ExitStateKind::AwaitingDelta => "awaiting-delta",
			ExitStateKind::Claimable => "claimable",
			ExitStateKind::ClaimInProgress => "claim-in-progress",
			ExitStateKind::Claimed => "claimed",
			ExitStateKind::VtxoAlreadySpent => "vtxo-already-spent",
			ExitStateKind::Canceled => "canceled",
			ExitStateKind::ChannelBridge => "channel-bridge",
			ExitStateKind::ChannelCommitment => "channel-commitment",
			ExitStateKind::ChannelSwept => "channel-swept",
			ExitStateKind::ChannelClaimed => "channel-claimed",
		};
		f.write_str(s)
	}
}
