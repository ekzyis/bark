
use anyhow::Context;
use bitcoin::Amount;

use ark::lightning::{Invoice, PaymentHash, Preimage};
use bitcoin_ext::BlockHeight;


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
		self.cln_manager.check_bolt11(payment_hash, wait).await
	}

	pub async fn settle_invoice(
		&self,
		subscription_id: i64,
		preimage: Preimage,
	) -> anyhow::Result<()> {
		self.cln_manager.settle_invoice(subscription_id, preimage).await
	}
}
