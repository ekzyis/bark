use std::fmt;
use std::str::FromStr;
use bitcoin::consensus::deserialize;
use bitcoin::secp256k1::SecretKey;
use bitcoin::Transaction;
use chrono::{DateTime, Local};
use postgres_types::{FromSql, ToSql};
use tokio_postgres::Row;
use ark::ProtocolEncoding;
use ark::rounds::RoundId;
use ark::tree::signed::SignedVtxoTreeSpec;
use bitcoin_ext::BlockHeight;

/// The trigger of a round.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSql, FromSql, PartialEq, Eq)]
#[postgres(name = "round_trigger")]
pub enum RoundTrigger {
	#[postgres(name = "boot")]
	Boot,
	#[postgres(name = "rpc")]
	Rpc,
	#[postgres(name = "interval")]
	Interval,
}

impl fmt::Display for RoundTrigger {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			RoundTrigger::Boot => f.write_str("boot"),
			RoundTrigger::Rpc => f.write_str("rpc"),
			RoundTrigger::Interval => f.write_str("interval"),
		}
	}
}

/// The status of a round.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSql, FromSql, PartialEq, Eq)]
#[postgres(name = "round_status")]
pub enum RoundStatus {
	#[postgres(name = "initiated")]
	Initiated,
	#[postgres(name = "collecting-payments")]
	CollectingPayments,
	#[postgres(name = "signing-vtxo-tree")]
	SigningVtxoTree,
	#[postgres(name = "signing-forfeits")]
	SigningForfeits,
	#[postgres(name = "finished-empty")]
	FinishedEmpty,
	#[postgres(name = "finished-abandoned")]
	FinishedAbandoned,
	#[postgres(name = "finished-success")]
	FinishedSuccess,
	#[postgres(name = "finished-error")]
	FinishedError,
}

impl RoundStatus {
	pub fn is_final(&self) -> bool {
		match self {
			RoundStatus::Initiated => false,
			RoundStatus::CollectingPayments => false,
			RoundStatus::SigningVtxoTree => false,
			RoundStatus::SigningForfeits => false,
			RoundStatus::FinishedEmpty => true,
			RoundStatus::FinishedAbandoned => true,
			RoundStatus::FinishedSuccess => true,
			RoundStatus::FinishedError => true,
		}
	}
}

impl fmt::Display for RoundStatus {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			RoundStatus::Initiated => f.write_str("initiated"),
			RoundStatus::CollectingPayments => f.write_str("collecting-payments"),
			RoundStatus::SigningVtxoTree => f.write_str("signing-vtx-tree"),
			RoundStatus::SigningForfeits => f.write_str("signing-forfeits"),
			RoundStatus::FinishedEmpty => f.write_str("finished-empty"),
			RoundStatus::FinishedAbandoned => f.write_str("finished-abandoned"),
			RoundStatus::FinishedSuccess => f.write_str("finished-success"),
			RoundStatus::FinishedError => f.write_str("finished-error"),
		}
	}
}

#[derive(Debug, Clone)]
pub struct StoredRoundLifecycle {
	pub round_lifecycle_id: i64,
	pub triggered_by: RoundTrigger,
	pub status: RoundStatus,
	pub attempt: u32,
	pub created_at: DateTime<Local>,
	pub updated_at: DateTime<Local>,
}

impl TryFrom<Row> for StoredRoundLifecycle {
	type Error = anyhow::Error;

	fn try_from(value: Row) -> Result<Self, Self::Error> {
		Ok(Self {
			round_lifecycle_id: value.get("round_lifecycle_id"),
			triggered_by: value.get("triggered_by"),
			status: value.get("status"),
			attempt: value.get::<_, i32>("attempt") as u32,
			created_at: value.get("created_at"),
			updated_at: value.get("updated_at"),
		})
	}
}

#[derive(Debug, Clone)]
pub struct StoredRound {
	pub id: RoundId,
	pub tx: Transaction,
	pub round_lifecycle_id: i64,
	pub signed_tree: SignedVtxoTreeSpec,
	pub nb_input_vtxos: usize,
	pub connector_key: SecretKey,
	pub expiry_height: BlockHeight,
}

impl TryFrom<Row> for StoredRound {
	type Error = anyhow::Error;

	fn try_from(value: Row) -> Result<Self, Self::Error> {
		let id = RoundId::from_str(&value.get::<_, &str>("id"))?;
		let tx = deserialize::<Transaction>(value.get("tx"))?;
		debug_assert_eq!(tx.compute_txid(), id.as_round_txid());

		Ok(Self {
			id, tx,
			round_lifecycle_id: value.get("round_lifecycle_id"),
			signed_tree: SignedVtxoTreeSpec::deserialize(value.get("signed_tree"))?,
			nb_input_vtxos: usize::try_from(value.get::<_, i32>("nb_input_vtxos"))?,
			connector_key: SecretKey::from_slice(value.get("connector_key"))?,
			expiry_height: value.get::<_, i32>("expiry") as BlockHeight,
		})
	}
}
