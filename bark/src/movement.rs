//! VTXO movement tracking
//!
//! This module models every balance-affecting event that touches the wallet's VTXOs. A “movement”
//! is a single, auditable record that explains:
//! - what happened (kind),
//! - which VTXOs were consumed (spends),
//! - which VTXOs were produced (receives),
//! - who received the funds (recipients), and
//! - what any applicable fees that were paid.
//!
//! Rationale
//! ---------
//! By recording each change explicitly, developers and users can reconstruct wallet history and
//! understand exactly how a VTXO arrived, was refreshed, left the wallet, or interacted with
//! external systems (e.g., Lightning). This yields a clear, append-only audit trail of off-chain
//! activity.
//!
//! Core types
//! ----------
//! - [MovementKind]: Categorizes the event. Variants cover onboarding,periodic refreshes,
//!   offboarding/exits, and interactions such as arkoor send/receive or Lightning send/receive
//!   and payment revocation.
//! - [MovementRecipient]: Describes each external destination for funds that leave the wallet as
//!   part of a movement. The recipient identifier is flexible (e.g., ark address, onchain
//!   ScriptPubKey, BOLT11 invoice).
//! - [Movement]: The immutable record of a single event. It carries the kind, fees, VTXOs spent and
//!   received, external recipients, and the creation timestamp for auditability.
//! - [MovementArgs]: The input used to create a [Movement]. It specifies which VTXOs are being
//!   spent, which new VTXOs should be recorded (and their initial state), external recipients (if
//!   any), the kind of movement, and optional off-chain fees.
//!
//! Semantics
//! ---------
//! - Spends and receives describe the internal flow of VTXOs within the wallet. Spent VTXOs are
//!   linked to the movement and considered consumed. Newly received VTXOs are stored and linked
//!   back to the originating movement.
//! - Recipients capture funds directed outside the wallet. Each entry includes a
//!   human-/protocol-level identifier and an amount.
//! - Fees represent additional costs associated with the event (e.g., protocol fees, routing fees).
//! - [MovementKind] provides an `as_str`/`from_str` mapping to stable textual codes for storage,
//!   display, or interoperability.
//! - [Movement::created_at] records when the movement was registered to support chronological
//!   queries and audit reporting.
//!

use ark::Vtxo;
use bitcoin::Amount;

use crate::vtxo_state::VtxoState;

/// Represents each movement operation for easy tracking and querying of wallet history.
#[derive(Debug, Deserialize, Serialize)]
pub enum MovementKind {
	/// Moving funds from onchain to offchain
	Board,
	/// Received from rounds, e.g., from a refresh or an in-round payment
	Round,
	/// Moving funds from offchain to onchain
	Offboard,
	/// Unilaterally exiting offchain funds to an onchain address
	Exit,
	/// Sending funds out of round
	ArkoorSend,
	/// Receiving funds out of round from a peer
	ArkoorReceive,
	/// Sending offchain funds out of round via Lightning instead of Arkoor
	LightningSend,
	/// Produced when a [MovementKind::LightningSend] fails and must be revoked
	LightningSendRevocation,
	/// Receiving offchain funds via Lightning out of round
	LightningReceive,
}

impl MovementKind {
	pub fn from_str(s: &str) -> anyhow::Result<Self> {
		match s {
			"onboard" => Ok(MovementKind::Board),
			"round" => Ok(MovementKind::Round),
			"offboard" => Ok(MovementKind::Offboard),
			"arkoor-send" => Ok(MovementKind::ArkoorSend),
			"arkoor-receive" => Ok(MovementKind::ArkoorReceive),
			"lightning-send" => Ok(MovementKind::LightningSend),
			"lightning-send-revocation" => Ok(MovementKind::LightningSendRevocation),
			"lightning-receive" => Ok(MovementKind::LightningReceive),
			"exit" => Ok(MovementKind::Exit),
			_ => bail!("Invalid movement kind: {}", s),
		}
	}

	pub fn as_str(&self) -> &str {
		match self {
			MovementKind::Board => "onboard",
			MovementKind::Round => "round",
			MovementKind::Offboard => "offboard",
			MovementKind::ArkoorSend => "arkoor-send",
			MovementKind::ArkoorReceive => "arkoor-receive",
			MovementKind::LightningSend => "lightning-send",
			MovementKind::LightningSendRevocation => "lightning-send-revocation",
			MovementKind::LightningReceive => "lightning-receive",
			MovementKind::Exit => "exit",
		}
	}
}

/// Describes an external destination for funds that leave the wallet as part of a movement.
#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct MovementRecipient {
	/// Can either be an [ark::Address], a [bitcoin::ScriptBuf] or a BOLT11 invoice
	pub recipient: String,
	/// [Amount] sent to the recipient
	#[serde(rename = "amount_sat", with = "bitcoin::amount::serde::as_sat")]
	pub amount: Amount
}

/// Represents any offchain balance change, e.g. by receiving, sending, or refreshing
/// a [Vtxo].
#[derive(Debug)]
pub struct Movement {
	/// A unique ID
	pub id: u32,
	/// The type of movement
	pub kind: MovementKind,
	/// Any applicable fees that were paid
	pub fees: Amount,
	/// VTXOs spent from the wallet in this movement
	pub spends: Vec<Vtxo>,
	/// Received VTXOs from this movement
	pub receives: Vec<Vtxo>,
	/// External recipients of the movement
	pub recipients: Vec<MovementRecipient>,
	/// Movement date
	pub created_at: String,
}

/// Arguments used to create a movement
pub struct MovementArgs<'a> {
	/// The type of movement
	pub kind: MovementKind,
	/// VTXOs that are spent in the movement.
	///
	/// They will be marked as spent and linked to the created movement
	pub spends: &'a [&'a Vtxo],
	/// New VTXOs to store and link to the created movement
	pub receives: &'a [(&'a Vtxo, VtxoState)],
	/// External destinations of the movement
	pub recipients: &'a [(&'a str, Amount)],
	/// Optional offchain fees paid for the movement
	pub fees: Option<Amount>
}
