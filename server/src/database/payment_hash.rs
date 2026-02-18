use anyhow::Context;
use chrono::{DateTime, Utc};

use ark::lightning::{PaymentHash, Preimage};

use crate::database::Db;
use crate::database::htlc_manager::EventCheckpoint;

/// Kind of payment hash
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaymentHashKind {
	/// Lightning Network payment
	Ln,
	/// hArk payment
	Hark,
}

impl PaymentHashKind {
	pub fn as_str(&self) -> &'static str {
		match self {
			PaymentHashKind::Ln => "ln",
			PaymentHashKind::Hark => "hark",
		}
	}
}

impl std::str::FromStr for PaymentHashKind {
	type Err = anyhow::Error;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		match s {
			"ln" => Ok(PaymentHashKind::Ln),
			"hark" => Ok(PaymentHashKind::Hark),
			_ => anyhow::bail!("invalid PaymentHashKind: {}", s),
		}
	}
}

/// Row from the hash table
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashRow {
	pub hash: PaymentHash,
	pub preimage: Option<Preimage>,
	pub kind: PaymentHashKind,
	pub created_at: DateTime<Utc>,
	pub revealed_at: Option<DateTime<Utc>>,
}

pub struct HashesDb<'a>(&'a Db);

impl<'a> HashesDb<'a> {
	/// Store preimage for a hArk forfeit. It hasn't been revealed yet.
	///
	/// Idempotent: successive calls do nothing.
	/// Fails if this hash already exists as a Lightning HTLC payment hash.
	pub async fn store_hark_forfeit_hash(
		&self,
		preimage: Preimage,
	) -> anyhow::Result<()> {
		let conn = self.0.get_conn().await?;

		let payment_hash = preimage.compute_payment_hash();

		// Check if hash already exists and is of wrong kind
		let check_stmt = conn.prepare("
			SELECT kind FROM hash WHERE hash = $1;
		").await?;

		if let Some(row) = conn.query_opt(&check_stmt, &[&payment_hash.to_string()]).await? {
			let kind: &str = row.get("kind");
			if kind == "ln" {
				anyhow::bail!("cannot store hArk forfeit hash when Lightning HTLC payment hash already exists");
			}
			// Already exists with kind='hark', do nothing (idempotent)
			return Ok(());
		}

		// Insert new hArk forfeit hash
		let stmt = conn.prepare("
			INSERT INTO hash (hash, preimage, revealed_at, kind)
			VALUES ($1, $2, NULL, 'hark');
		").await?;

		conn.execute(
			&stmt,
			&[&payment_hash.to_string(), &preimage.to_string()],
		).await?;

		Ok(())
	}

	/// Reveal a hArk forfeit preimage to the client.
	///
	/// hArk forfeits don't use HTLC events, so this is simpler than HTLC preimage reveals.
	/// Idempotent: returns the preimage even if already revealed.
	/// Fails if forfeit hash doesn't exist or is a Lightning HTLC payment hash.
	pub async fn reveal_hark_forfeit(
		&self,
		forfeit_hash: PaymentHash,
	) -> anyhow::Result<Preimage> {
		let conn = self.0.get_conn().await?;

		// Check if the hash exists and is of kind 'hark'
		let stmt = conn.prepare("
			SELECT kind, preimage FROM hash WHERE hash = $1;
		").await?;

		let row = conn.query_opt(&stmt, &[&forfeit_hash.to_string()])
			.await?
			.context("forfeit hash not found")?;

		let kind: &str = row.get("kind");
		if kind != "hark" {
			anyhow::bail!("cannot reveal hArk forfeit when hash is Lightning HTLC payment hash");
		}

		// Get the preimage
		let preimage_hex: &str = row.get("preimage");
		let preimage: Preimage = preimage_hex.parse()
			.context("invalid preimage in database")?;

		// Update revealed_at (idempotent - does nothing if already set)
		conn.execute("
			UPDATE hash 
			SET revealed_at = COALESCE(revealed_at, NOW())
			WHERE hash = $1;
		", &[&forfeit_hash.to_string()]).await?;

		Ok(preimage)
	}

	/// Store the payment hash for an HTLC. Preimage not yet known.
	///
	/// Idempotent: successive calls do nothing.
	/// Fails if payment hash already exists as a hArk forfeit hash.
	pub async fn store_htlc_payment_hash(
		&self,
		payment_hash: PaymentHash,
	) -> anyhow::Result<()> {
		let conn = self.0.get_conn().await?;

		// Check if hash already exists and is of wrong kind
		let check_stmt = conn.prepare("
			SELECT kind FROM hash WHERE hash = $1;
		").await?;

		if let Some(row) = conn.query_opt(&check_stmt, &[&payment_hash.to_string()]).await? {
			let kind: &str = row.get("kind");
			if kind == "hark" {
				anyhow::bail!("cannot store Lightning HTLC payment hash when hArk forfeit hash already exists");
			}
			// Already exists with kind='ln', do nothing (idempotent)
			return Ok(());
		}

		// Insert new HTLC payment hash
		let stmt = conn.prepare("
			INSERT INTO hash (hash, preimage, revealed_at, kind)
			VALUES ($1, NULL, NULL, 'ln');
		").await?;

		conn.execute(
			&stmt,
			&[&payment_hash.to_string()],
		).await?;

		Ok(())
	}

	/// Reveal a preimage for an HTLC payment hash.
	///
	/// Creates the payment hash entry if it doesn't exist.
	/// Fails if hash already exists as a hArk forfeit hash.
	///
	/// Returns Option<EventCheckpoint>:
	/// - Some(checkpoint): First revelation, event created
	/// - None: Already revealed, no event created (idempotent)
	pub async fn reveal_htlc_preimage(
		&self,
		preimage: Preimage,
	) -> anyhow::Result<Option<EventCheckpoint>> {
		let payment_hash = preimage.compute_payment_hash();

		// Use transaction to ensure atomic check + upsert + event insert
		let mut conn = self.0.get_conn().await?;
		let tx = conn.transaction().await?;

		// Acquire advisory lock to ensure events commit in checkpoint order
		tx.execute("SELECT pg_advisory_xact_lock(hashtext('htlc_events'))", &[]).await?;

		// Check if hash already exists and is of wrong kind
		let check_stmt = tx.prepare("
			SELECT kind FROM hash WHERE hash = $1;
		").await?;

		if let Some(row) = tx.query_opt(&check_stmt, &[&payment_hash.to_string()]).await? {
			let kind: &str = row.get("kind");
			if kind == "hark" {
				anyhow::bail!("cannot reveal HTLC preimage when hArk forfeit hash already exists");
			}
		}

		// Idempotent upsert: only updates revealed_at if it was NULL
		// We use WHERE clause on the UPDATE to detect if this is a new revelation
		let stmt = tx.prepare("
			INSERT INTO hash (hash, preimage, revealed_at, kind)
			VALUES ($1, $2, NOW(), 'ln')
			ON CONFLICT (hash)
			DO UPDATE SET
				preimage = EXCLUDED.preimage,
				revealed_at = NOW()
			WHERE hash.revealed_at IS NULL;
		").await?;

		let rows_affected = tx.execute(
			&stmt,
			&[&payment_hash.to_string(), &preimage.to_string()],
		).await?;

		// rows_affected > 0 means we either inserted or updated (revealed_at was NULL)
		// rows_affected = 0 means the row existed and revealed_at was already set (duplicate call)
		let is_new_revelation = rows_affected > 0;

		// Only record event if this was a new revelation
		let checkpoint = if is_new_revelation {
			let event_stmt = tx.prepare("
				INSERT INTO htlc_events (event_type, payment_hash)
				VALUES ('preimage_revealed', $1)
				RETURNING checkpoint;
			").await?;

			let event_row = tx.query_one(&event_stmt, &[&payment_hash.to_string()]).await?;
			Some(event_row.get("checkpoint"))
		} else {
			None
		};

		tx.commit().await?;
		Ok(checkpoint)
	}

	/// Retrieve a preimage that has been revealed.
	///
	/// For hArk forfeits, returns None until reveal_hark_forfeit() has been called.
	/// For HTLCs, returns the preimage after reveal_htlc_preimage() has been called.
	pub async fn get_revealed_preimage(
		&self,
		hash: PaymentHash,
	) -> anyhow::Result<Option<Preimage>> {
		let conn = self.0.get_conn().await?;

		let stmt = conn.prepare("
			SELECT preimage FROM hash 
			WHERE hash = $1 AND revealed_at IS NOT NULL;
		").await?;

		let row = match conn.query_opt(&stmt, &[&hash.to_string()]).await? {
			Some(row) => row,
			None => return Ok(None),
		};

		let preimage_hex: Option<&str> = row.get("preimage");
		match preimage_hex {
			Some(hex) => {
				let preimage: Preimage = hex.parse()
					.context("invalid preimage in database")?;
				Ok(Some(preimage))
			},
			None => Ok(None),
		}
	}

	/// Get hash record if it exists
	///
	/// Returns the full hash row with all fields
	pub async fn get_hash(&self, hash: PaymentHash) -> anyhow::Result<Option<HashRow>> {
		let conn = self.0.get_conn().await?;

		let stmt = conn.prepare("
			SELECT hash, preimage, revealed_at, kind, created_at
			FROM hash 
			WHERE hash = $1;
		").await?;

		let row = match conn.query_opt(&stmt, &[&hash.to_string()]).await? {
			Some(row) => row,
			None => return Ok(None),
		};

		let kind_str: &str = row.get("kind");
		let kind = kind_str.parse()?;

		let preimage_hex: Option<&str> = row.get("preimage");
		let preimage = preimage_hex
			.map(|hex| hex.parse::<Preimage>())
			.transpose()
			.context("invalid preimage in database")?;

		Ok(Some(HashRow {
			hash,
			preimage,
			kind,
			created_at: row.get("created_at"),
			revealed_at: row.get("revealed_at"),
		}))
	}
}

impl Db {
	/// Access hash tracking methods (both HTLC payment hashes and hArk forfeit hashes).
	pub fn hashes(&self) -> HashesDb<'_> {
		HashesDb(self)
	}
}
