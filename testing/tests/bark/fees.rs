use std::time::Duration;

use bitcoin::Amount;

use ark::fees::{PpmExpiryFeeEntry, PpmFeeRate, RefreshFees};
use bitcoin_ext::P2TR_DUST;
use ark_testing::{TestContext, btc, require_bark_version, sat};
use ark_testing::constants::{BOARD_CONFIRMATIONS, ROUND_CONFIRMATIONS};
use ark_testing::util::ToAltString;

fn assert_eq_unordered<T: Ord + Clone + std::fmt::Debug>(a: &[T], b: &[T]) {
	let mut a = a.to_vec();
	let mut b = b.to_vec();
	a.sort();
	b.sort();
	assert_eq!(a, b, "unordered comparison failed");
}

#[tokio::test]
async fn refresh_fee_base_only() {
	require_bark_version!(> "0.1.4");

	let ctx = TestContext::new("fees/refresh_fee_base_only").await;
	let srv = ctx.captaind("server").cfg(|cfg| {
		cfg.round_interval = Duration::from_secs(3600);
		cfg.fees.refresh = RefreshFees {
			base_fee: sat(1_000),
			ppm_expiry_table: vec![],
		};
	}).create().await;
	ctx.fund_captaind(&srv, btc(10)).await;

	let bark = ctx.bark_cli("bark1", &srv).funded(sat(1_000_000)).create().await;
	bark.board_and_confirm_and_register(&ctx, sat(100_000)).await;
	assert_eq!(bark.spendable_balance().await, sat(100_000));

	// Estimate before refresh
	let estimate = bark.estimate_refresh_all().await;

	ctx.refresh_all(&srv, &[&bark]).await;
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;

	// After refresh, balance should be reduced by base_fee
	let expected_fee = sat(1_000);
	assert_eq!(bark.spendable_balance().await, sat(99_000));

	let movements = bark.history().await;
	assert_eq!(movements.len(), 2); // board + refresh
	let refresh_mvt = movements.last().unwrap();
	assert_eq!(refresh_mvt.offchain_fee, expected_fee);
	assert_eq!(refresh_mvt.effective_balance, -expected_fee.to_signed().unwrap());

	// Verify estimate matches actual
	assert_eq!(estimate.fee, refresh_mvt.offchain_fee);
	assert_eq!(estimate.gross_amount, sat(100_000));
	assert_eq!(estimate.net_amount, sat(100_000) - refresh_mvt.offchain_fee);
	assert_eq_unordered(&estimate.vtxos_spent, &refresh_mvt.input_vtxos);
}

#[tokio::test]
async fn refresh_fee_with_ppm_expiry() {
	require_bark_version!(> "0.1.4");

	let ctx = TestContext::new("fees/refresh_fee_with_ppm_expiry").await;
	let srv = ctx.captaind("server").cfg(|cfg| {
		cfg.round_interval = Duration::from_secs(3600);
		cfg.fees.refresh = RefreshFees {
			base_fee: sat(200),
			ppm_expiry_table: vec![
				PpmExpiryFeeEntry { expiry_blocks_threshold: 0, ppm: PpmFeeRate::ZERO },
				PpmExpiryFeeEntry { expiry_blocks_threshold: 50, ppm: PpmFeeRate::ONE_PERCENT },
			],
		};
	}).create().await;
	ctx.fund_captaind(&srv, btc(10)).await;

	let bark = ctx.bark_cli("bark1", &srv).funded(sat(1_000_000)).create().await;
	bark.board_and_confirm_and_register(&ctx, sat(100_000)).await;

	// Estimate before refresh
	let estimate = bark.estimate_refresh_all().await;

	// VTXOs have ~134-140 blocks until expiry (vtxo_lifetime=144 minus blocks generated).
	// This exceeds the 50-block threshold, so 1% ppm applies.
	// Fee = base(200) + 100,000 * 10,000 / 1,000,000 = 200 + 1,000 = 1,200
	let expected_fee = sat(1_200);
	ctx.refresh_all(&srv, &[&bark]).await;
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;
	assert_eq!(bark.spendable_balance().await, sat(100_000) - expected_fee);

	let movements = bark.history().await;
	let refresh_mvt = movements.last().unwrap();
	assert_eq!(refresh_mvt.offchain_fee, expected_fee);
	assert_eq!(refresh_mvt.effective_balance, -expected_fee.to_signed().unwrap());

	// Verify estimate matches actual
	assert_eq!(estimate.fee, refresh_mvt.offchain_fee);
	assert_eq!(estimate.gross_amount, sat(100_000));
	assert_eq!(estimate.net_amount, sat(100_000) - refresh_mvt.offchain_fee);
	assert_eq_unordered(&estimate.vtxos_spent, &refresh_mvt.input_vtxos);
}

#[tokio::test]
async fn refresh_fee_with_multiple_vtxos() {
	require_bark_version!(> "0.1.4");

	let ctx = TestContext::new("fees/refresh_fee_with_multiple_vtxos").await;
	let srv = ctx.captaind("server").cfg(|cfg| {
		cfg.round_interval = Duration::from_secs(3600);
		cfg.fees.refresh = RefreshFees {
			base_fee: sat(500),
			ppm_expiry_table: vec![],
		};
	}).create().await;
	ctx.fund_captaind(&srv, btc(10)).await;

	let bark = ctx.bark_cli("bark1", &srv).funded(sat(1_000_000)).create().await;

	// Board three separate VTXOs
	bark.board(sat(100_000)).await;
	bark.board(sat(200_000)).await;
	bark.board(sat(300_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	bark.sync().await;
	assert_eq!(bark.vtxos().await.len(), 3);
	assert_eq!(bark.spendable_balance().await, sat(600_000));

	// Estimate before refresh
	let estimate = bark.estimate_refresh_all().await;

	// Refresh all VTXOs (consolidates into one)
	ctx.refresh_all(&srv, &[&bark]).await;
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;

	// Fee = base_fee only (no ppm entries). Applied once for the whole refresh.
	let expected_fee = sat(500);
	assert_eq!(bark.spendable_balance().await, sat(600_000) - expected_fee);

	let vtxos = bark.vtxos().await;
	assert_eq!(vtxos.len(), 1, "VTXOs should be consolidated into one");
	assert_eq!(vtxos[0].amount, sat(599_500));

	let movements = bark.history().await;
	let refresh_mvt = movements.last().unwrap();
	assert_eq!(refresh_mvt.offchain_fee, expected_fee);
	assert_eq!(refresh_mvt.effective_balance, -expected_fee.to_signed().unwrap());

	// Verify estimate matches actual
	assert_eq!(estimate.fee, refresh_mvt.offchain_fee);
	assert_eq!(estimate.gross_amount, sat(600_000));
	assert_eq!(estimate.net_amount, sat(600_000) - refresh_mvt.offchain_fee);
	assert_eq_unordered(&estimate.vtxos_spent, &refresh_mvt.input_vtxos);
}

#[tokio::test]
async fn refresh_should_refresh_vtxos() {
	let ctx = TestContext::new("fees/refresh_should_refresh_vtxos").await;
	let srv = ctx.captaind("server").cfg(|cfg| {
		cfg.round_interval = Duration::from_secs(3600);
		cfg.vtxo_lifetime = 144;
		cfg.fees.refresh = RefreshFees {
			base_fee: sat(500),
			ppm_expiry_table: vec![
				PpmExpiryFeeEntry { expiry_blocks_threshold: 0, ppm: PpmFeeRate::ONE_PERCENT },
			],
		};
	}).create().await;
	ctx.fund_captaind(&srv, btc(10)).await;

	let bark = ctx.bark_cli("bark1", &srv).funded(sat(1_000_000)).create().await;

	// Board VTXO A
	bark.board(sat(100_000)).await;
	ctx.generate_blocks(10).await;

	// Board VTXO B
	bark.board(sat(200_000)).await;
	ctx.generate_blocks(50).await;
	assert_eq!(bark.vtxos().await.len(), 2);

	// Board VTXO C
	bark.board_and_confirm_and_register(&ctx, sat(300_000)).await;

	let vtxos = bark.vtxos().await;
	let vtxo = vtxos.iter().find(|v| v.amount == sat(300_000)).unwrap();
	let id = vtxo.id.to_string();
	assert_eq!(bark.vtxos().await.len(), 3);
	assert_eq!(bark.spendable_balance().await, sat(600_000));

	// Advance 60 more blocks so that:
	// - VTXO A is in must_refresh zone (blocks_left < 24)
	// - VTXO B is in should_refresh zone (24 < blocks_left < 52)
	// - VTXO C is not in any refresh zone (blocks_left > 52)
	ctx.generate_blocks(60).await;
	let (_, result) = tokio::join!(
		srv.trigger_round(),
		bark.try_run(["refresh", "--vtxo", id.as_str()]),
	);
	result.expect("refresh command failed");
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;

	let vtxos = bark.vtxos().await;
	assert_eq!(
		vtxos.len(), 2, "Should have 2 VTXOs: 1 refresh output, 1 should-refresh consolidation",
	);

	let expected_fee = sat(6_500);
	assert_eq!(
		vtxos.iter().filter(|v| v.amount == sat(296_500)).count(), 1,
		"One VTXO which was explicitly refreshed, includes base fee",
	);
	assert_eq!(
		vtxos.iter().filter(|v| v.amount == sat(297_000)).count(), 1,
		"One VTXO which is a consolidation of 100K and 200K VTXOs, excludes base fee",
	);

	// Balance = 296,500 + 297,000 = 593,500
	assert_eq!(bark.spendable_balance().await, sat(600_000) - expected_fee);

	// Verify movement
	let movements = bark.history().await;
	assert_eq!(movements.len(), 4); // 3 boards + 1 refresh
	let refresh_mvt = movements.last().unwrap();
	assert_eq!(refresh_mvt.offchain_fee, expected_fee);
	assert_eq!(refresh_mvt.effective_balance, -expected_fee.to_signed().unwrap());
}

#[tokio::test]
async fn refresh_should_refresh_vtxos_no_dust() {
	let ctx = TestContext::new("fees/refresh_should_refresh_vtxos_no_dust").await;
	let srv = ctx.captaind("server").cfg(|cfg| {
		cfg.round_interval = Duration::from_secs(3600);
		cfg.vtxo_lifetime = 144;
		cfg.fees.refresh = RefreshFees {
			base_fee: Amount::ZERO,
			ppm_expiry_table: vec![
				PpmExpiryFeeEntry { expiry_blocks_threshold: 0, ppm: PpmFeeRate::ONE_PERCENT },
			],
		};
	}).create().await;
	ctx.fund_captaind(&srv, btc(10)).await;

	let bark1 = ctx.bark_cli("bark1", &srv).funded(sat(1_000_000)).create().await;
	let bark2 = ctx.bark_cli("bark2", &srv).funded(sat(1_000_000)).create().await;

	// Board VTXO A
	bark1.board(sat(100_000)).await;
	bark1.sync().await;

	// Board VTXO B
	bark2.board(sat(200_000)).await;
	ctx.generate_blocks(50).await;
	bark2.sync().await;

	// Create VTXO A'
	bark1.send_oor(bark2.address().await, sat(331)).await;

	let bark2_vtxos = bark2.vtxos().await;
	assert_eq!(bark1.vtxos().await.len(), 1);
	assert_eq!(bark2_vtxos.len(), 2);

	let vtxo = bark2_vtxos.iter().find(|v| v.amount == sat(200_000)).unwrap();
	let id = vtxo.id.to_string();
	assert_eq!(bark2.spendable_balance().await, sat(200_331));

	// Advance 90 more blocks so that VTXO A' (expiry inherited from bark1's board)
	// is in must_refresh zone and will expire after ROUND_CONFIRMATIONS.
	ctx.generate_blocks(90).await;
	let (_, result) = tokio::join!(
		srv.trigger_round(),
		bark2.try_run(["refresh", "--vtxo", id.as_str()]),
	);
	result.expect("refresh command failed");
	let tip = ctx.generate_blocks(ROUND_CONFIRMATIONS).await;

	let vtxos = bark2.vtxos().await;
	assert_eq!(vtxos.len(), 2, "Should have 2 VTXOs: 1 refresh output, 1 expired VTXO");

	let expected_fee = sat(200_000) * PpmFeeRate::ONE_PERCENT;
	assert_eq!(
		vtxos.iter().filter(|v| v.amount == sat(198_000)).count(), 1,
		"One VTXO which was explicitly refreshed",
	);
	assert_eq!(
		vtxos.iter().filter(|v| v.amount == sat(331) && v.expiry_height < tip).count(), 1,
		"One VTXO which was not consolidated",
	);

	assert_eq!(bark2.spendable_balance().await, sat(200_331) - expected_fee);

	// Verify movement
	let movements = bark2.history().await;
	assert_eq!(movements.len(), 3); // 1 board + 1 arkoor + 1 refresh
	let refresh_mvt = movements.last().unwrap();
	assert_eq!(refresh_mvt.offchain_fee, expected_fee);
	assert_eq!(refresh_mvt.effective_balance, -expected_fee.to_signed().unwrap());
	assert_eq!(refresh_mvt.input_vtxos.len(), 1);
	assert_eq!(refresh_mvt.input_vtxos, vec![vtxo.id]);
}

#[tokio::test]
async fn refresh_fee_rejects_dust_output() {
	require_bark_version!(> "0.1.4");

	let ctx = TestContext::new("fees/refresh_fee_rejects_dust_output").await;
	let srv = ctx.captaind("server").cfg(|cfg| {
		cfg.round_interval = Duration::from_secs(3600);
		// Fee so high that the output would be below dust (330 sats)
		cfg.fees.refresh = RefreshFees {
			base_fee: sat(99_800),
			ppm_expiry_table: vec![],
		};
	}).create().await;
	ctx.fund_captaind(&srv, btc(10)).await;

	let bark = ctx.bark_cli("bark1", &srv).funded(sat(1_000_000)).create().await;
	bark.board_and_confirm_and_register(&ctx, sat(100_000)).await;

	// Estimate should succeed even though the operation will fail
	let estimate = bark.estimate_refresh_all().await;
	assert!(estimate.net_amount < P2TR_DUST);

	// Refresh should fail: output (100,000 - 99,800 = 200) < P2TR_DUST (330)
	let (_, refresh) = tokio::join!(
		srv.trigger_round(),
		bark.try_refresh_all_no_retry(),
	);
	let err = refresh.unwrap_err();
	assert!(
		err.to_alt_string().contains("dust"),
		"Expected dust error, got: {:#}", err,
	);

	// Balance should be unchanged
	assert_eq!(bark.spendable_balance().await, sat(100_000));
}
