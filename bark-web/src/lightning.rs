
use anyhow::{bail, Context};
use bark::lightning_invoice::Bolt11Invoice;
use bark::lnurllib::lightning_address::LightningAddress;
use bitcoin::Amount;

use bitcoin::hex::DisplayHex;


use ark::lightning::{Invoice, Offer, Preimage};
use bark::Wallet;
use tracing::info;

pub async fn pay_invoice(
	invoice: Bolt11Invoice,
	amount: Option<Amount>,
	wallet: &mut Wallet,
) -> anyhow::Result<Preimage> {
	let inv_amount = invoice.amount_milli_satoshis()
		.map(|v| Amount::from_sat(v.div_ceil(1000)));
	if let (Some(_), Some(inv)) = (amount, inv_amount) {
		bail!("Invoice has amount of {} encoded. Please omit amount argument", inv);
	}
	let final_amount = amount.or(inv_amount)
		.context("amount required on invoice without amount")?;

	info!("Sending bolt11 payment of {} to invoice {}", final_amount, invoice);
	let preimage = wallet.send_lightning_payment(Invoice::Bolt11(invoice), amount).await?;
	info!("Payment preimage received: {}", preimage.as_hex());

	Ok(preimage)
}

pub async fn pay_offer(
	offer: Offer,
	amount: Option<Amount>,
	wallet: &mut Wallet,
) -> anyhow::Result<Preimage> {
	info!("Sending bolt12 payment of {:?} to offer {}", amount, offer);
	let (invoice, preimage) = wallet.pay_offer(offer, amount).await?;
	info!("Paid invoice: {:?}", invoice);
	info!("Payment preimage received: {}", preimage.as_hex());

	Ok(preimage)
}

pub async fn pay_lnaddr(
	lnaddr: LightningAddress,
	amount: Option<Amount>,
	comment: Option<&str>,
	wallet: &mut Wallet,
) -> anyhow::Result<Preimage> {
	let amount = amount.context("amount missing")?;

	info!("Sending {} to lightning address {}", amount, lnaddr);
	let (inv, preimage) = wallet.send_lnaddr(&lnaddr, amount, comment).await?;
	info!("Paid invoice {}", inv);
	info!("Payment preimage received: {}", preimage.as_hex());

	Ok(preimage)
}

