
use std::{time::Duration, borrow::Cow};

use bitcoin::{Amount, OutPoint, Txid};
use bitcoin::address::{Address, NetworkUnchecked};
use bitcoin_ext::bdk::TrustedBalance;

use crate::LogMsg;


/// Marker trait for events in the `wallet` subsystem. Every implementor carries
/// a `wallet: Cow<'static, str>` field naming the wallet; the
/// [`impl_slog_wallet!`] macro enforces this at compile time.
pub trait WalletLogMsg: LogMsg {
	fn wallet(&self) -> &str;
}


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalletBalanceUnchanged {
	pub wallet: Cow<'static, str>,
	pub balance: TrustedBalance,
	pub block_height: u32,
}
impl_slog_wallet!(WalletBalanceUnchanged, TRACE,
	"Wallet balance has not changed since the previous sync");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalletBalanceUpdated {
	pub wallet: Cow<'static, str>,
	pub balance: TrustedBalance,
	pub block_height: u32,
}
impl_slog_wallet!(WalletBalanceUpdated, INFO, "Wallet balance has changed");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalletSyncStarting {
	pub wallet: Cow<'static, str>,
	pub block_height: u32,
}
impl_slog_wallet!(WalletSyncStarting, DEBUG, "Starting onchain sync of wallet");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalletSyncComplete {
	pub wallet: Cow<'static, str>,
	pub block_height: u32,
	pub old_block_height: u32,
	#[serde(with = "crate::serde_utils::duration_millis")]
	pub sync_duration: Duration,
	pub next_address: Address<NetworkUnchecked>,
}
impl_slog_wallet!(WalletSyncComplete, DEBUG, "Wallet synced to latest block");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalletSignedTx {
	pub wallet: Cow<'static, str>,
	pub txid: Txid,
	pub inputs: Vec<OutPoint>,
	#[serde(with = "crate::serde_utils::hex")]
	pub raw_tx: Vec<u8>,
	#[serde(with = "bitcoin::amount::serde::as_sat")]
	pub fee: Amount,
}
impl_slog_wallet!(WalletSignedTx, DEBUG, "Our wallet signed an onchain tx");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxEvicted {
	pub wallet: Cow<'static, str>,
	pub txid: Txid,
}
impl_slog_wallet!(TxEvicted, INFO, "Transaction evicted from wallet");


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalletReceivedBlockedAddress {
	pub wallet: Cow<'static, str>,
	pub txid: Txid,
	pub utxo: OutPoint,
}
impl_slog_wallet!(WalletReceivedBlockedAddress, WARN,
	"our wallet received funds from a blocked address");
