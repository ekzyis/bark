
#[macro_use] extern crate lazy_static;
#[macro_use] extern crate serde;
pub extern crate bitcoin;

pub mod cpfp;
pub mod fee;

#[cfg(feature = "bdk")]
pub mod bdk;
#[cfg(feature = "esplora")]
pub mod esplora;
#[cfg(feature = "rpc")]
pub mod rpc;

mod serialize;

pub use mbitcoin::{
	AmountExt, FeeRateExt, TaprootSpendInfoExt, KeypairExt, TransactionExt, TxOutExt,
};

#[path = "bitcoin.rs"]
mod mbitcoin;

use std::fmt;
use std::str::FromStr;

use bitcoin::{Amount, BlockHash};
use bitcoin::hashes::Hash;

/// The number of confirmations after which we don't expect a
/// re-org to ever happen.
pub const DEEPLY_CONFIRMED: BlockHeight = 100;

pub const P2TR_DUST_VB: u64 = 110;
/// 330 satoshis
pub const P2TR_DUST_SAT: u64 = P2TR_DUST_VB * 3;
pub const P2TR_DUST: Amount = Amount::from_sat(P2TR_DUST_SAT);

pub const P2WPKH_DUST_VB: u64 = 90;
/// 294 satoshis
pub const P2WPKH_DUST_SAT: u64 = P2WPKH_DUST_VB * 3;
pub const P2WPKH_DUST: Amount = Amount::from_sat(P2WPKH_DUST_SAT);

pub const P2PKH_DUST_VB: u64 = 182;
/// 546 satoshis
pub const P2PKH_DUST_SAT: u64 = P2PKH_DUST_VB * 3;
pub const P2PKH_DUST: Amount = Amount::from_sat(P2PKH_DUST_SAT);

pub const P2SH_DUST_VB: u64 = 180;
/// 540 satoshis
pub const P2SH_DUST_SAT: u64 = P2SH_DUST_VB * 3;
pub const P2SH_DUST: Amount = Amount::from_sat(P2SH_DUST_SAT);

pub const P2WSH_DUST_VB: u64 = 110;
/// 330 satoshis
pub const P2WSH_DUST_SAT: u64 = P2WSH_DUST_VB * 3;
pub const P2WSH_DUST: Amount = Amount::from_sat(P2WSH_DUST_SAT);

/// Witness weight of a taproot keyspend.
pub const TAPROOT_KEYSPEND_WEIGHT: usize = 66;

/// Type representing a block height in the bitcoin blockchain.
pub type BlockHeight = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockRef {
	bytes: [u8; 36],
}

impl BlockRef {
	pub fn new(hash: BlockHash, height: BlockHeight) -> Self {
		let mut bytes = [0u8; 36];

		bytes[0..32].copy_from_slice(&hash[..]);
		bytes[32..36].copy_from_slice(&height.to_le_bytes());
		Self { bytes }
	}

	pub fn from_byte_array(bytes: [u8; 36]) -> Self {
		Self { bytes}
	}

	pub fn from_slice(bytes: &[u8]) -> Result<Self, BlockRefParseError> {
		if bytes.len() != 36 {
			return Err(BlockRefParseError);
		}

		let mut target = [0u8; 36];
		target.copy_from_slice(bytes);
		Ok(Self::from_byte_array(target))
	}

	pub fn hash(&self) -> BlockHash {
		let mut arr : [u8; 32] = self.bytes[0..32].try_into().unwrap();
		arr.copy_from_slice(&self.bytes[0..32]);
		BlockHash::from_byte_array(arr)
	}

	pub fn height(&self) -> BlockHeight {
		BlockHeight::from_le_bytes(self.bytes[32..36].try_into().unwrap())
	}
}
impl fmt::Display for BlockRef {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}:{}", self.hash(), self.height())
	}
}

#[derive(thiserror::Error, Debug)]
#[error("Failed to parse BlockRef")]
pub struct BlockRefParseError;

impl FromStr for BlockRef {
	type Err = BlockRefParseError;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		let parts = s.split(':').collect::<Vec<&str>>();

		let hash = BlockHash::from_str(parts[0]).map_err(|_| BlockRefParseError)?;
		let height = BlockHeight::from_str(parts[1]).map_err(|_| BlockRefParseError)?;

		Ok(Self::new(hash, height))
	}
}

#[cfg(feature = "bdk")]
impl From<bdk_wallet::chain::BlockId> for BlockRef {
	fn from(id: bdk_wallet::chain::BlockId) -> Self {
		Self::new(id.hash, id.height)
	}
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum TxStatus {
	Confirmed(BlockRef),
	Mempool,
	NotFound,
}

impl TxStatus {
	pub fn confirmed_height(&self) -> Option<BlockHeight> {
		match self {
			TxStatus::Confirmed(block_ref) => Some(block_ref.height()),
			_ => None,
		}
	}

	pub fn confirmed_in(&self) -> Option<BlockRef> {
		match self {
			TxStatus::Confirmed(block_ref) => Some(*block_ref),
			_ => None,
		}
	}
}

#[cfg(test)]
pub mod test {
	use super::*;

	#[test]
	fn test_block_ref_str_roundtrip() {
		let input = "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f:0";
		let block_ref = BlockRef::from_str(input).unwrap();
		let output = block_ref.to_string();
		assert_eq!(input, output);
	}
}

