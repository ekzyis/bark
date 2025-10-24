use serde::{Serialize, Deserialize};
use serde::Serializer;
use serde::Deserializer;

use std::str::FromStr;

use crate::BlockRef;

impl Serialize for BlockRef {
	fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
		if s.is_human_readable() {
			s.serialize_str(&self.to_string())
		} else {
			s.serialize_bytes(&self.bytes)
		}
	}
}

impl<'de> Deserialize<'de> for BlockRef {
	fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		if d.is_human_readable() {
			let s = String::deserialize(d)?;
			Ok(BlockRef::from_str(&s).map_err(serde::de::Error::custom)?)
		} else {
			let bytes = Vec::<u8>::deserialize(d)?;
			Ok(BlockRef::from_slice(&bytes).map_err(serde::de::Error::custom)?)
		}
	}
}

#[cfg(test)]
mod test {
	use super::*;

	#[test]
	fn test_block_ref_str_roundtrip() {
		let input = "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f:0";
		let block_ref = BlockRef::from_str(input).expect("Failed to parse BlockRef");

		let json_str = serde_json::to_string(&block_ref).expect("Failed to serialize BlockRef");
		let block_ref2 = serde_json::from_str::<BlockRef>(&json_str).expect("Failed to deserialize BlockRef");

		assert_eq!(block_ref, block_ref2);
	}
}