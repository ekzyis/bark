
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

/// Combined lightning manager, enabling lightning integration for
/// both intra-Ark and CLN payments.
pub struct CombinedLightningManager {
	cln_manager: ClnManager,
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

		Ok(CombinedLightningManager { cln_manager, db })
	}

	pub fn cln(&self) -> &ClnManager {
		&self.cln_manager
	}

	pub async fn pay_bolt11(
		&self,
		invoice: &Invoice,
		amount: Amount,
		htlc_send_expiry_height: BlockHeight,
		wait: bool,
	) -> anyhow::Result<Preimage> {
		self.cln_manager.pay_bolt11(invoice, amount, htlc_send_expiry_height, wait).await
	}

	pub async fn check_bolt11(
		&self,
		payment_hash: PaymentHash,
		wait: bool,
	) -> anyhow::Result<Preimage> {
		self.cln_manager.check_bolt11(payment_hash, wait, true).await
	}

	pub async fn settle_invoice(
		&self,
		subscription_id: i64,
		preimage: Preimage,
	) -> anyhow::Result<()> {
		self.cln_manager.settle_invoice(subscription_id, preimage).await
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
