
use ark::Vtxo;
use bitcoin::Amount;

use crate::vtxo_state::VtxoState;

#[derive(Debug, Deserialize, Serialize)]
pub enum MovementKind {
	Board,
	Refresh,
	Offboard,
	Exit,
	ArkoorSend,
	ArkoorReceive,
	LightningSend,
	LightningSendRevocation,
	LightningReceive,
}

const BOARD_MOVEMENT_KIND: &str = "board";
const REFRESH_MOVEMENT_KIND: &str = "refresh";
const OFFBOARD_MOVEMENT_KIND: &str = "offboard";
const ARKOOR_SEND_MOVEMENT_KIND: &str = "arkoor-send";
const ARKOOR_RECEIVE_MOVEMENT_KIND: &str = "arkoor-receive";
const LIGHTNING_SEND_MOVEMENT_KIND: &str = "lightning-send";
const LIGHTNING_SEND_REVOCATION_MOVEMENT_KIND: &str = "lightning-send-revocation";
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
			LIGHTNING_SEND_REVOCATION_MOVEMENT_KIND => Ok(MovementKind::LightningSendRevocation),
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
			MovementKind::LightningSendRevocation => LIGHTNING_SEND_REVOCATION_MOVEMENT_KIND,
			MovementKind::LightningReceive => LIGHTNING_RECEIVE_MOVEMENT_KIND,
			MovementKind::Exit => EXIT_MOVEMENT_KIND,
		}
	}
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct MovementRecipient {
	/// Can either be a publickey, spk or a bolt11 invoice
	pub recipient: String,
	/// Amount sent to the recipient
	#[serde(rename = "amount_sat", with = "bitcoin::amount::serde::as_sat")]
	pub amount: Amount
}

/// A [`Movement`] represents any offchain balance change,
/// either by receiving, sending or refreshing VTXO
#[derive(Debug)]
pub struct Movement {
	pub id: u32,
	/// Movement kind
	pub kind: MovementKind,
	/// Fees paid for the movement
	pub fees: Amount,
	/// wallet's VTXOs spent in this movement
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
	/// Movement kind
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
