
//!
//! Intra-ARK Lightning manager logic.
//!
//! Intra-ARK payment handling is orchestrated by the combined Lightning manager
//! (`ln::CombinedLightningManager`), which routes requests to this [IntraManager] when
//! performed payment is intra-Ark
//!
//! ## A high-level summary of the intra payment flow
//!
//! * The gRPC layer triggers an intra payment/check using [IntraManager::pay_bolt11]
//!   or [IntraManager::check_bolt11].
//! * The calling task subscribes to the intra payment update channel and will:
//!   - wait for a message containing its payment hash, or
//!   - periodically poll the database for status changes.
//!
//! When handling [IntraManager::pay_bolt11]:
//! * We persist the subscription state in the database and transition it to
//!   the appropriate status (e.g., Accepted).
//! * We coordinate with the external CLN layer when needed (e.g., cancelling
//!   a public CLN invoice for intra flows) but do not initiate a CLN `pay` here.
//! * Progress is tracked via database updates and notifications on the intra
//!   payment update channel.
//!   - On errors, we store sufficient context in the database so callers can
//!     retrieve failure reasons when polling.
//!   - On success, we record the preimage and notify listeners via the update
//!     channel.
//!
//!
//!
//!
//!

use std::time::Duration;

use anyhow::Context;
use bitcoin::Amount;
use bitcoin_ext::{AmountExt, BlockHeight};

use ark::lightning::{Invoice, PaymentHash, Preimage};

use crate::ln::cln::ClnManager;
use crate::config::Config;
use crate::database;
use crate::database::ln::{
	LightningHtlcSubscription, LightningHtlcSubscriptionStatus, LightningPaymentAttempt,
	LightningPaymentStatus,
};
use crate::ln::combined::handle_check_bolt11;

/// Handle for the intra ark lighning payment manager process.
pub struct IntraManager {
	db: database::Db,
	invoice_poll_interval: Duration,

	/// Send payment update requests
	payment_update_tx: tokio::sync::broadcast::Sender<PaymentHash>,
	/// Listen for payment update requests
	payment_update_rx: tokio::sync::broadcast::Receiver<PaymentHash>,
}

impl IntraManager {
	/// Create a new [IntraManager].
	pub async fn new(
		config: &Config,
		db: database::Db,
	) -> anyhow::Result<IntraManager> {
		let (payment_update_tx, payment_update_rx) = tokio::sync::broadcast::channel(256);

		Ok(IntraManager {
			db,

			invoice_poll_interval: config.invoice_poll_interval,

			payment_update_tx,
			payment_update_rx,
		})
	}

	/// Calculates the expiry height for an invoice based on the tip height
	/// and the invoice's min final CLTV expiry delta.
	///
	/// Note: since the payment is intra-Ark, we consider the server as the
	/// last hop, that's why we can use the invoice's min final CLTV expiry
	/// delta directly.
	pub fn invoice_expiry_height(&self, tip: BlockHeight, subscription: &LightningHtlcSubscription) -> BlockHeight {
		tip + subscription.invoice.min_final_cltv_expiry_delta() as BlockHeight
	}

	async fn update_subscription_status(
		&self,
		cln_manager: &ClnManager,
		subscription: LightningHtlcSubscription,
		htlc_send_expiry_height: BlockHeight,
	) -> anyhow::Result<()> {
		match subscription.status {
			LightningHtlcSubscriptionStatus::Created => {
				self.db.store_lightning_htlc_subscription_status(
					subscription.id,
					LightningHtlcSubscriptionStatus::Accepted,
					Some(htlc_send_expiry_height),
				).await?;

				cln_manager.cancel_invoice(subscription.clone()).await?;
			},
			LightningHtlcSubscriptionStatus::Accepted |
			LightningHtlcSubscriptionStatus::HtlcsReady |
			LightningHtlcSubscriptionStatus::Settled |
			LightningHtlcSubscriptionStatus::Cancelled => {
				bail!("invoice is not in a valid state to pay: {}", subscription.status);
			},
		};

		Ok(())
	}

	/// Pays a bolt-11 invoice and returns the pre-image
	///
	/// This method is also more clever than calling the grpc-method.
	/// We might be able to recover from a short connection-break or time-outs
	/// from Core Lightning.
	pub async fn pay_bolt11(
		&self,
		cln_manager: &ClnManager,
		subscription: LightningHtlcSubscription,
		htlc_amount: Amount,
		htlc_send_expiry_height: BlockHeight,
		wait: bool,
	) -> anyhow::Result<Preimage> {
		subscription.invoice.check_signature().context("invalid invoice signature")?;

		let invoice = Invoice::from(subscription.invoice.clone());
		let payment_hash = invoice.payment_hash();

		// Store payment attempt
		self.db.store_lightning_payment_start(
			subscription.lightning_node_id,
			&invoice,
			htlc_amount.to_msat(),
		).await?;

		if let Err(e) = self.update_subscription_status(cln_manager, subscription, htlc_send_expiry_height).await {
			let payment_attempt = self.db
				.get_open_lightning_payment_attempt_by_payment_hash(payment_hash).await?
				.expect("we inserted a payment attempt");

			self.db.update_lightning_payment_attempt_status(
				&payment_attempt,
				LightningPaymentStatus::Failed,
				Some(&e.to_string()),
			).await?;

			return Err(e);
		}

		self.check_bolt11(payment_hash, wait, false).await
	}


	/// Checks a bolt-11 invoice and returns the pre-image
	pub async fn check_bolt11(
		&self,
		payment_hash: PaymentHash,
		wait: bool,
		instant_check: bool,
	) -> anyhow::Result<Preimage> {
		let update_rx = self.payment_update_rx.resubscribe();

		handle_check_bolt11(
			update_rx,
			self.db.clone(),
			payment_hash,
			self.invoice_poll_interval,
			wait,
			instant_check,
		).await
	}

	pub async fn settle_invoice(
		&self,
		subscription_id: i64,
		payment_attempt: LightningPaymentAttempt,
		preimage: Preimage,
	) -> anyhow::Result<()> {
		let payment_hash = preimage.compute_payment_hash();

		// Update lightning payment status
		let status = LightningPaymentStatus::Succeeded;
		self.db.verify_and_update_invoice(
			&payment_hash, &payment_attempt, status, None, None, Some(preimage),
		).await?;

		// Update htlc subscription status
		self.db.store_lightning_htlc_subscription_status(
			subscription_id,
			LightningHtlcSubscriptionStatus::Settled,
			None,
		).await?;

		self.payment_update_tx.send(payment_hash)
			.context("payment update channel broken")?;

		return Ok(());
	}
}