use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

use bitcoin::address::NetworkUnchecked;
use bitcoin::Amount;

use ark::{self, Vtxo, VtxoId};
use ark::lightning::{Offer, Invoice};

use crate::vtxo_state::VtxoState;
use crate::serde_utils;

#[derive(Debug, Deserialize, Serialize)]
pub enum MovementKind {
	Board,
	Refresh,
	Offboard,
	Exit,
	ArkoorSend,
	ArkoorReceive,
	LightningSend,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MovementRecipient {
	BitcoinAddress(bitcoin::Address<NetworkUnchecked>),
	Invoice(Invoice),
	Offer(Offer),
	ArkAddress(ark::Address),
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovementDestination {
	/// Recipient kind
	#[serde(with = "serde_utils::string")]
	pub recipient: MovementRecipient,
	/// Amount sent to the recipient
	#[serde(rename = "amount_sat", with = "bitcoin::amount::serde::as_sat")]
	pub amount: Amount
}

#[derive(Debug, Deserialize, Serialize)]
pub enum MovementState {
	Pending,
	Completed,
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
	pub id: MovementId,
	/// Movement kind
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
	/// wallet's VTXOs spent in this movement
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