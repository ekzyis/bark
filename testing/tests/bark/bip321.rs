use std::str::FromStr;

use ark::lightning::{Bolt11Invoice, Invoice};
use bark::lnurllib::lightning_address::LightningAddress;
use bark::{
	ArkoorAddressError, FeeEstimate, PaymentDetails, PaymentMethodDetails,
	PaymentMethodError
};
use bark::movement::PaymentMethod;

use ark_testing::{btc, sat, TestContext};
use bitcoin::Amount;

/// Single integration test exercising `parse_payment_details` with various payment
/// strings. We set up one server and two bark wallets, then run all assertions
/// within the same test to avoid repeated setup overhead.
///
/// Where the BIP 321 builder supports building a URI, wallet_1 builds and wallet_2
/// parses. Cases that the builder cannot produce (foreign ark addresses, bare
/// strings, invalid-network literals) are constructed manually.
#[tokio::test]
async fn parse_payment_details() {
	let ctx = TestContext::new("bark/parse_payment_details").await;

	// Server needs a lightning node so bark can create bolt11 invoices.
	let lightning = ctx.new_lightning_setup("lightningd").await;
	let srv = ctx.captaind("server").lightningd(&lightning.internal).funded(btc(10)).create().await;

	let uri_builder_bark = ctx.bark("bark1", &srv).create().await;
	let uri_parser_bark = ctx.bark("bark2", &srv).funded(sat(200_000)).create().await;

	// Parsing needs funds to board and confirm the VTXO.
	let [vtxo] = uri_parser_bark
		.board_and_confirm_and_register(&ctx, sat(100_000)).await.try_into().unwrap();

	let amount = sat(50_000);

	// -- BIP 321 with ark + lightning --
	// NB: onchain is omitted because the builder requires a GetAddress implementor
	// (OnchainWallet) which is not available through the test Wallet API.
	{
		let mut wallet1 = uri_builder_bark.client().await;
		let mut onchain1 = uri_builder_bark.onchain_client().await;
		let mut builder = wallet1.bip321_uri();
		builder.set_amount(amount).unwrap();
		builder.all(&mut onchain1).unwrap();
		builder.set_label("test-label".to_string());
		builder.set_message("test-message".to_string());

		let res = builder.build().await;
		assert!(res.is_ok(), "build should succeed: {:?}", res);
		let uri = res.unwrap();

		let details = uri_parser_bark.try_parse_payment_details(&uri.to_string(), None).await.unwrap();

		assert_eq!(details.amount, Some(amount));
		assert_eq!(details.label.as_deref(), Some("test-label"));
		assert_eq!(details.message.as_deref(), Some("test-message"));
		assert_eq!(details.methods.len(), 3);
		assert!(details.methods.iter().any(|m| m.method.is_bitcoin()), "should have onchain method");
		assert!(details.methods.iter().any(|m| m.method.is_ark()), "should have ark method");
		assert!(details.methods.iter().any(|m| m.method.is_lightning()), "should have lightning method");
		assert!(
			details.methods.iter().all(|m| m.errors.is_empty()),
			"all methods should be valid",
		);
	}

	// -- BIP 321 with ark only --
	{
		let mut wallet1 = uri_builder_bark.client().await;
		let mut builder = wallet1.bip321_uri();
		builder.set_amount(amount).unwrap();
		builder.ark(false);
		let uri = builder.build().await.unwrap();

		let details = uri_parser_bark.try_parse_payment_details(&uri.to_string(), None).await.unwrap();

		assert!(details.methods[0].method.is_ark());
		assert_eq!(details.methods[0].fee_estimate, Some(FeeEstimate {
			gross_amount: amount,
			fee: Amount::ZERO,
			net_amount: amount,
			vtxos_spent: vec![vtxo],
		}));
		assert!(details.methods[0].errors.is_empty());
	}

	// -- BIP 321 with invalid ark address (foreign server, manual URI) --
	{
		let btc_addr = ctx.bitcoind().get_new_address();
		let other_ctx = TestContext::new("bark/parse_payment_details_other").await;
		let other_srv = other_ctx.captaind("other_server").funded(btc(10)).create().await;
		let other_bark = other_ctx.bark("other_bark", &other_srv).create().await;
		let foreign_ark_addr = other_bark.client().await.new_address().await.unwrap();

		let uri = format!("bitcoin:?tb={}&ark={}", btc_addr, foreign_ark_addr.clone());
		let details = uri_builder_bark.try_parse_payment_details(&uri, Some(amount)).await.unwrap();

		let ark_method = details.methods.iter()
			.find(|m| matches!(m.method, PaymentMethod::Ark(_)))
			.expect("ark method should be present");
		assert_eq!(ark_method.method, PaymentMethod::Ark(foreign_ark_addr.clone()));
		assert_eq!(ark_method.errors, vec![PaymentMethodError::InvalidArkAddress(ArkoorAddressError::ServerMismatch)]);

		// With mainnet address
		let mainnet_addr = {
			let addr_str = "bc1qrrz8r05xuyjh667a2nfgvh96d5x47aug0prxwm";
			bitcoin::Address::from_str(addr_str).unwrap()
		};
		let uri = format!("bitcoin:{}?ark={}", mainnet_addr.assume_checked_ref(), foreign_ark_addr.clone());
		let details = uri_builder_bark.try_parse_payment_details(&uri, Some(amount)).await.unwrap();

		let onchain_method = details.methods.iter()
			.find(|m| matches!(m.method, PaymentMethod::Bitcoin(_)))
			.expect("onchain method should be present");
		assert_eq!(onchain_method.method, PaymentMethod::Bitcoin(mainnet_addr));
		assert_eq!(onchain_method.errors, vec![PaymentMethodError::NetworkMismatch]);

		let ark_method = details.methods.iter()
			.find(|m| matches!(m.method, PaymentMethod::Ark(_)))
			.expect("ark method should be present");
		assert_eq!(ark_method.method, PaymentMethod::Ark(foreign_ark_addr));
		assert_eq!(ark_method.errors, vec![PaymentMethodError::InvalidArkAddress(ArkoorAddressError::ServerMismatch)]);
	}

	// -- BIP 321 with amount only (onchain, manual URI) --
	{
		let mut wallet1 = uri_builder_bark.client().await;
		let mut onchain1 = uri_builder_bark.onchain_client().await;
		let mut builder = wallet1.bip321_uri();
		builder.set_amount(amount).unwrap();
		builder.onchain(&mut onchain1);
		let uri = builder.build().await.unwrap();
		let details = uri_parser_bark.try_parse_payment_details(&uri.to_string(), None).await.unwrap();

		assert_eq!(details.amount, Some(amount));
		assert_eq!(details.methods.len(), 1);
		assert!(details.methods[0].method.is_bitcoin());
		assert_eq!(details.methods[0].fee_estimate, Some(FeeEstimate {
			gross_amount: amount + Amount::from_sat(938),
			fee: Amount::from_sat(938),
			net_amount: amount,
			vtxos_spent: vec![vtxo],
		}));
		assert!(details.methods[0].errors.is_empty(), "valid address should have no errors");
	}

	// -- Bare lightning invoice (built by wallet_1, parsed by wallet_2) --
	{
		let bolt11 = uri_builder_bark.bolt11_invoice(amount).await;
		let bolt11 = Bolt11Invoice::from_str(&bolt11.invoice).unwrap();
		let details = uri_parser_bark.try_parse_payment_details(&bolt11.to_string(), None).await.unwrap();

		assert_eq!(details, PaymentDetails {
			amount: Some(amount),
			label: None,
			message: Some(bolt11.description().to_string()),
			methods: vec![PaymentMethodDetails {
				method: PaymentMethod::Invoice(Invoice::Bolt11(bolt11)),
				fee_estimate: Some(FeeEstimate {
					gross_amount: amount,
					fee: Amount::ZERO,
					net_amount: amount,
					vtxos_spent: vec![vtxo],
				}),
				errors: vec![],
			}],
		});
	}

	// -- Lightning address --
	{
		let lightning_address = LightningAddress::from_str("user@example.com").unwrap();
		let details = uri_parser_bark.try_parse_payment_details(
			&lightning_address.to_string(),
			Some(amount),
		).await.unwrap();

		assert_eq!(details, PaymentDetails {
			amount: Some(amount),
			label: None,
			message: None,
			methods: vec![PaymentMethodDetails {
				method: PaymentMethod::LightningAddress(lightning_address),
				fee_estimate: Some(FeeEstimate {
					gross_amount: amount,
					fee: Amount::ZERO,
					net_amount: amount,
					vtxos_spent: vec![vtxo],
				}),
				errors: vec![],
			}],
		});
	}

	// -- Bare ark address (built by wallet_1, parsed by wallet_2) --
	{
		let wallet1 = uri_builder_bark.client().await;
		let ark_addr = wallet1.new_address().await.unwrap();

		let details = uri_parser_bark.try_parse_payment_details(&ark_addr.to_string(), Some(amount)).await.unwrap();

		assert_eq!(details, PaymentDetails {
			amount: Some(amount),
			label: None,
			message: None,
			methods: vec![PaymentMethodDetails {
				method: PaymentMethod::Ark(ark_addr),
				fee_estimate: Some(FeeEstimate {
					gross_amount: amount,
					fee: Amount::ZERO,
					net_amount: amount,
					vtxos_spent: vec![vtxo],
				}),
				errors: vec![],
			}],
		});
	}

	// -- Bare ark address from foreign server (manual) --
	{
		let other_ctx = TestContext::new("bark/parse_payment_details_foreign_ark").await;
		let other_srv = other_ctx.captaind("other_server2").funded(btc(10)).create().await;
		let other_bark = other_ctx.bark("other_bark2", &other_srv).create().await;
		let foreign_ark_addr = other_bark.client().await.new_address().await.unwrap();

		let details = uri_parser_bark.try_parse_payment_details(&foreign_ark_addr.to_string(), Some(amount)).await.unwrap();

		assert_eq!(details, PaymentDetails {
			amount: Some(amount),
			label: None,
			message: None,
			methods: vec![PaymentMethodDetails {
				method: PaymentMethod::Ark(foreign_ark_addr),
				fee_estimate: Some(FeeEstimate {
					gross_amount: amount,
					fee: Amount::ZERO,
					net_amount: amount,
					vtxos_spent: vec![vtxo],
				}),
				errors: vec![PaymentMethodError::InvalidArkAddress(ArkoorAddressError::ServerMismatch)],
			}],
		});
	}

	// -- Bare onchain address --
	{
		let btc_addr = ctx.bitcoind().get_new_address();
		let details = uri_parser_bark.try_parse_payment_details(&btc_addr.to_string(), Some(amount)).await.unwrap();

		assert_eq!(details, PaymentDetails {
			amount: Some(amount),
			label: None,
			message: None,
			methods: vec![PaymentMethodDetails {
				method: PaymentMethod::Bitcoin(btc_addr.into_unchecked()),
				fee_estimate: Some(FeeEstimate {
					gross_amount: amount + Amount::from_sat(854),
					fee: Amount::from_sat(854),
					net_amount: amount,
					vtxos_spent: vec![vtxo],
				}),
				errors: vec![],
			}],
		});
	}

	// -- Onchain address for invalid network (mainnet address on regtest, manual) --
	{
		let mainnet_addr = "bc1qrrz8r05xuyjh667a2nfgvh96d5x47aug0prxwm";
		let details = uri_parser_bark.try_parse_payment_details(mainnet_addr, Some(amount)).await.unwrap();

		assert_eq!(details.methods.len(), 1);
		assert_eq!(details.methods[0].method, PaymentMethod::Bitcoin(bitcoin::Address::from_str(mainnet_addr).unwrap()));
		assert_eq!(details.methods[0].errors, vec![PaymentMethodError::NetworkMismatch]);
	}

	// -- Lightning invoice for invalid network (mainnet invoice on regtest, manual) --
	{
		let mainnet_invoice = "lnbc20m1pvjluezsp5zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zygshp58yjmdan79s6qqdhdzgynm4zwqd5d7xmw5fk98klysy043l2ahrqspp5qqqsyqcyq5rqwzqfqqqsyqcyq5rqwzqfqqqsyqcyq5rqwzqfqypqfp4qrp33g0q5c5txsp9arysrx4k6zdkfs4nce4xj0gdcccefvpysxf3q9qrsgq9vlvyj8cqvq6ggvpwd53jncp9nwc47xlrsnenq2zp70fq83qlgesn4u3uyf4tesfkkwwfg3qs54qe426hp3tz7z6sweqdjg05axsrjqp9yrrwc";
		let details = uri_parser_bark.try_parse_payment_details(mainnet_invoice, None).await.unwrap();

		assert_eq!(details.methods.len(), 1);
		assert_eq!(details.methods[0].method, PaymentMethod::Invoice(Invoice::Bolt11(Bolt11Invoice::from_str(mainnet_invoice).unwrap())));
		assert_eq!(details.methods[0].errors, vec![PaymentMethodError::NetworkMismatch]);
	}

	// -- Ark address for invalid network (mainnet address on regtest, manual) --
	{
		let wallet1 = uri_builder_bark.client().await;
		let ark_addr = {
			let ark_addr =wallet1.new_address().await.unwrap();
			ark::Address::new(
				false,
				ark_addr.ark_id(),
				ark_addr.policy().clone(),
				ark_addr.delivery().to_vec(),
			)
		};

		let details = uri_parser_bark.try_parse_payment_details(&ark_addr.to_string(), Some(amount)).await.unwrap();

		assert_eq!(details.methods.len(), 1);
		assert_eq!(details.methods[0].method, PaymentMethod::Ark(ark_addr));
		assert_eq!(details.methods[0].errors, vec![PaymentMethodError::InvalidArkAddress(ArkoorAddressError::NetworkMismatch)]);
	}
}
