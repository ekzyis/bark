use anyhow::Context;
use bitcoin::{Amount, secp256k1::PublicKey};
use bitcoin_ext::BlockHeight;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use ark::VtxoId;
use ark::lightning::PaymentHash;

use crate::database::Db;
use crate::database::ln::ClnNodeId;

/// Identifier for an HTLC in the database
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HtlcId(pub i64);

impl HtlcId {
	pub fn new(id: i64) -> Self {
		Self(id)
	}

	pub fn inner(&self) -> i64 {
		self.0
	}
}

/// Direction of an HTLC from the server's perspective
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HtlcDirection {
	/// HTLC coming into the server - grants money TO the server
	/// Examples: user's htlc-send vtxos, incoming Lightning payment
	Incoming,
	/// HTLC going out from the server - grants money FROM the server
	/// Examples: server's htlc-recv vtxos for user, outgoing Lightning payment
	Outgoing,
}

impl HtlcDirection {
	pub fn as_str(&self) -> &'static str {
		match self {
			HtlcDirection::Incoming => "incoming",
			HtlcDirection::Outgoing => "outgoing",
		}
	}
}

impl std::str::FromStr for HtlcDirection {
	type Err = anyhow::Error;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		match s {
			"incoming" => Ok(HtlcDirection::Incoming),
			"outgoing" => Ok(HtlcDirection::Outgoing),
			_ => anyhow::bail!("invalid HtlcDirection: {}", s),
		}
	}
}

/// Ark HTLC (HTLC represented as a VTXO on Ark)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArkHtlc {
	pub vtxo_id: VtxoId,
	pub direction: HtlcDirection,
	pub payment_hash: PaymentHash,
	pub amount: Amount,
	pub expiry: BlockHeight,
	pub user_pubkey: PublicKey,
}

/// CLN HTLC (HTLC from/to Core Lightning node)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClnHtlc {
	pub direction: HtlcDirection,
	pub payment_hash: PaymentHash,
	pub amount: Amount,
	pub expiry: BlockHeight,
	pub node_id: ClnNodeId,
}

/// Server-side HTLC representation
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerHtlc {
	Ark(ArkHtlc),
	Cln(ClnHtlc),
}

impl ServerHtlc {
	pub fn payment_hash(&self) -> PaymentHash {
		match self {
			ServerHtlc::Ark(h) => h.payment_hash,
			ServerHtlc::Cln(h) => h.payment_hash,
		}
	}

	pub fn amount(&self) -> Amount {
		match self {
			ServerHtlc::Ark(h) => h.amount,
			ServerHtlc::Cln(h) => h.amount,
		}
	}

	pub fn expiry(&self) -> BlockHeight {
		match self {
			ServerHtlc::Ark(h) => h.expiry,
			ServerHtlc::Cln(h) => h.expiry,
		}
	}

	pub fn direction(&self) -> HtlcDirection {
		match self {
			ServerHtlc::Ark(h) => h.direction,
			ServerHtlc::Cln(h) => h.direction,
		}
	}
}

/// A persisted HTLC with its database ID
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtlcRow {
	pub id: HtlcId,
	pub htlc: ServerHtlc,
}

/// Event checkpoint (serial from htlc_events table)
pub type EventCheckpoint = i64;

/// An HTLC event from the htlc_events table
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtlcEvent {
	pub checkpoint: EventCheckpoint,
	pub created_at: DateTime<Utc>,
	pub kind: HtlcEventKind,
}

/// Kind of HTLC event with associated data
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HtlcEventKind {
	/// An HTLC was created
	HtlcCreated {
		htlc_id: HtlcId,
		payment_hash: PaymentHash,
		direction: HtlcDirection,
		amount: Amount,
		expiry: BlockHeight,
	},
	/// An HTLC was deleted
	HtlcDeleted {
		htlc_id: HtlcId,
		payment_hash: PaymentHash,
		direction: HtlcDirection,
		amount: Amount,
		expiry: BlockHeight,
	},
	/// A preimage was revealed for a payment hash
	PreimageRevealed {
		payment_hash: PaymentHash,
	},
}

/// Serialization format for ArkHtlc kind_data
#[derive(Debug, Serialize, Deserialize)]
struct ArkHtlcData {
	vtxo_id: String,
	user_pubkey: String,
}

/// Serialization format for ClnHtlc kind_data
#[derive(Debug, Serialize, Deserialize)]
struct ClnHtlcData {
	node_id: i64,
}

pub struct HtlcsDb<'a>(&'a Db);

impl<'a> HtlcsDb<'a> {
	/// Store an Ark HTLC (HTLC represented as a VTXO on Ark).
	///
	/// Returns (HtlcId, EventCheckpoint):
	/// - HtlcId: The database ID of the HTLC (new or existing)
	/// - EventCheckpoint: The checkpoint of the created event, or 0 if no event was created
	///
	/// Idempotent: If an HTLC with the same vtxo_id already exists, returns the existing ID
	/// with checkpoint = 0 (no new event).
	pub async fn store_ark_htlc(&self, htlc: &ArkHtlc) -> anyhow::Result<(HtlcId, EventCheckpoint)> {
		let mut conn = self.0.get_conn().await?;
		let tx = conn.transaction().await?;

		// Acquire advisory lock to ensure events commit in checkpoint order
		tx.execute("SELECT pg_advisory_xact_lock(hashtext('htlc_events'))", &[]).await?;

		let vtxo_id_str = htlc.vtxo_id.to_string();
		let kind_data = ArkHtlcData {
			vtxo_id: vtxo_id_str.clone(),
			user_pubkey: htlc.user_pubkey.to_string(),
		};

		let row_opt = tx.query_opt("
			INSERT INTO htlc (payment_hash, amount, expiry, direction, kind, kind_data, vtxo_id, created_at)
			VALUES ($1, $2, $3, $4, 'ark', $5, $6, NOW())
			ON CONFLICT (vtxo_id) DO NOTHING
			RETURNING id;
		", &[
			&htlc.payment_hash.to_string(),
			&(htlc.amount.to_sat() as i64),
			&(htlc.expiry as i64),
			&htlc.direction.as_str(),
			&serde_json::to_string(&kind_data)?,
			&vtxo_id_str,
		]).await?;

		let (htlc_id, checkpoint) = if let Some(row) = row_opt {
			// New HTLC inserted - create event
			let htlc_id: i64 = row.get("id");
			let event_row = tx.query_one("
				INSERT INTO htlc_events (event_type, htlc_id, payment_hash, direction, amount, expiry)
				VALUES ('htlc_created', $1, $2, $3, $4, $5)
				RETURNING checkpoint;
			", &[&htlc_id, &htlc.payment_hash.to_string(), &htlc.direction.as_str(), &(htlc.amount.to_sat() as i64), &(htlc.expiry as i64)]).await?;

			(HtlcId(htlc_id), event_row.get("checkpoint"))
		} else {
			// HTLC already exists - fetch existing ID, no event
			let fetch_row = tx.query_one("SELECT id FROM htlc WHERE vtxo_id = $1;", &[&vtxo_id_str]).await?;
			(HtlcId(fetch_row.get("id")), 0)
		};

		tx.commit().await?;
		Ok((htlc_id, checkpoint))
	}

	/// Store a CLN HTLC (HTLC from/to Core Lightning node).
	///
	/// Returns (HtlcId, EventCheckpoint) where checkpoint is always > 0 (always creates event).
	pub async fn store_cln_htlc(&self, htlc: &ClnHtlc) -> anyhow::Result<(HtlcId, EventCheckpoint)> {
		let mut conn = self.0.get_conn().await?;
		let tx = conn.transaction().await?;

		// Acquire advisory lock to ensure events commit in checkpoint order
		tx.execute("SELECT pg_advisory_xact_lock(hashtext('htlc_events'))", &[]).await?;

		let kind_data = ClnHtlcData { node_id: htlc.node_id };

		let row = tx.query_one("
			INSERT INTO htlc (payment_hash, amount, expiry, direction, kind, kind_data, vtxo_id, created_at)
			VALUES ($1, $2, $3, $4, 'cln', $5, NULL, NOW())
			RETURNING id;
		", &[
			&htlc.payment_hash.to_string(),
			&(htlc.amount.to_sat() as i64),
			&(htlc.expiry as i64),
			&htlc.direction.as_str(),
			&serde_json::to_string(&kind_data)?,
		]).await?;

		let htlc_id: i64 = row.get("id");

		let event_row = tx.query_one("
			INSERT INTO htlc_events (event_type, htlc_id, payment_hash, direction, amount, expiry)
			VALUES ('htlc_created', $1, $2, $3, $4, $5)
			RETURNING checkpoint;
		", &[&htlc_id, &htlc.payment_hash.to_string(), &htlc.direction.as_str(), &(htlc.amount.to_sat() as i64), &(htlc.expiry as i64)]).await?;

		let checkpoint: EventCheckpoint = event_row.get("checkpoint");

		tx.commit().await?;
		Ok((HtlcId(htlc_id), checkpoint))
	}

	/// Retrieve an HTLC record by its database ID.
	pub async fn get_htlc(&self, htlc_id: HtlcId) -> anyhow::Result<Option<HtlcRow>> {
		let conn = self.0.get_conn().await?;

		let stmt = conn.prepare("
			SELECT id, payment_hash, amount, expiry, direction, kind, kind_data
			FROM htlc
			WHERE id = $1;
		").await?;

		let row = match conn.query_opt(&stmt, &[&htlc_id.0]).await? {
			Some(row) => row,
			None => return Ok(None),
		};

		let htlc_row = self.row_to_htlc_row(&row)?;
		Ok(Some(htlc_row))
	}

	/// Retrieve all HTLC records for a given payment hash.
	pub async fn get_htlcs_by_payment_hash(
		&self,
		payment_hash: PaymentHash,
	) -> anyhow::Result<Vec<HtlcRow>> {
		let conn = self.0.get_conn().await?;

		let stmt = conn.prepare("
			SELECT id, payment_hash, amount, expiry, direction, kind, kind_data
			FROM htlc
			WHERE payment_hash = $1
			ORDER BY created_at ASC;
		").await?;

		let rows = conn.query(&stmt, &[&payment_hash.to_string()]).await?;

		rows.into_iter()
			.map(|row| self.row_to_htlc_row(&row))
			.collect()
	}

	/// Load all HTLC records from the database.
	pub async fn get_all_htlcs(&self) -> anyhow::Result<Vec<HtlcRow>> {
		let conn = self.0.get_conn().await?;

		let stmt = conn.prepare("
			SELECT id, payment_hash, amount, expiry, direction, kind, kind_data
			FROM htlc
			ORDER BY created_at ASC;
		").await?;

		let rows = conn.query(&stmt, &[]).await?;

		rows.into_iter()
			.map(|row| self.row_to_htlc_row(&row))
			.collect()
	}

	/// Retrieve an Ark HTLC by its VTXO ID.
	/// Returns None if no Ark HTLC exists for this VTXO ID.
	pub async fn get_ark_htlc_by_vtxo_id(&self, vtxo_id: VtxoId) -> anyhow::Result<Option<HtlcRow>> {
		let conn = self.0.get_conn().await?;

		let vtxo_id_str = vtxo_id.to_string();

		let stmt = conn.prepare("
			SELECT id, payment_hash, amount, expiry, direction, kind, kind_data
			FROM htlc
			WHERE vtxo_id = $1;
		").await?;

		let row = match conn.query_opt(&stmt, &[&vtxo_id_str]).await? {
			Some(row) => row,
			None => return Ok(None),
		};

		let htlc_row = self.row_to_htlc_row(&row)?;
		Ok(Some(htlc_row))
	}

	/// Remove an HTLC record from the database and record the event
	///
	/// Returns EventCheckpoint:
	/// - checkpoint > 0: HTLC found and removed, event created
	/// - 0: HTLC not found, no event created (idempotent)
	pub async fn remove_htlc(&self, htlc_id: HtlcId) -> anyhow::Result<EventCheckpoint> {
		let mut conn = self.0.get_conn().await?;
		let tx = conn.transaction().await?;

		// Acquire advisory lock to ensure events commit in checkpoint order
		tx.execute("SELECT pg_advisory_xact_lock(hashtext('htlc_events'))", &[]).await?;

		// Get the HTLC data before deleting
		let select_stmt = tx.prepare("
			SELECT payment_hash, direction, amount, expiry
			FROM htlc
			WHERE id = $1;
		").await?;

		let checkpoint = if let Some(row) = tx.query_opt(&select_stmt, &[&htlc_id.0]).await? {
			// HTLC found - delete it and create event
			let payment_hash_hex: String = row.get("payment_hash");
			let direction_str: &str = row.get("direction");
			let amount: i64 = row.get("amount");
			let expiry: i64 = row.get("expiry");

			// Delete the HTLC
			tx.execute("DELETE FROM htlc WHERE id = $1;", &[&htlc_id.0]).await?;

			// Record the htlc_deleted event
			let event_row = tx.query_one("
				INSERT INTO htlc_events (event_type, htlc_id, payment_hash, direction, amount, expiry)
				VALUES ('htlc_deleted', $1, $2, $3, $4, $5)
				RETURNING checkpoint;
			", &[&htlc_id.0, &payment_hash_hex, &direction_str, &amount, &expiry]).await?;

			event_row.get("checkpoint")
		} else {
			// HTLC not found - no event created
			0
		};

		tx.commit().await?;
		Ok(checkpoint)
	}

	/// Get HTLC events since a given checkpoint
	///
	/// Returns events with checkpoint > since_checkpoint, ordered by checkpoint ascending.
	/// Limited to `max_events` to prevent flooding.
	pub async fn get_events_since(
		&self,
		since_checkpoint: EventCheckpoint,
		max_events: usize,
	) -> anyhow::Result<Vec<HtlcEvent>> {
		let conn = self.0.get_conn().await?;

		let stmt = conn.prepare("
			SELECT checkpoint, event_type, htlc_id, payment_hash, direction, amount, expiry, created_at
			FROM htlc_events
			WHERE checkpoint > $1
			ORDER BY checkpoint ASC
			LIMIT $2;
		").await?;

		let rows = conn.query(&stmt, &[&since_checkpoint, &(max_events as i64)]).await?;

		rows.into_iter()
			.map(|row| {
				let checkpoint: i64 = row.get("checkpoint");
				let event_type_str: &str = row.get("event_type");
				let htlc_id: Option<i64> = row.get("htlc_id");
				let payment_hash_hex: &str = row.get("payment_hash");
				let payment_hash: PaymentHash = payment_hash_hex.parse()
					.context("invalid payment_hash in htlc_events")?;
				let created_at: DateTime<Utc> = row.get("created_at");

				let kind = match event_type_str {
					"htlc_created" | "htlc_deleted" => {
						let htlc_id = htlc_id.context("htlc event missing htlc_id")?;
						let direction_str: &str = row.get("direction");
						let direction = direction_str.parse::<HtlcDirection>()?;
						let amount_sats: i64 = row.get("amount");
						let amount = Amount::from_sat(amount_sats as u64);
						let expiry: i64 = row.get("expiry");

						if event_type_str == "htlc_created" {
							HtlcEventKind::HtlcCreated {
								htlc_id: HtlcId(htlc_id),
								payment_hash,
								direction,
								amount,
								expiry: expiry as BlockHeight,
							}
						} else {
							HtlcEventKind::HtlcDeleted {
								htlc_id: HtlcId(htlc_id),
								payment_hash,
								direction,
								amount,
								expiry: expiry as BlockHeight,
							}
						}
					},
					"preimage_revealed" => {
						if htlc_id.is_some() {
							anyhow::bail!("preimage_revealed event should not have htlc_id");
						}
						HtlcEventKind::PreimageRevealed { payment_hash }
					},
					_ => anyhow::bail!("unknown event_type: {}", event_type_str),
				};

				Ok(HtlcEvent {
					checkpoint,
					created_at,
					kind,
				})
			})
			.collect()
	}

	/// Helper to convert a database row to HtlcRow
	fn row_to_htlc_row(&self, row: &tokio_postgres::Row) -> anyhow::Result<HtlcRow> {
		let id = HtlcId(row.get("id"));

		let payment_hash_hex: &str = row.get("payment_hash");
		let payment_hash: PaymentHash = payment_hash_hex.parse()
			.context("invalid payment_hash")?;

		let amount_sats: i64 = row.get("amount");
		let amount = Amount::from_sat(amount_sats as u64);

		let expiry: i64 = row.get("expiry");
		let expiry = expiry as BlockHeight;

		let direction_str: &str = row.get("direction");
		let direction = direction_str.parse::<HtlcDirection>()?;

		let kind: &str = row.get("kind");
		let kind_data_str: String = row.get("kind_data");

		let htlc = match kind {
			"ark" => {
				let data: ArkHtlcData = serde_json::from_str(&kind_data_str)
					.context("failed to deserialize ArkHtlcData")?;

				let vtxo_id = data.vtxo_id.parse::<VtxoId>()
					.context("invalid vtxo_id")?;

				let user_pubkey = data.user_pubkey.parse::<PublicKey>()
					.context("invalid user_pubkey")?;

				ServerHtlc::Ark(ArkHtlc {
					vtxo_id,
					direction,
					payment_hash,
					amount,
					expiry,
					user_pubkey,
				})
			},
			"cln" => {
				let data: ClnHtlcData = serde_json::from_str(&kind_data_str)
					.context("failed to deserialize ClnHtlcData")?;

				ServerHtlc::Cln(ClnHtlc {
					direction,
					payment_hash,
					amount,
					expiry,
					node_id: data.node_id,
				})
			},
			_ => anyhow::bail!("unknown HTLC kind: {}", kind),
		};

		Ok(HtlcRow { id, htlc })
	}
}

impl Db {
	/// Access HTLC record management methods.
	pub fn htlcs(&self) -> HtlcsDb<'_> {
		HtlcsDb(self)
	}
}
