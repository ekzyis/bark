use std::str::FromStr;

use bitcoin::consensus::deserialize;
use bitcoin::hex::FromHex;
use bitcoin::{Amount, Transaction, Txid};
use lightning_invoice::Bolt11Invoice;
use rusqlite::Row;

use ark::lightning::{PaymentHash, Preimage};
use ark::{ProtocolEncoding, Vtxo, VtxoId};
use ark::rounds::RoundSeq;
use serde::Deserialize;

use crate::movement::{Movement, MovementKind, MovementRecipient};
use crate::persist::LightningReceive;
use crate::vtxo_state::{VtxoState, WalletVtxo};
use crate::round::{AttemptStartedState, Forfeit, ForfeitSignedState, PaymentSubmittedState, PendingConfirmationState, RoundAbandonedState, RoundCancelledState, RoundConfirmedState, RoundData, RoundStartedState, RoundState, RoundStateKind, VtxoTreeSignedState};
use crate::RoundParticipation;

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

pub (crate) fn row_to_round_state(row: &Row<'_>) -> anyhow::Result<RoundState> {
	let round_seq = RoundSeq::new(usize::try_from(row.get::<_, i64>("round_seq")?)?);
	let status = RoundStateKind::from_str(&row.get::<_, String>("status")?)?;

	let inputs = serde_json::from_str::<Vec<String>>(&row.get::<_, String>("inputs")?)?
		.iter()
		.map(|v| {
			let bytes = Vec::<u8>::from_hex(v).expect("corrupt db");
			Vtxo::deserialize(&bytes)
		})
		.collect::<Result<Vec<Vtxo>, _>>()?;


	let attempt_seq = match row.get::<_, Option<i64>>("attempt_seq")? {
		Some(att_seq) => att_seq as usize,
		_ => return Ok(RoundState::RoundStarted(RoundStartedState {
			round_seq,
		}))
	};

	let participation = match &row.get::<_, Option<Vec<u8>>>("payment_requests")? {
		Some(pay_reqs) => {
			let payment_requests = serde_json::from_slice(pay_reqs)?;
			let offboard_requests = serde_json::from_slice(&row.get::<_, Vec<u8>>("offboard_requests")?)?;

			RoundParticipation {
				inputs: inputs,
				outputs: payment_requests,
				offboards: offboard_requests,
			}
		}
		None => return Ok(RoundState::AttemptStarted(AttemptStartedState {
			round_seq,
			attempt_seq,
		}))
	};


	let round_tx = deserialize::<Transaction>(&row.get::<_, Vec<u8>>("round_tx")?)?;

	if status == RoundStateKind::RoundConfirmed {
		return Ok(RoundState::RoundConfirmed(RoundConfirmedState {
			round_tx,
		}));
	};

	let output_vtxos = serde_json::from_str::<Vec<String>>(&row.get::<_, String>("vtxos")?)?
		.iter()
		.map(|v| {
			let bytes = Vec::<u8>::from_hex(v).expect("corrupt db");
			Vtxo::deserialize(&bytes)
		})
		.collect::<Result<Vec<Vtxo>, _>>()?;

	if status == RoundStateKind::PendingConfirmation {
		return Ok(RoundState::PendingConfirmation(PendingConfirmationState {
			round_tx,
			vtxos: output_vtxos,
		}));
	};

	if let Some(forfeits) = &row.get::<_, Option<String>>("forfeits")? {
		let forfeits = serde_json::from_str::<Vec<String>>(&forfeits)?
			.iter()
			.map(|f| { serde_json::from_str(f) })
			.collect::<Result<Vec<Forfeit>, _>>()?;

		// TODO: fix
		let double_spent_tx = Txid::from_str("0000000000000000000000000000000000000000000000000000000000000000")?;
		if status == RoundStateKind::RoundCancelled {
			return Ok(RoundState::RoundCancelled(RoundCancelledState {
				double_spent_tx,
			}));
		}

		return Ok(RoundState::ForfeitSigned(ForfeitSignedState {
			vtxos: output_vtxos,
			unsigned_round_tx: round_tx,
			forfeits,
		}));
	};

	if participation.inputs.is_empty() {
		return Ok(RoundState::RoundAbandoned(RoundAbandonedState {}));
	};

	let (cosign_keys, cosign_nonces) = match &row.get::<_, Option<Vec<u8>>>("cosign_keys")? {
		Some(cosign_keys) => {
			let cosign_keys = serde_json::from_slice(cosign_keys)?;
			// let cosign_nonces = serde_json::from_slice(&row.get::<_, Vec<u8>>("cosign_nonces")?)?;
			let cosign_nonces = vec![]; // TODO: fix
			(cosign_keys, cosign_nonces)
		},
		None => return Ok(RoundState::VtxoTreeSigned(VtxoTreeSignedState {
			participation,
			attempt_seq,
			unsigned_round_tx: round_tx,
		}))
	};

	return Ok(RoundState::PaymentSubmitted(PaymentSubmittedState {
		participation,
		attempt_seq,
		cosign_keys,
		cosign_nonces,
	}))
}