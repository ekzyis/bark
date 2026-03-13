use std::collections::HashSet;

use anyhow::{bail, Context};
use bitcoin::hex::DisplayHex;
use indexed_db::{Database, Factory};
use web_sys::js_sys::JsString;

use crate::persist::adaptor::{Query, Record, StorageAdaptor};
use crate::persist::adaptor::partition;

#[derive(Clone)]
pub struct IndexedDbClient {
	db: String,
	/// Additional partitions to create object stores for.
	additional_partitions: Vec<u8>,
}

#[cfg(not(test))]
lazy_static::lazy_static! {
	static ref RESERVED_PARTITIONS: HashSet<u8> = HashSet::from_iter([
		partition::PROPERTIES,
		#[cfg(feature = "onchain-bdk")]
		partition::BDK_CHANGESET,
		partition::VTXO,
		partition::PUBLIC_KEY,
		partition::PENDING_BOARD,
		partition::ROUND_STATE,
		partition::MOVEMENT,
		partition::LIGHTNING_SEND,
		partition::LIGHTNING_RECEIVE,
		partition::EXIT_VTXO,
		partition::EXIT_CHILD_TX,
		partition::MAILBOX_CHECKPOINT,
		partition::PENDING_OFFBOARD,
		partition::LAST_IDS,
	]);
}

#[cfg(test)]
lazy_static::lazy_static! {
	static ref RESERVED_PARTITIONS: HashSet<u8> = HashSet::from_iter([]);
}

impl IndexedDbClient {
	pub async fn open(db_name: &str, additional_partitions: Vec<u8>) -> anyhow::Result<IndexedDbClient> {
		log::info!("v3 opening IndexedDB with additional partitions: {:?}", additional_partitions);
		for partition in &additional_partitions {
			if RESERVED_PARTITIONS.contains(partition) {
				bail!("partition {} is reserved", partition);
			}
		}
		Ok(IndexedDbClient { db: db_name.to_string(), additional_partitions })
	}

	/// Opens a connection and runs the upgrade callback to ensure all object
	/// stores exist. IndexedDB only allows creating stores inside an upgrade
	/// transaction, so this is the only place we can do schema setup.
	async fn connect(&self) -> anyhow::Result<Database<std::io::Error>> {
		let factory = Factory::<std::io::Error>::get().context("opening IndexedDB")?;

		let additional_partitions = self.additional_partitions.clone();
		let db = factory
			.open(&self.db, 1, |evt| async move {
				let db = evt.database();

				for partition in RESERVED_PARTITIONS.iter() {
					db.build_object_store(&partition.to_string()).create()?;
				}

				for partition in additional_partitions {
					db.build_object_store(&partition.to_string()).create()?;
				}

				Ok(())
			})
			.await
			.context("creating the IndexedDB")?;

		Ok(db)
	}
}

#[async_trait(?Send)]
impl StorageAdaptor for IndexedDbClient {
	async fn get(&self, partition: u8, pk: &[u8]) -> anyhow::Result<Option<Record>> {
		let partition = partition.to_string();
		let pk = pk.to_lower_hex_string();

		let conn = self.connect().await?;
		let value = conn
			.transaction(&[&partition])
			.run(move |t| async move {
				let store = t.object_store(&partition)?;
				let key = JsString::from(pk);
				store.get(&key).await
			}).await?;

		match value {
			Some(v) => {
				let record: Record = serde_wasm_bindgen::from_value(v)
					.map_err(|e| anyhow::anyhow!("failed to deserialize: {}", e))?;
				Ok(Some(record))
			}
			None => Ok(None),
		}
	}

	async fn put(&mut self, record: Record) -> anyhow::Result<()> {
		let partition = record.partition.to_string();
		let pk = record.pk.to_lower_hex_string();

		let value = serde_wasm_bindgen::to_value(&record)
			.map_err(|e| anyhow::anyhow!("failed to serialize: {}", e))?;

		let conn = self.connect().await?;
		conn.transaction(&[&partition])
			.rw()
			.run(move |t| async move {
				let store = t.object_store(&partition)?;
				let key = JsString::from(pk);
				store.put_kv(&key, &value).await
			}).await
			.map_err(|e| anyhow::anyhow!("failed to put: {}", e))?;

		Ok(())
	}

	async fn delete(&mut self, partition: u8, pk: &[u8]) -> anyhow::Result<Option<Record>> {
		let partition = partition.to_string();
		let pk = pk.to_lower_hex_string();

		let conn = self.connect().await?;
		let value = conn
			.transaction(&[&partition])
			.rw()
			.run(move |t| async move {
				let store = t.object_store(&partition)?;
				let key = JsString::from(pk);
				let existed = store.get(&key).await?;
				if let Some(value) = existed {
					store.delete(&key).await?;
					Ok(Some(value))
				} else {
					Ok(None)
				}
			}).await?;

		match value {
			Some(v) => {
				let record: Record = serde_wasm_bindgen::from_value(v)
					.map_err(|e| anyhow::anyhow!("deleted record but failed to deserialize: {}", e))?;
				Ok(Some(record))
			}
			None => Ok(None),
		}
	}

	async fn query(&self, query: Query) -> anyhow::Result<Vec<Record>> {
		let partition = query.partition.to_string();

		let conn = self.connect().await?;
		let records_result = conn
			.transaction(&[&partition])
			.run(move |t| async move {
				let mut results = vec![];
				let store = match t.object_store(&partition) {
					Ok(store) => store,
					Err(_) => return Ok(vec![]),
				};

				// Iterate all records in the object store (each store is a partition)
				let mut cursor = store.cursor().open().await?;

				while let Some(_key) = cursor.key() {
					if let Some(value) = cursor.value() {
						match serde_wasm_bindgen::from_value::<Record>(value) {
							Ok(record) => results.push(record),
							Err(e) => {
								return Err(indexed_db::Error::from(std::io::Error::new(
									std::io::ErrorKind::InvalidData,
									format!("failed to deserialize: {}", e),
								)));
							}
						}
					}
					cursor.advance(1).await?;
				}

				Ok(results)
			}).await;

		let mut records = match records_result {
			Ok(records) => records,
			Err(_) => return Ok(vec![]),
		};

		// Filter by start/end keys
		records.retain(|r| {
			let matches_start = if let Some(start) = &query.start {
				match &r.sort_key {
					Some(sort_key) => sort_key >= start,
					None => false,
				}
			} else { true };

			let matches_end = if let Some(end) = &query.end {
				match &r.sort_key {
					Some(sort_key) => sort_key <= end,
					None => false,
				}
			} else { true };

			matches_start && matches_end
		});

		// Sort by sort key
		records.sort_by(|a, b| {
			match (&a.sort_key, &b.sort_key) {
				(Some(ka), Some(kb)) => ka.cmp(kb),
				(Some(_), None) => std::cmp::Ordering::Less,
				(None, Some(_)) => std::cmp::Ordering::Greater,
				(None, None) => std::cmp::Ordering::Equal,
			}
		});

		// Apply limit
		if let Some(limit) = query.limit {
			records.truncate(limit);
		}

		Ok(records)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::persist::adaptor::test_suite;
	use wasm_bindgen_test::wasm_bindgen_test;

	wasm_bindgen_test::wasm_bindgen_test_configure!(run_in_browser);

	/// Run the full test suite against IndexedDbClient.
	#[wasm_bindgen_test]
	async fn indexed_db_adaptor_full_test_suite() {
		// We open enough partitions to ensure that the test suite passes.
		// partition::LAST_IDS (u8::MAX) is needed for the incremental_id tests.
		let mut partitions: Vec<u8> = (0..40).collect();
		partitions.push(partition::LAST_IDS);
		let mut storage = IndexedDbClient::open("test_db", partitions).await
			.expect("failed to open IndexedDB");
		test_suite::run_all(&mut storage).await;
	}
}

