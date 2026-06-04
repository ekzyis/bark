//! Action for claiming incoming arkoor payments.
//!
//! An arkoor mailbox message delivers a logical payment as one cosigned
//! package of one or more vtxos. The action persists only the received
//! vtxo ids. A single drive stores the vtxos as spendable and records
//! the movement, using the vtxos from the mailbox message on the first
//! try and re-fetching them from the server by id when resuming after a
//! crash.

use std::collections::HashMap;

use anyhow::Context;
use bitcoin::Amount;
use bitcoin::hashes::{sha256, Hash, HashEngine};
use bitcoin::hex::DisplayHex;
use log::info;

use ark::{ProtocolEncoding, Vtxo, VtxoId};
use ark::vtxo::Full;
use server_rpc::protos;

use crate::Wallet;
use crate::actions::{Advance, AdvanceError, WalletAction, WalletActionId};
use crate::movement::update::MovementUpdate;
use crate::movement::{MovementDestination, MovementStatus};
use crate::subsystem::{ArkoorMovement, Subsystem};

const ARKOOR_RECEIVE_NAMESPACE: &str = "arkoor_receive";

/// Derive the action id for an arkoor receive package from its vtxo ids.
///
/// The vtxo ids are sorted first so re-delivery in a different order
/// produces the same id.
pub(crate) fn arkoor_receive_action_id<I>(vtxo_ids: I) -> WalletActionId
where
	I: IntoIterator<Item = VtxoId>,
{
	let mut ids: Vec<[u8; VtxoId::ENCODE_SIZE]> = vtxo_ids.into_iter().map(|id| id.to_bytes()).collect();
	ids.sort_unstable();
	let mut engine = sha256::HashEngine::default();
	for id in &ids {
		engine.input(id);
	}
	let digest = sha256::Hash::from_engine(engine);
	format!("{ARKOOR_RECEIVE_NAMESPACE}.{}", digest.as_byte_array().as_hex())
}

/// An incoming arkoor package being claimed by the wallet, persisted as
/// a single checkpoint row and driven across crashes by the executor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArkoorReceive {
	/// The ids of the received vtxos. The full vtxos are fetched from the
	/// server when the action is driven, so the checkpoint stays small and
	/// the claim is recoverable after a crash from the ids alone.
	pub vtxo_ids: Vec<VtxoId>,

	/// The full vtxos as delivered in the mailbox message, kept only in
	/// memory so the first drive can store them without re-fetching from
	/// the server. Not persisted: a drive after a crash sees `None` here
	/// and fetches the vtxos by id instead.
	#[serde(skip)]
	pub delivered_vtxos: Option<Vec<Vtxo<Full>>>,
}

impl ArkoorReceive {
	pub fn id(&self) -> WalletActionId {
		arkoor_receive_action_id(self.vtxo_ids.iter().copied())
	}
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl WalletAction for ArkoorReceive {
	fn id(&self) -> WalletActionId { ArkoorReceive::id(self) }

	async fn advance(self, wallet: &Wallet) -> Result<Advance<Self>, AdvanceError> {
		if self.vtxo_ids.is_empty() {
			return Ok(Advance::Done);
		}

		// Use the vtxos from the mailbox message on the first drive; only
		// resuming after a crash, when the in-memory copy is gone, do we
		// re-fetch them from the server.
		let vtxos = match self.delivered_vtxos {
			Some(vtxos) => vtxos,
			None => fetch_received_vtxos(wallet, &self.vtxo_ids).await?,
		};
		store_arkoor_receive(wallet, &vtxos).await?;

		Ok(Advance::Done)
	}

	async fn on_rejection(self, _wallet: &Wallet, error: AdvanceError)
		-> anyhow::Result<Advance<Self>>
	{
		// The received vtxos are ours and the mailbox won't redeliver them
		// once its checkpoint has advanced, so we never drop the action.
		// Park it and let a later sync retry the fetch.
		Ok(Advance::Park { state: self, wake_after: None, error: Some(error) })
	}
}

/// Fetch the full vtxos for the received ids from the server and
/// validate each one.
///
/// Used only when resuming a receive after a crash: the first drive has
/// the vtxos from the mailbox message. We re-request them rather than
/// carrying their bytes in the checkpoint. Each returned vtxo's id is
/// checked against the requested id and validated against the chain, so
/// a buggy or malicious server cannot substitute a different vtxo or
/// hand us one we can't spend.
async fn fetch_received_vtxos(
	wallet: &Wallet,
	vtxo_ids: &[VtxoId],
) -> Result<Vec<Vtxo<Full>>, AdvanceError> {
	let (mut srv, _) = wallet.require_server().await?;

	let mut vtxos = Vec::with_capacity(vtxo_ids.len());
	for id in vtxo_ids {
		let resp = srv.client.get_vtxo(protos::GetVtxoRequest {
			vtxo_id: id.to_bytes().to_vec(),
		}).await.map_err(AdvanceError::Server)?.into_inner();

		let vtxo = Vtxo::<Full>::deserialize(&resp.vtxo)
			.map_err(|e| AdvanceError::Other(
				anyhow::anyhow!("server returned undeserializable vtxo for {}: {}", id, e)))?;
		if vtxo.id() != *id {
			return Err(AdvanceError::Other(
				anyhow::anyhow!("server returned vtxo {} for requested id {}", vtxo.id(), id)));
		}
		wallet.validate_vtxo(&vtxo).await
			.with_context(|| format!("invalid arkoor vtxo {} from server", vtxo.id()))?;

		vtxos.push(vtxo);
	}

	Ok(vtxos)
}

/// Store the package's vtxos as spendable and record one movement
/// covering it. The caller validates the vtxos first.
///
/// `store_spendable_vtxos` is idempotent, so re-driving after a crash is
/// safe. The movement insert is not idempotent; a crash in the narrow
/// window between [`MovementManager::new_finished_movement`] and the
/// executor removing the checkpoint can produce a duplicate movement
/// record on resume. The wallet stays correct.
async fn store_arkoor_receive(
	wallet: &Wallet,
	vtxos: &[Vtxo<Full>],
) -> anyhow::Result<()> {
	wallet.store_spendable_vtxos(vtxos).await?;

	let balance = vtxos.iter().map(|v| v.amount()).sum::<Amount>().to_signed()?;

	// Aggregate by address so a multi-vtxo package paid to a single
	// address shows one received_on entry with the total.
	let mut received_by_address = HashMap::<ark::Address, Amount>::new();
	for vtxo in vtxos {
		if let Some((index, _)) = wallet.pubkey_keypair(&vtxo.user_pubkey()).await? {
			let address = wallet.peek_address(index).await?;
			*received_by_address.entry(address).or_default() += vtxo.amount();
		}
	}
	let received_on: Vec<_> = received_by_address.into_iter()
		.map(|(addr, amount)| MovementDestination::ark(addr, amount))
		.collect();

	let movement_id = wallet.inner.movements.new_finished_movement(
		Subsystem::ARKOOR,
		ArkoorMovement::Receive.to_string(),
		MovementStatus::Successful,
		MovementUpdate::new()
			.produced_vtxos(vtxos.iter())
			.intended_and_effective_balance(balance)
			.received_on(received_on),
	).await?;

	info!("Received arkoor (movement {}) for {}", movement_id, balance);

	Ok(())
}
