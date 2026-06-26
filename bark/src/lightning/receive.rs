use std::str::FromStr;
use std::time::Duration;

use anyhow::Context;
use ark::arkoor::package::ArkoorPackageBuilder;
use ark::lightning::BlindedMessagePathExt;
use bitcoin::{Amount, SignedAmount};
use bitcoin::hashes::Hash;
use bitcoin::hex::DisplayHex;
use futures::StreamExt;
use lightning::blinded_path::message::BlindedMessagePath;
use lightning::blinded_path::payment::{BlindedPaymentPath, Bolt12OfferContext, PaymentConstraints, PaymentContext, ReceiveTlvs};
use lightning::ln::inbound_payment::ExpandedKey;
use lightning::offers::invoice_request::{InvoiceRequest, InvoiceRequestVerifiedFromOffer};
use lightning::offers::offer::OfferBuilder;
use lightning_invoice::{Bolt11Invoice, PaymentSecret};
use log::{trace, debug, info, warn};

use ark::{ArkInfo, ProtocolEncoding, Vtxo, VtxoPolicy};
use ark::attestations::{LightningReceiveAttestation};
use ark::fees::validate_and_subtract_fee;
use ark::lightning::{LightningEntropySource, Bolt12Invoice, Bolt12InvoiceExt, Nonce, Offer, PaymentHash, Preimage};
use bitcoin_ext::{AmountExt, BlockDelta, BlockHeight};
use server_rpc::protos;
use server_rpc::protos::prepare_lightning_receive_claim_request::LightningReceiveAntiDos;

use crate::subsystem::{LightningMovement, LightningReceiveMovement, Subsystem};
use crate::{SECP, Wallet, error};
use crate::movement::{MovementDestination, MovementStatus};
use crate::movement::update::MovementUpdate;
use crate::persist::models::LightningReceive;

const LIGHTNING_RECEIVE_LOCK_PREFIX: &str = "lightning_receive";

/// Domain-separation tag for deriving BOLT12 offer nonces from the wallet seed.
const BOLT12_OFFER_NONCE_HMAC_TAG: &[u8] = b"bark/bolt12-offer-nonce";

/// How many seed-derived offer nonces to scan when recovering the offer for an
/// incoming invoice request that isn't in the local DB (e.g. after a restore
/// from seed). Bounds the per-request work on a cache miss.
const BOLT12_OFFER_SCAN_LIMIT: u32 = 1000;

/// Derive the deterministic BOLT12 offer nonce for `index` from the wallet
/// master secret: `HMAC(HMAC(master, tag), index)` truncated to [`Nonce::LENGTH`].
///
/// Distinct indices give distinct nonces (and thus distinct offer keys); the
/// same `(secret, index)` always reproduces the same nonce, which is what makes
/// offers recoverable from seed. The nonce is key-derivation material, not a
/// signing nonce, so determinism is safe.
fn offer_nonce_for_index(master_secret: &[u8; 32], index: u32) -> Nonce {
	use bitcoin::hashes::{Hash, HashEngine, sha256, hmac::{Hmac, HmacEngine}};

	let root = {
		let mut engine = HmacEngine::<sha256::Hash>::new(master_secret);
		engine.input(BOLT12_OFFER_NONCE_HMAC_TAG);
		Hmac::from_engine(engine).to_byte_array()
	};
	let bytes = {
		let mut engine = HmacEngine::<sha256::Hash>::new(&root);
		engine.input(&index.to_le_bytes());
		Hmac::from_engine(engine).to_byte_array()
	};
	Nonce::try_from(&bytes[..Nonce::LENGTH]).expect("Nonce::LENGTH bytes")
}

/// Leniency delta to allow claim when blocks were mined between htlc
/// receive and claim preparation
const LIGHTNING_PREPARE_CLAIM_DELTA: BlockDelta = 2;

/// Initial backoff between retries of a Lightning receive claim. Each
/// successive retry doubles the wait, capped by [CLAIM_RETRY_BACKOFF_MAX].
/// With the default 5 retries this gives ~60s of grace before we give up
/// and exit on-chain, which is enough for a brief server restart.
const CLAIM_RETRY_BACKOFF_INITIAL: Duration = Duration::from_secs(2);
const CLAIM_RETRY_BACKOFF_MAX: Duration = Duration::from_secs(30);

fn validate_bolt11_payment_hash(
	invoice: &Bolt11Invoice,
	expected_payment_hash: PaymentHash,
) -> anyhow::Result<()> {
	let invoice_payment_hash = PaymentHash::from(invoice);
	ensure!(
		invoice_payment_hash == expected_payment_hash,
		"Ark server returned invoice with payment hash {}, expected {}",
		invoice_payment_hash,
		expected_payment_hash,
	);

	Ok(())
}

impl Wallet {
	/// Fetches all pending lightning receives ordered from newest to oldest.
	pub async fn pending_lightning_receives(&self) -> anyhow::Result<Vec<LightningReceive>> {
		Ok(self.inner.db.get_all_pending_lightning_receives().await?)
	}

	/// Calculates how much balance can currently be claimed via inbound lightning payments.
	/// Invoices which have yet to be paid are not including in this.
	pub async fn claimable_lightning_receive_balance(&self) -> anyhow::Result<Amount> {
		let receives = self.pending_lightning_receives().await?;

		let mut total = Amount::ZERO;
		for receive in receives {
			total += receive.htlc_vtxos.iter().map(|v| v.amount()).sum::<Amount>();
		}

		Ok(total)
	}

	/// Create, store and return a [Bolt11Invoice] for offchain boarding.
	///
	/// An optional `description` is embedded in the invoice as its memo. Note
	/// that on retry for the same payment hash, the description of the
	/// originally-generated invoice is preserved (the server returns the
	/// previously-issued invoice).
	pub async fn bolt11_invoice(
		&self,
		amount: Amount,
		description: Option<String>,
	) -> anyhow::Result<Bolt11Invoice> {
		if amount == Amount::ZERO {
			bail!("Cannot create invoice for 0 sats (this would create an explicit 0 sat invoice, not an any-amount invoice)");
		}

		let (mut srv, ark_info) = self.require_server().await?;
		let config = self.config();

		// Calculate and validate lightning receive fees
		let fee = ark_info.fees.lightning_receive.calculate(amount).context("fee overflowed")?;
		validate_and_subtract_fee(amount, fee)?;

		// User needs to enfore the following delta:
		// - vtxo exit delta + htlc expiry delta (to give him time to exit the vtxo before htlc expires)
		// - vtxo exit margin (to give him time to exit the vtxo before htlc expires)
		// - htlc recv claim delta (to give him time to claim the htlc before it expires)
		let requested_min_cltv_delta = ark_info.vtxo_exit_delta +
			ark_info.htlc_expiry_delta +
			config.vtxo_exit_margin +
			config.htlc_recv_claim_delta +
			LIGHTNING_PREPARE_CLAIM_DELTA;

		if requested_min_cltv_delta > ark_info.max_user_invoice_cltv_delta {
			bail!("HTLC CLTV delta ({}) is greater than Server's max HTLC recv CLTV delta: {}",
				requested_min_cltv_delta,
				ark_info.max_user_invoice_cltv_delta,
			);
		}

		let preimage = Preimage::random();
		let payment_hash = preimage.compute_payment_hash();
		info!("Start bolt11 board with preimage / payment hash: {} / {}",
			preimage.as_hex(), payment_hash.as_hex());

		let mailbox_kp = self.inner.seed.to_mailbox_keypair();
		let mailbox_id = ark::mailbox::MailboxIdentifier::from_pubkey(mailbox_kp.public_key());

		let req = protos::StartLightningReceiveRequest {
			payment_hash: payment_hash.to_vec(),
			amount_sat: amount.to_sat(),
			min_cltv_delta: requested_min_cltv_delta as u32,
			mailbox_id: Some(mailbox_id.serialize()),
			description,
		};

		let resp = srv.client.start_lightning_receive(req).await?.into_inner();
		info!("Ark Server is ready to receive LN payment to invoice: {}.", resp.bolt11);

		let invoice = Bolt11Invoice::from_str(&resp.bolt11)
			.context("invalid bolt11 invoice returned by Ark server")?;
		validate_bolt11_payment_hash(&invoice, payment_hash)?;

		self.inner.db.store_lightning_receive(
			payment_hash,
			preimage,
			&invoice.clone().into(),
			requested_min_cltv_delta,
		).await?;

		Ok(invoice)
	}

	/// Fetches the status of a lightning receive for the given [PaymentHash].
	pub async fn lightning_receive_status(
		&self,
		payment: impl Into<PaymentHash>,
	) -> anyhow::Result<Option<LightningReceive>> {
		Ok(self.inner.db.fetch_lightning_receive_by_payment_hash(payment.into()).await?)
	}

	/// Attempts to exit a [LightningReceive] for the given [PaymentHash]. This method is provided
	/// for the rare situation where HTLCs were received, the preimage was revealed, but the HTLCs
	/// can't be revoked.
	///
	/// Certain preconditions must be met for this method to succeed:
	/// - The preimage must have been previously revealed
	/// - The HTLC VTXOs must all be locked
	pub async fn attempt_lightning_receive_exit(
		&self,
		payment: impl Into<PaymentHash>,
	) -> anyhow::Result<()> {
		let receive = self.inner.db.fetch_lightning_receive_by_payment_hash(payment.into()).await?
			.context("no pending lightning receive found for payment hash")?;
		if receive.preimage_revealed_at.is_none() {
			bail!("preimage must be revealed before attempting to exit");
		}
		if receive.htlc_vtxos.is_empty() {
			bail!("Nothing to exit, no htlcs have been created yet!");
		}
		self.exit_lightning_receive(&receive).await
	}

	/// Claim given incoming lightning payment.
	///
	/// This function reveals the preimage of the lightning payment in
	/// exchange of getting pubkey VTXOs from HTLC ones
	///
	/// # Returns
	///
	/// Returns an `anyhow::Result<()>`, which is:
	/// * `Ok(())` if the process completes successfully.
	///   the receive object is also updated correctly
	/// * `Err` if an error occurs at any stage of the operation.
	///
	/// # Remarks
	///
	/// * The list of HTLC VTXOs must have the hash lock clause matching the given
	///   [PaymentHash].
	/// * The preimage is revealed to the server before the cosign response is
	///   received. If the call fails after that point, the server's
	///   `claim_lightning_receive` is idempotent so this method can be retried
	///   to obtain fresh cosign signatures.
	async fn claim_lightning_receive(
		&self,
		receive: &mut LightningReceive,
	) -> anyhow::Result<()> {
		let movement_id = receive.movement_id
			.context("No movement created for lightning receive")?;
		let (mut srv, _) = self.require_server().await?;

		// order inputs by vtxoid before we generate nonces, then hydrate
		// to full so the arkoor builder has the genesis chain.
		ensure!(!receive.htlc_vtxos.is_empty(), "no HTLC VTXOs set on record yet");
		let mut input_ids = receive.htlc_vtxos.iter().map(|v| v.vtxo.id()).collect::<Vec<_>>();
		input_ids.sort();
		let inputs = self.inner.db.get_full_vtxos(&input_ids).await
			.context("failed to hydrate htlc input vtxos")?;

		let mut keypairs = Vec::with_capacity(inputs.len());
		for v in &inputs {
			keypairs.push(self.get_vtxo_key(v).await?);
		}

		// Claiming arkoor against preimage
		let (claim_keypair, _) = self.derive_store_next_keypair().await?;
		let receive_policy = VtxoPolicy::new_pubkey(claim_keypair.public_key());

		trace!("ln arkoor builder params: inputs: {:?}; policy: {:?}", input_ids, receive_policy);
		let builder = ArkoorPackageBuilder::new_claim_all_with_checkpoints(
			inputs,
			receive_policy.clone(),
		).context("creating claim arkoor builder failed")?;
		let builder = builder.generate_user_nonces(&keypairs)
			.context("arkoor nonce generation for claim failed")?;

		info!("Claiming arkoor against payment preimage");
		self.inner.db.set_preimage_revealed(receive.payment_hash).await?;
		// NB: also refresh the in-memory receive: if the claim fails from here
		// on, the failure handling must see that the preimage has been
		// revealed, or it would wrongly cancel the receive and mark the HTLC
		// VTXOs as spent.
		*receive = self.inner.db.fetch_lightning_receive_by_payment_hash(receive.payment_hash).await
			.context("Database error")?
			.context("Receive not found")?;
		let package_cosign_request = protos::ArkoorPackageCosignRequest::from(
			builder.cosign_request(),
		);
		let resp = srv.client.claim_lightning_receive(protos::ClaimLightningReceiveRequest {
			payment_hash: receive.payment_hash.to_byte_array().to_vec(),
			payment_preimage: receive.payment_preimage.to_vec(),
			cosign_request: Some(package_cosign_request),
		}).await?.into_inner();
		let cosign_resp = resp.try_into().context("invalid cosign response")?;

		let outputs = builder.user_cosign(&keypairs, cosign_resp)
			.context("claim arkoor cosign failed with user response")?
			.build_signed_vtxos();

		// Register the claim output so it is spendable for any later flow.
		self.register_vtxo_transactions_with_server(&outputs).await?;

		let mut effective_balance = Amount::ZERO;
		for vtxo in &outputs {
			// NB: bailing here results in vtxos not being registered despite the
			// preimage being revealed.  The server's claim_lightning_receive is
			// idempotent, so bark can retry and obtain fresh cosign signatures,
			// but if all retries fail the user will be forced to exit on-chain.
			trace!("Validating Lightning receive claim VTXO {}: {}",
				vtxo.id(), vtxo.serialize_hex(),
			);
			self.validate_vtxo(vtxo).await
				.context("invalid arkoor from lightning receive")?;
			effective_balance += vtxo.amount();
		}

		self.store_spendable_vtxos(&outputs).await?;
		self.mark_vtxos_as_spent(&receive.htlc_vtxos).await?;

		info!("Got arkoors from lightning: {}",
			outputs.iter().map(|v| v.id().to_string()).collect::<Vec<_>>().join(", ")
		);

		self.inner.movements.finish_movement_with_update(
			movement_id,
			MovementStatus::Successful,
			MovementUpdate::new()
				.effective_balance(effective_balance.to_signed()?)
				.produced_vtxos(&outputs)
		).await?;

		self.inner.db.finish_pending_lightning_receive(receive.payment_hash).await?;
		*receive = self.inner.db.fetch_lightning_receive_by_payment_hash(receive.payment_hash).await
			.context("Database error")?
			.context("Receive not found")?;

		Ok(())
	}

	async fn compute_lightning_receive_anti_dos(
		&self,
		payment_hash: PaymentHash,
		token: Option<&str>,
	) -> anyhow::Result<LightningReceiveAntiDos> {
		Ok(if let Some(token) = token {
			LightningReceiveAntiDos::Token(token.to_string())
		} else {
			// We get an existing VTXO as an anti-dos measure.
			let vtxo = self.select_vtxos_to_cover(Amount::ONE_SAT).await
				.and_then(|vtxos| vtxos.into_iter().next()
					.context("have no spendable vtxo to prove ownership of")
				)?;
			let vtxo_keypair = self.get_vtxo_key(&vtxo).await.expect("owned vtxo should be in database");
			let attestation = LightningReceiveAttestation::new(payment_hash, vtxo.id(), &vtxo_keypair);
			LightningReceiveAntiDos::InputVtxo(protos::InputVtxo {
				vtxo_id: vtxo.id().to_bytes().to_vec(),
				attestation: attestation.serialize(),
			})
		})
	}

	/// Check for incoming lightning payment with the given [PaymentHash].
	///
	/// This function checks for an incoming lightning payment with the
	/// given [PaymentHash] and returns the HTLC VTXOs that are associated
	/// with it.
	///
	/// # Arguments
	///
	/// * `payment_hash` - The [PaymentHash] of the lightning payment
	/// to check for.
	/// * `wait` - Whether to wait for the payment to be initiated by the sender.
	/// * `token` - An optional lightning receive token used to authenticate a lightning
	/// receive when no spendable VTXOs are owned by this wallet.
	///
	/// # Returns
	///
	/// Returns an `anyhow::Result<Option<LightningReceive>>`, which is:
	/// * `Ok(Some(lightning_receive))` if the payment was initiated by
	///   the sender and the HTLC VTXOs were successfully prepared.
	/// * `Ok(None)` if the payment was not initiated by the sender or
	///   the payment was canceled by server.
	/// * `Err` if an error occurs at any stage of the operation.
	///
	/// # Remarks
	///
	/// * The invoice must contain an explicit amount specified in milli-satoshis.
	/// * The HTLC expiry height is calculated by adding the servers' HTLC expiry delta to the
	///   current chain tip.
	/// * The payment hash must be from an invoice previously generated using
	///   [Wallet::bolt11_invoice].
	async fn check_lightning_receive(
		&self,
		payment_hash: PaymentHash,
		wait: bool,
		token: Option<&str>,
	) -> anyhow::Result<Option<LightningReceive>> {
		let (mut srv, ark_info) = self.require_server().await?;
		let current_height = self.inner.chain.tip().await?;

		let mut receive = self.inner.db.fetch_lightning_receive_by_payment_hash(payment_hash).await?
			.context("no pending lightning receive found for payment hash, might already be claimed")?;

		// If we have already HTLC VTXOs stored, we can return them without asking the server
		if !receive.htlc_vtxos.is_empty() {
			return Ok(Some(receive))
		}

		trace!("Requesting updates for ln-receive to server with for wait={} and hash={}", wait, payment_hash);
		let sub = srv.client.check_lightning_receive(protos::CheckLightningReceiveRequest {
			hash: payment_hash.to_byte_array().to_vec(), wait,
		}).await?.into_inner();


		let status = protos::LightningReceiveStatus::try_from(sub.status)
			.with_context(|| format!("unknown payment status: {}", sub.status))?;

		debug!("Received status {:?} for {}", status, payment_hash);
		match status {
			// this is the good case
			protos::LightningReceiveStatus::Accepted |
			protos::LightningReceiveStatus::HtlcsReady => {},
			protos::LightningReceiveStatus::Created => {
				return Ok(None);
			},
			protos::LightningReceiveStatus::Settled => bail!("payment already settled"),
			protos::LightningReceiveStatus::Canceled => {
				warn!("payment was canceled. removing pending lightning receive");
				self.handle_failed_lightning_receive(&receive).await?;
				return Ok(None);
			},
		}

		let lightning_receive_anti_dos = match self.compute_lightning_receive_anti_dos(
			payment_hash, token,
		).await {
			Ok(anti_dos) => Some(anti_dos),
			Err(e) => {
				info!("Could not compute anti-dos: {e:#}. Trying without");
				None
			},
		};

		let htlc_recv_expiry = current_height + receive.htlc_recv_cltv_delta as BlockHeight;

		let (next_keypair, _) = self.derive_store_next_keypair().await?;
		let req = protos::PrepareLightningReceiveClaimRequest {
			payment_hash: receive.payment_hash.to_vec(),
			user_pubkey: next_keypair.public_key().serialize().to_vec(),
			htlc_recv_expiry,
			lightning_receive_anti_dos,
		};
		let res = srv.client.prepare_lightning_receive_claim(req).await
			.context("error preparing lightning receive claim")?.into_inner();
		let vtxos = res.htlc_vtxos.into_iter()
			.map(|b| Vtxo::deserialize(&b))
			.collect::<Result<Vec<_>, _>>()
			.context("invalid htlc vtxos from server")?;

		// sanity check the vtxos
		let mut htlc_amount = Amount::ZERO;
		for vtxo in &vtxos {
			trace!("Received HTLC VTXO {} from server: {}", vtxo.id(), vtxo.serialize_hex());
			self.validate_vtxo(vtxo).await
				.context("received invalid HTLC VTXO from server")?;
			htlc_amount += vtxo.amount();

			if let VtxoPolicy::ServerHtlcRecv(p) = vtxo.policy() {
				if p.payment_hash != receive.payment_hash {
					bail!("invalid payment hash on HTLC VTXOs received from server: {}",
						p.payment_hash,
					);
				}
				if p.user_pubkey != next_keypair.public_key() {
					bail!("invalid pubkey on HTLC VTXOs received from server: {}", p.user_pubkey);
				}
				if p.htlc_expiry < htlc_recv_expiry {
					bail!("HTLC VTXO expiry height is less than requested: Requested {}, received {}", htlc_recv_expiry, p.htlc_expiry);
				}
			} else {
				bail!("invalid HTLC VTXO policy: {:?}", vtxo.policy());
			}
		}

		// Check that the sum exceeds the invoice amount; we can't entirely trust the
		// server-reported payment amount, so if there is a discrepancy, we should fall back to
		// checking the invoice amount.
		let invoice_amount = receive.invoice.get_payment_amount(None)
			.context("ln receive invoice should have amount")?;
		let server_received_amount = res.receive.map(|r| Amount::from_sat(r.amount_sat));
		let fee = {
			let fee = server_received_amount
				.and_then(|a| ark_info.fees.lightning_receive.calculate(a));
			match (server_received_amount, fee) {
				(Some(amount), Some(fee)) if htlc_amount + fee == amount => {
					// If this is true then the server is telling the truth.
					fee
				},
				_ => {
					// We should verify against the invoice amount instead. Unfortunately, that
					// means the fee value in the movement won't be entirely accurate, however, it's
					// better to avoid rejecting payments when we have received enough to cover an
					// invoice.
					ark_info.fees.lightning_receive.calculate(invoice_amount)
						.expect("we previously validated this")
				}
			}
		};
		let received = htlc_amount + fee;
		ensure!(received >= invoice_amount,
			"Server didn't return enough VTXOs to cover invoice amount"
		);

		let movement_id = if let Some(movement_id) = receive.movement_id {
			movement_id
		} else {
			self.inner.movements.new_movement_with_update(
				Subsystem::LIGHTNING_RECEIVE,
				LightningReceiveMovement::Receive.to_string(),
				MovementUpdate::new()
					.intended_balance(invoice_amount.to_signed()?)
					.effective_balance(htlc_amount.to_signed()?)
					.fee(fee)
					.metadata(LightningMovement::metadata(
						receive.payment_hash, &vtxos, Some(receive.payment_preimage),
					))
					.received_on(
						[MovementDestination::new(receive.invoice.clone().into(), received)],
					),
			).await?
		};
		self.store_locked_vtxos(
			&vtxos,
			Some(crate::vtxo::VtxoLockHolder::Movement { id: movement_id }),
		).await?;

		let vtxo_ids = vtxos.iter().map(|v| v.id()).collect::<Vec<_>>();
		self.inner.db.update_lightning_receive(payment_hash, &vtxo_ids, movement_id).await?;

		let mut wallet_vtxos = vec![];
		for vtxo in vtxos {
			let v =  self.inner.db.get_wallet_vtxo(vtxo.id()).await?
				.context("Failed to get wallet VTXO for lightning receive")?;
			wallet_vtxos.push(v);
		}

		receive.htlc_vtxos = wallet_vtxos;
		receive.movement_id = Some(movement_id);

		Ok(Some(receive))
	}

	/// Exit HTLC-recv VTXOs when preimage has been disclosed but the claim failed.
	///
	/// NOTE: Calling this function will always result in the HTLC VTXO being exited
	/// regardless of the presence of the `preimage_revealed_at` field of
	/// the `lightning_receive` struct.
	async fn exit_lightning_receive(
		&self,
		lightning_receive: &LightningReceive,
	) -> anyhow::Result<()> {
		ensure!(!lightning_receive.htlc_vtxos.is_empty(), "no HTLC VTXOs to exit");
		let vtxos = lightning_receive.htlc_vtxos.iter().map(|v| &v.vtxo).collect::<Vec<_>>();

		info!("Exiting HTLC VTXOs for lightning_receive with payment hash {}", lightning_receive.payment_hash);
		self.inner.exit.start_exit_for_vtxos(&vtxos).await?;

		if let Some(movement_id) = lightning_receive.movement_id {
			self.inner.movements.finish_movement_with_update(
				movement_id,
				MovementStatus::Failed,
				MovementUpdate::new().exited_vtxos(vtxos),
			).await?;
		} else {
			error!("movement id is missing but we disclosed preimage: {}", lightning_receive.payment_hash);
		}

		self.inner.db.finish_pending_lightning_receive(lightning_receive.payment_hash).await?;
		Ok(())
	}

	pub(crate) async fn handle_failed_lightning_receive(
		&self,
		lightning_receive: &LightningReceive,
	) -> anyhow::Result<()> {
		let vtxos = &lightning_receive.htlc_vtxos;

		let update_opt = match (vtxos.is_empty(), lightning_receive.preimage_revealed_at) {
			(false, Some(_)) => {
				// Preimage was disclosed but the claim failed: the HTLC VTXOs are
				// still locked and need to be exited on-chain. We don't auto-exit
				// anymore — leave the receive pending and let the caller decide
				// when to call `attempt_lightning_receive_exit`.
				return Ok(());
			}
			(false, None) => {
				warn!("HTLC-recv VTXOs are about to expire, but preimage has not been disclosed yet. Canceling");
				self.mark_vtxos_as_spent(vtxos).await?;
				if let Some(movement_id) = lightning_receive.movement_id {
					Some((
						movement_id,
						MovementUpdate::new()
							.effective_balance(SignedAmount::ZERO),
						MovementStatus::Canceled,
					))
				} else {
					error!("movement id is missing but we got HTLC vtxos: {}", lightning_receive.payment_hash);
					None
				}
			}
			(true, Some(_)) => {
				error!("No HTLC vtxos set on ln receive but preimage has been disclosed. Canceling");
				lightning_receive.movement_id.map(|id| (id,
					MovementUpdate::new()
						.effective_balance(SignedAmount::ZERO),
					MovementStatus::Canceled,
				))
			}
			(true, None) => None,
		};

		if let Some((movement_id, update, status)) = update_opt {
			self.inner.movements.finish_movement_with_update(movement_id, status, update).await?;
		}

		self.inner.db.finish_pending_lightning_receive(lightning_receive.payment_hash).await?;

		Ok(())
	}

	/// Cancel a pending lightning receive.
	///
	/// This asks the server to cancel the hold invoice. The server will
	/// refuse if HTLC-recv vtxos have already been granted.
	///
	/// Bark additionally prevents cancellation when the preimage has
	/// already been revealed, since revealing the preimage means the
	/// sender's payment is in flight and cancelling would lose funds.
	pub async fn cancel_lightning_receive(
		&self,
		payment_hash: PaymentHash,
	) -> anyhow::Result<()> {
		let receive = self.inner.db.fetch_lightning_receive_by_payment_hash(payment_hash).await?
			.context("no pending lightning receive found for this payment hash")?;

		if receive.preimage_revealed_at.is_some() {
			bail!("cannot cancel: preimage has already been revealed");
		}

		if receive.finished_at.is_some() {
			bail!("lightning receive is already finished");
		}

		let (mut srv, _) = self.require_server().await?;
		srv.client.cancel_lightning_receive(protos::CancelLightningReceiveRequest {
			payment_hash: payment_hash.to_vec(),
		}).await.context("server refused cancellation")?;

		// Clean up local state: mark htlc vtxos as spent and finish the receive
		self.handle_failed_lightning_receive(&receive).await?;

		Ok(())
	}

	/// Check and claim a Lightning receive
	///
	/// This function checks for an incoming lightning payment with the given [PaymentHash]
	/// and then claims the payment using returned HTLC VTXOs. If another task is
	/// already claiming the same payment hash, returns the current receive state.
	///
	/// # Arguments
	///
	/// * `payment_hash` - The [PaymentHash] of the lightning payment
	/// to check for.
	/// * `wait` - Whether to wait for the payment to be received.
	/// * `token` - An optional lightning receive token used to authenticate a lightning
	/// receive when no spendable VTXOs are owned by this wallet.
	///
	/// # Returns
	///
	/// Returns an `anyhow::Result<LightningReceive>`, which is:
	/// * `Ok(LightningReceive)` if the claim was completed, is awaiting HTLC
	///   VTXOs, or another claim for the same payment hash is already in flight.
	/// * `Err` if an error occurs at any stage of the operation.
	///
	/// # Remarks
	///
	/// * The payment hash must be from an invoice previously generated using
	///   [Wallet::bolt11_invoice].
	pub async fn try_claim_lightning_receive(
		&self,
		payment_hash: PaymentHash,
		wait: bool,
		token: Option<&str>,
	) -> anyhow::Result<LightningReceive> {
		trace!("Claiming lightning receive for payment hash: {}", payment_hash);

		// Mark this payment as in-flight. If another task is already claiming
		// the same payment hash, return the current receive state instead of
		// starting a duplicate claim.
		let key = format!("{}.{}", LIGHTNING_RECEIVE_LOCK_PREFIX, payment_hash);
		let _guard = match self.inner.lock_manager.try_lock(&key).await {
			Some(guard) => guard,
			None => {
				debug!("Receive operation already in progress for this payment");
				return self.inner.db.fetch_lightning_receive_by_payment_hash(payment_hash).await?
					.context("no receive for payment hash");
			},
		};

		self.try_claim_lightning_receive_inner(payment_hash, wait, token).await
	}

	/// Internal implementation of lightning receive claim after concurrency check.
	async fn try_claim_lightning_receive_inner(
		&self,
		payment_hash: PaymentHash,
		wait: bool,
		token: Option<&str>,
	) -> anyhow::Result<LightningReceive> {
		// check_lightning_receive returns None if there is no incoming payment (yet)
		// In that case we just return and don't try to claim
		let mut receive = match self.check_lightning_receive(payment_hash, wait, token).await? {
			Some(receive) => receive,
			None => {
				return self.inner.db.fetch_lightning_receive_by_payment_hash(payment_hash).await?
					.context("No receive for payment_hash")
			}
		};

		if receive.finished_at.is_some() {
			return Ok(receive);
		}

		// No need to claim anything if there
		// are no htlcs yet
		if receive.htlc_vtxos.is_empty() {
			return Ok(receive);
		}

		let mut retries_left = self.inner.config.lightning_receive_claim_retries;
		let mut backoff = CLAIM_RETRY_BACKOFF_INITIAL;
		let claim_result = loop {
			match self.claim_lightning_receive(&mut receive).await {
				Ok(()) => break Ok(()),
				Err(e) if retries_left == 0 => break Err(e),
				Err(e) => {
					warn!(
						"Error claiming lightning receive {} ({} retries left, retrying in {:?}): {:#}",
						receive.payment_hash, retries_left, backoff, e,
					);
					retries_left -= 1;
					tokio::time::sleep(backoff).await;
					backoff = (backoff * 2).min(CLAIM_RETRY_BACKOFF_MAX);
				}
			}
		};

		match claim_result {
			Ok(()) => Ok(receive),
			Err(e) => {
				error!("Failed to claim htlcs for payment_hash: {}", receive.payment_hash);
				// We could be having temporary problems with the server. Instead of auto-exiting we
				// should fall through to our normal error handling flow.
				self.handle_failed_lightning_receive(&receive).await?;
				Err(e)
			}
		}
	}

	/// Check and claim all opened Lightning receive
	///
	/// This function fetches all opened lightning receives and then
	/// concurrently tries to check and claim them.
	///
	/// # Arguments
	///
	/// * `wait` - Whether to wait for each payment to be received.
	///
	/// # Returns
	///
	/// Returns an `anyhow::Result<()>`, which is:
	/// * `Ok(Vec<LightningReceive>)` contains the successfully claimed receives, if at least one
	/// claim succeeded, or an empty vector if no claim succeeded.
	/// * `Err` if all claim attempts failed.
	pub async fn try_claim_all_lightning_receives(&self, wait: bool) -> anyhow::Result<Vec<LightningReceive>> {
		let pending = self.pending_lightning_receives().await?;
		let total = pending.len();

		if total == 0 {
			return Ok(vec![]);
		}

		let results: Vec<_> = tokio_stream::iter(pending)
			.map(|rcv| async move {
				self.try_claim_lightning_receive(rcv.invoice.payment_hash(), wait, None).await
			})
			.buffer_unordered(3)
			.collect()
			.await;

		let mut claimed = vec![];
		let mut failed = 0;

		for result in results {
			match result {
				Ok(receive) => claimed.push(receive),
				Err(e) => {
					error!("Error claiming lightning receive: {:#}", e);
					failed += 1;
				}
			}
		}

		if failed > 0 {
			info!(
				"Lightning receive claims: {} succeeded, {} failed out of {} pending",
				claimed.len(), failed, total
			);
		}

		if claimed.is_empty() {
			anyhow::bail!("All {} lightning receive claim(s) failed", failed);
		}

		Ok(claimed)
	}

	/// Register a new BOLT12 offer on the server.
	///
	/// Builds a reusable offer whose blinded path points at the server's CLN
	/// node, stores it locally, and registers it with the server so the onion
	/// monitor routes invoice requests to this wallet's mailbox.
	pub async fn register_new_offer(
		&self,
		description: Option<String>,
		amount: Option<Amount>,
	) -> anyhow::Result<Offer> {
		let (mut srv, ark_info) = self.require_server().await?;
		let cln_node_id = ark_info.cln_node_id
			.context("server has no connected lightning node")?;

		let key = self.inner.seed.master.private_key;
		let xkey = ExpandedKey::new(key.secret_bytes());

		let entropy_source = LightningEntropySource;

		let message_path = BlindedMessagePath::one_hop_cln_compatible(
			cln_node_id, entropy_source,
		);

		let network = self.network().await?;

		// Derive the offer nonce deterministically from the seed and a monotonic
		// index, so the offer's signing key is recoverable from the seed alone
		// (the index counter only ever increases, so each offer gets a unique
		// nonce). The nonce is a key-derivation salt, not a signing nonce, so
		// determinism here is safe; see `derive_offer_nonce`.
		let index = self.inner.db.next_bolt12_offer_index().await?;
		let nonce = self.derive_offer_nonce(index);

		// Use deriving_signing_pubkey so each offer gets a unique signing pubkey
		// derived from the nonce + expanded key. When .path() is set, LDK
		// derives the signing pubkey automatically.
		let node_id = key.public_key(&SECP);
		let mut offer = OfferBuilder::deriving_signing_pubkey(
			node_id, &xkey, nonce, &SECP,
		).chain(network);

		if let Some(description) = description {
			offer = offer.description(description);
		}

		if let Some(amount) = amount {
			offer = offer.amount_msats(amount.to_msat());
		}

		let offer = offer
			.path(message_path)
			.build()
			.map_err(|e| anyhow::anyhow!("Failed to build offer: {:?}", e))?;

		let signing_pubkey = offer.issuer_signing_pubkey()
			.context("derived offer has no signing pubkey")?;

		// Store locally before registering on the server. If registration fails
		// the local row is orphaned, but that's harmless: the offer string is
		// only returned on full success so the orphan is never used, and each
		// call derives a fresh signing pubkey so a retry mints a new offer.
		self.inner.db.store_bolt12_offer(&offer, nonce, signing_pubkey).await?;

		// Register the offer on the server so the onion message monitor knows
		// to handle invoice requests for this offer. The authorization proves
		// we control the mailbox, so the server only maps offers to mailboxes
		// their owner registered.
		let auth_expiry = chrono::Local::now() + std::time::Duration::from_secs(60);
		let authorization = self.mailbox_authorization(auth_expiry).serialize();
		let offer_id = offer.id().0.to_lower_hex_string();
		srv.client.register_bolt12_offer(protos::RegisterBolt12OfferRequest {
			offer_id,
			issuer_signing_pubkey: signing_pubkey.serialize().to_vec(),
			mailbox_id: self.mailbox_identifier().serialize().to_vec(),
			authorization,
		}).await.context("failed to register offer on server")?;

		info!("Registered new BOLT12 offer with signing pubkey {}", signing_pubkey);
		Ok(offer)
	}

	/// Return the wallet's existing reusable BOLT12 offer, or register a new one
	/// if none exists yet.
	///
	/// Offers are reusable, so the common case is a single long-lived offer;
	/// this avoids minting a fresh one on every call. Returns the oldest stored
	/// offer when several exist (e.g. after explicit [Wallet::register_new_offer]
	/// calls). The `description`/`amount` are only used when creating.
	pub async fn get_or_create_offer(
		&self,
		description: Option<String>,
		amount: Option<Amount>,
	) -> anyhow::Result<Offer> {
		if let Some(stored) = self.inner.db.get_bolt12_offers().await?.into_iter().next() {
			return Ok(stored.offer);
		}
		self.register_new_offer(description, amount).await
	}

	/// List all BOLT12 offers the wallet has registered.
	pub async fn list_offers(&self) -> anyhow::Result<Vec<Offer>> {
		Ok(self.inner.db.get_bolt12_offers().await?
			.into_iter().map(|stored| stored.offer).collect())
	}

	/// Remove a registered BOLT12 offer by its hex-encoded offer id: deregister
	/// it from the server and delete it locally. The offer can no longer receive
	/// payments afterwards.
	///
	/// The server is deregistered first; if that fails the local offer is kept so
	/// it keeps working. A leftover local row after a successful deregister is a
	/// harmless orphan (the server no longer routes to it).
	pub async fn remove_offer(&self, offer_id: &str) -> anyhow::Result<()> {
		let stored = self.inner.db.get_bolt12_offers().await?
			.into_iter()
			.find(|s| s.offer.id().0.to_lower_hex_string() == offer_id)
			.with_context(|| format!("no registered offer with id {}", offer_id))?;

		let (mut srv, _) = self.require_server().await?;
		let auth_expiry = chrono::Local::now() + std::time::Duration::from_secs(60);
		let authorization = self.mailbox_authorization(auth_expiry).serialize();
		srv.client.deregister_bolt12_offer(protos::DeregisterBolt12OfferRequest {
			offer_id: offer_id.to_string(),
			mailbox_id: self.mailbox_identifier().serialize().to_vec(),
			authorization,
		}).await.context("failed to deregister offer on server")?;

		self.inner.db.delete_bolt12_offer(stored.signing_pubkey).await?;
		info!("Removed BOLT12 offer {}", offer_id);
		Ok(())
	}

	/// Derive the deterministic, seed-recoverable nonce for offer `index`.
	///
	/// This nonce salts LDK's per-offer key derivation; it is **not** an
	/// ECDSA/Schnorr signing nonce (invoices are signed by secp256k1 with a
	/// per-message BIP340 nonce), so deriving it deterministically cannot leak a
	/// key. It is computed from the wallet seed and the offer index via HMAC,
	/// domain-separated from LDK's `ExpandedKey`, so the offer's signing key can
	/// be re-derived after a restore from seed. The index is monotonic and never
	/// reused, so two offers never share a nonce.
	fn derive_offer_nonce(&self, index: u32) -> Nonce {
		offer_nonce_for_index(&self.inner.seed.master.private_key.secret_bytes(), index)
	}

	/// Recover the offer nonce for an incoming invoice request that isn't in the
	/// local DB (e.g. after a restore from seed) by scanning the seed-derived
	/// nonce space and returning the one the request verifies against.
	fn recover_offer_nonce(&self, invoice_request: &InvoiceRequest) -> anyhow::Result<Nonce> {
		let xkey = ExpandedKey::new(self.inner.seed.master.private_key.secret_bytes());
		for index in 1..=BOLT12_OFFER_SCAN_LIMIT {
			let nonce = self.derive_offer_nonce(index);
			if invoice_request.clone().verify_using_recipient_data(nonce, &xkey, &SECP).is_ok() {
				return Ok(nonce);
			}
		}
		bail!("could not recover offer for invoice request after scanning {} indices; \
			the offer may not belong to this wallet", BOLT12_OFFER_SCAN_LIMIT);
	}

	/// Handle an incoming BOLT12 invoice request: build a bolt12 invoice, store
	/// a pending lightning receive, and submit the invoice to the server (which
	/// injects it into the hold plugin and sends the onion reply to the payer).
	pub(crate) async fn handle_bolt12_invoice_request(
		&self,
		invoice_request: InvoiceRequest,
	) -> anyhow::Result<Bolt12Invoice> {
		let (mut srv, ark_info) = self.require_server().await?;
		let config = self.config();

		// The HTLC-recv VTXO lifetime bark requests at claim time: enough to
		// exit the VTXO and claim the HTLC regardless of payment method.
		let requested_min_cltv_delta = ark_info.vtxo_exit_delta +
			ark_info.htlc_expiry_delta +
			config.vtxo_exit_margin +
			config.htlc_recv_claim_delta +
			LIGHTNING_PREPARE_CLAIM_DELTA;

		// The invoice's blinded-path CLTV delta must be larger than the VTXO
		// lifetime so the inbound LN HTLC outlives the HTLC-recv VTXO by at
		// least `htlc_expiry_delta` (the server's on-chain settlement window),
		// which the server enforces at claim time. For bolt11 this margin comes
		// for free from CLN's routing buffer, but a bolt12 blinded payment path
		// has a deterministic CLTV with no buffer, so we add it explicitly.
		// The extra `LIGHTNING_PREPARE_CLAIM_DELTA` absorbs blocks mined between
		// the payment arriving and bark preparing the claim.
		let invoice_cltv_delta = requested_min_cltv_delta +
			ark_info.htlc_expiry_delta +
			LIGHTNING_PREPARE_CLAIM_DELTA;
		if invoice_cltv_delta > ark_info.max_user_invoice_cltv_delta {
			bail!("HTLC CLTV delta ({}) is greater than Server's max HTLC recv CLTV delta: {}",
				invoice_cltv_delta, ark_info.max_user_invoice_cltv_delta);
		}

		let issuer_pubkey = invoice_request.issuer_signing_pubkey()
			.context("invoice request has no issuer signing pubkey")?;
		let payer_pubkey = invoice_request.payer_signing_pubkey();

		let nonce = match self.inner.db.get_bolt12_offer_by_signing_pubkey(issuer_pubkey).await? {
			Some(stored) => stored.nonce,
			// Not in the local DB (e.g. after a restore-from-seed): recover the
			// deterministic nonce by scanning the seed-derived nonce space.
			None => self.recover_offer_nonce(&invoice_request)?,
		};

		let (bolt12_invoice, preimage) = self.build_invoice_for_request(
			ark_info,
			nonce,
			invoice_request,
			invoice_cltv_delta,
		).await?;

		let payment_hash = preimage.compute_payment_hash();
		let amount = Amount::from_msat_ceil(bolt12_invoice.amount_msats());
		info!("Built bolt12 invoice: payment_hash={}, amount={}",
			payment_hash.as_hex(), amount);

		// Start the lightning receive on the server: this injects the invoice
		// into the hold plugin, sends the onion reply to the payer, and
		// registers the payment for HTLC tracking.
		srv.client.start_bolt12_lightning_receive(protos::StartBolt12LightningReceiveRequest {
			bolt12: bolt12_invoice.bytes(),
			payer_pubkey: payer_pubkey.serialize().to_vec(),
		}).await.context("failed to start bolt12 lightning receive")?;

		// Store a pending lightning receive locally so the claim flow can find
		// the preimage when the payment arrives.
		self.inner.db.store_lightning_receive(
			payment_hash, preimage, &bolt12_invoice.clone().into(),
			requested_min_cltv_delta,
		).await?;
		info!("Stored pending bolt12 lightning receive for {}", payment_hash);

		Ok(bolt12_invoice)
	}

	async fn build_invoice_for_request(
		&self,
		ark_info: ArkInfo,
		nonce: Nonce,
		invoice_request: InvoiceRequest,
		min_final_cltv_expiry_delta: BlockDelta,
	) -> anyhow::Result<(Bolt12Invoice, Preimage)> {
		let cln_node_id = ark_info.cln_node_id
			.context("server has no connected lightning node")?;
		let entropy_source = LightningEntropySource;

		let keypair = self.inner.seed.master.private_key;

		let xkey = ExpandedKey::new(keypair.secret_bytes());
		let verified = match invoice_request.verify_using_recipient_data(nonce, &xkey, &SECP)
			.map_err(|e| anyhow::anyhow!("Failed to verify invoice request: {:?}", e))?
		{
			InvoiceRequestVerifiedFromOffer::DerivedKeys(verified) => verified,
			// Our offers are always built with `deriving_signing_pubkey`, so a
			// verified request must carry derived keys. Explicit keys would mean
			// the offer wasn't one we can sign for.
			InvoiceRequestVerifiedFromOffer::ExplicitKeys(_) =>
				anyhow::bail!("invoice request verified with explicit (non-derived) keys"),
		};

		let preimage = Preimage::random();
		let payment_hash = preimage.compute_payment_hash();

		let tlvs = ReceiveTlvs {
			payment_secret: PaymentSecret(rand::random()),
			payment_constraints: PaymentConstraints {
				max_cltv_expiry: 0xffffffff,
				htlc_minimum_msat: 1,
			},
			payment_context: PaymentContext::Bolt12Offer(Bolt12OfferContext {
				offer_id: verified.offer_id,
				invoice_request: verified.fields(),
				payment_metadata: None,
			}),
		};

		// new_for_external_recipient builds a standard BOLT-4 payee hop with no
		// ReceiveAuthKey, so the server's CLN node can decrypt the recipient
		// data and hold the HTLC. This mirrors the message-path constructor in
		// ark::lightning; LDK's authenticated payment paths are not CLN-decryptable.
		let payment_path = BlindedPaymentPath::new_for_external_recipient(
			&[],
			cln_node_id,
			tlvs,
			ark_info.max_vtxo_amount.unwrap_or(Amount::MAX).to_msat(),
			min_final_cltv_expiry_delta as u16,
			entropy_source,
			&SECP,
		).map_err(|e| anyhow::anyhow!("Failed to build blinded payment path: {:?}", e))?;

		// respond_using_derived_keys automatically signs with the keypair
		// recovered during verification.
		let bolt12_invoice = verified
			.respond_using_derived_keys(
				vec![payment_path],
				lightning::types::payment::PaymentHash(payment_hash.to_sha256_hash().to_byte_array()),
			)
			.map_err(|e| anyhow::anyhow!("Failed to respond with invoice request: {:?}", e))?
			.build_and_sign(&SECP)
			.map_err(|e| anyhow::anyhow!("Failed to build and sign invoice: {:?}", e))?;

		Ok((bolt12_invoice, preimage))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	const TEST_INVOICE_STR: &str = "lntbs100u1p5j0x82sp5d0rwfh7tgrrlwsegy9rx3tzpt36cqwjqza5x4wvcjxjzscfaf6jspp5d8q7354dg3p8h0kywhqq5dq984r8f5en98hf9ln85ug0w8fx6hhsdqqcqzpc9qyysgqyk54v7tpzprxll7e0jyvtxcpgwttzk84wqsfjsqvcdtq47zt2wssxsmtjhz8dka62mdnf9jafhu3l4cpyfnsx449v4wstrwzzql2w5qqs8uh7p";

	fn test_bolt11() -> Bolt11Invoice {
		Bolt11Invoice::from_str(TEST_INVOICE_STR).expect("valid test invoice")
	}

	#[test]
	fn validate_bolt11_payment_hash_accepts_matching_hash() {
		let invoice = test_bolt11();
		let payment_hash = PaymentHash::from(&invoice);

		validate_bolt11_payment_hash(&invoice, payment_hash).unwrap();
	}

	#[test]
	fn validate_bolt11_payment_hash_rejects_mismatched_hash() {
		let invoice = test_bolt11();
		let mismatched_payment_hash = PaymentHash::from_slice(&[0xabu8; 32]).unwrap();

		let err = validate_bolt11_payment_hash(&invoice, mismatched_payment_hash)
			.expect_err("mismatched payment hash should fail");

		assert!(
			err.to_string().contains("returned invoice with payment hash"),
			"{err:?}",
		);
	}

	#[test]
	fn offer_nonce_is_deterministic_and_unique() {
		let secret = [7u8; 32];

		// Same seed + index always reproduces the same nonce (seed-recoverable).
		assert_eq!(
			offer_nonce_for_index(&secret, 1).as_slice(),
			offer_nonce_for_index(&secret, 1).as_slice(),
		);

		// Distinct indices give distinct nonces, so two offers never collide.
		let mut seen = std::collections::HashSet::new();
		for index in 1..=64 {
			assert!(seen.insert(offer_nonce_for_index(&secret, index).as_slice().to_vec()),
				"nonce collision at index {}", index);
		}

		// A different seed gives a different nonce for the same index.
		assert_ne!(
			offer_nonce_for_index(&secret, 1).as_slice(),
			offer_nonce_for_index(&[8u8; 32], 1).as_slice(),
		);
	}
}
