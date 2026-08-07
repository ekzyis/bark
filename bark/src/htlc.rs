//! Htlc contracts between two users.
//!
//! An htlc vtxo (see [ark::vtxo::HtlcVtxoPolicy]) is an HTLC between two
//! users with the Ark server as a neutral cosigner: the claim party can
//! spend it by revealing the preimage, the refund party gets the money
//! back after the htlc expiry. This is a building block for higher-level
//! protocols like atomic swaps, where the counterparty doesn't have to be
//! the Ark server.
//!
//! This module is the wallet-side API for these contracts, kept separate
//! from the main [Wallet] API through [Wallet::htlc]. A typical flow:
//! - the refund party funds the contract with [HtlcWallet::create_htlc]
//!   and hands the resulting vtxo to the claim party out-of-band (htlc
//!   vtxos have no single owner key, so they can't go through the
//!   pubkey-keyed mailbox);
//! - the claim party takes custody with [HtlcWallet::import_htlc] and,
//!   once it learns the preimage, settles with [HtlcWallet::claim_htlc];
//! - if the contract falls through, the refund party reclaims it after
//!   the expiry with [HtlcWallet::refund_htlc].
//!
//! Both parties can always exit unilaterally through the wallet's exit
//! flows: the claim party with the preimage (stored on import or claim),
//! the refund party after the htlc expiry.
//!
//! Htlc vtxos are stored [VtxoState::Locked] without a holder, so they
//! never enter the spendable set and can't be picked up by generic sends,
//! refreshes or rounds.

use anyhow::Context;
use bitcoin::Amount;
use bitcoin::secp256k1::{Keypair, PublicKey};
use log::info;

use ark::{Vtxo, VtxoId, VtxoPolicy};
use ark::arkoor::{ArkoorDestination, InputSpend};
use ark::arkoor::package::{ArkoorPackageBuilder, ArkoorPackageCosignResponse};
use ark::lightning::{PaymentHash, Preimage};
use ark::vtxo::{Full, VtxoPolicyKind};
use bitcoin_ext::BlockHeight;
use server_rpc::protos;

use crate::{Wallet, WalletVtxo, VtxoStateKind};
use crate::movement::MovementStatus;
use crate::movement::update::MovementUpdate;
use crate::subsystem::Subsystem;

/// The movement kinds used by the htlc subsystem.
mod movement_kind {
	pub const CREATE: &str = "create";
	pub const IMPORT: &str = "import";
	pub const CLAIM: &str = "claim";
	pub const REFUND: &str = "refund";
}

/// Extended wallet API for htlc contracts between two users.
///
/// Accessed through [Wallet::htlc]. See the module documentation for an
/// overview of the flows.
pub struct HtlcWallet<'a> {
	wallet: &'a Wallet,
}

impl Wallet {
	/// Access the htlc contract API.
	pub fn htlc(&self) -> HtlcWallet<'_> {
		HtlcWallet { wallet: self }
	}

	/// Look up the preimage for the given payment hash, checking both the
	/// htlc contract store and the lightning receives.
	pub(crate) async fn htlc_preimage(
		&self,
		payment_hash: PaymentHash,
	) -> anyhow::Result<Option<Preimage>> {
		if let Some(preimage) = self.inner.db.get_htlc_preimage(payment_hash).await? {
			return Ok(Some(preimage));
		}
		self.lightning_receive_preimage(payment_hash).await
	}
}

impl HtlcWallet<'_> {
	/// Fund a new htlc contract of the given amount.
	///
	/// The given claim public key becomes the claim party of the contract
	/// and a fresh key of ours the refund party. Returns the created htlc
	/// vtxo, which must be handed to the claim party out-of-band.
	pub async fn create_htlc(
		&self,
		amount: Amount,
		claim_pubkey: PublicKey,
		payment_hash: PaymentHash,
		htlc_expiry: BlockHeight,
	) -> anyhow::Result<Vtxo<Full>> {
		let w = self.wallet;
		let tip = w.inner.chain.tip().await?;
		if htlc_expiry <= tip {
			bail!("htlc expiry {} is not past the chain tip {}", htlc_expiry, tip);
		}

		let (refund_keypair, _) = w.derive_store_next_keypair().await?;
		let policy = VtxoPolicy::new_htlc(
			claim_pubkey, refund_keypair.public_key(), payment_hash, htlc_expiry,
		);

		let inputs = w.select_any_vtxos_to_cover(amount).await?;
		let (change_keypair, _) = w.derive_store_next_keypair().await?;
		let arkoor = w.create_checkpointed_arkoor_with_vtxos(
			ArkoorDestination { total_amount: amount, policy },
			inputs, change_keypair, None,
		).await?;

		let all_outputs = arkoor.created.iter().chain(arkoor.change.iter())
			.collect::<Vec<_>>();
		w.register_vtxo_transactions_with_server(&all_outputs).await
			.context("failed to register htlc vtxo transactions with server")?;

		w.mark_vtxos_as_spent(&arkoor.inputs).await?;
		w.store_spendable_vtxos(&arkoor.change).await?;
		// The htlc vtxo never enters the spendable set: it is only
		// spendable through the contract flows below or a unilateral exit.
		w.store_locked_vtxos(&arkoor.created, None).await?;

		w.inner.movements.new_finished_movement(
			Subsystem::HTLC,
			movement_kind::CREATE,
			MovementStatus::Successful,
			MovementUpdate::new()
				.intended_and_effective_balance(-amount.to_signed()?)
				.consumed_vtxos(&arkoor.inputs)
				.produced_vtxos(arkoor.change.iter().chain(arkoor.created.iter())),
		).await?;

		let mut created = arkoor.created;
		ensure!(created.len() == 1, "htlc create resulted in {} vtxos", created.len());
		let htlc_vtxo = created.remove(0);
		info!("Created htlc vtxo {} for {} (payment hash {}, expiry {})",
			htlc_vtxo.id(), amount, payment_hash, htlc_expiry,
		);
		Ok(htlc_vtxo)
	}

	/// Take custody of an htlc vtxo received from a counterparty.
	///
	/// One of the contract keys (claim or refund) must belong to this
	/// wallet. If the preimage is already known it can be provided so a
	/// unilateral exit through the claim clause is possible; it can also
	/// be stored later through [HtlcWallet::claim_htlc].
	pub async fn import_htlc(
		&self,
		vtxo: &Vtxo<Full>,
		preimage: Option<Preimage>,
	) -> anyhow::Result<()> {
		let w = self.wallet;
		let policy = vtxo.policy().as_htlc()
			.context("vtxo is not an htlc vtxo")?
			.clone();

		let ours_claim = w.pubkey_keypair(&policy.claim_pubkey).await?.is_some();
		let ours_refund = w.pubkey_keypair(&policy.refund_pubkey).await?.is_some();
		if !ours_claim && !ours_refund {
			bail!("no key of ours in htlc vtxo {}", vtxo.id());
		}

		if let Some(preimage) = preimage {
			if preimage.compute_payment_hash() != policy.payment_hash {
				bail!("preimage doesn't match the htlc payment hash");
			}
			w.inner.db.store_htlc_preimage(policy.payment_hash, preimage).await?;
		}

		w.validate_vtxo(vtxo).await.context("invalid htlc vtxo")?;
		w.store_locked_vtxos([vtxo], None).await?;

		w.inner.movements.new_finished_movement(
			Subsystem::HTLC,
			movement_kind::IMPORT,
			MovementStatus::Successful,
			MovementUpdate::new()
				.intended_and_effective_balance(vtxo.amount().to_signed()?)
				.produced_vtxo(vtxo),
		).await?;

		info!("Imported htlc vtxo {} for {}", vtxo.id(), vtxo.amount());
		Ok(())
	}

	/// All htlc vtxos tracked by the wallet that are not spent yet.
	pub async fn htlc_vtxos(&self) -> anyhow::Result<Vec<WalletVtxo>> {
		Ok(self.wallet.inner.db.get_all_vtxos().await?
			.into_iter()
			.filter(|v| v.vtxo.policy().policy_type() == VtxoPolicyKind::Htlc)
			.filter(|v| v.state.kind() != VtxoStateKind::Spent)
			.collect())
	}

	/// Claim the given htlc vtxos by revealing the preimage through the
	/// cosigned claim clause. We must be the claim party.
	///
	/// The preimage is stored first, so if the cooperative claim fails, a
	/// unilateral exit through the claim clause remains possible.
	///
	/// Returns the resulting spendable vtxos.
	pub async fn claim_htlc(
		&self,
		htlc_vtxo_ids: &[VtxoId],
		preimage: Preimage,
	) -> anyhow::Result<Vec<Vtxo<Full>>> {
		let payment_hash = preimage.compute_payment_hash();
		// Persist the preimage before anything else: it is what makes the
		// contract ours, with or without server cooperation.
		self.wallet.inner.db.store_htlc_preimage(payment_hash, preimage).await?;

		self.cosign_htlc_spend(
			htlc_vtxo_ids,
			InputSpend::HtlcClaim { preimage },
			movement_kind::CLAIM,
		).await
	}

	/// Refund the given htlc vtxos through the cosigned refund clause,
	/// only possible after the htlc expiry. We must be the refund party.
	///
	/// Returns the resulting spendable vtxos.
	pub async fn refund_htlc(
		&self,
		htlc_vtxo_ids: &[VtxoId],
	) -> anyhow::Result<Vec<Vtxo<Full>>> {
		self.cosign_htlc_spend(
			htlc_vtxo_ids,
			InputSpend::HtlcRefund,
			movement_kind::REFUND,
		).await
	}

	/// The keypair of ours that cosigns the given input spend of the
	/// given htlc policy.
	async fn cosign_keypair(
		&self,
		policy: &ark::vtxo::HtlcVtxoPolicy,
		input_spend: &InputSpend,
	) -> anyhow::Result<Keypair> {
		let pubkey = match input_spend {
			InputSpend::HtlcClaim { .. } => policy.claim_pubkey,
			InputSpend::HtlcRefund => policy.refund_pubkey,
			InputSpend::Keyspend => bail!("internal error: not an htlc spend"),
		};
		let (_, keypair) = self.wallet.pubkey_keypair(&pubkey).await?
			.with_context(|| format!("htlc key {} is not ours", pubkey))?;
		Ok(keypair)
	}

	/// Spend the given htlc vtxos through one of their cosigned clauses
	/// into a fresh pubkey vtxo of ours.
	async fn cosign_htlc_spend(
		&self,
		htlc_vtxo_ids: &[VtxoId],
		input_spend: InputSpend,
		movement_kind: &str,
	) -> anyhow::Result<Vec<Vtxo<Full>>> {
		let w = self.wallet;
		let (mut srv, _) = w.require_server().await?;

		let inputs = w.get_full_vtxos(htlc_vtxo_ids).await?;
		let mut keypairs = Vec::with_capacity(inputs.len());
		for vtxo in &inputs {
			let policy = vtxo.policy().as_htlc()
				.with_context(|| format!("vtxo {} is not an htlc vtxo", vtxo.id()))?;
			keypairs.push(self.cosign_keypair(policy, &input_spend).await?);
		}

		// Make sure the input chains are registered so the post-cosign
		// registration of the outputs finds a signed chain anchor.
		w.register_vtxo_transactions_with_server(&inputs).await
			.context("failed to register htlc input vtxo transactions with server")?;

		let (dest_keypair, _) = w.derive_store_next_keypair().await?;
		let dest_policy = VtxoPolicy::new_pubkey(dest_keypair.public_key());

		let builder = match input_spend {
			InputSpend::HtlcClaim { preimage } => {
				ArkoorPackageBuilder::new_htlc_claim(inputs, dest_policy, preimage)
			},
			InputSpend::HtlcRefund => {
				ArkoorPackageBuilder::new_htlc_refund(inputs, dest_policy)
			},
			InputSpend::Keyspend => bail!("internal error: not an htlc spend"),
		}.context("failed to construct htlc spend package")?
			.generate_user_nonces(&keypairs)
			.context("invalid nb of keypairs")?;

		let cosign_request = protos::ArkoorPackageCosignRequest::from(builder.cosign_request());
		let response = match input_spend {
			InputSpend::HtlcClaim { preimage } => {
				srv.client.request_htlc_claim_cosign(protos::HtlcClaimCosignRequest {
					parts: cosign_request.parts,
					payment_preimage: preimage.to_vec(),
				}).await.context("server refused to cosign htlc claim")?.into_inner()
			},
			InputSpend::HtlcRefund => {
				srv.client.request_htlc_refund_cosign(cosign_request).await
					.context("server refused to cosign htlc refund")?.into_inner()
			},
			InputSpend::Keyspend => unreachable!(),
		};
		let cosign_response = ArkoorPackageCosignResponse::try_from(response)
			.context("failed to parse cosign response from server")?;

		let vtxos = builder.user_cosign(&keypairs, cosign_response)
			.context("failed to cosign htlc spend")?
			.build_signed_vtxos();

		w.register_vtxo_transactions_with_server(&vtxos).await
			.context("failed to register htlc spend vtxo transactions with server")?;

		w.mark_vtxos_as_spent(htlc_vtxo_ids).await?;
		w.store_spendable_vtxos(&vtxos).await?;

		w.inner.movements.new_finished_movement(
			Subsystem::HTLC,
			movement_kind,
			MovementStatus::Successful,
			MovementUpdate::new()
				.consumed_vtxos(htlc_vtxo_ids.iter().copied())
				.produced_vtxos(&vtxos),
		).await?;

		info!("Spent htlc vtxos {:?} into {:?} ({})",
			htlc_vtxo_ids, vtxos.iter().map(|v| v.id()).collect::<Vec<_>>(), movement_kind,
		);
		Ok(vtxos)
	}
}
