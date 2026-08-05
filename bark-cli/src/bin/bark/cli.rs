use bitcoin::Amount;
use clap::builder::BoolishValueParser;
use clap::Parser;

/// The full version string we show in our binary.
/// (BARK_VERSION and GIT_HASH are set in build.rs)
pub const FULL_VERSION: &str = concat!(env!("BARK_VERSION"), " (", env!("GIT_HASH"), ")");

fn default_datadir() -> String {
	home::home_dir().or_else(|| {
		std::env::current_dir().ok()
	}).unwrap_or_else(|| {
		"./".into()
	}).join(".bark").display().to_string()
}

#[derive(Parser)]
#[command(name = "bark", author = "Team Second <hello@second.tech>", version = FULL_VERSION, about)]
pub struct Cli {
	/// Enable verbose logging
	#[arg(
		long,
		short = 'v',
		env = "BARK_VERBOSE",
		global = true,
		value_parser = BoolishValueParser::new(),
	)]
	pub verbose: bool,
	/// Disable all terminal logging
	#[arg(
		long,
		short = 'q',
		env = "BARK_QUIET",
		global = true,
		value_parser = BoolishValueParser::new(),
	)]
	pub quiet: bool,

	/// The datadir of the bark wallet
	#[arg(long, env = "BARK_DATADIR", global = true, default_value_t = default_datadir())]
	pub datadir: String,

	/// Connect to a barkd at this URL instead of the default listen
	/// address of the barkd on this datadir.
	#[arg(long, env = "BARK_URL", global = true)]
	pub url: Option<String>,

	/// Bearer token to authenticate with. Defaults to the token in the
	/// datadir (`auth_token`).
	#[arg(long, env = "BARK_TOKEN", global = true)]
	pub token: Option<String>,

	#[command(subcommand)]
	pub command: Command,
}

#[derive(clap::Args)]
pub struct CreateOpts {
	/// Force re-create the wallet even if the datadir is not empty.
	/// Any files that would conflict will be wiped.
	#[arg(long)]
	pub force: bool,

	/// Use the mainnet bitcoin network
	#[arg(long)]
	pub mainnet: bool,
	/// Use the regtest bitcoin network
	#[arg(long)]
	pub regtest: bool,
	/// Use the signet bitcoin network
	#[arg(long)]
	pub signet: bool,
	/// Use the mutinynet bitcoin network
	#[arg(long)]
	pub mutinynet: bool,

	/// Recover a wallet with an existing BIP-39 mnemonic phrase
	#[arg(long)]
	pub mnemonic: Option<String>,
	/// The block height the wallet was created at, used when recovering
	/// from a mnemonic
	#[arg(long)]
	pub birthday_height: Option<u32>,

	/// The address of the Ark server
	#[arg(long)]
	pub ark: Option<String>,
	/// The address of the Esplora HTTP server to use
	#[arg(long)]
	pub esplora: Option<String>,
	/// The address of the bitcoind RPC server to use
	#[arg(long)]
	pub bitcoind: Option<String>,
	/// The path to the bitcoind RPC cookie file
	#[arg(long)]
	pub bitcoind_cookie: Option<String>,
	/// The bitcoind RPC username
	#[arg(long)]
	pub bitcoind_user: Option<String>,
	/// The bitcoind RPC password
	#[arg(long)]
	pub bitcoind_pass: Option<String>,
}

#[derive(clap::Args)]
#[group(required = true, multiple = false)]
pub struct AddressLookupFilter {
	/// The Ark address to look up
	#[arg(long)]
	pub address: Option<String>,
	/// Address pubkey index to look up
	#[arg(long)]
	pub index: Option<u32>,
}

#[derive(clap::Subcommand)]
pub enum AddressCommand {
	/// Look up receives for an Ark address
	Lookup {
		#[clap(flatten)]
		filter: AddressLookupFilter,
	},
}

#[derive(clap::Subcommand)]
pub enum Command {
	/// Create a new wallet
	///
	/// Configuration will pass in default values when --signet is used, but will
	/// require full configuration for regtest
	#[command()]
	Create(CreateOpts),

	/// Prints information related to the Ark Server
	#[command()]
	ArkInfo,

	/// Get an address to receive VTXOs
	#[command()]
	Address {
		/// Address pubkey index to peek
		#[arg(long)]
		index: Option<u32>,

		#[command(subcommand)]
		subcommand: Option<AddressCommand>,
	},

	/// Get the wallet balance
	#[command()]
	Balance,

	/// List the wallet's VTXOs
	#[command()]
	Vtxos {
		/// Returns all VTXOs regardless of their state
		#[arg(long)]
		all: bool,
	},

	/// get a raw VTXO in hex
	#[command()]
	RawVtxo {
		vtxo_id: String,
	},

	/// List the wallet's payments
	#[command(alias = "movements")]
	History,

	/// Refresh expiring VTXOs
	///
	/// Select the VTXOs to refresh with exactly one of --vtxo,
	/// --threshold-blocks, --threshold-hours, --counterparty or --all
	#[command()]
	Refresh {
		/// The ID of a VTXO to be refreshed, can be specified multiple times.
		#[arg(long = "vtxo", value_name = "VTXO_ID")]
		vtxos: Option<Vec<String>>,
		/// Refresh VTXOs that expire within this amount of blocks
		#[arg(long)]
		threshold_blocks: Option<u32>,
		/// Refresh VTXOs that expire within this number of hours
		#[arg(long)]
		threshold_hours: Option<u32>,
		/// Force refresh all VTXOs regardless of expiry height
		#[arg(long)]
		all: bool,
		/// Force refresh all VTXOs that have some counterparty risk,
		/// regardless of expiry height
		#[arg(long)]
		counterparty: bool,
	},

	/// Board from the onchain wallet into the Ark
	#[command()]
	Board {
		/// Optional amount of on-chain funds to board.
		///
		/// Provided value must match format `<amount> <unit>`, where unit can be any amount denomination. Example: `250000 sats`.
		///
		/// Either this or --all should be provided.
		amount: Option<Amount>,
		/// Whether or not all funds in on-chain wallet should be boarded
		#[arg(long)]
		all: bool,
	},

	/// Send money using Ark
	#[command()]
	Send {
		/// The destination can be an Ark address, a BOLT11-invoice, LNURL or a lightning address
		destination: String,
		/// The amount to send (optional for bolt11)
		///
		/// Provided value must match format `<amount> <unit>`, where unit can be any amount denomination. Example: `250000 sats`.
		amount: Option<Amount>,
		/// An optional comment
		comment: Option<String>,
		/// Wait for the payment to be completed
		#[arg(long)]
		wait: bool,
	},

	/// Send money from your vtxo's to an onchain address
	/// This method requires to wait for a round
	#[command()]
	SendOnchain {
		/// The bitcoin address to which money will be sent
		destination: String,
		/// Amount to send.
		///
		/// Provided value must match format `<amount> <unit>`, where unit can be any amount denomination. Example: `250000 sats`.
		amount: Amount,
	},

	/// Turn VTXOs into UTXOs
	#[command()]
	Offboard {
		/// Optional address to receive offboarded VTXOs. If no address is provided, one will be
		/// generated from the onchain wallet
		#[arg(long)]
		address: Option<String>,
		/// Optional ID of a VTXO to offboard, this can be specified multiple times.
		/// Either this or --all should be provided
		#[arg(long = "vtxo", value_name = "VTXO_ID")]
		vtxos: Option<Vec<String>>,
		/// Whether or not all VTXOs should be offboarded. Either this or --vtxos should be provided
		#[arg(long)]
		all: bool,
	},

	/// Use the built-in onchain wallet
	#[command(subcommand)]
	Onchain(OnchainCommand),

	/// Perform a unilateral exit from the Ark
	#[command(subcommand)]
	Exit(ExitCommand),

	/// Perform any lightning-related command
	#[command(subcommand, visible_alias = "ln")]
	Lightning(LightningCommand),

	/// Show whether a barkd is running for this datadir
	#[command()]
	Status,

	/// Start a barkd daemon for this datadir in the background
	///
	/// The daemon listens on its default address, or on an explicit
	/// loopback --url, and logs to barkd.log in the datadir.
	#[command()]
	Start,

	/// Stop the running barkd daemon
	///
	/// Note that this affects every client of the daemon, not just this CLI.
	#[command()]
	Stop,

	/// Print the log of a barkd started with `bark start`
	#[command()]
	Logs {
		/// Keep printing new lines as they are written
		#[arg(long, short)]
		follow: bool,
	},
}

#[derive(clap::Subcommand)]
pub enum OnchainCommand {
	/// Get the on-chain balance
	#[command()]
	Balance,

	/// Get an on-chain address
	#[command()]
	Address,

	/// Send using the on-chain wallet
	#[command()]
	Send {
		destination: String,
		/// Amount to send
		///
		/// Provided value must match format `<amount> <unit>`, where unit can be any
		/// amount denomination. Example: `250000 sats`.
		amount: Amount,
	},

	#[command(
		about = "\
			Send using the on-chain wallet to multiple destinations. \n\
			Example usage: send-many --destination bc1pfq...:10000sat --destination bc1pke...:20000sat\n\
			This will send 10,000 sats to bc1pfq... and 20,000 sats to bc1pke...",
	)]
	SendMany {
		/// Adds an output to the given address, this can be specified multiple times.
		/// The format is address:amount, e.g. bc1pfq...:10000sat
		#[arg(long = "destination", required = true)]
		destinations: Vec<String>,

		/// Sends the transaction immediately instead of printing the summary before continuing
		#[arg(long)]
		immediate: bool,
	},

	/// Send all wallet funds to provided destination
	#[command()]
	Drain {
		destination: String,
	},

	/// List our wallet's UTXOs
	#[command()]
	Utxos,

	/// List our wallet's transactions
	#[command()]
	Transactions,
}

#[derive(clap::Subcommand)]
pub enum ExitCommand {
	/// Gets the current status for the given VTXO
	#[command()]
	Status {
		/// The VTXO to check the exit status of
		vtxo: String,
		/// Whether to include the detailed history of the exit process
		#[arg(long)]
		history: bool,
		/// Whether to include the exit transactions and their CPFP children
		#[arg(long)]
		transactions: bool,
	},
	/// Lists every in-progress, completed and failed exit
	#[command()]
	List {
		/// Whether to include the detailed history of the exit process
		#[arg(long)]
		history: bool,
		/// Whether to include the exit transactions and their CPFP children
		#[arg(long)]
		transactions: bool,
	},
	/// To start an exit of a specific set of VTXO's or all offchain funds
	#[command()]
	Start {
		/// The ID of a VTXO to unilaterally exit, can be specified multiple times.
		#[arg(long = "vtxo", value_name = "VTXO_ID")]
		vtxos: Vec<String>,
		/// Whether to exit all VTXO's, either this or --vtxo must be specificed
		#[arg(long)]
		all: bool,
	},
	/// Progress the exit until it completes
	#[command()]
	Progress {
		/// Wait until the exit is completed
		/// This might take several hours or days.
		#[arg(long)]
		wait: bool,
		/// Sets the desired fee-rate in sats/kvB to use broadcasting exit transactions. Note that due
		/// to rules imposed by the network with regard to RBF fee bumping, replaced transactions may
		/// have a slightly higher fee rate than you specify here.
		///
		/// Example for 1 sat/vB: --fee-rate 1000
		#[arg(long)]
		fee_rate: Option<u64>,
	},
	/// Claim exited VTXOs
	#[command()]
	Claim {
		destination: String,
		/// The ID of an exited VTXO to be claimed, can be specified multiple times.
		#[arg(long = "vtxo", value_name = "VTXO_ID")]
		vtxos: Option<Vec<String>>,
		/// Claim all exited VTXOs
		#[arg(long)]
		all: bool,
	},
}

#[derive(clap::Subcommand)]
pub enum LightningCommand {
	/// Pay a bolt11 invoice or check payment status
	#[command(subcommand)]
	Pay(PayCommand),
	/// Get the status of an incoming lightning payment
	#[command(subcommand)]
	Receive(ReceiveCommand),
	/// Creates a bolt11 invoice with the provided amount
	///
	/// Provided value must match format `<amount> <unit>`, where unit can be any amount denomination. Example: `250000 sats`.
	#[command()]
	Invoice {
		amount: Amount,
		/// Optional description to embed in the invoice as its memo
		#[arg(long)]
		description: Option<String>,
		/// Wait for the incoming payment to settle
		#[arg(long)]
		wait: bool,
		/// Provide a lightning receive token for authentication of this claim if the server requires one
		/// and there are no existing spendable VTXOs to prove ownership of
		#[arg(long)]
		token: Option<String>,
	},
	/// List all generated invoices
	#[command()]
	Invoices,
}

#[derive(clap::Subcommand)]
pub enum PayCommand {
	/// Pay a bolt11 invoice
	#[command()]
	Invoice {
		/// The invoice to pay
		invoice: String,
		/// Conditionnally required if invoice doesn't have amount defined
		///
		/// Provided value must match format `<amount> <unit>`, where unit can be any amount denomination. Example: `250000 sats`.
		amount: Option<Amount>,
		/// An optional comment
		comment: Option<String>,
		/// Wait for the payment to be settled
		#[arg(long)]
		wait: bool,
	},
	/// Get the status of an outgoing lightning payment
	#[command()]
	Status {
		#[clap(flatten)]
		filter_args: LightningStatusFilterGroup,
	},
}

#[derive(clap::Subcommand)]
pub enum ReceiveCommand {
	/// Get the status of an incoming lightning payment
	#[command()]
	Status {
		#[clap(flatten)]
		filter_args: LightningStatusFilterGroup,
	},
	/// Cancel a pending lightning receive
	#[command()]
	Cancel {
		/// payment hash or invoice to cancel
		payment: String,
	},
}

#[derive(clap::Args)]
#[group(required = true, multiple = false)]
pub struct LightningStatusFilterGroup {
	/// payment hash or invoice string
	pub filter: Option<String>,
	/// filter by preimage
	#[arg(long)]
	pub preimage: Option<String>,
}
