//! Implementation of the `StorageAdaptor` trait that can be used with
//! pure binary key-value stores.

use std::borrow::{BorrowMut, Cow};
use std::io::{self, Cursor};
use std::collections::BTreeMap;
use std::pin::Pin;

use anyhow::Context;
use bitcoin::hex::DisplayHex;
use futures::stream::Stream;
use futures::StreamExt;
use log::error;

use crate::persist::adaptor::{SortKey, StorageAdaptor, Query, Record};


/// Trait to be implemented for key-value stores to work with
/// [KeyValueStorageAdaptor]
//TODO(stevenroose) should self be mut or not?
#[async_trait]
pub trait KeyValueStore {
	/// Store the key-value entry, return exiting entry if any
	async fn put(&mut self, key: &[u8], value: &[u8]) -> anyhow::Result<Option<Vec<u8>>>;

	/// Get the value stored for the given key
	async fn get(&self, key: &[u8]) -> anyhow::Result<Option<Vec<u8>>>;

	/// Delete and return the value stored for the given key
	async fn delete(&mut self, key: &[u8]) -> anyhow::Result<Option<Vec<u8>>>;

	/// Iterate over values between the start and stop keys
	async fn iterate_range<'a>(
		&'a self,
		start: &[u8],
		stop: Option<&[u8]>,
	) -> Pin<Box<dyn Stream<Item = anyhow::Result<Vec<u8>>> + Send + 'a>>;
}

#[async_trait]
impl KeyValueStore for BTreeMap<Box<[u8]>, Box<[u8]>> {
	async fn put(&mut self, key: &[u8], value: &[u8]) -> anyhow::Result<Option<Vec<u8>>> {
		Ok(self.insert(key.into(), value.into()).map(|v| v.into()))
	}

	async fn get(&self, key: &[u8]) -> anyhow::Result<Option<Vec<u8>>> {
		Ok(self.get(key).map(|b| b.to_vec()))
	}

	async fn delete(&mut self, key: &[u8]) -> anyhow::Result<Option<Vec<u8>>> {
		Ok(self.remove(key).map(|b| b.to_vec()))
	}

	async fn iterate_range<'a>(
		&'a self,
		start: &[u8],
		stop: Option<&[u8]>,
	) -> Pin<Box<dyn Stream<Item = anyhow::Result<Vec<u8>>> + Send + 'a>> {
		// I can't get borrowck to accept the slices in the range..
		let start = Box::<[u8]>::from(start);
		let iter = if let Some(stop) = stop {
			let stop = Box::<[u8]>::from(stop);
			self.range(start..stop)
		} else {
			self.range(start..)
		};
		Box::pin(futures::stream::iter(iter.map(|(_k, v)| Ok(v.to_vec()))))
	}
}

pub struct KeyValueStorageAdaptor {
	store: Box<dyn KeyValueStore + Send + Sync + 'static>,
}

// # Memory map inside the data table
//
// We store two type of key-value pairs
// - plain records
//   - key: partition + primary key
//   - value: record data, last sort key
// - index based on sort_key
//   - key: partition + sort key (empty if no sort key, but we do keep an entry)
//   - value: series of primary keys with size prefix, no ordering

const RECORD_SECTION: u8 = 0;
const INDEX_SECTION: u8 = 1;

// consider smallvec or arrayvec with size 37
fn record_key(partition: u8, pk: &[u8]) -> Vec<u8> {
	let mut ret = Vec::with_capacity(pk.len() + 2);
	ret.push(RECORD_SECTION);
	ret.push(partition);
	ret.extend(pk);
	ret
}

fn index_key(partition: u8, sort_key: &[u8]) -> Vec<u8> {
	let mut ret = Vec::with_capacity(sort_key.len() + 2);
	ret.push(INDEX_SECTION);
	ret.push(partition);
	ret.extend(sort_key);
	ret
}

struct RecordEncoding<'a> {
	record_data: &'a [u8],
	last_sort_key: Option<&'a [u8]>,
}

impl<'a> RecordEncoding<'a> {
	fn encode(&self) -> Vec<u8> {
		let mut buf = Vec::with_capacity(
			2 + self.record_data.len() + self.last_sort_key.map(|v| v.len()).unwrap_or(0),
		);

		buf.emit_compact_size(self.record_data.len() as u64).unwrap();
		buf.emit_slice(&self.record_data).unwrap();

		buf.emit_compact_size(self.last_sort_key.map(|v| v.len()).unwrap_or(0) as u64).unwrap();
		if let Some(ref sk) = self.last_sort_key {
			buf.emit_slice(sk).unwrap();
		}

		buf
	}

	fn decode(bytes: &'a [u8]) -> Result<Self, io::Error> {
		let mut cur = Cursor::new(bytes);

		let record = cur.read_compact_size_slice()?;
		let sort_key = cur.read_compact_size_slice()?;
		let last_sort_key = if sort_key.len() == 0 {
			None
		} else {
			Some(sort_key)
		};

		Ok(Self { record_data: record, last_sort_key })
	}

	fn to_record(&self, partition: u8, pk: &[u8]) -> Record {
		Record {
			partition: partition,
			pk: pk.to_vec(),
			sort_key: self.last_sort_key.map(|b| SortKey::from_bytes(b.to_vec())),
			data: self.record_data.to_vec(),
		}
	}
}

struct IndexEncoding<'a> {
	// we keep the raw data intact because it's pretty efficient to look into it
	raw_data: Cow<'a, [u8]>,
}

impl<'a> IndexEncoding<'a> {
	fn new_owned(raw_data: Vec<u8>) -> Self {
		Self { raw_data: Cow::Owned(raw_data) }
	}

	fn new(raw_data: &'a [u8]) -> Self {
		Self { raw_data: Cow::Borrowed(raw_data) }
	}

	fn pks(&self) -> impl Iterator<Item = &[u8]> {
		let mut remaining = &self.raw_data.as_ref()[..];
		std::iter::from_fn(move || {
			if remaining.is_empty() {
				return None;
			}

			let size = remaining[0] as usize;
			remaining = &remaining[1..];

			if remaining.len() < size {
				return None;
			}

			let item = &remaining[..size];
			remaining = &remaining[size..];

			Some(item)
		})
	}

	fn remove_pk(&mut self, pk: &[u8]) -> bool {
		let mut ret = false;
		let mut buf = Vec::with_capacity(self.raw_data.len());
		for k in self.pks() {
			if k != pk {
				buf.push(k.len() as u8);
				buf.extend(k);
			} else {
				ret = true;
			}
		}
		self.raw_data = Cow::Owned(buf);
		ret
	}

	/// add key if not yet present
	fn add_pk(&mut self, pk: &[u8]) -> bool {
		if self.pks().any(|k| k == pk) {
			false
		} else {
			self.raw_data.to_mut().push(pk.len() as u8);
			self.raw_data.to_mut().extend(pk);
			true
		}
	}
}

impl KeyValueStorageAdaptor {
	/// Create a new [KeyValueStorageAdaptor] for the given key-value store
	pub fn new(store: Box<dyn KeyValueStore + Send + Sync + 'static>) -> Self {
		Self { store }
	}

	/// Create a new [KeyValueStorageAdaptor] with an in-memory BTreeMap backend
	pub fn new_memory() -> Self {
		Self {
			store: Box::new(BTreeMap::new()),
		}
	}

	async fn remove_index(&mut self, partition: u8, sort_key: &[u8], pk: &[u8]) -> anyhow::Result<()> {
		let key = index_key(partition, sort_key);
		if let Some(value) = self.store.get(&key).await? {
			let mut index = IndexEncoding::new_owned(value.clone());
			if index.remove_pk(pk) {
				self.store.put(&key, &index.raw_data).await?;
			}
		}
		Ok(())
	}

	async fn insert_index(&mut self, partition: u8, sort_key: &[u8], pk: &[u8]) -> anyhow::Result<()> {
		let key = index_key(partition, sort_key);
		let value = self.store.get(&key).await?.unwrap_or_default();
		let mut index = IndexEncoding::new_owned(value.into());
		if index.add_pk(pk) {
			self.store.put(&key, &index.raw_data).await?;
		}
		Ok(())
	}
}

#[async_trait]
impl StorageAdaptor for KeyValueStorageAdaptor {
	async fn put(&mut self, record: Record) -> anyhow::Result<()> {
		let encoded_record = RecordEncoding {
			record_data: &record.data,
			last_sort_key: record.sort_key.as_ref().map(|v| v.as_bytes()),
		};
		let record_key = record_key(record.partition, &record.pk);

		if let Some(old) = self.store.put(&record_key, &encoded_record.encode()).await? {
			// remove old sortkey if present
			match RecordEncoding::decode(&old) {
				Ok(old) => {
					let old_sk_bytes = old.last_sort_key.unwrap_or(&[]);
					let new_sk_bytes = record.sort_key.as_ref().map(|k| k.as_bytes()).unwrap_or(&[]);
					if old_sk_bytes != new_sk_bytes {
						// need to remove the old sortkey from index
						self.remove_index(record.partition, old_sk_bytes, &record.pk).await?;
					}
				},
				Err(e) => error!("Data corruption: corrupt old record encoding: {:#}", e),
			}
		}

		// then insert new sort key (or empty key if no sort key)
		let sort_key_bytes = record.sort_key.as_ref().map(|k| k.as_bytes()).unwrap_or(&[]);
		self.insert_index(record.partition, sort_key_bytes, &record.pk).await?;

		Ok(())
	}

	async fn get(&self, partition: u8, pk: &[u8]) -> anyhow::Result<Option<Record>> {
		let key = record_key(partition, pk);
		let value = match self.store.get(&key).await? {
			Some(v) => v,
			None => return Ok(None),
		};
		let record = RecordEncoding::decode(&value).with_context(|| format!(
			"data corruption: invalid stored record for key {} in partition {}",
			partition, pk.as_hex(),
		))?;

		Ok(Some(record.to_record(partition, pk)))
	}

	async fn delete(&mut self, partition: u8, pk: &[u8]) -> anyhow::Result<Option<Record>> {
		let key = record_key(partition, pk);
		let value = match self.store.delete(&key).await? {
			Some(v) => v,
			None => return Ok(None),
		};
		let record = RecordEncoding::decode(&value).with_context(|| format!(
			"data corruption: invalid stored record for key {} in partition {}",
			partition, pk.as_hex(),
		))?;

		// Always remove from index (use empty key if no sort key)
		let sk = record.last_sort_key.unwrap_or(&[]);
		self.remove_index(partition, sk, pk).await?;

		Ok(Some(record.to_record(partition, pk)))
	}

	async fn get_all(&self, partition: u8) -> anyhow::Result<Vec<Record>> {
		// Iterate through all index entries (including empty sort key)
		let index_start = index_key(partition, &[]);
		let index_stop = if let Some(next) = partition.checked_add(1) {
			Some(index_key(next, &[]))
		} else {
			None
		};

		let mut index_values = if let Some(stop) = index_stop {
			self.store.iterate_range(&index_start, Some(&stop)).await
		} else {
			self.store.iterate_range(&index_start, None).await
		};

		let mut ret = Vec::new();
		while let Some(res) = index_values.next().await {
			let value = res?;
			let index = IndexEncoding::new(&value);
			for pk in index.pks() {
				let record_key = record_key(partition, pk);
				let record_value = self.store.get(&record_key).await?.with_context(|| format!(
					"data corruption: index entry without record: {}",
					str::from_utf8(pk).unwrap_or("<non-utf8>"),
				))?;
				let record = RecordEncoding::decode(&record_value).with_context(|| format!(
					"data corruption: invalid record for key {}",
					str::from_utf8(pk).unwrap_or("<non-utf8>"),
				))?;
				ret.push(record.to_record(partition, pk));
			}
		}

		Ok(ret)
	}

	async fn query(&self, query: Query) -> anyhow::Result<Vec<Record>> {
		let part = query.partition;

		// Query only returns records with sort keys
		// Start from the first non-empty sort key if no start is specified
		let start = if let Some(ref start_key) = query.start {
			index_key(part, start_key.as_bytes())
		} else {
			// Skip the empty sort key entry by starting from the first byte
			index_key(part, &[0])
		};

		let stop = if let Some(next) = part.checked_add(1) {
			Some(index_key(next, &[]))
		} else {
			None
		};

		let mut values = if let Some(stop) = stop {
			self.store.iterate_range(&start, Some(&stop)).await
		} else {
			self.store.iterate_range(&start, None).await
		};

		let mut ret = Vec::with_capacity(query.limit.unwrap_or(0));
		while let Some(res) = values.next().await {
			let value = res?;
			let index = IndexEncoding::new(&value);
			for pk in index.pks() {
				let record_key = record_key(part, pk);
				let record_value = self.store.get(&record_key).await?.with_context(|| format!(
					"data corruption: sort key without record: {}",
					str::from_utf8(pk).unwrap_or("<non-utf8>"),
				))?;
				let record = RecordEncoding::decode(&record_value).with_context(|| format!(
					"data corruption: invalid record for key {}",
					str::from_utf8(pk).unwrap_or("<non-utf8>"),
				))?;
				let record = record.to_record(part, pk);

				// Skip records without sort keys (should not happen if index is correct)
				let Some(ref sort_key) = record.sort_key else {
					continue;
				};

				// Filter based on start and end keys
				if let Some(ref start_key) = query.start {
					if sort_key.cmp(start_key) < std::cmp::Ordering::Equal {
						continue;
					}
				}

				if let Some(ref end_key) = query.end {
					if sort_key.cmp(end_key) > std::cmp::Ordering::Equal {
						continue;
					}
				}

				ret.push(record);
				if let Some(limit) = query.limit {
					if ret.len() == limit {
						return Ok(ret);
					}
				}
			}
		}

		Ok(ret)
	}
}

trait WriteExt: io::Write {
	/// Write an 8-bit unsigned integer in little-endian.
	fn emit_u8(&mut self, v: u8) -> Result<(), io::Error> {
		self.write_all(&v.to_le_bytes())
	}

	/// Write a 16-bit unsigned integer in little-endian.
	fn emit_u16(&mut self, v: u16) -> Result<(), io::Error> {
		self.write_all(&v.to_le_bytes())
	}

	/// Write a 32-bit unsigned integer in little-endian.
	fn emit_u32(&mut self, v: u32) -> Result<(), io::Error> {
		self.write_all(&v.to_le_bytes())
	}

	/// Write a 64-bit unsigned integer in little-endian.
	fn emit_u64(&mut self, v: u64) -> Result<(), io::Error> {
		self.write_all(&v.to_le_bytes())
	}

	/// Write the entire slice to the writer.
	fn emit_slice(&mut self, slice: &[u8]) -> Result<(), io::Error> {
		self.write_all(slice)
	}

	/// Write a value in compact size aka "VarInt" encoding.
	fn emit_compact_size(&mut self, value: impl Into<u64>) -> Result<usize, io::Error> {
		let value = value.into();
		match value {
			0..=0xFC => {
				self.emit_u8(value as u8)?;
				Ok(1)
			},
			0xFD..=0xFFFF => {
				self.emit_u8(0xFD)?;
				self.emit_u16(value as u16)?;
				Ok(3)
			},
			0x10000..=0xFFFFFFFF => {
				self.emit_u8(0xFE)?;
				self.emit_u32(value as u32)?;
				Ok(5)
			},
			_ => {
				self.emit_u8(0xFF)?;
				self.emit_u64(value)?;
				Ok(9)
			},
		}
	}
}

impl<W: io::Write + ?Sized> WriteExt for W {}

trait ReadExt: io::Read {
	/// Read an 8-bit unsigned integer in little-endian.
	fn read_u8(&mut self) -> Result<u8, io::Error> {
		let mut buf = [0; 1];
		self.read_exact(&mut buf[..])?;
		Ok(u8::from_le_bytes(buf))
	}

	/// Read a 16-bit unsigned integer in little-endian.
	fn read_u16(&mut self) -> Result<u16, io::Error> {
		let mut buf = [0; 2];
		self.read_exact(&mut buf[..])?;
		Ok(u16::from_le_bytes(buf))
	}

	/// Read a 32-bit unsigned integer in little-endian.
	fn read_u32(&mut self) -> Result<u32, io::Error> {
		let mut buf = [0; 4];
		self.read_exact(&mut buf[..])?;
		Ok(u32::from_le_bytes(buf))
	}

	/// Read a 64-bit unsigned integer in little-endian.
	fn read_u64(&mut self) -> Result<u64, io::Error> {
		let mut buf = [0; 8];
		self.read_exact(&mut buf[..])?;
		Ok(u64::from_le_bytes(buf))
	}

	/// Read a value in compact size aka "VarInt" encoding.
	fn read_compact_size(&mut self) -> Result<u64, io::Error> {
		match self.read_u8()? {
			0xFF => {
				let x = self.read_u64()?;
				if x < 0x1_0000_0000 { // I.e., would have fit in a `u32`.
					Err(io::Error::new(io::ErrorKind::InvalidData, "non-minimal varint"))
				} else {
					Ok(x)
				}
			},
			0xFE => {
				let x = self.read_u32()?;
				if x < 0x1_0000 { // I.e., would have fit in a `u16`.
					Err(io::Error::new(io::ErrorKind::InvalidData, "non-minimal varint"))
				} else {
					Ok(x as u64)
				}
			},
			0xFD => {
				let x = self.read_u16()?;
				if x < 0xFD { // Could have been encoded as a `u8`.
					Err(io::Error::new(io::ErrorKind::InvalidData, "non-minimal varint"))
				} else {
					Ok(x as u64)
				}
			},
			n => Ok(n as u64),
		}
	}
}

impl<R: io::Read + ?Sized> ReadExt for R {}

/// Extension trait for io::Cursor.
trait CursorExt<'a> {
	/// Read a slice prefixed with their length encoded as compact size
	fn read_compact_size_slice(&mut self) -> Result<&'a [u8], io::Error>;
}

impl<'a> CursorExt<'a> for Cursor<&'a [u8]> {
	fn read_compact_size_slice(&mut self) -> Result<&'a [u8], io::Error> {
		let cur = self.borrow_mut();
		let len = cur.read_compact_size()? as usize;

		if len == 0 {
			return Ok(&[]);
		}

		if (cur.get_ref().len() - cur.position() as usize) < len {
			return Err(eof());
		}

		let ret = &cur.get_ref()[cur.position() as usize .. cur.position() as usize + len];
		cur.set_position(cur.position() + len as u64);

		Ok(ret)
	}
}

/// Return an unexpected end-of-file error
fn eof() -> io::Error {
	io::Error::new(io::ErrorKind::UnexpectedEof, "byte buffer unexpectedly ended")
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::persist::adaptor::test_suite;

	/// Run the full test suite against KeyValueStorageAdaptor.
	#[tokio::test]
	async fn kv_adaptor_full_test_suite() {
		let mut storage = KeyValueStorageAdaptor::new_memory();
		test_suite::run_all(&mut storage).await;
	}

	#[test]
	fn index_item_test() {
		let mut item = IndexEncoding {
			raw_data: Cow::Borrowed(&[1, 2, 2, 2, 3]),
		};

		assert_eq!(item.pks().collect::<Vec<_>>(), &[&[2][..], &[2, 3]]);

		item.add_pk(&[4, 5]);
		assert_eq!(item.pks().collect::<Vec<_>>(), &[&[2][..], &[2, 3], &[4, 5]]);

		item.remove_pk(&[2, 3]);
		assert_eq!(item.pks().collect::<Vec<_>>(), &[&[2][..], &[4, 5]]);
	}
}

