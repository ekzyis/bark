use anyhow::Context;
use bitcoin_ext::{BlockHeight, BlockRef};

use crate::database::Db;

impl Db {

	/// Stores a block in the database
	///
	/// On conflict, no block will be stored.
	pub async fn store_block(&self, block: &BlockRef) -> anyhow::Result<()> {
		let conn = self.get_conn().await?;

		let stmt = conn.prepare("
			INSERT INTO block (height, hash) VALUES ($1, $2)
		").await?;

		conn.execute(&stmt, &[&(block.height as i64), &block.hash.to_string()]).await?;

		Ok(())
	}

	/// Remove all blocks above a given height
	pub async fn remove_blocks_above(&self, height: BlockHeight) -> anyhow::Result<()> {
		let conn = self.get_conn().await?;

		let stmt = conn.prepare("
			DELETE FROM block WHERE height > $1
		").await?;

		conn.execute(&stmt, &[&(height as i64)]).await?;
		Ok(())
	}

	/// Get the block at a give height
	pub async fn get_block_by_height(&self, height: BlockHeight) -> anyhow::Result<Option<BlockRef>> {
		let conn = self.get_conn().await?;

		let stmt = conn.prepare("
			SELECT hash FROM block WHERE height = $1
		").await?;

		match conn.query_opt(&stmt, &[&(height as i64)]).await? {
			Some(row) => {
				let hash: &str = row.get::<_, &str>("hash");

				let hash = hash.parse().context("Invalid block hash")?;
				Ok(Some(BlockRef { height, hash }))
			},
			None => Ok(None),
		}
	}

	pub async fn get_tip(&self) -> anyhow::Result<Option<BlockRef>> {
		let conn = self.get_conn().await?;

		let stmt = conn.prepare("
			SELECT height, hash FROM block ORDER BY height DESC LIMIT 1
		").await?;

		match conn.query_opt(&stmt, &[]).await? {
			Some(row) => {
				let height = row.get::<_, i64>("height") as BlockHeight;
				let hash= row.get::<_, &str>("hash");

				let hash = hash.parse().context("Invalid block hash")?;
				Ok(Some(BlockRef { height, hash }))
			},
			None => Ok(None),
		}
	}

	pub async fn get_block_birthday(&self) -> anyhow::Result<Option<BlockRef>> {
		let conn = self.get_conn().await?;

		let stmt = conn.prepare("
			SELECT height, hash FROM block ORDER BY height ASC LIMIT 1
		").await?;

		match conn.query_opt(&stmt, &[]).await? {
			Some(row) => {
				let height = row.get::<_, i64>("height") as BlockHeight;
				let hash = row.get::<_, &str>("hash");
				let hash = hash.parse().context("Invalid block hash")?;
				Ok(Some(BlockRef { height, hash }))
			}
			None => Ok(None),
		}
	}
}