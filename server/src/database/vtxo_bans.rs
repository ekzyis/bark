use std::str::FromStr;
use chrono::{DateTime, Local};
use postgres_types::Type;
use tokio_postgres::Row;

use ark::VtxoId;

use crate::database::Db;

/// A struct reprensenting a vtxo currently in the vtxo pool.
#[derive(Debug, Clone)]
pub struct VtxoBan {
	pub id: i64,
	pub vtxo_id: VtxoId,
	pub status: VtxoBanStatus,
	pub created_at: DateTime<Local>,
	pub expires_at: DateTime<Local>,
	pub updated_at: DateTime<Local>,
}

impl VtxoBan {
	pub fn vtxo_id(&self) -> &VtxoId {
		&self.vtxo_id
	}
}

impl TryFrom<Row> for VtxoBan {
	type Error = anyhow::Error;

	fn try_from(row: Row) -> Result<Self, Self::Error> {
		let vtxo_id = VtxoId::from_str(&row.get::<_, &str>("vtxo_id"))?;
		let status = match row.get::<_, &str>("status") {
			"ban" => VtxoBanStatus::Ban,
			"ban_removed" => VtxoBanStatus::Removed,
			"ban_expired" => VtxoBanStatus::Expired,
			_ => return Err(anyhow!("Invalid vtxo review status: {}", row.get::<_, &str>("status"))),
		};

		Ok(Self {
			id: row.get("id"),
			vtxo_id,
			status,
			created_at: row.get("created_at"),
			expires_at: row.get("expires_at"),
			updated_at: row.get("updated_at"),
		})
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VtxoBanStatus {
	Clean,
	Ban,
	Removed,
	Expired,
}

impl Db {
	/// Get banned vtxos by their IDs
	pub async fn get_vtxo_bans_by_ids(
		&self,
		ids: &[VtxoId],
	) -> anyhow::Result<Vec<VtxoBan>> {
		let conn = self.get_conn().await?;
		let stmt = conn.prepare_typed(
			"SELECT id, vtxo_id, status::TEXT, created_at, expires_at, updated_at
			 FROM vtxo_ban
			 WHERE vtxo_id = ANY($1)",
			&[Type::TEXT_ARRAY],
		).await?;

		let mut vtxos = vec![];

		let vtxo_ids = ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();

		let rows = conn.query(&stmt, &[&vtxo_ids]).await?;
		for row in rows {
			vtxos.push(VtxoBan::try_from(row)?);
		}

		Ok(vtxos)
	}

	/// Insert or update a vtxo under review in the database
	pub async fn store_vtxo_ban(
		&self,
		vtxo_id: VtxoId,
		expires_at: DateTime<Local>
	) -> anyhow::Result<VtxoBan> {
		let conn = self.get_conn().await?;
		let stmt = conn.prepare_typed(
			"INSERT INTO vtxo_ban (vtxo_id, status, created_at, expires_at, updated_at)
			 VALUES ($1, 'ban', $2, $3, $2)
			 ON CONFLICT (vtxo_id) DO UPDATE SET
			   status = 'ban',
			   expires_at = EXCLUDED.expires_at,
			   updated_at = EXCLUDED.updated_at
			 RETURNING id, vtxo_id, status::TEXT, created_at, expires_at, updated_at",
			&[Type::TEXT, Type::TIMESTAMPTZ, Type::TIMESTAMPTZ],
		).await?;

		let now = Local::now();

		let row = conn.query_one(&stmt, &[
			&vtxo_id.to_string(),
			&now,
			&expires_at,
		]).await?;

		Ok(VtxoBan::try_from(row)?)
	}

	/// Update vtxo review status
	pub async fn store_vtxo_ban_status(
		&self,
		vtxo_ids: impl IntoIterator<Item = VtxoId>,
		status: VtxoBanStatus,
	) -> anyhow::Result<()> {
		let conn = self.get_conn().await?;
		let status_str = match status {
			VtxoBanStatus::Ban => "ban",
			VtxoBanStatus::Removed => "ban_removed",
			VtxoBanStatus::Expired => "ban_expired",
			VtxoBanStatus::Clean => bail!("Cannot update the status to clean."),
		};

		let stmt = conn.prepare_typed(
			"UPDATE vtxo_ban
			 SET status = $1::TEXT::vtxo_ban_status, updated_at = $2
			 WHERE vtxo_id = ANY($3)",
			&[Type::TEXT, Type::TIMESTAMPTZ, Type::TEXT_ARRAY],
		).await?;

		let now = Local::now();
		let ids = vtxo_ids.into_iter().map(|id| id.to_string()).collect::<Vec<_>>();
		conn.execute(&stmt, &[&status_str, &now, &ids]).await?;
		Ok(())
	}

	/// Load all banned vtxos from the database
	pub async fn load_vtxo_bans(
		&self,
	) -> anyhow::Result<Vec<VtxoBan>> {
		let conn = self.get_conn().await?;
		let stmt = conn.prepare(
			"SELECT id, vtxo_id, status::TEXT, created_at, expires_at, updated_at
			 FROM vtxo_ban
			 WHERE status = 'ban'::TEXT::vtxo_ban_status
			 ORDER BY created_at DESC",
		).await?;

		let mut vtxos = vec![];

		let rows = conn.query(&stmt, &[]).await?;
		for row in rows {
			vtxos.push(VtxoBan::try_from(row)?);
		}

		Ok(vtxos)
	}
}
