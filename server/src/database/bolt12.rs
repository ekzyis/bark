use anyhow::Context;

use tokio_postgres::GenericClient;
use tokio_postgres::types::Type;

use super::Db;

pub struct StoredBolt12Offer {
	pub offer_id: String,
	pub issuer_signing_pubkey: String,
	pub mailbox_id: String,
}

pub async fn store_bolt12_offer<T: GenericClient>(
	client: &T,
	offer_id: &str,
	issuer_signing_pubkey: &str,
	mailbox_id: &str,
) -> anyhow::Result<()> {
	let stmt = client.prepare_typed("
		INSERT INTO bolt12_offer (offer_id, issuer_signing_pubkey, mailbox_id)
		VALUES ($1, $2, $3)
		ON CONFLICT (offer_id) DO NOTHING
	", &[Type::TEXT, Type::TEXT, Type::TEXT]).await?;

	client.execute(&stmt, &[
		&offer_id,
		&issuer_signing_pubkey,
		&mailbox_id,
	]).await.context("failed to store bolt12 offer")?;

	Ok(())
}

pub async fn get_bolt12_offer_by_issuer_signing_pubkey<T: GenericClient>(
	client: &T,
	issuer_signing_pubkey: &str,
) -> anyhow::Result<Option<StoredBolt12Offer>> {
	let stmt = client.prepare_typed("
		SELECT offer_id, issuer_signing_pubkey, mailbox_id
		FROM bolt12_offer
		WHERE issuer_signing_pubkey = $1
	", &[Type::TEXT]).await?;

	let row = client.query_opt(&stmt, &[&issuer_signing_pubkey]).await
		.context("failed to query bolt12 offer")?;

	Ok(row.map(|r| StoredBolt12Offer {
		offer_id: r.get(0),
		issuer_signing_pubkey: r.get(1),
		mailbox_id: r.get(2),
	}))
}

/// Delete the offer with `offer_id` registered against `mailbox_id`. Returns the
/// number of rows removed (0 if no such offer is mapped to that mailbox).
pub async fn delete_bolt12_offer<T: GenericClient>(
	client: &T,
	offer_id: &str,
	mailbox_id: &str,
) -> anyhow::Result<u64> {
	let stmt = client.prepare_typed("
		DELETE FROM bolt12_offer
		WHERE offer_id = $1 AND mailbox_id = $2
	", &[Type::TEXT, Type::TEXT]).await?;

	client.execute(&stmt, &[&offer_id, &mailbox_id]).await
		.context("failed to delete bolt12 offer")
}

impl Db {
	pub async fn store_bolt12_offer(
		&self,
		offer_id: &str,
		issuer_signing_pubkey: &str,
		mailbox_id: &str,
	) -> anyhow::Result<()> {
		let conn = self.get_conn().await?;
		store_bolt12_offer(&*conn, offer_id, issuer_signing_pubkey, mailbox_id).await
	}

	pub async fn get_bolt12_offer_by_issuer_signing_pubkey(
		&self,
		issuer_signing_pubkey: &str,
	) -> anyhow::Result<Option<StoredBolt12Offer>> {
		let conn = self.get_conn().await?;
		get_bolt12_offer_by_issuer_signing_pubkey(&*conn, issuer_signing_pubkey).await
	}

	pub async fn delete_bolt12_offer(
		&self,
		offer_id: &str,
		mailbox_id: &str,
	) -> anyhow::Result<u64> {
		let conn = self.get_conn().await?;
		delete_bolt12_offer(&*conn, offer_id, mailbox_id).await
	}
}
