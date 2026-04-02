//! Payment string parsing and BIP 321 URI construction for bark wallets.
//!
//! This module provides two main capabilities:
//!
//! - **Parsing**: [`Wallet::parse_payment_details`] accepts any payment string
//!   the wallet understands (BIP 321 URIs, BOLT11 invoices, BOLT12 offers,
//!   lightning addresses, output scripts, bitcoin addresses, ark addresses)
//!   and returns structured [`PaymentDetails`] with per-method fee estimates
//!   and validation errors.

use std::str::FromStr;

use anyhow::Context;
use bitcoin::{Amount, Network};
use bitcoin::constants::ChainHash;
use lnurllib::lightning_address::LightningAddress;
use log::warn;

use ark::lightning::{Bolt11Invoice, Bolt11InvoiceExt, Invoice, Offer, OfferAmountExt};
use bip321::{Bip321Error, Bip321Uri, ExtensionHandler, FieldWithAttributes};
use bitcoin_ext::AmountExt;

use crate::arkoor::ArkoorAddressError;
use crate::{FeeEstimate, Wallet};
use crate::movement::PaymentMethod;

#[derive(Default, Clone, PartialEq, Eq, Debug)]
struct BarkExtension {
	ark: Vec<FieldWithAttributes<ark::Address>>,
}

impl ExtensionHandler for BarkExtension {
	fn handle_param(
		&mut self,
		key: &str,
		value: &str,
		required: bool,
	) -> Result<bool, Bip321Error> {
		if key == "ark" {
			let address = ark::Address::from_str(value)
				.map_err(|e| Bip321Error::ExtensionError(e.to_string()))?;
			self.ark.push(FieldWithAttributes::new(address, required));
			Ok(true)
		} else {
			Ok(false)
		}
	}

	fn is_empty(&self) -> bool {
		self.ark.is_empty()
	}

	fn serialize_params(&self) -> Vec<(String, String)> {
		self.ark.iter()
			.map(|a| ("ark".to_string(), a.inner().to_string()))
			.collect()
	}
}

type BarkBip321Uri = Bip321Uri<BarkExtension>;

/// A non-fatal issue detected while validating a single payment method.
///
/// These are collected per-method in [`PaymentMethodDetails::errors`] so
/// callers can present all options to the user and let them choose, rather
/// than failing on the first problem.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PaymentMethodError {
	/// The payment target uses a different bitcoin network than the wallet.
	#[error("network mismatch")]
	NetworkMismatch,
	/// The Ark address is invalid.
	#[error("invalid ark address: {0}")]
	InvalidArkAddress(#[from] ArkoorAddressError),
	/// An amount is required but was not provided and cannot be inferred.
	#[error("amount required")]
	MissingAmount,
	/// The provided amount does not satisfy the payment target's requirements.
	#[error("amount mismatch: expected {expected}, got {got}")]
	AmountMismatch { expected: Amount, got: Amount },
	/// The payment target's amount is invalid.
	#[error("invalid amount")]
	InvalidAmount,
	/// The payment method is not supported.
	#[error("unsupported payment method")]
	Unsupported,
}

/// A single payment method with its estimated fees and validation issues.
///
/// A method with a non-empty [`errors`](Self::errors) list may still be
/// presented to the user, but should be flagged as problematic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaymentMethodDetails {
	pub method: PaymentMethod,
	pub fee_estimate: Option<FeeEstimate>,
	pub errors: Vec<PaymentMethodError>,
}

/// The result of parsing a payment string.
///
/// Contains optional BIP 321 metadata (`amount`, `label`, `message`) and
/// one or more [`PaymentMethodDetails`] the caller can present to the user.
/// When parsed from a bare string (not a BIP 321 URI), `label` and `message`
/// are `None` and `methods` contains a single entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaymentDetails {
	pub amount: Option<Amount>,
	pub label: Option<String>,
	pub message: Option<String>,
	pub methods: Vec<PaymentMethodDetails>,
}

impl Wallet {
	async fn details_for_bolt11(
		&self, bolt11: &Bolt11Invoice, amount: Option<Amount>, network: Network,
	) -> PaymentMethodDetails {
		let mut errors = vec![];

		if bolt11.network() != network {
			errors.push(PaymentMethodError::NetworkMismatch);
		}

		let bolt11_amount = bolt11.amount_milli_satoshis().map(|a| Amount::from_msat_ceil(a));
		match (bolt11_amount, amount) {
			(Some(bolt11_amount), Some(amount)) => {
				if bolt11_amount != amount {
					errors.push(PaymentMethodError::AmountMismatch {
						expected: bolt11_amount,
						got: amount,
					});
				}
			},
			_ => {},
		}

		let fee_estimate = match amount {
			Some(amount) => {
				match self.estimate_lightning_send_fee(amount).await {
					Ok(fee_estimate) => Some(fee_estimate),
					Err(e) => {
						warn!("Failed to estimate lightning send fee for amount {amount}: {e}");
						None
					},
				}
			},
			None => { errors.push(PaymentMethodError::MissingAmount); None },
		};

		PaymentMethodDetails {
			method: PaymentMethod::Invoice(Invoice::Bolt11(bolt11.clone())),
			fee_estimate,
			errors,
		}
	}

	async fn details_for_offer(
		&self, offer: &Offer, amount: Option<Amount>, network: Network,
	) -> PaymentMethodDetails {
		let mut errors = vec![];

		// Check network
		let network_chain = ChainHash::using_genesis_block_const(network);
		if offer.chains().iter().all(|c| *c != network_chain) {
			errors.push(PaymentMethodError::NetworkMismatch);
		}

		let fee_estimate = match amount {
			Some(amount) => {
				if let Some(offer_amount) = offer.amount() {
					if let Some(offer_amount) = offer_amount.to_bitcoin_amount() {
						if amount != offer_amount {
							errors.push(PaymentMethodError::AmountMismatch {
								expected: offer_amount, got: amount,
							});
						}
					} else {
						errors.push(PaymentMethodError::InvalidAmount);
					}
				} else {
					errors.push(PaymentMethodError::MissingAmount);
				}

				match self.estimate_lightning_send_fee(amount).await {
					Ok(fee_estimate) => Some(fee_estimate),
					Err(e) => {
						warn!("Failed to estimate lightning send fee for offer amount {amount}: {e}");
						None
					},
				}
			},
			None => { errors.push(PaymentMethodError::MissingAmount); None },
		};

		PaymentMethodDetails {
			method: PaymentMethod::Offer(offer.clone()),
			fee_estimate,
			errors,
		}
	}

	async fn details_for_lightning_address(
		&self, addr: &LightningAddress, amount: Option<Amount>,
	) -> PaymentMethodDetails {
		let mut errors = vec![];

		let fee_estimate = match amount {
			Some(amount) => {
				match self.estimate_lightning_send_fee(amount).await {
					Ok(fee_estimate) => Some(fee_estimate),
					Err(e) => {
						warn!("Failed to estimate lightning send fee for lightning address amount {amount}: {e}");
						None
					},
				}
			},
			None => { errors.push(PaymentMethodError::MissingAmount); None },
		};

		PaymentMethodDetails {
			method: PaymentMethod::LightningAddress(addr.clone()),
			fee_estimate,
			errors,
		}
	}

	async fn details_for_bitcoin_address(
		&self,
		address: &bitcoin::Address<bitcoin::address::NetworkUnchecked>,
		amount: Option<Amount>,
		network: Network,
	) -> PaymentMethodDetails {
		let mut errors = vec![];

		if !address.is_valid_for_network(network) {
			errors.push(PaymentMethodError::NetworkMismatch);
		}

		let fee_estimate = {
			let checked = address.assume_checked_ref();
			let estimate_amount = amount.unwrap_or(Amount::ZERO);
			match self.estimate_send_onchain_fee(&checked, estimate_amount).await {
				Ok(fee_estimate) => Some(fee_estimate),
				Err(e) => {
					warn!("Failed to estimate fees for onchain send {estimate_amount}: {e}");
					None
				},
			}
		};

		PaymentMethodDetails {
			method: PaymentMethod::Bitcoin(address.clone()),
			fee_estimate,
			errors,
		}
	}

	async fn details_for_output_script(
		&self, script: &bitcoin::ScriptBuf, amount: Option<Amount>,
	) -> PaymentMethodDetails {
		// We don't support output scripts yet
		let mut errors = vec![PaymentMethodError::Unsupported];

		if amount.is_none() {
			errors.push(PaymentMethodError::MissingAmount);
		}

		PaymentMethodDetails {
			method: PaymentMethod::OutputScript(script.clone()),
			fee_estimate: None,
			errors,
		}
	}

	async fn details_for_ark_address(
		&self,
		ark_address: &ark::Address,
		amount: Option<Amount>,
	) -> PaymentMethodDetails {
		let mut errors = vec![];

		match self.validate_arkoor_address(ark_address).await.err() {
			None => {},
			Some(e) => {
				errors.push(PaymentMethodError::InvalidArkAddress(e));
			},
		}

		let fee_estimate = match amount {
			Some(amount) => {
				match self.estimate_arkoor_payment_fee(amount).await {
					Ok(fee_estimate) => Some(fee_estimate),
					Err(e) => {
						warn!("Failed to estimate ark oor payment fee for amount {amount}: {e}");
						None
					},
				}
			},
			None => None,
		};

		PaymentMethodDetails {
			method: PaymentMethod::Ark(ark_address.clone()),
			fee_estimate,
			errors,
		}
	}

	async fn parse_bip321_uri(
		&self, network: Network, uri: &BarkBip321Uri, input_amount: Option<Amount>
	) -> anyhow::Result<PaymentDetails> {
		// NB: we use the amount from the uri if it exists, otherwise we use the input amount
		let uri_amount = match uri.amount() {
			Some(amount) => Some(*amount),
			None => input_amount,
		};

		let label = uri.label().map(|l| l.clone());
		let message = uri.message().map(|m| m.clone());

		let mut methods = Vec::new();

		for extension in uri.bc() {
			let details = self.details_for_bitcoin_address(
				&extension.inner().as_unchecked(), uri_amount, network
			).await;
			methods.push(details);
		}

		for extension in uri.tb() {
			let details = self.details_for_bitcoin_address(
				&extension.inner().as_unchecked(), uri_amount, network
			).await;
			methods.push(details);
		}

		for extension in uri.lightning() {
			let details = self.details_for_bolt11(extension.inner(), uri_amount, network).await;
			methods.push(details);
		}

		for extension in uri.lno() {
			let details = self.details_for_offer(extension.inner(), uri_amount, network).await;
			methods.push(details);
		}

		for extension in uri.sp() {
			if extension.required() {
				bail!("Silent payment is required in URI but unsupported yet on Bark");
			}
		}

		for extension in uri.pay() {
			if extension.required() {
				bail!("Private payment is required in URI but unsupported yet on Bark");
			}
		}


		for extension in &uri.extensions().ark {
			let details = self.details_for_ark_address(&extension.inner(), uri_amount).await;
			methods.push(details);
		}

		if let Some(address) = uri.address() {
			let details = self.details_for_bitcoin_address(
				address.as_unchecked(), uri_amount, network
			).await;
			methods.push(details);
		}

		return Ok(PaymentDetails { amount: uri_amount, label, message, methods })
	}

	/// Try each supported payment format in priority order and return the
	/// first successful parse as a [`PaymentDetails`].
	///
	/// Formats are attempted in this order:
	/// 1. BIP 321 `bitcoin:` URI (may yield multiple methods from destinations)
	/// 2. Bare BOLT11 invoice
	/// 3. Bare BOLT12 offer
	/// 4. Lightning address (`user@domain`)
	/// 5. Ark address
	/// 6. Bare bitcoin address
	/// 7. Hex-encoded output script
	///
	/// Returns `None` when `payment_str` does not match any known format.
	async fn inner_parse_payment_details(
		&self, network: Network, payment_str: &str, input_amount: Option<Amount>
	) -> anyhow::Result<PaymentDetails> {
		// BIP 321 URI
		if let Ok(uri) = BarkBip321Uri::from_str(payment_str) {
			return self.parse_bip321_uri(network, &uri, input_amount).await;
		}

		// Bare BOLT11 invoice
		if let Ok(bolt11) = Bolt11Invoice::from_str(payment_str) {
			let amount = bolt11.get_payment_amount(input_amount).ok();
			let mut details = self.details_for_bolt11(&bolt11, amount, network).await;
			let message = Some(bolt11.description().to_string());

			// If amount resolution failed, the helper already pushed MissingAmount
			// but we want the description from the invoice itself.
			if amount.is_none() && !details.errors.iter().any(|e| matches!(e, PaymentMethodError::MissingAmount)) {
				details.errors.push(PaymentMethodError::MissingAmount);
			}

			return Ok(PaymentDetails {
				amount,
				label: None,
				message,
				methods: vec![details],
			});
		}

		// Bare BOLT12 offer
		if let Ok(offer) = Offer::from_str(payment_str) {
			let details = self.details_for_offer(&offer, input_amount, network).await;

			return Ok(PaymentDetails {
				amount: input_amount,
				label: None,
				message: offer.description().map(|d| d.to_string()),
				methods: vec![details],
			});
		}

		// Lightning address
		if let Ok(addr) = LightningAddress::from_str(payment_str) {
			let details = self.details_for_lightning_address(&addr, input_amount).await;

			return Ok(PaymentDetails {
				amount: input_amount,
				label: None,
				message: None,
				methods: vec![details],
			});
		}

		// Ark address
		if let Ok(ark_address) = ark::Address::from_str(payment_str) {
			let details = self.details_for_ark_address(&ark_address, input_amount).await;

			return Ok(PaymentDetails {
				amount: input_amount,
				label: None,
				message: None,
				methods: vec![details],
			});
		}

		// Bare bitcoin address
		if let Ok(address) = bitcoin::Address::from_str(payment_str) {
			let details = self.details_for_bitcoin_address(&address, input_amount, network).await;

			return Ok(PaymentDetails {
				amount: input_amount,
				label: None,
				message: None,
				methods: vec![details],
			});
		}

		// Hex-encoded output script
		if let Ok(script) = bitcoin::ScriptBuf::from_hex(payment_str) {
			let details = self.details_for_output_script(&script, input_amount).await;

			return Ok(PaymentDetails {
				amount: input_amount,
				label: None,
				message: None,
				methods: vec![details],
			});
		}

		bail!("No valid payment method found")
	}

	/// Parse a payment string into structured payment details.
	///
	/// Accepts any format supported by the wallet: BIP 321 URIs, BOLT11
	/// invoices, BOLT12 offers, lightning addresses, hex output scripts,
	/// bare bitcoin addresses, and ark addresses.
	///
	/// `input_amount` is used when the payment string itself does not encode
	/// an amount (e.g. a bare address or zero-amount invoice). It is ignored
	/// when the payment string is a BIP 321 URI, which carries its own
	/// amount semantics.
	///
	/// Returns a [`PaymentDetails`] with one or more [`PaymentMethodDetails`]
	/// the caller can present to the user, sorted by fee estimate ascending.
	pub async fn parse_payment_details(
		&self, payment_str: &str, input_amount: Option<Amount>
	) -> anyhow::Result<PaymentDetails> {
		let network = self.network().await?;
		let mut details = self.inner_parse_payment_details(
			network, payment_str, input_amount
		).await.context("Invalid payment string")?;
		debug_assert!(details.methods.len() > 0, "Parser should bail if no valid payment method is found");
		// Sort by fee estimate, ascending.
		details.methods.sort_by_key(|m| {
			m.fee_estimate.as_ref().map(|f| f.fee).unwrap_or(Amount::MAX)
		});
		Ok(details)
	}
}
