use std::str::FromStr;

use bitcoin::hex::FromHex;
use bitcoin::Amount;
use lightning_invoice::Bolt11Invoice;
use rusqlite::Row;

use ark::lightning::{PaymentHash, Preimage};
use ark::{ProtocolEncoding, Vtxo, VtxoId};
use ark::rounds::RoundSeq;

use crate::movement::{Movement, MovementKind, MovementRecipient};
use crate::persist::LightningReceive;
use crate::vtxo_state::{VtxoState, WalletVtxo};
use crate::round::RoundData;

pub (crate) fn row_to_movement(row: &Row<'_>) -> anyhow::Result<Movement> {
	let fees: Amount = Amount::from_sat(row.get("fees_sat")?);

	let kind = MovementKind::from_str(&row.get::<_, String>("kind")?)?;
	let spends = serde_json::from_str::<Vec<String>>(&row.get::<_, String>("spends")?)?
		.iter()
		.map(|v| {
			let bytes = Vec::<u8>::from_hex(v).expect("corrupt db");
			Vtxo::deserialize(&bytes)
		})
		.collect::<Result<Vec<Vtxo>, _>>()?;

	let receives = serde_json::from_str::<Vec<String>>(&row.get::<_, String>("receives")?)?
		.iter()
		.map(|v| {
			let bytes = Vec::<u8>::from_hex(v).expect("corrupt db");
			Vtxo::deserialize(&bytes)
		})
		.collect::<Result<Vec<Vtxo>, _>>()?;


	let recipients = serde_json::from_str::<Vec<MovementRecipient>>(&row.get::<_, String>("recipients")?)?;

	Ok(Movement {
		id: row.get("id")?,
		kind: kind,
		fees: fees,
		spends: spends,
		receives: receives,
		recipients: recipients,
		created_at: row.get("created_at")?,
	})
}

pub (crate) fn row_to_lightning_receive(row: &Row<'_>) -> anyhow::Result<LightningReceive> {
	let invoice_str = row.get::<_, String>("invoice")?;
	let invoice = Bolt11Invoice::from_str(&invoice_str)?;

	Ok(LightningReceive {
		payment_hash: PaymentHash::from(row.get::<_, [u8; 32]>("payment_hash")?),
		payment_preimage: Preimage::from(row.get::<_, [u8; 32]>("preimage")?),
		preimage_revealed_at: row.get::<_, Option<u64>>("preimage_revealed_at")?,
		invoice: invoice,
	})
}

pub (crate) fn row_to_wallet_vtxo(row: &Row<'_>) -> anyhow::Result<WalletVtxo> {
	let vtxo = {
		let raw_vtxo : Vec<u8> = row.get("raw_vtxo")?;
		Vtxo::deserialize(&raw_vtxo)?
	};

	let state = {
		let raw_state : Vec<u8> = row.get("state")?;
		serde_json::from_slice::<VtxoState>(&raw_state)?
	};

	Ok(WalletVtxo { vtxo, state })
}

pub (crate) fn row_to_round(row: &Row<'_>) -> anyhow::Result<RoundData> {
	let inputs = serde_json::from_str::<Vec<VtxoId>>(&row.get::<_, String>("inputs")?)?;
	let payment_requests = serde_json::from_slice(&row.get::<_, Vec<u8>>("payment_requests")?)?;
	let offboard_requests = serde_json::from_slice(&row.get::<_, Vec<u8>>("offboard_requests")?)?;
	let seq = RoundSeq::new(usize::try_from(row.get::<_, i64>("seq")?)?);

	Ok(RoundData {
		seq: seq,
		inputs: inputs,
		payment_requests: payment_requests,
		offboard_requests: offboard_requests,
	})
}
