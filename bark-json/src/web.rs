use ark::lightning::{Bolt11Invoice, PaymentHash, Preimage};
use bitcoin::{address, Address, Amount, Txid, Wtxid};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct ArkAddressResponse {
    #[schema(value_type = String)]
    pub address: String,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct RefreshRequest {
    /// List of VTXO IDs to refresh
    pub vtxos: Option<Vec<String>>,
    /// Refresh VTXOs that expire within this amount of blocks
    pub threshold_blocks: Option<u32>,
    /// Refresh VTXOs that expire within this number of hours
    pub threshold_hours: Option<u32>,
    /// Force refresh all VTXOs regardless of expiry height
    pub all: Option<bool>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct BoardRequest {
    /// Amount of on-chain funds to board (in satoshis)
    pub amount_sat: Option<u64>,
    /// Whether to board all funds in the on-chain wallet
    pub all: Option<bool>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct SendRequest {
    /// The destination can be an Ark address, a BOLT11-invoice, LNURL or a lightning address
    pub destination: String,
    /// The amount to send (in satoshis). Optional for bolt11 invoices
    pub amount_sat: Option<u64>,
	/// An optional comment, only supported when paying to lightning addresses
	pub comment: Option<String>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct SendResponse {
    /// Success message
    pub message: String,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct SendOnchainRequest {
    /// The destination Bitcoin address
    pub destination: String,
    /// The amount to send (in satoshis)
    pub amount_sat: u64,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct OffboardRequest {
    /// Optional Bitcoin address to send to. If not provided, uses the onchain wallet's address
    pub address: Option<String>,
    /// List of VTXO IDs to offboard
    pub vtxos: Option<Vec<String>>,
    /// Whether to offboard all funds
    pub all: Option<bool>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct LightningInvoiceRequest {
	/// The amount to create invoice for (in satoshis)
	pub amount_sat: u64,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct LightningStatusRequest {
	/// Payment hash or invoice string
	pub filter: Option<String>,
	/// Filter by preimage
	pub preimage: Option<String>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct LightningStatusResponse {
	/// The payment hash of the invoice
	#[schema(value_type = String)]
	pub payment_hash: PaymentHash,
	/// The preimage that was used to pay the invoice
	#[schema(value_type = String)]
	pub payment_preimage: Preimage,
	/// The invoice that was paid
	#[schema(value_type = String)]
	pub invoice: Bolt11Invoice,
	/// The time the preimage was revealed
	pub preimage_revealed_at: Option<u64>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct LightningPayRequest {
	/// The invoice, offer, or lightning address to pay
	pub destination: String,
	/// The amount to send (in satoshis). Optional for bolt11 invoices with amount
	pub amount_sat: Option<u64>,
	/// An optional comment, only supported when paying to lightning addresses
	pub comment: Option<String>,
	/// Skip syncing wallet before payment
	pub no_sync: Option<bool>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct LightningPayResponse {
	/// Success message
	pub message: String,
	/// The payment preimage (for successful payments)
	#[schema(value_type = String)]
	pub preimage: Option<Preimage>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct LightningClaimRequest {
	/// Payment hash or invoice to claim; claiming all pending payments if absent
	pub payment: Option<String>,
	/// Wait for the incoming payment to settle
	pub wait: Option<bool>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct LightningClaimResponse {
	pub message: String,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct OnchainBalanceRequest {
	/// Skip syncing before computing balance
	pub no_sync: Option<bool>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct OnchainSendRequest {
	/// The destination Bitcoin address
	pub destination: String,
	/// The amount to send (in satoshis)
	pub amount_sat: u64,
	/// Skip syncing wallet
	pub no_sync: Option<bool>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct OnchainSendManyRequest {
	/// List of destinations in format "address:amount"
	pub destinations: Vec<String>,
	/// Sends the transaction immediately instead of waiting
	pub immediate: Option<bool>,
	/// Skip syncing wallet
	pub no_sync: Option<bool>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct OnchainDrainRequest {
	/// The destination Bitcoin address
	pub destination: String,
	/// Skip syncing wallet
	pub no_sync: Option<bool>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct OnchainUtxosRequest {
	/// Skip syncing before fetching UTXOs
	pub no_sync: Option<bool>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct OnchainTransactionsRequest {
	/// Skip syncing before fetching transactions
	pub no_sync: Option<bool>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct ExitStatusRequest {
	/// The VTXO to check the exit status of
	pub vtxo: String,
	/// Whether to include the detailed history of the exit process
	pub history: Option<bool>,
	/// Whether to include the exit transactions and their CPFP children
	pub transactions: Option<bool>,
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct ExitListRequest {
	/// Whether to include the detailed history of the exit process
	pub history: Option<bool>,
	/// Whether to include the exit transactions and their CPFP children
	pub transactions: Option<bool>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct ExitStartRequest {
	/// The ID of VTXOs to unilaterally exit
	pub vtxos: Option<Vec<String>>,
	/// Whether to exit all VTXOs
	pub all: Option<bool>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct ExitStartResponse {
	pub message: String,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct ExitProgressRequest {
	/// Wait until the exit is completed
	pub wait: Option<bool>,
	/// Sets the desired fee-rate in sats/kvB to use broadcasting exit transactions
	pub fee_rate: Option<u64>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct ExitClaimRequest {
	/// The destination Bitcoin address
	pub destination: String,
	/// Skip syncing wallet
	pub no_sync: Option<bool>,
	/// The ID of an exited VTXO to be claimed
	pub vtxos: Option<Vec<String>>,
	/// Claim all exited VTXOs
	pub all: Option<bool>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct ExitClaimResponse {
	pub message: String,
}

// COPIED FROM HAL ------------------------------------
#[derive(Clone, PartialEq, Eq, Debug, Deserialize, Serialize, utoipa::ToSchema)]
pub struct InputScriptInfo {
	pub hex: Option<Vec<u8>>,
	pub asm: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Debug, Deserialize, Serialize, utoipa::ToSchema)]
pub struct InputInfo {
	pub prevout: Option<String>,
	#[schema(value_type = String, nullable = true)]
	pub txid: Option<Txid>,
	pub vout: Option<u32>,
	pub script_sig: Option<InputScriptInfo>,
	pub sequence: Option<u32>,
	pub witness: Option<Vec<Vec<u8>>>,
}

#[derive(Clone, PartialEq, Eq, Debug, Deserialize, Serialize, utoipa::ToSchema)]
pub struct OutputScriptInfo {
	pub hex: Option<Vec<u8>>,
	pub asm: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none", rename = "type")]
	pub type_: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(value_type = String, nullable = true)]
	pub address: Option<Address<address::NetworkUnchecked>>,
}

#[derive(Clone, PartialEq, Eq, Debug, Deserialize, Serialize, utoipa::ToSchema)]
pub struct OutputInfo {
	#[schema(value_type = u64, nullable = true)]
	pub value: Option<Amount>,
	pub script_pub_key: Option<OutputScriptInfo>,
}

#[derive(Clone, PartialEq, Eq, Debug, Deserialize, Serialize, utoipa::ToSchema)]
pub struct TransactionInfo {
	#[schema(value_type = String)]
	pub txid: Option<Txid>,
	#[schema(value_type = String)]
	pub wtxid: Option<Wtxid>,
	pub size: Option<usize>,
	pub weight: Option<usize>,
	pub vsize: Option<usize>,
	pub version: Option<i32>,
	pub locktime: Option<u32>,
	pub inputs: Option<Vec<InputInfo>>,
	pub outputs: Option<Vec<OutputInfo>>,
	pub total_output_value: Option<u64>,
}

