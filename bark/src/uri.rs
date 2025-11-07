use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

use ark::lightning::{Offer, OfferAmount};
use bitcoin::{Amount, Denomination};
use bitcoin_ext::AmountExt;
use lightning_invoice::Bolt11Invoice;
use percent_encoding_rfc3986::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};


const REQUIRED_PREFIX: &str = "req-";


#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum UriPart {
	ArkAddress(ark::Address),
	LightningInvoice(Bolt11Invoice),
	LightningOffer(Offer),
}

impl UriPart {
	pub fn kind(&self) -> UriPartType {
		match self {
			UriPart::ArkAddress(_) => UriPartType::ArkAddress,
			UriPart::LightningInvoice(_) => UriPartType::LightningInvoice,
			UriPart::LightningOffer(_) => UriPartType::LightningOffer,
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum UriPartType {
	ArkAddress,
	LightningInvoice,
	LightningOffer,
}

impl fmt::Display for UriPartType {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			UriPartType::ArkAddress => write!(f, "ark"),
			UriPartType::LightningInvoice => write!(f, "lightning"),
			UriPartType::LightningOffer => write!(f, "lno"),
		}
	}
}

impl FromStr for UriPartType {
	type Err = anyhow::Error;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		match s {
			"ark" => Ok(UriPartType::ArkAddress),
			"lightning" => Ok(UriPartType::LightningInvoice),
			"lno" => Ok(UriPartType::LightningOffer),
			_ => Err(anyhow::anyhow!("invalid uri part type: {}", s)),
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldWithAttributes<T: Clone> {
	field: T,
	required: bool,
}

impl<T: Clone> FieldWithAttributes<T> {
	pub fn inner(&self) -> &T {
		&self.field
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUri {
	label: Option<FieldWithAttributes<String>>,
	address: Option<FieldWithAttributes<bitcoin::Address>>,
	message: Option<FieldWithAttributes<String>>,
	amount: Option<FieldWithAttributes<Amount>>,
	destinations: HashMap<UriPartType, FieldWithAttributes<UriPart>>,
	custom: HashMap<String, FieldWithAttributes<String>>,
}

impl ParsedUri {
	pub fn new() -> Self {
		Self {
			label: None,
			address: None,
			message: None,
			amount: None,
			destinations: HashMap::new(),
			custom: HashMap::new(),
		}
	}

	pub fn set_label(&mut self, label: String, required: bool) {
		self.label = Some(FieldWithAttributes {
			field: label,
			required,
		});
	}

	pub fn label(&self) -> Option<&FieldWithAttributes<String>> {
		self.label.as_ref()
	}

	pub fn set_address(&mut self, address: bitcoin::Address, required: bool) {
		self.address = Some(FieldWithAttributes {
			field: address,
			required,
		});
	}

	pub fn address(&self) -> Option<&FieldWithAttributes<bitcoin::Address>> {
		self.address.as_ref()
	}

	pub fn set_message(&mut self, message: String, required: bool) {
		self.message = Some(FieldWithAttributes {
			field: message,
			required,
		});
	}

	pub fn message(&self) -> Option<&FieldWithAttributes<String>> {
		self.message.as_ref()
	}

	pub fn set_amount(&mut self, amount: Amount, required: bool) {
		self.amount = Some(FieldWithAttributes {
			field: amount,
			required,
		});
	}

	pub fn amount(&self) -> Option<&FieldWithAttributes<Amount>> {
		self.amount.as_ref()
	}

	pub fn add_destination(&mut self, destination: UriPart, required: bool) {
		self.destinations.insert(destination.kind(), FieldWithAttributes {
			field: destination,
			required,
		});
	}

	pub fn remove_destination(&mut self, part: UriPartType) {
		self.destinations.remove(&part);
	}

	pub fn destinations(&self) -> &HashMap<UriPartType, FieldWithAttributes<UriPart>> {
		&self.destinations
	}

	pub fn custom(&self) -> &HashMap<String, FieldWithAttributes<String>> {
		&self.custom
	}

	pub fn custom_mut(&mut self) -> &mut HashMap<String, FieldWithAttributes<String>> {
		&mut self.custom
	}
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum UriParseError {
	#[error("uri is too short")]
	TooShort,
	#[error("invalid scheme")]
	InvalidScheme,
	#[error("invalid bitcoin address: {0}")]
	InvalidBitcoinAddress(String),
	#[error("invalid bitcoin address for network: {network:?}, address: {address}")]
	InvalidBitcoinAddressNetwork{
		network: bitcoin::Network,
		address: String,
	},
	#[error("malformed param: {0}")]
	MalformedParam(String),
	#[error("decoder error: {0}")]
	DecoderError(std::str::Utf8Error),
	#[error("duplicate param: {0}")]
	DuplicateParam(String),
	#[error("uri must have bitcoin address if no destinations are provided")]
	MissingAddress(String),
}

fn some_if_not_empty(string: &str) -> Option<&str> {
	if string.is_empty() { None } else { Some(string) }
}

trait StringExt<'a> {
	fn starts_with_ignore_ascii_case(&'a self, prefix: &str) -> bool;
	fn strip_prefix_ignore_ascii_case(&'a self, prefix: &str) -> Option<&'a str>;
}

impl<'a> StringExt<'a> for &'a str {
	fn starts_with_ignore_ascii_case(&'a self, prefix: &str) -> bool {
		self.to_ascii_lowercase().starts_with(prefix.to_ascii_lowercase().as_str())
	}

	fn strip_prefix_ignore_ascii_case(&'a self, prefix: &str) -> Option<&'a str> {
		if self.starts_with_ignore_ascii_case(prefix) {
			Some(&self[prefix.len()..])
		} else {
			None
		}
	}
}

enum Scheme {
	Bitcoin,
	Lightning,
}

impl Scheme {
	pub fn as_str(&self) -> &str {
		match self {
			Scheme::Bitcoin => "bitcoin:",
			Scheme::Lightning => "lightning:",
		}
	}

	pub fn find_scheme(string: &str) -> Option<Scheme> {
		if string.starts_with_ignore_ascii_case(Scheme::Bitcoin.as_str()) {
			Some(Scheme::Bitcoin)
		} else if string.starts_with_ignore_ascii_case(Scheme::Lightning.as_str()) {
			Some(Scheme::Lightning)
		} else {
			None
		}
	}

	pub fn try_parse(&self, string: &str) -> Result<ParsedUri, UriParseError> {
		match self {
			Scheme::Bitcoin => try_parse_bitcoin_uri(string),
			Scheme::Lightning => try_parse_lightning_uri(string),
		}
	}
}

fn try_parse_bitcoin_uri(string: &str) -> Result<ParsedUri, UriParseError> {
	let mut parsed = ParsedUri::new();

	let (address, params) = match string.find('?') {
		Some(pos) => {
			(some_if_not_empty(&string[..pos]), some_if_not_empty(&string[(pos + 1)..]))
		},
		None => (some_if_not_empty(string), None),
	};

	let mut required_onchain = true;

	if let Some(params) = params {
		for param in params.split('&') {
			let pos = param
				.find('=')
				.ok_or_else(|| UriParseError::MalformedParam(param.to_string()))?;
			let key = &param[..pos];
			let value = &param[(pos + 1)..];
			match key.to_ascii_lowercase().as_str() {
				"amount" | "req-amount" => {
					if parsed.amount.is_some() {
						return Err(UriParseError::DuplicateParam(key.to_string()));
					}

					let required = key.starts_with_ignore_ascii_case(REQUIRED_PREFIX);
					let parsed_amount = bitcoin::Amount::from_str_in(value, Denomination::Bitcoin)
						.map_err(|_| UriParseError::MalformedParam(param.to_string()))?;
					parsed.set_amount(parsed_amount, required);
				},
				"label" | "req-label" => {
					if parsed.label.is_some() {
						return Err(UriParseError::DuplicateParam(key.to_string()));
					}

					let required = key.starts_with_ignore_ascii_case(REQUIRED_PREFIX);
					let label_decoder = percent_encoding_rfc3986::percent_decode_str(value)
						.map_err(|_| UriParseError::MalformedParam(param.to_string()))?;
					let label = label_decoder.decode_utf8()
						.map_err(|e| UriParseError::DecoderError(e))?.to_string();
					parsed.set_label(label, required);
				},
				"message" | "req-message" => {
					if parsed.message.is_some() {
						return Err(UriParseError::DuplicateParam(key.to_string()));
					}

					let required = key.starts_with_ignore_ascii_case(REQUIRED_PREFIX);
					let message_decoder = percent_encoding_rfc3986::percent_decode_str(value)
						.map_err(|_| UriParseError::MalformedParam(param.to_string()))?;
					let message = message_decoder.decode_utf8()
						.map_err(|e| UriParseError::DecoderError(e))?.to_string();
					parsed.set_message(message, required);
				},
				extra_key => {
					let required = extra_key.starts_with_ignore_ascii_case(REQUIRED_PREFIX);
					let key = if required {
						extra_key.strip_prefix_ignore_ascii_case(REQUIRED_PREFIX).unwrap()
					} else {
						extra_key
					};


					if let Ok(uri_part_type) = UriPartType::from_str(key) {
						required_onchain = false;

						let uri_part = match uri_part_type {
							UriPartType::ArkAddress => {
								let ark_address = ark::Address::from_str(value)
									.map_err(|_| UriParseError::MalformedParam(param.to_string()))?;
								UriPart::ArkAddress(ark_address)
							}
							UriPartType::LightningInvoice => {
								let lightning_invoice = Bolt11Invoice::from_str(value)
									.map_err(|_| UriParseError::MalformedParam(param.to_string()))?;
								UriPart::LightningInvoice(lightning_invoice)
							}
							UriPartType::LightningOffer => {
								let lightning_offer = Offer::from_str(value)
									.map_err(|_| UriParseError::MalformedParam(param.to_string()))?;
								UriPart::LightningOffer(lightning_offer)
							}
						};

						if parsed.destinations.contains_key(&uri_part_type) {
							return Err(UriParseError::DuplicateParam(key.to_string()));
						}

						parsed.add_destination(uri_part, required);

						continue;
					}

					let value_decoder = percent_encoding_rfc3986::percent_decode_str(value)
						.map_err(|_| UriParseError::MalformedParam(param.to_string()))?;
					let value = value_decoder.decode_utf8()
						.map_err(|e| UriParseError::DecoderError(e))?
						.to_string();

					let custom_mut = parsed.custom_mut();
					custom_mut.insert(key.to_string(), FieldWithAttributes {
						field: value.to_string(),
						required,
					});
				},
			}
		}
	}

	if let Some(address_str) = address {
		let address = bitcoin::Address::from_str(address_str)
			.map_err(|_| UriParseError::InvalidBitcoinAddress(address_str.to_string()))?;

		// TODO: change to mainnet
		// let checked = address.clone().require_network(bitcoin::Network::Testnet)
		// 	.map_err(|_| UriParseError::InvalidBitcoinAddress(address_str.to_string()))?;
		let checked = address.assume_checked();

		parsed.set_address(checked, required_onchain);
	} else {
		match parsed.destinations.len() {
			0 => return Err(UriParseError::MissingAddress("address".to_string())),
			1 => {
				let destination = parsed.destinations.values_mut().next().unwrap();
				destination.required = true;
			},
			_ => {}
		}
	}

	Ok(parsed)
}

fn try_parse_lightning_uri(string: &str) -> Result<ParsedUri, UriParseError> {
	let mut parsed = ParsedUri::new();

	let invoice = Bolt11Invoice::from_str(string)
		.map_err(|_| UriParseError::MalformedParam(string.to_string()))?;

	if let Some(amount_msat) = invoice.amount_milli_satoshis() {
		parsed.set_amount(Amount::from_msat_floor(amount_msat), true);
	}

	parsed.add_destination(UriPart::LightningInvoice(invoice), true);

	Ok(parsed)
}

fn try_parse_no_scheme(string: &str) -> Result<ParsedUri, UriParseError> {
	let mut parsed = ParsedUri::new();

	if let Ok(address) = bitcoin::Address::from_str(string) {
		// NB: we let the caller handle the network check
		parsed.set_address(address.assume_checked(), true);
	} else if let Ok(invoice) = Bolt11Invoice::from_str(string) {
		if let Some(amount_msat) = invoice.amount_milli_satoshis() {
			parsed.set_amount(Amount::from_msat_floor(amount_msat), true);
		}
		parsed.add_destination(UriPart::LightningInvoice(invoice), true);
	} else if let Ok(offer) = Offer::from_str(string) {
		if let Some(amount) = offer.amount() {
			match amount {
				OfferAmount::Bitcoin { amount_msats } => {
					parsed.set_amount(Amount::from_msat_floor(amount_msats), true);
				},
				_ => {}
			}
		}
		parsed.add_destination(UriPart::LightningOffer(offer), true);
	} else if let Ok(ark_address) = ark::Address::from_str(string) {
		parsed.add_destination(UriPart::ArkAddress(ark_address), true);
	} else {
		return Err(UriParseError::MalformedParam(string.to_string()));
	}

	Ok(parsed)
}

impl FromStr for ParsedUri {
	type Err = UriParseError;

	fn from_str(string: &str) -> Result<Self, Self::Err> {
		let scheme = Scheme::find_scheme(string);

		if let Some(scheme) = scheme {
			let string = &string[scheme.as_str().len()..].trim();
			return scheme.try_parse(string);
		}

		try_parse_no_scheme(string)
	}
}
// AsciiSet for query parameter values - encode everything except unreserved characters
// Unreserved: ALPHA / DIGIT / "-" / "." / "_" / "~"
const QUERY_VALUE: &AsciiSet = &NON_ALPHANUMERIC
	.remove(b'-')
	.remove(b'.')
	.remove(b'_')
	.remove(b'~');

impl fmt::Display for ParsedUri {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "bitcoin:")?;

		if let Some(address_field) = &self.address {
			write!(f, "{}", address_field.field)?;
		}

		let mut params: Vec<(String, String)> = Vec::new();

		if let Some(amount_field) = &self.amount {
			let mut key = "amount".to_string();
			if amount_field.required {
				key.insert_str(0, REQUIRED_PREFIX);
			}
			let value = amount_field.field.to_string_in(Denomination::Bitcoin);
			params.push((key, value.to_string()));
		}

		if let Some(label_field) = &self.label {
			let mut key = "label".to_string();
			if label_field.required {
				key.insert_str(0, REQUIRED_PREFIX);
			}
			let encoded = utf8_percent_encode(&label_field.field, QUERY_VALUE).to_string();
			params.push((key, encoded));
		}

		if let Some(message_field) = &self.message {
			let mut key = "message".to_string();
			if message_field.required {
				key.insert_str(0, REQUIRED_PREFIX);
			}
			let encoded = utf8_percent_encode(&message_field.field, QUERY_VALUE).to_string();
			params.push((key, encoded));
		}

		// Destination parameters (ark, lightning, lno)
		let mut destinations: Vec<_> = self.destinations.iter().collect();
		destinations.sort_by_key(|(part_type, _)| match part_type {
			UriPartType::ArkAddress => 0,
			UriPartType::LightningInvoice => 1,
			UriPartType::LightningOffer => 2,
		});

		for (part_type, dest_field) in destinations {
			let mut key = part_type.to_string();
			if dest_field.required {
				key.insert_str(0, REQUIRED_PREFIX);
			}
			let value = match &dest_field.field {
				UriPart::ArkAddress(addr) => addr.to_string(),
				UriPart::LightningInvoice(inv) => inv.to_string(),
				UriPart::LightningOffer(offer) => offer.to_string(),
			};
			params.push((key, value));
		}

		// Custom parameters
		let mut custom_params: Vec<_> = self.custom.iter().collect();
		custom_params.sort_by_key(|(key, _)| *key);

		for (key, value_field) in custom_params {
			let mut key = key.clone();
			if value_field.required {
				key.insert_str(0, REQUIRED_PREFIX);
			};
			let encoded = utf8_percent_encode(&value_field.field, QUERY_VALUE).to_string();
			params.push((key, encoded));
		}

		// Write query parameters
		if !params.is_empty() {
			write!(f, "?")?;
			for (i, (key, value)) in params.iter().enumerate() {
				if i > 0 {
					write!(f, "&")?;
				}
				// Keys don't need encoding (they're simple identifiers)
				write!(f, "{}={}", key, value)?;
			}
		}

		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn test_parse_simple_address() {
		let uri = "bitcoin:bc1qx5z3alpah79w5898jhmdrd9w5v3mwgjz20t5qt";
		let parsed = ParsedUri::from_str(uri).unwrap();

		let bitcoin_address_field = FieldWithAttributes {
			field: bitcoin::Address::from_str("bc1qx5z3alpah79w5898jhmdrd9w5v3mwgjz20t5qt").unwrap().assume_checked(),
			required: true,
		};
		assert_eq!(parsed.address.unwrap(), bitcoin_address_field);
	}

	#[test]
	fn test_parse_address_with_label() {
		let uri = "bitcoin:bc1qx5z3alpah79w5898jhmdrd9w5v3mwgjz20t5qt?label=Luke-Jr";
		let parsed = ParsedUri::from_str(uri).unwrap();

		let bitcoin_address_field = FieldWithAttributes {
			field: bitcoin::Address::from_str("bc1qx5z3alpah79w5898jhmdrd9w5v3mwgjz20t5qt").unwrap().assume_checked(),
			required: true,
		};
		assert_eq!(parsed.address.unwrap(), bitcoin_address_field);

		assert_eq!(parsed.label.unwrap().field, "Luke-Jr");
	}

	#[test]
	fn test_parse_address_with_amount_and_label() {
		let uri = "bitcoin:bc1qx5z3alpah79w5898jhmdrd9w5v3mwgjz20t5qt?amount=20.3&label=Luke-Jr";
		let parsed = ParsedUri::from_str(uri).unwrap();

		let bitcoin_address_field = FieldWithAttributes {
			field: bitcoin::Address::from_str("bc1qx5z3alpah79w5898jhmdrd9w5v3mwgjz20t5qt").unwrap().assume_checked(),
			required: true,
		};
		assert_eq!(parsed.address.unwrap(), bitcoin_address_field);

		assert_eq!(parsed.amount.unwrap().field, Amount::from_btc(20.3).unwrap());
		assert_eq!(parsed.label.unwrap().field, "Luke-Jr");
	}

	#[test]
	fn test_parse_address_with_amount_label_and_message() {
		let uri = "bitcoin:bc1qx5z3alpah79w5898jhmdrd9w5v3mwgjz20t5qt?amount=50&label=Luke-Jr&message=Donation%20for%20project%20xyz";
		let parsed = ParsedUri::from_str(uri).unwrap();

		let address_field = FieldWithAttributes {
			field: bitcoin::Address::from_str("bc1qx5z3alpah79w5898jhmdrd9w5v3mwgjz20t5qt").unwrap().assume_checked(),
			required: true,
		};
		assert_eq!(parsed.address.unwrap(), address_field);

		assert_eq!(parsed.amount.unwrap().field, Amount::from_btc(50.0).unwrap());
		assert_eq!(parsed.label.unwrap().field, "Luke-Jr");
		assert_eq!(parsed.message.unwrap().field, "Donation for project xyz");
	}

	#[test]
	fn test_parse_address_lightning_invoice_and_ark_address() {
		let uri = "bitcoin:bc1qx5z3alpah79w5898jhmdrd9w5v3mwgjz20t5qt?ark=tark1p5hsqh3fzqqp3lf6v3706ffl057crlm6awx37z3pwkj5y7p7t6mhxen43p3hpezcpqq2gxu8p&lightning=lntbs50u1p5sms87sp5du4kfdv7jtmlekv6emftnqmzfwk9kccvwzhsgpn75806t85ryr0qpp55z5qz7ctmad4c87zxxfzupr7jmqel4kd2nc7v0ctdhsu7rma7m9sdqqcqzpc9qyysgqsyksqnu9dqs8rlm7qw7va6t03mtxk55au6552zmggrn6yz7k9gwjzj4xcjzmlg6cfs87v0wm8pp97z2xp34r5m7tjgcu8jfqt0m8ydgq2z5udd";
		let parsed = ParsedUri::from_str(uri).unwrap();

		let bitcoin_address_field = FieldWithAttributes {
			field: bitcoin::Address::from_str("bc1qx5z3alpah79w5898jhmdrd9w5v3mwgjz20t5qt").unwrap().assume_checked(),
			required: false,
		};
		assert_eq!(parsed.address.unwrap(), bitcoin_address_field);

		let ark_dest_field = FieldWithAttributes {
			field: UriPart::ArkAddress(ark::Address::from_str("tark1p5hsqh3fzqqp3lf6v3706ffl057crlm6awx37z3pwkj5y7p7t6mhxen43p3hpezcpqq2gxu8p").unwrap()),
			required: false,
		};
		let ln_dest_field = FieldWithAttributes {
			field: UriPart::LightningInvoice(Bolt11Invoice::from_str("lntbs50u1p5sms87sp5du4kfdv7jtmlekv6emftnqmzfwk9kccvwzhsgpn75806t85ryr0qpp55z5qz7ctmad4c87zxxfzupr7jmqel4kd2nc7v0ctdhsu7rma7m9sdqqcqzpc9qyysgqsyksqnu9dqs8rlm7qw7va6t03mtxk55au6552zmggrn6yz7k9gwjzj4xcjzmlg6cfs87v0wm8pp97z2xp34r5m7tjgcu8jfqt0m8ydgq2z5udd").unwrap()),
			required: false,
		};

		let destinations = parsed.destinations.values().collect::<Vec<_>>();

		assert_eq!(destinations.len(), 2);
		assert!(destinations.contains(&&ark_dest_field));
		assert!(destinations.contains(&&ln_dest_field));
	}

	#[test]
	fn test_parse_address_lightning_invoice_and_ark_address_required() {
		let uri = "bitcoin:bc1qx5z3alpah79w5898jhmdrd9w5v3mwgjz20t5qt?req-ark=tark1p5hsqh3fzqqp3lf6v3706ffl057crlm6awx37z3pwkj5y7p7t6mhxen43p3hpezcpqq2gxu8p&req-lightning=lntbs50u1p5sms87sp5du4kfdv7jtmlekv6emftnqmzfwk9kccvwzhsgpn75806t85ryr0qpp55z5qz7ctmad4c87zxxfzupr7jmqel4kd2nc7v0ctdhsu7rma7m9sdqqcqzpc9qyysgqsyksqnu9dqs8rlm7qw7va6t03mtxk55au6552zmggrn6yz7k9gwjzj4xcjzmlg6cfs87v0wm8pp97z2xp34r5m7tjgcu8jfqt0m8ydgq2z5udd";
		let parsed = ParsedUri::from_str(uri).unwrap();

		let bitcoin_address_field = FieldWithAttributes {
			field: bitcoin::Address::from_str("bc1qx5z3alpah79w5898jhmdrd9w5v3mwgjz20t5qt").unwrap().assume_checked(),
			required: false,
		};
		assert_eq!(parsed.address.unwrap(), bitcoin_address_field);

		let ark_dest_field = FieldWithAttributes {
			field: UriPart::ArkAddress(ark::Address::from_str("tark1p5hsqh3fzqqp3lf6v3706ffl057crlm6awx37z3pwkj5y7p7t6mhxen43p3hpezcpqq2gxu8p").unwrap()),
			required: true,
		};
		let ln_dest_field = FieldWithAttributes {
			field: UriPart::LightningInvoice(Bolt11Invoice::from_str("lntbs50u1p5sms87sp5du4kfdv7jtmlekv6emftnqmzfwk9kccvwzhsgpn75806t85ryr0qpp55z5qz7ctmad4c87zxxfzupr7jmqel4kd2nc7v0ctdhsu7rma7m9sdqqcqzpc9qyysgqsyksqnu9dqs8rlm7qw7va6t03mtxk55au6552zmggrn6yz7k9gwjzj4xcjzmlg6cfs87v0wm8pp97z2xp34r5m7tjgcu8jfqt0m8ydgq2z5udd").unwrap()),
			required: true,
		};

		let destinations = parsed.destinations.values().collect::<Vec<_>>();

		assert_eq!(destinations.len(), 2);
		assert!(destinations.contains(&&ark_dest_field));
		assert!(destinations.contains(&&ln_dest_field));
	}

	#[test]
	fn test_parse_only_lightning_invoice() {
		let uri = "bitcoin:?lightning=lntbs50u1p5sms87sp5du4kfdv7jtmlekv6emftnqmzfwk9kccvwzhsgpn75806t85ryr0qpp55z5qz7ctmad4c87zxxfzupr7jmqel4kd2nc7v0ctdhsu7rma7m9sdqqcqzpc9qyysgqsyksqnu9dqs8rlm7qw7va6t03mtxk55au6552zmggrn6yz7k9gwjzj4xcjzmlg6cfs87v0wm8pp97z2xp34r5m7tjgcu8jfqt0m8ydgq2z5udd";
		let parsed = ParsedUri::from_str(uri).unwrap();

		assert_eq!(parsed.address, None);

		let ln_dest_field = FieldWithAttributes {
			field: UriPart::LightningInvoice(Bolt11Invoice::from_str("lntbs50u1p5sms87sp5du4kfdv7jtmlekv6emftnqmzfwk9kccvwzhsgpn75806t85ryr0qpp55z5qz7ctmad4c87zxxfzupr7jmqel4kd2nc7v0ctdhsu7rma7m9sdqqcqzpc9qyysgqsyksqnu9dqs8rlm7qw7va6t03mtxk55au6552zmggrn6yz7k9gwjzj4xcjzmlg6cfs87v0wm8pp97z2xp34r5m7tjgcu8jfqt0m8ydgq2z5udd").unwrap()),
			required: true,
		};

		let destinations = parsed.destinations.values().collect::<Vec<_>>();

		assert_eq!(destinations.len(), 1);
		assert!(destinations.contains(&&ln_dest_field));
	}

	#[test]
	fn test_parse_address_only_ark_address() {
		let uri = "bitcoin:?ark=tark1p5hsqh3fzqqp3lf6v3706ffl057crlm6awx37z3pwkj5y7p7t6mhxen43p3hpezcpqq2gxu8p";
		let parsed = ParsedUri::from_str(uri).unwrap();

		assert_eq!(parsed.address, None);

		let ark_dest_field = FieldWithAttributes {
			field: UriPart::ArkAddress(ark::Address::from_str("tark1p5hsqh3fzqqp3lf6v3706ffl057crlm6awx37z3pwkj5y7p7t6mhxen43p3hpezcpqq2gxu8p").unwrap()),
			required: true,
		};

		let destinations = parsed.destinations.values().collect::<Vec<_>>();

		assert_eq!(destinations.len(), 1);
		assert!(destinations.contains(&&ark_dest_field));
	}

	#[test]
	fn test_parse_address_with_custom_param() {
		let uri = "bitcoin:?ark=tark1p5hsqh3fzqqp3lf6v3706ffl057crlm6awx37z3pwkj5y7p7t6mhxen43p3hpezcpqq2gxu8p&custom=value";
		let parsed = ParsedUri::from_str(uri).unwrap();

		assert_eq!(parsed.address, None);

		assert_eq!(parsed.custom.get("custom").unwrap().field, "value");
	}

	#[test]
	fn test_parse_address_lightning_invoice_and_ark_address_required_uppercase() {
		let uri = "BITCOIN:bc1qx5z3alpah79w5898jhmdrd9w5v3mwgjz20t5qt?REQ-ARK=TARK1P5HSQH3FZQQP3LF6V3706FFL057CRLM6AWX37Z3PWKJ5Y7P7T6MHXEN43P3HPEZCPQQ2GXU8P&REQ-LIGHTNING=LNTBS50U1P5SMS87SP5DU4KFDV7JTMLEKV6EMFTNQMZFWK9KCCVWZHSGPN75806T85RYR0QPP55Z5QZ7CTMAD4C87ZXXFZUPR7JMQEL4KD2NC7V0CTDHSU7RMA7M9SDQQCQZPC9QYYSGQSYKSQNU9DQS8RLM7QW7VA6T03MTXK55AU6552ZMGGRN6YZ7K9GWJZJ4XCJZMLG6CFS87V0WM8PP97Z2XP34R5M7TJGCU8JFQT0M8YDGQ2Z5UDD";

		let parsed = ParsedUri::from_str(uri).unwrap();

		let bitcoin_address_field = FieldWithAttributes {
			field: bitcoin::Address::from_str("bc1qx5z3alpah79w5898jhmdrd9w5v3mwgjz20t5qt").unwrap().assume_checked(),
			required: false,
		};
		assert_eq!(parsed.address.unwrap(), bitcoin_address_field);

		let ark_dest_field = FieldWithAttributes {
			field: UriPart::ArkAddress(ark::Address::from_str("tark1p5hsqh3fzqqp3lf6v3706ffl057crlm6awx37z3pwkj5y7p7t6mhxen43p3hpezcpqq2gxu8p").unwrap()),
			required: true,
		};
		let ln_dest_field = FieldWithAttributes {
			field: UriPart::LightningInvoice(Bolt11Invoice::from_str("lntbs50u1p5sms87sp5du4kfdv7jtmlekv6emftnqmzfwk9kccvwzhsgpn75806t85ryr0qpp55z5qz7ctmad4c87zxxfzupr7jmqel4kd2nc7v0ctdhsu7rma7m9sdqqcqzpc9qyysgqsyksqnu9dqs8rlm7qw7va6t03mtxk55au6552zmggrn6yz7k9gwjzj4xcjzmlg6cfs87v0wm8pp97z2xp34r5m7tjgcu8jfqt0m8ydgq2z5udd").unwrap()),
			required: true,
		};

		let destinations = parsed.destinations.values().collect::<Vec<_>>();

		assert_eq!(destinations.len(), 2);
		assert!(destinations.contains(&&ark_dest_field));
		assert!(destinations.contains(&&ln_dest_field));
	}

	#[test]
	fn test_reject_two_amounts() {
		let uri = "bitcoin:?amount=10&amount=20";
		let parsed = ParsedUri::from_str(uri).unwrap_err();

		assert_eq!(parsed, UriParseError::DuplicateParam("amount".to_string()));
	}

	#[test]
	fn test_reject_two_labels() {
		let uri = "bitcoin:?label=10&label=20";
		let parsed = ParsedUri::from_str(uri).unwrap_err();

		assert_eq!(parsed, UriParseError::DuplicateParam("label".to_string()));
	}

	#[test]
	fn test_reject_two_messages() {
		let uri = "bitcoin:?message=10&message=20";
		let parsed = ParsedUri::from_str(uri).unwrap_err();

		assert_eq!(parsed, UriParseError::DuplicateParam("message".to_string()));
	}

	#[test]
	#[ignore]
	fn test_reject_testnet_bitcoin_address() {
		let uri = "bitcoin:tb1pymtpqmzg60gpnu3hquwp2n550paz0qmwccwx0vmx0qmm7s5zrdcqmf2dpv";
		let parsed = ParsedUri::from_str(uri).unwrap_err();

		assert_eq!(parsed, UriParseError::InvalidBitcoinAddress("tb1pymtpqmzg60gpnu3hquwp2n550paz0qmwccwx0vmx0qmm7s5zrdcqmf2dpv".to_string()));
	}

	#[test]
	fn test_parse_uri_with_custom_param() {
		let uri = "bitcoin:TB1QYSYHZE9NH8Y6N8GTEVS4FL48MSFFS5L5AVY40T?amount=0.0000115&pj=https://signet.demo.btcpayserver.org/BTC/pj";
		let parsed = ParsedUri::from_str(uri).unwrap();

		assert_eq!(parsed.amount.unwrap().field, Amount::from_btc(0.0000115).unwrap());
		assert_eq!(parsed.custom.get("pj").unwrap().field, "https://signet.demo.btcpayserver.org/BTC/pj");
		assert_eq!(parsed.address.unwrap().field, bitcoin::Address::from_str("TB1QYSYHZE9NH8Y6N8GTEVS4FL48MSFFS5L5AVY40T").unwrap().assume_checked());
	}

	#[test]
	fn test_parse_lightning_uri_uppercase() {
		let invoice = "LNTBS11500N1P5JT5A6PP50HEH0XRHJF55TLP5URVPAE9PZSWVU22Q93DAZPH45WPTXH647EPQDZD2PSKJEPQW3HJQCTRD9JXYGPGFAEXGETJYPY5GW3Q24E4J4JCFDAYXW24WAVKKAR4V92HXU6CG4HJJCQZZSXQZUYSP5GK866726KR6FS6ZLM4AUXMAR2QPGFM2CDYEA8YPFGF5WDCRU94MS9QXPQYSGQ268QXTUF2TWYTRG4H00S2366LJXFE9ERHPUHDMMA9WAMLKMP49P4D5N53K397PLJXTKUHVUC6GAPEYC3HQ99K7CESPF6EVV3HJ5RHXGPLHYW6V";
		let uri = format!("lightning:{}", invoice);
		let parsed = ParsedUri::from_str(&uri).unwrap();

		assert_eq!(
			parsed.destinations.get(&UriPartType::LightningInvoice).unwrap().field,
			UriPart::LightningInvoice(Bolt11Invoice::from_str(invoice).unwrap()));

		assert_eq!(parsed.amount.unwrap().field, Amount::from_sat(1150));
	}

	#[test]
	fn test_parse_lightning_uri_lowercase() {
		let invoice = "lntbs11500n1p5jt5a6pp50heh0xrhjf55tlp5urvpae9pzswvu22q93dazph45wptxh647epqdzd2pskjepqw3hjqctrd9jxygpgfaexgetjypy5gw3q24e4j4jcfdayxw24wavkkar4v92hxu6cg4hjjcqzzsxqzuysp5gk866726kr6fs6zlm4auxmar2qpgfm2cdyea8ypfgf5wdcru94ms9qxpqysgq268qxtuf2twytrg4h00s2366ljxfe9erhpuhdmma9wamlkmp49p4d5n53k397pljxtkuhvuc6gapeyc3hq99k7cespf6evv3hj5rhxgplhyw6v";
		let uri = format!("lightning:   {}", invoice);
		let parsed = ParsedUri::from_str(&uri).unwrap();

		assert_eq!(
			parsed.destinations.get(&UriPartType::LightningInvoice).unwrap().field,
			UriPart::LightningInvoice(Bolt11Invoice::from_str(invoice).unwrap()));

		assert_eq!(parsed.amount.unwrap().field, Amount::from_sat(1150));
	}
}