
use std::time::Duration;

use anyhow::Context;
use bitcoin::Amount;
use bitcoin::hex::DisplayHex;
use log::{debug, trace, warn};
use tokio::sync::broadcast::{self, Receiver};

use ark::lightning::{Invoice, PaymentHash, Preimage};
use bitcoin_ext::BlockHeight;

use crate::database::ln::LightningPaymentStatus;
use crate::error::ContextExt;
use crate::system::RuntimeManager;
use crate::database;
use crate::config::Config;
use crate::ln::cln::ClnManager;
use crate::ln::intra::IntraManager;

/// Combined lightning manager, enabling lightning integration for
/// both intra-Ark and CLN payments.
pub struct CombinedLightningManager {
	cln_manager: ClnManager,
	intra_manager: IntraManager,
	db: database::Db,
}

impl CombinedLightningManager {
	pub async fn new(
		rtmgr: RuntimeManager,
		cfg: &Config,
		db: database::Db,
	) -> anyhow::Result<CombinedLightningManager> {
		let cln_manager = ClnManager::start(
			rtmgr,
			&cfg,
			db.clone(),
		).await.context("failed to start ClnManager")?;

		let intra_manager = IntraManager::new(
			&cfg,
			db.clone(),
		).await.context("failed to start IntraManager")?;

		Ok(CombinedLightningManager { cln_manager, intra_manager, db })
	}

	pub fn cln(&self) -> &ClnManager {
		&self.cln_manager
	}

	pub async fn invoice_expiry_height(
		&self,
		tip: BlockHeight,
		payment_hash: PaymentHash,
	) -> anyhow::Result<BlockHeight> {
		let sub = self.db.get_htlc_subscription_by_payment_hash(payment_hash).await?;

		match sub {
			Some(sub) => {
				let expiry_height = self.intra_manager.invoice_expiry_height(tip, &sub);
				trace!("Expiry height for intra-Ark invoice {}: {}", sub.invoice.payment_hash(), expiry_height);
				Ok(expiry_height)
			},
			None => {
				let expiry_height = self.cln_manager.invoice_expiry_height(tip);
				trace!("Expiry height for CLN payment hash {}: {}", payment_hash, expiry_height);
				Ok(expiry_height)
			},
		}
	}

	pub async fn pay_bolt11(
		&self,
		invoice: &Invoice,
		amount: Amount,
		htlc_send_expiry_height: BlockHeight,
		wait: bool,
	) -> anyhow::Result<Preimage> {
		let sub = self.db.get_htlc_subscription_by_payment_hash(invoice.payment_hash()).await?;
		match sub {
			Some(sub) => {
				trace!("Paying intra-Ark invoice {}", invoice.payment_hash());
				self.intra_manager.pay_bolt11(
					&self.cln_manager,
					sub,
					amount,
					htlc_send_expiry_height,
					wait,
				).await
			},
			None => {
				trace!("Paying invoice on CLN {}", invoice.payment_hash());
				self.cln_manager.pay_bolt11(invoice, amount, htlc_send_expiry_height, wait).await
			},
		}
	}

	pub async fn check_bolt11(
		&self,
		payment_hash: PaymentHash,
		wait: bool,
	) -> anyhow::Result<Preimage> {
		let sub = self.db.get_htlc_subscription_by_payment_hash(payment_hash).await?;
		match sub {
			Some(_) => {
				trace!("Checking intra-Ark invoice {}", payment_hash);
				self.intra_manager.check_bolt11(payment_hash, wait, true).await
			},
			None => {
				trace!("Checking invoice on CLN {}", payment_hash);
				self.cln_manager.check_bolt11(payment_hash, wait, true).await
			}
		}
	}

	pub async fn settle_invoice(
		&self,
		subscription_id: i64,
		preimage: Preimage,
	) -> anyhow::Result<()> {
		let payment_hash = preimage.compute_payment_hash();

		let payment_attempt = self.db
			.get_open_lightning_payment_attempt_by_payment_hash(payment_hash).await?;

		match payment_attempt {
			Some(payment_attempt) => {
				trace!("Settling intra-Ark invoice for subscription {}. Payment hash: {}. payment attempt: {}.",
					subscription_id, payment_hash, payment_attempt.id,
				);
				self.intra_manager.settle_invoice(subscription_id, payment_attempt, preimage).await
			},
			None => {
				trace!("Settling invoice on CLN for subscription {}. Payment hash: {}.",
					subscription_id, payment_hash,
				);
				self.cln_manager.settle_invoice(subscription_id, preimage).await
			}
		}
	}
}

pub(crate) async fn handle_check_bolt11(
	mut update_rx: Receiver<PaymentHash>,
	db: database::Db,
	payment_hash: PaymentHash,
	invoice_poll_interval: Duration,
	wait: bool,
	instant_check: bool,
) -> anyhow::Result<Preimage> {
	trace!("Checking bolt11 invoice for payment hash: {}. wait: {}", payment_hash.as_hex(), wait);
	let mut poll_interval = tokio::time::interval(invoice_poll_interval);

	if !instant_check {
		poll_interval.reset();
	}

	loop {
		tokio::select! {
			_ = poll_interval.tick() => trace!("check bolt11 timeout reached, polling"),
			// Trigger received on channel
			rcv = update_rx.recv() => match rcv {
				Ok(hash) => {
					if hash != payment_hash {
						continue;
					}
				},
				Err(broadcast::error::RecvError::Lagged(_)) => continue,
				Err(broadcast::error::RecvError::Closed) => {
					bail!("payment update channel closed, probably shutting down");
				},
			},
		}

		let invoice = db.get_lightning_invoice_by_payment_hash(&payment_hash).await?
			.not_found([payment_hash], "invoice not found")?;

		if let Some(status) = invoice.last_attempt_status {
			// In both cases, check payment status
			trace!("Bolt11 invoice status for payment {}: {}",
				invoice.invoice.payment_hash(), status,
			);

			if status == LightningPaymentStatus::Succeeded {
				let preimage = invoice.preimage
					.context("missing preimage on bolt11 success")?;
				debug!("Done, preimage: {} for invoice {}", preimage.as_hex(), invoice.invoice);
				return Ok(Preimage::from(preimage));
			}

			if status == LightningPaymentStatus::Failed {
				return Err(anyhow::Error::msg("payment failed")
					.context(LightningPaymentStatus::Failed));
			}
		} else {
			warn!("Bolt11 invoice status for payment {}: no attempt on invoice",
				invoice.invoice.payment_hash(),
			);
		}

		if !wait {
			let err = anyhow!("payment pending");
			return Err(if let Some(status) = invoice.last_attempt_status {
				err.context(status)
			} else {
				err
			})
		}
		// Continue loop, wait for next trigger or timeout
	}
}
