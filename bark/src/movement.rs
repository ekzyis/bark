//! VTXO movement tracking
//!
//! This module models every balance-affecting event that touches the wallet's VTXOs. A “movement”
//! is a single, auditable record that explains:
//! - what happened (kind),
//! - which VTXOs were affected and how they were affected (e.g. received and/or spent),
//! - who received the funds (recipients), and
//! - what any applicable fees were paid.
//!
//! Rationale
//! ---------
//! By recording each change explicitly, developers and users can reconstruct wallet history and
//! understand exactly how a VTXO arrived, was refreshed, left the wallet, or interacted with
//! external systems (e.g., Lightning). This yields a clear audit trail of off-chain activity.
//!
//! Core types
//! ----------
//! - [MovementKind]: Categorizes the event. Variants cover onboarding, periodic refreshes,
//!   offboarding/exits, and interactions such as arkoor send/receive or Lightning send/receive.
//! - [MovementRecipient]: Describes each external destination for funds that leave the wallet as
//!   part of a movement. The recipient identifier is flexible (e.g., ark address, onchain
//!   ScriptPubKey, BOLT11 invoice).
//! - [MovementState]: Describes the state of a movement.
//! - [Movement]: The record of a single action in the wallet. It carries the kind, fees, VTXOs spent
//!   and received, external recipients, and the creation timestamp for auditability.
//! - [RegisterMovementArgs]: The input used to create a [Movement]. It specifies which VTXOs are being
//!   updated, which new VTXOs should be recorded (and their initial state), external recipients (if
//!   any), the kind and initial state of movement.
//! - [UpdateMovementArgs]: The input used to update a [Movement]. It specifies the movement to update
//!   by its id, the updated movement state, VTXO states updates to link to the movement, and any new
//!   VTXOs created within the movement.
//!
//! Semantics
//! ---------
//! - Spends and receives describe the internal flow of VTXOs within the wallet. Spent VTXOs are
//!   linked to the movement and considered consumed. Newly received VTXOs are stored and linked
//!   back to the originating movement. A movement can have the same VTXO received and spent in it,
//!   (e.g. HTLC VTXOs for Lightning), in this case, there aren't considered spent nor received.
//! - Recipients capture funds directed outside the wallet. Each entry includes a
//!   human-/protocol-level identifier and an amount.
//! - Fees represent additional costs associated with the event (e.g., protocol fees, routing fees).
//! - [MovementKind] and [MovementState] provide `as_str`/`from_str` mappings to stable textual
//!   codes for storage, display, or interoperability.
//! - [Movement::created_at] records when the movement was registered to support chronological
//!   queries and audit reporting.
//!

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

use bitcoin::address::NetworkUnchecked;
use bitcoin::Amount;

use ark::{self, Vtxo, VtxoId};
use ark::lightning::{Offer, Invoice};

use crate::vtxo_state::VtxoState;
use crate::serde_utils;

/// Represents each movement operation for easy tracking and querying of wallet history.
#[derive(Debug, Deserialize, Serialize)]
pub enum MovementKind {
	/// Moving funds from onchain to offchain
	Board,
	/// Refreshing old VTXOs for new ones in a round
	Refresh,
	/// Offboarding funds from the Ark back to the chain
	Offboard,
	/// Unilaterally exiting offchain funds to an onchain address
	Exit,
	/// Sending funds out of round
	ArkoorSend,
	/// Receiving funds out of round from a peer
	ArkoorReceive,
	/// Sending offchain funds out of round via Lightning instead of Arkoor
	LightningSend,
	/// Receiving offchain funds via Lightning in round
	LightningReceive,
}

const BOARD_MOVEMENT_KIND: &str = "board";
const REFRESH_MOVEMENT_KIND: &str = "refresh";
const OFFBOARD_MOVEMENT_KIND: &str = "offboard";
const ARKOOR_SEND_MOVEMENT_KIND: &str = "arkoor-send";
const ARKOOR_RECEIVE_MOVEMENT_KIND: &str = "arkoor-receive";
const LIGHTNING_SEND_MOVEMENT_KIND: &str = "lightning-send";
const LIGHTNING_RECEIVE_MOVEMENT_KIND: &str = "lightning-receive";
const EXIT_MOVEMENT_KIND: &str = "exit";

impl MovementKind {
	pub fn from_str(s: &str) -> anyhow::Result<Self> {
		match s {
			BOARD_MOVEMENT_KIND => Ok(MovementKind::Board),
			REFRESH_MOVEMENT_KIND => Ok(MovementKind::Refresh),
			OFFBOARD_MOVEMENT_KIND => Ok(MovementKind::Offboard),
			ARKOOR_SEND_MOVEMENT_KIND => Ok(MovementKind::ArkoorSend),
			ARKOOR_RECEIVE_MOVEMENT_KIND => Ok(MovementKind::ArkoorReceive),
			LIGHTNING_SEND_MOVEMENT_KIND => Ok(MovementKind::LightningSend),
			LIGHTNING_RECEIVE_MOVEMENT_KIND => Ok(MovementKind::LightningReceive),
			EXIT_MOVEMENT_KIND => Ok(MovementKind::Exit),
			_ => bail!("Invalid movement kind: {}", s),
		}
	}

	pub fn as_str(&self) -> &str {
		match self {
			MovementKind::Board => BOARD_MOVEMENT_KIND,
			MovementKind::Refresh => REFRESH_MOVEMENT_KIND,
			MovementKind::Offboard => OFFBOARD_MOVEMENT_KIND,
			MovementKind::ArkoorSend => ARKOOR_SEND_MOVEMENT_KIND,
			MovementKind::ArkoorReceive => ARKOOR_RECEIVE_MOVEMENT_KIND,
			MovementKind::LightningSend => LIGHTNING_SEND_MOVEMENT_KIND,
			MovementKind::LightningReceive => LIGHTNING_RECEIVE_MOVEMENT_KIND,
			MovementKind::Exit => EXIT_MOVEMENT_KIND,
		}
	}
}

/// Describes an external destination for funds that leave the bark wallet as part of a movement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MovementRecipient {
	/// Onchain bitcoin address
	BitcoinAddress(bitcoin::Address<NetworkUnchecked>),
	/// Lightning invoice
	Invoice(Invoice),
	/// Lightning offer
	Offer(Offer),
	/// Ark address
	ArkAddress(ark::Address),
	/// Exit to own wallet
	Exit,
}

impl FromStr for MovementRecipient {
	type Err = anyhow::Error;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		if let Ok(address) = bitcoin::Address::from_str(s) {
			Ok(MovementRecipient::BitcoinAddress(address))
		} else if let Ok(invoice) = Invoice::from_str(s) {
			Ok(MovementRecipient::Invoice(invoice))
		} else if let Ok(offer) = Offer::from_str(s) {
			Ok(MovementRecipient::Offer(offer))
		} else if let Ok(ark_address) = ark::Address::from_str(s) {
			Ok(MovementRecipient::ArkAddress(ark_address))
		} else if s == "exit" {
			Ok(MovementRecipient::Exit)
		} else {
			bail!("Invalid recipient: {}", s)
		}
	}
}

impl fmt::Display for MovementRecipient {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			MovementRecipient::BitcoinAddress(address) =>
				write!(f, "{}", address.assume_checked_ref()),
			MovementRecipient::Invoice(invoice) =>
				write!(f, "{}", invoice),
			MovementRecipient::Offer(offer) =>
				write!(f, "{}", offer),
			MovementRecipient::ArkAddress(ark_address) =>
				write!(f, "{}", ark_address),
			MovementRecipient::Exit => write!(f, "exit"),
		}
	}
}

/// Describes an external destination for funds that leave the wallet as part of a movement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovementDestination {
	/// Represents the recipient details
	#[serde(with = "serde_utils::string")]
	pub recipient: MovementRecipient,
	/// [Amount] sent to the recipient
	#[serde(rename = "amount_sat", with = "bitcoin::amount::serde::as_sat")]
	pub amount: Amount
}

/// Describes the state of a movement
#[derive(Debug, Deserialize, Serialize)]
pub enum MovementState {
	/// The movement is still ongoing
	Pending,
	/// The movement has been completed successfully
	Completed,
	/// The movement has failed
	Failed,
}

impl FromStr for MovementState {
	type Err = anyhow::Error;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		match s {
			"pending" => Ok(MovementState::Pending),
			"completed" => Ok(MovementState::Completed),
			"failed" => Ok(MovementState::Failed),
			_ => bail!("Invalid movement state: {}", s),
		}
	}
}

impl fmt::Display for MovementState {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			MovementState::Pending => write!(f, "pending"),
			MovementState::Completed => write!(f, "completed"),
			MovementState::Failed => write!(f, "failed"),
		}
	}
}

/// The id of a [`Movement`]
pub type MovementId = i32;

/// A [`Movement`] represents any offchain balance change,
/// either by receiving, sending or refreshing VTXO
#[derive(Debug)]
pub struct Movement {
	/// A unique ID
	pub id: MovementId,
	/// The type of movement
	pub kind: MovementKind,
	/// Current state of the movement
	pub state: MovementState,
	/// Any applicable fees that were paid for the movement
	///
	/// If the movement is still *pending*, fees will be `None`.
	/// In any other case (*failed* or *completed*), fees must be set.
	pub fees: Option<Amount>,
	/// VTXO state updates that occured in the movement
	pub vtxo_states: HashMap<VtxoId, Vec<VtxoState>>,
	/// VTXOs spent from the wallet in this movement
	pub spends: Vec<Vtxo>,
	/// Received VTXOs from this movement
	pub receives: Vec<Vtxo>,
	/// External recipients of the movement
	pub recipients: Vec<MovementDestination>,
	/// Movement date
	pub created_at: String,
}

/// Arguments used to register a movement
pub struct RegisterMovementArgs<'a> {
	/// The type of movement
	pub kind: MovementKind,
	/// Initial state of the movement
	pub initial_state: MovementState,
	/// State updates to add to the movement
	pub state_updates: &'a [(VtxoId, VtxoState)],
	/// New VTXOs to add to the movement
	pub new_vtxos: &'a [(&'a Vtxo, VtxoState)],
	/// External destinations of the movement
	pub recipients: &'a [MovementDestination],
}

/// Arguments used to create a movement
pub struct UpdateMovementArgs<'a> {
	/// The id of the movement to update
	pub id: MovementId,
	/// Updated state of the movement
	pub state: MovementState,
	/// State updates to add to the movement
	pub state_updates: &'a [(VtxoId, VtxoState)],
	/// New VTXOs to add to the movement
	pub new_vtxos: &'a [(&'a Vtxo, VtxoState)],
	/// External destinations of the movement
	pub recipients: &'a [MovementDestination],
}