use anyhow::Context;
use bitcoin::{Amount, NetworkKind};
use bitcoin::hex::DisplayHex;
use bitcoin::secp256k1::Keypair;
use log::info;

use ark::VtxoPolicy;
use ark::arkoor::ArkoorDestination;
use ark::arkoor::package::{ArkoorPackageBuilder, ArkoorPackageCosignResponse};
use ark::vtxo::{Full, Vtxo, VtxoId};
use server_rpc::protos;

use crate::action::arkoor_send::{ArkoorSendAction, ARKOOR_SEND_LOCK_TIMEOUT};
use crate::{VtxoDelivery, Wallet, WalletVtxo};

/// The result of creating an arkoor transaction
pub struct ArkoorCreateResult {
	pub inputs: Vec<VtxoId>,
	pub created: Vec<Vtxo<Full>>,
	pub change: Vec<Vtxo<Full>>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ArkoorAddressError {
	#[error("Ark address is for different network")]
	NetworkMismatch,
	#[error("Ark address is for different server")]
	ServerMismatch,
	#[error("VTXO policy in address cannot be used for arkoor payment: {0:?}")]
	PolicyNotSupported(VtxoPolicy),
	#[error("No VTXO delivery mechanism provided in address")]
	NoDeliveryMechanism,
	#[error("Unknown delivery mechanism: {0}")]
	UnknownDeliveryMechanism(String),
	#[error("Other error: {0}")]
	Other(String),
}

/// Outcome classification for [Wallet::create_checkpointed_arkoor_with_vtxos].
///
/// The cosign helper has three failure shapes the caller cares about:
///
/// - `ServerRejected`: the server returned a structured rejection (bad
///   request, vtxo gone, etc.). Same request will never succeed; the
///   caller should fail the action and unlock inputs.
/// - `Transient`: transport, deadline, or server-internal error. The
///   server may or may not have committed the OOR-spend under the
///   request's `spending_txid`; the caller MUST leave the action
///   resumable so a retry with the same change keypair lands on the
///   server's per-spending-txid idempotency check
///   (`check_spendable_for_oor`) instead of getting rejected as a
///   conflicting double-spend.
/// - `LocalFatal`: deterministic client-side failure (parse, arithmetic,
///   malformed server response). Retry won't help; fail the action.
#[derive(Debug, thiserror::Error)]
pub enum CosignError {
	#[error("server rejected cosign request")]
	ServerRejected(#[source] anyhow::Error),
	#[error("transient cosign failure (retry safe)")]
	Transient(#[source] anyhow::Error),
	#[error("local fatal cosign failure")]
	LocalFatal(#[source] anyhow::Error),
}

impl CosignError {
	/// Classify a [tonic::Status] returned by the server.
	///
	/// The Ark server only emits a small set of codes (see
	/// `server/src/rpcserver/mod.rs::ToStatus`): `InvalidArgument` and
	/// `NotFound` for structured rejections, `Internal` as a catch-all
	/// for anything that bubbled up as a non-classified `anyhow::Error`.
	/// `Internal` is genuinely ambiguous (could be a server bug, could
	/// be a transient DB hiccup) so we treat it as transient: failing
	/// an action while the server may still hold its inputs OOR-spent
	/// is worse than retrying.
	fn from_status(status: tonic::Status, ctx: &'static str) -> Self {
		let code = status.code();
		let err = anyhow::Error::from(status).context(ctx);
		match code {
			tonic::Code::InvalidArgument | tonic::Code::NotFound => {
				CosignError::ServerRejected(err)
			}
			_ => CosignError::Transient(err),
		}
	}

	/// Classify an [anyhow::Error] from a helper that has already wrapped
	/// a [tonic::Status]. Walks the error chain for a Status; if none is
	/// found, treats as transient (we don't know what failed, so prefer
	/// safety).
	fn from_anyhow(err: anyhow::Error) -> Self {
		if let Some(status) = err.chain().find_map(|c| c.downcast_ref::<tonic::Status>()) {
			match status.code() {
				tonic::Code::InvalidArgument | tonic::Code::NotFound => {
					return CosignError::ServerRejected(err);
				}
				_ => return CosignError::Transient(err),
			}
		}
		CosignError::Transient(err)
	}
}

impl Wallet {
	/// Validate if we can send arkoor payments to the given [ark::Address], for example an error
	/// will be returned if the given [ark::Address] belongs to a different server (see
	/// [ark::address::ArkId]).
	pub async fn validate_arkoor_address(&self, address: &ark::Address) -> Result<(), ArkoorAddressError> {
		let network = self.network().await
			.map_err(|e| ArkoorAddressError::Other(e.to_string()))?;
		let (_, ark_info) = self.require_server().await
			.map_err(|e| ArkoorAddressError::Other(e.to_string()))?;

		let network_kind = NetworkKind::from(network);
		if address.is_testnet() == network_kind.is_mainnet() {
			return Err(ArkoorAddressError::NetworkMismatch);
		}

		if !address.ark_id().is_for_server(ark_info.server_pubkey) {
			return Err(ArkoorAddressError::ServerMismatch);
		}

		// Not all policies are supported for sending arkoor
		match address.policy() {
			VtxoPolicy::Pubkey(_) => {},
			VtxoPolicy::ServerHtlcRecv(_) | VtxoPolicy::ServerHtlcSend(_) => {
				return Err(ArkoorAddressError::PolicyNotSupported(address.policy().clone()));
			}
		}

		if address.delivery().is_empty() {
			return Err(ArkoorAddressError::NoDeliveryMechanism);
		}
		// We first see if we know any of the deliveries, if not, we will log
		// the unknown onces.
		// We do this in two parts because we shouldn't log unknown ones if there is one known.
		if !address.delivery().iter().any(|d| !d.is_unknown()) {
			for d in address.delivery() {
				if let VtxoDelivery::Unknown { delivery_type, data } = d {
					info!("Unknown delivery in address: type={:#x}, data={}",
						delivery_type, data.as_hex(),
					);
				}
			}
		}

		Ok(())
	}

	/// Build, cosign and split an arkoor package using a caller-provided
	/// change keypair.
	///
	/// The caller owns the change keypair lifecycle (derive + store).
	/// Reusing the same change keypair on a retry keeps the implied
	/// `spending_txid` stable, so the server's `check_spendable_for_oor`
	/// idempotency check accepts the retry rather than rejecting it as
	/// a conflicting double-spend. The retry's wire bytes are NOT
	/// identical (MuSig user nonces are freshly randomised per call),
	/// but the server re-signs with fresh randomness and produces an
	/// equally-valid cosign for the same output vtxo IDs.
	///
	/// Returns [CosignError] so the caller can distinguish transient
	/// failures (action should stay resumable) from server-attested
	/// rejections (action should be failed and inputs unlocked).
	pub(crate) async fn create_checkpointed_arkoor_with_vtxos(
		&self,
		arkoor_dest: ArkoorDestination,
		inputs: impl IntoIterator<Item = WalletVtxo>,
		change_keypair: Keypair,
	) -> Result<ArkoorCreateResult, CosignError> {
		let (mut srv, _) = self.require_server().await
			.map_err(CosignError::from_anyhow)?;
		let (input_ids, inputs) = inputs.into_iter()
			.map(|v| (v.id(), v))
			.collect::<(Vec<_>, Vec<_>)>();

		// Pre-register the input chains so the post-cosign register call
		// for the outputs finds a signed chain anchor:
		// register_vtxo_transactions validates a vtxo against its anchor's
		// signed_tx in the DB, and boarded inputs sit unsigned in
		// virtual_transaction (see register_board) until a
		// register_vtxo_transactions call backfills them.
		self.register_vtxo_transactions_with_server(&inputs).await
			.context("failed to register arkoor input vtxo transactions with server")
			.map_err(CosignError::from_anyhow)?;

		let change_pubkey = change_keypair.public_key();
		if arkoor_dest.policy.user_pubkey() == change_pubkey {
			return Err(CosignError::LocalFatal(
				anyhow!("Cannot create arkoor to same address as change"),
			));
		}

		let mut user_keypairs = vec![];
		for vtxo in &inputs {
			let kp = self.get_vtxo_key(vtxo).await
				.map_err(CosignError::LocalFatal)?;
			user_keypairs.push(kp);
		}

		let builder = ArkoorPackageBuilder::new_single_output_with_checkpoints(
			inputs.into_iter().map(|v| v.vtxo),
			arkoor_dest.clone(),
			VtxoPolicy::new_pubkey(change_pubkey),
		)
			.context("Failed to construct arkoor package")
			.map_err(CosignError::LocalFatal)?
			.generate_user_nonces(&user_keypairs)
			.context("invalid nb of keypairs")
			.map_err(CosignError::LocalFatal)?;

		let cosign_request = protos::ArkoorPackageCosignRequest::from(
			builder.cosign_request(),
		);

		let response = match srv.client.request_arkoor_cosign(cosign_request).await {
			Ok(resp) => resp.into_inner(),
			Err(status) => {
				return Err(CosignError::from_status(status, "server failed to cosign arkoor"));
			}
		};

		let cosign_responses = ArkoorPackageCosignResponse::try_from(response)
			.context("Failed to parse cosign response from server")
			.map_err(CosignError::LocalFatal)?;

		let vtxos = builder
			.user_cosign(&user_keypairs, cosign_responses)
			.context("Failed to cosign vtxos")
			.map_err(CosignError::LocalFatal)?
			.build_signed_vtxos();

		// divide between change and destination
		let (dest, change) = vtxos.into_iter()
			.partition::<Vec<_>, _>(|v| *v.policy() == arkoor_dest.policy);

		Ok(ArkoorCreateResult {
			inputs: input_ids,
			created: dest,
			change,
		})
	}

	/// Makes an out-of-round payment to the given [ark::Address]. This does not require waiting for
	/// a round, so it should be relatively instantaneous.
	///
	/// If the [Wallet] doesn't contain a VTXO larger than the given [Amount], multiple payments
	/// will be chained together, resulting in the recipient receiving multiple VTXOs.
	///
	/// Note that a change [Vtxo] may be created as a result of this call. With each payment these
	/// will become more uneconomical to unilaterally exit, so you should eventually refresh them
	/// with [Wallet::refresh_vtxos] or periodically call [Wallet::maintenance_refresh].
	///
	/// The send is driven through an [`ArkoorSendAction`] state machine: progress is checkpointed
	/// to the database after every step, so a process crash leaves the action resumable rather
	/// than losing inputs. A pending action with the same `(destination, amount)` is auto-resumed
	/// in preference to starting a fresh one. Concurrent sends on the same wallet serialise on a
	/// named lock; see [`Wallet::resume_pending_arkoor_sends`] to mop up actions with different
	/// destinations left pending by a previous crash.
	pub async fn send_arkoor_payment(
		&self,
		destination: &ark::Address,
		amount: Amount,
	) -> anyhow::Result<Vec<Vtxo<Full>>> {
		self.validate_arkoor_address(&destination).await
			.context("address validation failed")?;

		let lock_key = ArkoorSendAction::lock_key(self.fingerprint());
		let guard = self.lock_manager.lock(&lock_key, ARKOOR_SEND_LOCK_TIMEOUT).await
			.context("timed out acquiring arkoor.send lock")?;

		let movement_id = match self.db
			.find_pending_arkoor_send_action_for(&destination.to_string(), amount).await?
		{
			Some(pending) => {
				info!("Resuming pending arkoor send action {} for matching destination/amount",
					pending.movement_id);
				pending.movement_id
			}
			None => {
				let inputs = self.select_vtxos_to_cover(amount).await?;
				ArkoorSendAction::create(self, destination, amount, inputs).await?
			}
		};

		ArkoorSendAction::run_with_guard(self, movement_id, guard.as_ref()).await
	}
}
