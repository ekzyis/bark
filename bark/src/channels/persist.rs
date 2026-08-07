//! Persistence seams for the embedded channel node.
//!
//! Two layers live here. [`ChannelNodeStore`] is the wallet-side storage
//! seam — synchronous, because every implementation is a blocking local
//! store (rusqlite) and because LDK's monitor-persistence trait is itself
//! synchronous. On top of it sit the two LDK-facing adapters:
//! [`NodeMonitorPersist`] (the persist-before-sign monitor contract) and
//! [`NodeManagerStore`] (the async [`KVStore`] the background driver
//! persists the singleton `ChannelManager` blob through).

use std::io::Cursor;
use std::sync::Arc;

use bitcoin::{Amount, OutPoint, Txid};
use tokio_util::sync::CancellationToken;

use lightning::chain::chainmonitor::Persist;
use lightning::chain::channelmonitor::{ChannelMonitor, ChannelMonitorUpdate};
use lightning::chain::ChannelMonitorUpdateStatus;
use lightning::events::bump_transaction::AnchorDescriptor;
use lightning::ln::chan_utils::HTLCOutputInCommitment;
use lightning::sign::{ChannelDerivationParameters, SpendableOutputDescriptor};
use lightning::util::async_poll::AsyncResult;
use lightning::util::persist::{
	KVStore, MonitorName, CHANNEL_MANAGER_PERSISTENCE_KEY,
	CHANNEL_MANAGER_PERSISTENCE_PRIMARY_NAMESPACE, CHANNEL_MANAGER_PERSISTENCE_SECONDARY_NAMESPACE,
};
use lightning::util::ser::{Readable, Writeable};

use ark::VtxoId;
use bark_channels::node::Signer;

use crate::actions::WalletActionCheckpoint;
use crate::persist::models::StoredExit;

/// A durably captured `BumpTransaction::ChannelClose` event — the complete
/// payload, persisted before the event is acknowledged (LDK does not
/// redeliver an acknowledged event). Keyed by the claim id; LDK may
/// re-emit for the same claim with fresher fee figures, so writes are
/// idempotent upserts where the latest payload wins.
#[derive(Debug, Clone)]
pub struct ChannelCloseEventRecord {
	/// Hex of LDK's `ClaimId`.
	pub claim_id: String,
	/// Hex of the channel id.
	pub channel_id: String,
	/// The counterparty node id, hex.
	pub counterparty_node_id: String,
	pub commitment_txid: Txid,
	pub commitment_tx: Vec<u8>,
	pub package_target_feerate_sat_per_kwu: u32,
	pub commitment_fee_sat: u64,
	/// LDK's `AnchorDescriptor`, encoded.
	pub anchor_descriptor: Vec<u8>,
	/// The pending-HTLC descriptor list, encoded (empty while the node
	/// carries no HTLCs; the column exists so the schema never changes
	/// under a payments-bearing deployment).
	pub pending_htlcs: Vec<u8>,
}

/// The persisted channel record: born at the cosign (state `cosigned`),
/// from which point the client's unilateral exit story exists — the
/// signed backing VTXO, the cosigned bridge and its aggregate signature,
/// and the admission values pinned at open (never re-read from live ark
/// info for an existing channel).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelRecord {
	/// Hex of the permanent BOLT channel id.
	pub channel_id: String,
	/// The client-chosen stable join key, unique per channel.
	pub user_channel_id: u128,
	/// The server's channel node id, hex.
	pub counterparty_node_id: String,
	pub backing_vtxo_id: VtxoId,
	/// The signed backing VTXO (`Vtxo<Full>` protocol encoding).
	pub backing_vtxo: Vec<u8>,
	/// The unsigned bridge transaction (consensus encoding); the witness
	/// is [Self::bridge_signature].
	pub bridge_tx: Vec<u8>,
	/// The 64-byte aggregated bridge signature.
	pub bridge_signature: Vec<u8>,
	pub funding_txid: Txid,
	pub funding_vout: u32,
	pub funding_redeem_script: Vec<u8>,
	pub pinned_exit_delta: u16,
	pub pinned_max_vtxo_exit_depth: u16,
	pub pinned_claim_slack: u16,
	pub expiry_height: u32,
	/// The synthetic confirmation position, allocated and persisted
	/// before the node is ever fed it.
	pub scid: Option<(u32, u32)>,
	pub state: ChannelRecordState,
	pub confirmation_fed: bool,
	pub close_observed: bool,
	pub close_reason: Option<String>,
}

/// The channel record's lifecycle state; see m0044 for the semantics
/// each transition carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelRecordState {
	Cosigned,
	Registered,
	Ready,
	Exiting,
	Closed,
}

impl ChannelRecordState {
	pub fn as_str(&self) -> &'static str {
		match self {
			ChannelRecordState::Cosigned => "cosigned",
			ChannelRecordState::Registered => "registered",
			ChannelRecordState::Ready => "ready",
			ChannelRecordState::Exiting => "exiting",
			ChannelRecordState::Closed => "closed",
		}
	}

	pub fn from_str(s: &str) -> anyhow::Result<ChannelRecordState> {
		Ok(match s {
			"cosigned" => ChannelRecordState::Cosigned,
			"registered" => ChannelRecordState::Registered,
			"ready" => ChannelRecordState::Ready,
			"exiting" => ChannelRecordState::Exiting,
			"closed" => ChannelRecordState::Closed,
			other => anyhow::bail!("unknown channel record state: {}", other),
		})
	}
}

/// The wallet-side storage seam for the embedded channel node: monitor
/// blobs, the manager singleton, the broadcast capture, captured
/// spendable outputs, captured channel-close events, the channel
/// records, and the open action's atomic creation.
///
/// Synchronous by design (see the module doc). Implementations must make
/// each method atomic and must never report success for a write that did
/// not commit — [`NodeMonitorPersist`] turns a failed monitor write into a
/// node stop.
pub trait ChannelNodeStore: Send + Sync + 'static {
	fn upsert_channel_monitor(&self, monitor_name: &str, monitor: &[u8]) -> anyhow::Result<()>;
	fn archive_channel_monitor(&self, monitor_name: &str) -> anyhow::Result<()>;
	/// Every live (un-archived) monitor blob, for node reload.
	fn load_channel_monitors(&self) -> anyhow::Result<Vec<(String, Vec<u8>)>>;

	fn upsert_channel_manager(&self, manager: &[u8]) -> anyhow::Result<()>;
	fn load_channel_manager(&self) -> anyhow::Result<Option<Vec<u8>>>;

	/// Capture an LDK-originated transaction durably — the audit that no
	/// requested broadcast was silently dropped. Nothing reads the capture
	/// back on the recovery path (the wallet obtains what it broadcasts
	/// through its own paths). Idempotent per txid.
	fn queue_broadcast(&self, txid: Txid, tx: &[u8]) -> anyhow::Result<()>;

	fn upsert_spendable_output(
		&self, outpoint: OutPoint, descriptor: &[u8], channel_id: Option<&str>,
	) -> anyhow::Result<()>;
	/// EVERY persisted descriptor for the channel (its outpoint, the
	/// active sweep attempt when one was built, and the abandoned flag).
	/// Not filtered by any swept marker: swept-ness is derived from the
	/// exit state's confirmed sweeps, so terminal accounting rests only
	/// on durable state.
	fn channel_spendable_outputs(
		&self, channel_id: &str,
	) -> anyhow::Result<Vec<SpendableOutputRow>>;
	/// Persist the output's active sweep attempt (built once, reused on
	/// every pump).
	fn set_spendable_output_attempt(
		&self, outpoint: OutPoint, sweep_txid: Txid, sweep_tx: &[u8],
	) -> anyhow::Result<()>;
	/// Clear every attempt of the channel's outputs — the commitment
	/// changed under them.
	fn reset_spendable_output_attempts(&self, channel_id: &str) -> anyhow::Result<()>;
	/// Mark the output abandoned as uneconomical at `feerate_sat_per_kwu`.
	/// Abandonment suppresses sweep attempts, never terminal accounting:
	/// the output remains a counted obligation until a confirmed sweep
	/// spends it (or rates fall and it is revisited).
	fn mark_spendable_output_abandoned(
		&self, outpoint: OutPoint, feerate_sat_per_kwu: u32,
	) -> anyhow::Result<()>;
	/// Un-abandon outputs whose recorded refusal feerate exceeds the
	/// current one — rates fell enough to retry.
	fn revisit_abandoned_spendable_outputs(
		&self, channel_id: &str, current_feerate_sat_per_kwu: u32,
	) -> anyhow::Result<()>;

	/// Record a claimable output the channel monitor announced (a
	/// `ClaimableAwaitingConfirmations` balance of `amount_sat`): an output
	/// that will, once its best block advances past the maturity height,
	/// drop from the monitor's balances and enqueue a `SpendableOutputs`
	/// event whose descriptor the node's background event handler
	/// persists. Called BEFORE every
	/// monitor best-block advance, so each output is captured while its
	/// balance is still reported; idempotent per (channel, amount) — the
	/// same balance is observed on every tick of the CSV window, and a
	/// reorg re-announces it at a fresh maturity height but the same amount.
	fn record_expected_maturity(
		&self, channel_id: &str, amount_sat: u64,
	) -> anyhow::Result<()>;
	/// How many distinct claimable outputs the monitor has ever announced
	/// for the channel: the number of `SpendableOutputs` descriptors that
	/// MUST be persisted before an empty claim view can be trusted as
	/// terminal (a matured output drops from the balances before the
	/// event handler persists its descriptor, so an empty view alone does
	/// not prove the claim was handled).
	fn count_expected_maturities(&self, channel_id: &str) -> anyhow::Result<u64>;

	fn upsert_channel_close_event(&self, event: &ChannelCloseEventRecord) -> anyhow::Result<()>;
	/// Every captured close event for the channel — a reorg recovery must
	/// be able to re-read captures the exit already consumed.
	fn channel_close_events(&self, channel_id: &str)
		-> anyhow::Result<Vec<ChannelCloseEventRecord>>;

	/// Atomically lock the input VTXO under the action's id and write the
	/// action's initial checkpoint — one transaction, so no window exists
	/// where either half is visible without the other (a checkpointed
	/// action referencing an unlocked input, or an orphaned lock nothing
	/// re-drives). Fails if the input is not currently spendable.
	fn create_channel_open_action(
		&self, input: VtxoId, checkpoint: &WalletActionCheckpoint,
	) -> anyhow::Result<()>;

	/// Insert the channel record (state `cosigned`). Idempotent for the
	/// byte-identical re-entry rebuild: a row that already exists with
	/// the same backing VTXO is a no-op; the same channel id bound to a
	/// DIFFERENT backing is an error, never an overwrite.
	fn create_channel_record(&self, record: &ChannelRecord) -> anyhow::Result<()>;
	fn get_channel_record(&self, channel_id: &str) -> anyhow::Result<Option<ChannelRecord>>;
	fn get_channel_record_by_user_channel_id(
		&self, user_channel_id: u128,
	) -> anyhow::Result<Option<ChannelRecord>>;
	fn list_channel_records(&self) -> anyhow::Result<Vec<ChannelRecord>>;
	/// Compare-and-set state transition: applied only when the current
	/// state is one of `from`; already-`to` is an idempotent no-op; any
	/// other current state errors.
	fn set_channel_record_state(
		&self, channel_id: &str, from: &[ChannelRecordState], to: ChannelRecordState,
	) -> anyhow::Result<()>;
	/// Persist the synthetic confirmation position, once. Returns false
	/// when the position is already held by ANOTHER channel (the caller
	/// derives the next candidate); re-persisting the same position for
	/// the same channel is an idempotent success.
	fn allocate_channel_scid(
		&self, channel_id: &str, height: u32, tx_index: u32,
	) -> anyhow::Result<bool>;
	fn mark_channel_confirmation_fed(&self, channel_id: &str) -> anyhow::Result<()>;
	/// Record a close observation: first observation wins; a re-emission
	/// with the same reason is a no-op, a different reason is kept out
	/// (logged by the caller).
	fn observe_channel_close(&self, channel_id: &str, reason: &str) -> anyhow::Result<()>;

	/// Atomically start a channel exit — one transaction: compare-and-set
	/// the channel record `ready -> exiting`, insert the exit entry (the
	/// initial state plus the channel payload in its own column), and
	/// create the pending movement linked to both. Retry contract: a
	/// record already `exiting` with its entry present reuses them (the
	/// existing movement id is returned, `created` false); any other
	/// state refuses rather than resurrecting.
	fn initiate_channel_exit(
		&self, channel_id: &str, entry: &StoredExit,
	) -> anyhow::Result<(crate::movement::MovementId, bool)>;

	/// The atomic inverse, valid only before the bridge broadcast (the
	/// caller checks the exit state): remove the exit entry, cancel its
	/// movement, restore the record `exiting -> ready`. Idempotent — a
	/// repeat on an already-canceled exit is a no-op.
	fn cancel_channel_exit(&self, channel_id: &str, vtxo_id: VtxoId) -> anyhow::Result<()>;

	/// Durably capture `ChannelPending`'s establishment context BEFORE
	/// the event is acknowledged — the funding redeem script exists only
	/// in that event, and the open must adopt the channel across a crash
	/// landing between the event and the action's next checkpoint.
	fn upsert_channel_establishment(
		&self, establishment: &ChannelEstablishment,
	) -> anyhow::Result<()>;
	fn get_channel_establishment(
		&self, user_channel_id: u128,
	) -> anyhow::Result<Option<ChannelEstablishment>>;
	fn delete_channel_establishment(&self, user_channel_id: u128) -> anyhow::Result<()>;
	fn delete_channel_establishment_by_channel_id(
		&self, channel_id: &str,
	) -> anyhow::Result<()>;
}

/// One persisted spendable output of a channel, with its active sweep
/// attempt when one exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpendableOutputRow {
	pub outpoint: OutPoint,
	pub descriptor: Vec<u8>,
	pub sweep_txid: Option<Txid>,
	pub sweep_tx: Option<Vec<u8>>,
	pub abandoned: bool,
}

/// The durable capture of LDK's `ChannelPending` event for an open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelEstablishment {
	pub user_channel_id: u128,
	/// Hex of the permanent BOLT channel id.
	pub channel_id: String,
	pub funding_txid: Txid,
	pub funding_vout: u32,
	/// The funding output's witness script; present on every
	/// manually-funded channel.
	pub funding_redeem_script: Option<Vec<u8>>,
}

/// The outpoint a spendable-output descriptor pays to — the storage key.
pub fn spendable_output_outpoint(descriptor: &SpendableOutputDescriptor) -> OutPoint {
	match descriptor {
		SpendableOutputDescriptor::StaticOutput { outpoint, .. } => outpoint.into_bitcoin_outpoint(),
		SpendableOutputDescriptor::DelayedPaymentOutput(d) => d.outpoint.into_bitcoin_outpoint(),
		SpendableOutputDescriptor::StaticPaymentOutput(d) => d.outpoint.into_bitcoin_outpoint(),
	}
}

/// Encodes an [`AnchorDescriptor`], which carries no `Writeable` impl of
/// its own, as the concatenation of its three parts (each self-delimiting
/// or fixed-width, so the composite needs no framing).
pub fn encode_anchor_descriptor(descriptor: &AnchorDescriptor) -> Vec<u8> {
	let mut buf = descriptor.channel_derivation_parameters.encode();
	buf.extend_from_slice(&descriptor.outpoint.encode());
	buf.extend_from_slice(&descriptor.value.to_sat().encode());
	buf
}

/// Inverse of [`encode_anchor_descriptor`].
pub fn decode_anchor_descriptor(bytes: &[u8]) -> anyhow::Result<AnchorDescriptor> {
	let mut cursor = Cursor::new(bytes);
	let channel_derivation_parameters = ChannelDerivationParameters::read(&mut cursor)
		.map_err(|e| anyhow::anyhow!("decoding channel derivation parameters: {:?}", e))?;
	let outpoint = OutPoint::read(&mut cursor)
		.map_err(|e| anyhow::anyhow!("decoding anchor outpoint: {:?}", e))?;
	let value_sat = u64::read(&mut cursor)
		.map_err(|e| anyhow::anyhow!("decoding anchor value: {:?}", e))?;
	if (cursor.position() as usize) != bytes.len() {
		anyhow::bail!("trailing bytes after anchor descriptor");
	}
	Ok(AnchorDescriptor {
		channel_derivation_parameters,
		outpoint,
		value: Amount::from_sat(value_sat),
	})
}

/// Encodes a pending-HTLC list as a `u16` count followed by each
/// [`HTLCOutputInCommitment`] (itself length-prefixed).
pub fn encode_pending_htlcs(htlcs: &[HTLCOutputInCommitment]) -> Vec<u8> {
	let count = u16::try_from(htlcs.len()).expect("commitment carries at most 966 HTLCs");
	let mut buf = count.encode();
	for htlc in htlcs {
		buf.extend_from_slice(&htlc.encode());
	}
	buf
}

/// Inverse of [`encode_pending_htlcs`].
pub fn decode_pending_htlcs(bytes: &[u8]) -> anyhow::Result<Vec<HTLCOutputInCommitment>> {
	let mut cursor = Cursor::new(bytes);
	let count = u16::read(&mut cursor)
		.map_err(|e| anyhow::anyhow!("decoding pending-HTLC count: {:?}", e))?;
	let mut htlcs = Vec::with_capacity(count as usize);
	for _ in 0..count {
		let htlc = HTLCOutputInCommitment::read(&mut cursor)
			.map_err(|e| anyhow::anyhow!("decoding pending HTLC: {:?}", e))?;
		htlcs.push(htlc);
	}
	if (cursor.position() as usize) != bytes.len() {
		anyhow::bail!("trailing bytes after pending-HTLC list");
	}
	Ok(htlcs)
}

/// Monitor persistence: the synchronous persist-before-sign contract.
///
/// A failed or aborted write must never report
/// [`ChannelMonitorUpdateStatus::Completed`] — that would let LDK sign a
/// new commitment that is not durably backed. On error the node is stopped
/// (the driver's cancellation token) before LDK even learns of the
/// failure, and [`ChannelMonitorUpdateStatus::UnrecoverableError`] is
/// returned.
pub struct NodeMonitorPersist {
	store: Arc<dyn ChannelNodeStore>,
	stop: CancellationToken,
}

impl NodeMonitorPersist {
	pub fn new(store: Arc<dyn ChannelNodeStore>, stop: CancellationToken) -> Self {
		Self { store, stop }
	}

	fn persist_blob(
		&self, monitor_name: MonitorName, monitor: &ChannelMonitor<Signer>,
	) -> ChannelMonitorUpdateStatus {
		// Full re-serialization on every update (no incremental deltas):
		// the upsert replaces the row, so initial persist and update share
		// one path.
		let name = monitor_name.to_string();
		let bytes = monitor.encode();
		match self.store.upsert_channel_monitor(&name, &bytes) {
			Ok(()) => ChannelMonitorUpdateStatus::Completed,
			Err(e) => {
				log::error!(
					"channel monitor persist failed (unrecoverable): {:#}; stopping the node", e,
				);
				self.stop.cancel();
				ChannelMonitorUpdateStatus::UnrecoverableError
			},
		}
	}
}

impl Persist<Signer> for NodeMonitorPersist {
	fn persist_new_channel(
		&self, monitor_name: MonitorName, monitor: &ChannelMonitor<Signer>,
	) -> ChannelMonitorUpdateStatus {
		self.persist_blob(monitor_name, monitor)
	}

	fn update_persisted_channel(
		&self, monitor_name: MonitorName, _monitor_update: Option<&ChannelMonitorUpdate>,
		monitor: &ChannelMonitor<Signer>,
	) -> ChannelMonitorUpdateStatus {
		self.persist_blob(monitor_name, monitor)
	}

	fn archive_persisted_channel(&self, monitor_name: MonitorName) {
		// Advisory soft-delete; the blob is retained. A failure here only
		// means the monitor keeps being loaded, which is safe.
		let name = monitor_name.to_string();
		if let Err(e) = self.store.archive_channel_monitor(&name) {
			log::warn!("archiving channel monitor failed (kept live): {:#}", e);
		}
	}
}

/// The async [`KVStore`] for the singleton serialized `ChannelManager` —
/// the background driver is its only writer and awaits each persist before
/// the next, so writes are naturally sequential and exact-bytes. Only the
/// channel-manager key exists here by design: the node runs no scorer, no
/// network-graph persistence and no sweeper, so any other key is a wiring
/// bug and fails loudly.
pub struct NodeManagerStore {
	store: Arc<dyn ChannelNodeStore>,
}

impl NodeManagerStore {
	pub fn new(store: Arc<dyn ChannelNodeStore>) -> Self {
		Self { store }
	}

	fn is_manager_key(primary_namespace: &str, secondary_namespace: &str, key: &str) -> bool {
		primary_namespace == CHANNEL_MANAGER_PERSISTENCE_PRIMARY_NAMESPACE
			&& secondary_namespace == CHANNEL_MANAGER_PERSISTENCE_SECONDARY_NAMESPACE
			&& key == CHANNEL_MANAGER_PERSISTENCE_KEY
	}

	fn unsupported(
		primary_namespace: &str, secondary_namespace: &str, key: &str,
	) -> lightning::io::Error {
		log::error!(
			"unsupported channel-node KVStore key: {}/{}/{}",
			primary_namespace, secondary_namespace, key,
		);
		lightning::io::Error::new(
			lightning::io::ErrorKind::Other,
			"the channel node persists only the channel manager",
		)
	}

	fn io_err(e: anyhow::Error, what: &str) -> lightning::io::Error {
		lightning::io::Error::new(
			lightning::io::ErrorKind::Other,
			format!("{}: {:#}", what, e),
		)
	}
}

impl KVStore for NodeManagerStore {
	fn read(
		&self, primary_namespace: &str, secondary_namespace: &str, key: &str,
	) -> AsyncResult<'static, Vec<u8>, lightning::io::Error> {
		if !Self::is_manager_key(primary_namespace, secondary_namespace, key) {
			let err = Self::unsupported(primary_namespace, secondary_namespace, key);
			return Box::pin(std::future::ready(Err(err)));
		}
		let res = self.store.load_channel_manager()
			.map_err(|e| Self::io_err(e, "loading channel manager"))
			.and_then(|manager| manager.ok_or_else(|| lightning::io::Error::new(
				lightning::io::ErrorKind::NotFound,
				"no manager blob",
			)));
		Box::pin(std::future::ready(res))
	}

	fn write(
		&self, primary_namespace: &str, secondary_namespace: &str, key: &str, buf: Vec<u8>,
	) -> AsyncResult<'static, (), lightning::io::Error> {
		if !Self::is_manager_key(primary_namespace, secondary_namespace, key) {
			let err = Self::unsupported(primary_namespace, secondary_namespace, key);
			return Box::pin(std::future::ready(Err(err)));
		}
		// Exactly the handed bytes, in call order.
		let res = self.store.upsert_channel_manager(&buf)
			.map_err(|e| Self::io_err(e, "persisting channel manager"));
		Box::pin(std::future::ready(res))
	}

	fn remove(
		&self, primary_namespace: &str, secondary_namespace: &str, key: &str, _lazy: bool,
	) -> AsyncResult<'static, (), lightning::io::Error> {
		let err = Self::unsupported(primary_namespace, secondary_namespace, key);
		Box::pin(std::future::ready(Err(err)))
	}

	fn list(
		&self, primary_namespace: &str, secondary_namespace: &str,
	) -> AsyncResult<'static, Vec<String>, lightning::io::Error> {
		if primary_namespace == CHANNEL_MANAGER_PERSISTENCE_PRIMARY_NAMESPACE
			&& secondary_namespace == CHANNEL_MANAGER_PERSISTENCE_SECONDARY_NAMESPACE
		{
			let res = self.store.load_channel_manager()
				.map_err(|e| Self::io_err(e, "listing channel manager"))
				.map(|manager| match manager {
					Some(_) => vec![CHANNEL_MANAGER_PERSISTENCE_KEY.to_owned()],
					None => vec![],
				});
			return Box::pin(std::future::ready(res));
		}
		Box::pin(std::future::ready(Ok(vec![])))
	}
}

#[cfg(test)]
mod test {
	use super::*;

	use std::str::FromStr;

	use bitcoin::secp256k1::{PublicKey, Secp256k1, SecretKey};
	use bitcoin::Txid;

	use lightning::ln::chan_utils::{
		ChannelPublicKeys, ChannelTransactionParameters, CounterpartyChannelTransactionParameters,
	};
	use lightning::ln::channel_keys::{DelayedPaymentBasepoint, HtlcBasepoint, RevocationBasepoint};
	use lightning::types::payment::PaymentHash;

	fn pk(fill: u8) -> PublicKey {
		let secp = Secp256k1::new();
		PublicKey::from_secret_key(&secp, &SecretKey::from_slice(&[fill; 32]).unwrap())
	}

	fn dummy_anchor_descriptor() -> AnchorDescriptor {
		let pubkeys = |seed: u8| ChannelPublicKeys {
			funding_pubkey: pk(seed),
			revocation_basepoint: RevocationBasepoint::from(pk(seed + 1)),
			payment_point: pk(seed + 2),
			delayed_payment_basepoint: DelayedPaymentBasepoint::from(pk(seed + 3)),
			htlc_basepoint: HtlcBasepoint::from(pk(seed + 4)),
		};
		let txid = Txid::from_str(
			"1111111111111111111111111111111111111111111111111111111111111111",
		).unwrap();
		AnchorDescriptor {
			channel_derivation_parameters: ChannelDerivationParameters {
				value_satoshis: 500_000,
				keys_id: [7; 32],
				transaction_parameters: ChannelTransactionParameters {
					holder_pubkeys: pubkeys(1),
					holder_selected_contest_delay: 144,
					is_outbound_from_holder: true,
					counterparty_parameters: Some(CounterpartyChannelTransactionParameters {
						pubkeys: pubkeys(10),
						selected_contest_delay: 144,
					}),
					funding_outpoint: Some(lightning::chain::transaction::OutPoint {
						txid, index: 0,
					}),
					splice_parent_funding_txid: None,
					channel_type_features: bark_channels::config::designated_channel_type(),
					channel_value_satoshis: 500_000,
				},
			},
			outpoint: OutPoint { txid, vout: 1 },
			value: Amount::from_sat(2_500),
		}
	}

	#[test]
	fn anchor_descriptor_roundtrip() {
		let descriptor = dummy_anchor_descriptor();
		let decoded = decode_anchor_descriptor(&encode_anchor_descriptor(&descriptor)).unwrap();
		assert_eq!(decoded, descriptor);
	}

	#[test]
	fn anchor_descriptor_trailing_bytes_refused() {
		let mut bytes = encode_anchor_descriptor(&dummy_anchor_descriptor());
		bytes.push(0);
		assert!(decode_anchor_descriptor(&bytes).is_err());
	}

	#[test]
	fn pending_htlcs_roundtrip() {
		let htlcs = vec![
			HTLCOutputInCommitment {
				offered: true,
				amount_msat: 1_000_000,
				cltv_expiry: 800_000,
				payment_hash: PaymentHash([3; 32]),
				transaction_output_index: Some(2),
			},
			HTLCOutputInCommitment {
				offered: false,
				amount_msat: 250,
				cltv_expiry: 800_144,
				payment_hash: PaymentHash([4; 32]),
				transaction_output_index: None,
			},
		];
		let decoded = decode_pending_htlcs(&encode_pending_htlcs(&htlcs)).unwrap();
		assert_eq!(decoded, htlcs);

		let empty = decode_pending_htlcs(&encode_pending_htlcs(&[])).unwrap();
		assert!(empty.is_empty());
	}
}
