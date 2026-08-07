//! The channel half of a unilateral exit: the persisted payload that
//! rides the exit entry, and the driver seam through which the exit
//! machine reaches the channel node without knowing anything about LDK.

use bitcoin::{Transaction, Txid};

use bitcoin_ext::{BlockHeight, BlockRef};

/// The channel exit's persisted payload — everything the exit machine
/// needs that a generic VTXO would have carried in the wallet store (a
/// channel-funding VTXO deliberately never enters it). Stored in the exit
/// entry's own nullable column; state-update writes never touch it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelExitPayload {
	/// Hex of the BOLT channel id, the join key to the channel record.
	pub channel_id: String,
	/// The exit delta pinned at open — the bridge input's relative
	/// locktime. Validated against [Self::bridge_tx]'s input sequence at
	/// initiation; the `Processing → AwaitingDelta` handoff consumes it
	/// (a channel-funding VTXO has no signable clause to read one from).
	pub pinned_exit_delta: u16,
	/// The bridge transaction, unsigned (consensus encoding); its witness
	/// is [Self::bridge_signature].
	pub bridge_tx: Vec<u8>,
	/// The 64-byte aggregated bridge signature.
	pub bridge_signature: Vec<u8>,
	/// The signed genesis chain (each `Vtxo<Full>` protocol-encoded,
	/// genesis-first): what `exit_txids` and the transaction manager are
	/// initialized from — never `vtxo.transactions()`.
	pub signed_chain: Vec<Vec<u8>>,
	/// The full backing VTXO (protocol encoding) — the channel-record
	/// copy, hydrating every VTXO load the exit machine performs.
	pub vtxo: Vec<u8>,
	/// Reserved for the cooperative-close artifact (the closing
	/// transaction is the better exit tail once a close completed);
	/// unpopulated until cooperative close support exists.
	pub cooperative_close: Option<Vec<u8>>,
}

/// One claimable balance the driver currently knows of — either the live
/// monitor's view (opaque, no outpoint, but self-clearing once its claim
/// confirms) or a persisted spendable-output descriptor (carrying its
/// outpoint so the exit state can subtract it once a confirmed sweep
/// spends it). Both sources matter: the monitor knows of a maturing
/// output before any descriptor exists, and the descriptor outlives the
/// monitor balance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelPendingClaim {
	pub amount: bitcoin::Amount,
	/// The height the claim matures at, when the monitor knows it.
	pub claimable_height: Option<BlockHeight>,
	/// The descriptor outpoint, when this claim is a persisted
	/// descriptor. `None` for an opaque monitor balance (which needs no
	/// subtraction — it self-clears when its claim confirms).
	pub outpoint: Option<bitcoin::OutPoint>,
}

/// A commitment transaction the driver selected for the exit, with where
/// it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObtainedCommitment {
	/// Our own commitment, force-closed and taken from the live monitor
	/// (never a stored snapshot — the revoked-snapshot hazard).
	Ours(Transaction),
	/// The counterparty's commitment, already confirmed on-chain.
	Theirs { tx: Transaction, confirmed: BlockRef },
}

/// One sweep transaction the driver built for a matured commitment
/// output — self-fee-paying, broadcast directly by the exit state (never
/// tracked, anchored, or CPFP'd). The commitment itself is not returned
/// this way: the exit obtains it from the durable close-event capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelBroadcast {
	pub txid: Txid,
	pub tx: Transaction,
	/// The swept output's family, derived from its descriptor: our
	/// commitment's delayed output, or our balance on a counterparty
	/// commitment.
	pub sweep_kind: crate::exit::models::ChannelSweepKind,
}

/// The seam through which a channel exit drives its node. The exit crate
/// stays free of any Lightning types; the implementation lives with the
/// node. Durability lives in the exit state, the channel record, and the
/// node's persisted descriptors and close captures — never in the driver.
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
pub trait ChannelExitDriver: Send + Sync {
	/// Feed the node a confirmation of `tx` at its real position (the
	/// header is the caller's — it already fetched the block to locate
	/// the transaction).
	async fn feed_confirmation(
		&self, channel_id: &str, tx: &Transaction, header: bitcoin::block::Header,
		height: BlockHeight, tx_index: u32,
	) -> anyhow::Result<()>;

	/// Feed the node an unconfirmation (reorg) of `txid`.
	async fn feed_unconfirmation(&self, channel_id: &str, txid: Txid) -> anyhow::Result<()>;

	/// The commitment transaction this exit resolves through: a
	/// counterparty commitment if one already spent the funding, else
	/// force-close and return our own — from the durable close-event
	/// capture, whose bytes came off the live monitor at emission (never
	/// a stored pre-close snapshot). `None` means the force-close is in
	/// flight and its capture has not landed yet: ask again next tick.
	async fn obtain_commitment(
		&self, channel_id: &str, funding_txid: Txid,
	) -> anyhow::Result<Option<ObtainedCommitment>>;

	/// One driver tick at `tip`: advance the node's chain view (recording
	/// announced maturities first — see the expectation ledger) and build
	/// or reload one self-fee-paying sweep per matured output. The caller
	/// broadcasts the returned sweeps directly, each tick, until they
	/// confirm.
	async fn pump(
		&self, channel_id: &str, tip: BlockHeight,
	) -> anyhow::Result<Vec<ChannelBroadcast>>;

	/// Whether the node is healthy enough for the exit to keep
	/// progressing — checked again at the terminal transition, not only
	/// at entry, so a node that stops mid-tick cannot race a terminal
	/// write.
	async fn healthy(&self) -> bool;

	/// Reset the channel's persisted sweep attempts: the commitment
	/// changed under them, so their inputs no longer exist and new
	/// attempts must build against the winner.
	async fn reset_sweep_attempts(&self, channel_id: &str) -> anyhow::Result<()>;

	/// The outputs still owed to the wallet: the live monitor's
	/// `get_claimable_balances` (opaque, self-clearing) UNIONED with
	/// EVERY persisted descriptor for the channel (each carrying its
	/// outpoint — abandoned descriptors included: "abandoned" suppresses
	/// sweep attempts, never terminal accounting). The exit state
	/// subtracts descriptor outpoints spent by its confirmed sweeps; the
	/// exit is terminal only when the remainder is empty and everything
	/// is hash-stably confirmed. Swept-ness is therefore a function of
	/// durable state (descriptors + the state's confirmed sweeps), never
	/// a separate mutable flag.
	async fn pending_claims(&self, channel_id: &str) -> anyhow::Result<Vec<ChannelPendingClaim>>;

	/// How many output maturities the monitor has announced for the
	/// channel over its life (see the store's `record_expected_maturity`).
	/// The exit trusts an empty claim view as terminal only once it holds
	/// a persisted descriptor for every one of them: a matured output
	/// drops from `pending_claims` a drain before its descriptor is
	/// persisted, so the count is what proves that asynchronous
	/// persistence caught up rather than the exit racing ahead of it.
	/// The exit floors this at one — a commitment owes the client exactly
	/// one output, and a late-fed confirmation can mature it without the
	/// ledger ever seeing an awaiting balance (see the terminal gate).
	async fn expected_maturity_count(&self, channel_id: &str) -> anyhow::Result<u64>;
}
