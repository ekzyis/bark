use std::time::Duration;

use bitcoin::secp256k1::{Keypair, PublicKey, Secp256k1};
use log::info;

use ark::address::VtxoDelivery;
use ark::mailbox::MailboxIdentifier;
use bark_rest_client::apis::{boards_api, wallet_api, bitcoin_api, onchain_api};
use bark_rest_client::models::{VtxoStateInfo, SendRequest};

use ark_testing::{sat, btc, TestContext};
use ark_testing::constants::{BOARD_CONFIRMATIONS, ROUND_CONFIRMATIONS};

use server_log::RoundFinished;

/// Generate a throwaway Ark address for the given server.
/// The funds sent here will be unrecoverable.
fn throwaway_address(server_pubkey: PublicKey) -> ark::Address {
	let secp = Secp256k1::new();
	let keypair = Keypair::new(&secp, &mut bitcoin::secp256k1::rand::thread_rng());
	let pubkey = keypair.public_key().into();

	let mailbox_id = MailboxIdentifier::from_pubkey(pubkey);
	let blinded_id = mailbox_id.to_blinded(server_pubkey, &keypair);

	ark::Address::builder()
		.testnet(true)
		.server_pubkey(server_pubkey)
		.pubkey_policy(pubkey)
		.delivery(VtxoDelivery::ServerMailbox { blinded_id })
		.into_address()
		.unwrap()
}

/// Starts ten barkd daemon instances, boards sats, lets VTXOs expire, and
/// waits for the daemon's automatic maintenance_refresh to kick in. Verifies
/// that no sats are lost during the refresh.
///
/// This test exercises the real barkd binary as a subprocess, interacting via
/// the REST API. It is designed to trigger the race condition where two
/// concurrent tasks inside barkd (maintenance_refresh and round event
/// processing) both drive the same round participation.
#[tokio::test]
async fn barkd_performs_maintenance_refresh_automatically() {
	let nb_barkds = 10;

	let ctx = TestContext::new("barkd/performs_maintenance_refresh_automatically").await;
	let srv = ctx.new_captaind_with_funds("server", None, btc(10)).await;

	// 1. Start barkd instances with funds
	let mut barkds = Vec::new();
	for i in 0..nb_barkds {
		let barkd = ctx.new_barkd_with_funds(
			&format!("barkd{}", i), &srv, sat(1_000_000),
		).await;
		barkds.push(barkd);
	}

	// 2. Sync onchain wallets and board funds via REST API
	for barkd in &barkds {
		let cfg = barkd.rest_config();
		onchain_api::onchain_sync(&cfg).await.unwrap();
		boards_api::board_all(&cfg).await.unwrap();
	}

	// 3. Confirm boards
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	// 4. Sync each wallet
	for barkd in &barkds {
		wallet_api::sync(&barkd.rest_config()).await.unwrap();
	}

	// 5. Verify each wallet has spendable VTXOs and record the initial balance
	let initial_balance = {
		let cfg = barkds[0].rest_config();
		wallet_api::balance(&cfg).await.unwrap().spendable
	};
	for (i, barkd) in barkds.iter().enumerate() {
		let cfg = barkd.rest_config();
		let vtxos = wallet_api::vtxos(&cfg, None).await.unwrap();
		assert!(!vtxos.is_empty(), "barkd{}: should have VTXOs after board", i);
		let balance = wallet_api::balance(&cfg).await.unwrap();
		assert_eq!(balance.spendable, initial_balance,
			"barkd{}: unexpected initial balance", i);
		info!("barkd{}: {} spendable, {} VTXOs", i, balance.spendable, vtxos.len());
	}

	// 6. Advance blocks past vtxo_lifetime so VTXOs expire
	ctx.generate_blocks(srv.config().vtxo_lifetime as u32).await;

	// 7. Subscribe to RoundFinished on the server so we know when to
	//    generate confirmation blocks
	let mut round_finished = srv.subscribe_log::<RoundFinished>();

	// 8. Wait for daemon maintenance_refresh to kick in (~5s in test config)
	//    All barkds run maintenance_refresh at the daemon slow_interval.
	//    We wait 2x that interval to ensure the tick fires.
	info!("Waiting for maintenance_refresh to trigger on barkd instances...");
	tokio::time::sleep(Duration::from_secs(10)).await;
	srv.trigger_round().await;

	// 9. Wait for the round to finish on the server
	info!("Waiting for round to finish...");
	round_finished.recv().await.unwrap();

	// 10. Confirm the round transaction
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;

	// 11. Sync and verify VTXOs for each barkd
	for (i, barkd) in barkds.iter().enumerate() {
		let cfg = barkd.rest_config();
		wallet_api::sync(&cfg).await.unwrap();

		// Get ALL vtxos (including spent) with all=true
		let all_vtxos = wallet_api::vtxos(&cfg, Some(true)).await.unwrap();

		// Old VTXOs should be spent
		assert!(
			all_vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Spent)),
			"barkd{}: should have spent VTXOs after refresh", i,
		);

		// There should be new spendable VTXOs with expiry in the future
		let spendable: Vec<_> = all_vtxos.iter()
			.filter(|v| matches!(v.state, VtxoStateInfo::Spendable))
			.collect();
		assert!(!spendable.is_empty(), "barkd{}: should have spendable VTXOs after refresh", i);

		// Verify expiry is in the future
		let tip = bitcoin_api::tip(&cfg).await.unwrap();
		let current_height = tip.tip_height;
		for vtxo in &spendable {
			assert!(vtxo.vtxo.expiry_height > current_height,
				"barkd{}: new VTXO expiry {} should be above current height {}",
				i, vtxo.vtxo.expiry_height, current_height,
			);
		}

		// Balance should be preserved
		let balance = wallet_api::balance(&cfg).await.unwrap();
		assert_eq!(balance.spendable, initial_balance,
			"barkd{} lost funds during refresh: expected {}, got {}",
			i, initial_balance, balance.spendable,
		);
	}

	// 12. Verify refreshed VTXOs are spendable by draining all wallets
	//     via OOR sends to a throwaway address
	info!("Verifying refreshed VTXOs are spendable via OOR sends...");
	let server_pubkey = wallet_api::ark_info(&barkds[0].rest_config()).await.unwrap().server_pubkey;
	let drain_dest = throwaway_address(server_pubkey);
	for (i, barkd) in barkds.iter().enumerate() {
		let cfg = barkd.rest_config();
		let balance = wallet_api::balance(&cfg).await.unwrap();
		let send_req = SendRequest {
			destination: drain_dest.to_string(),
			amount_sat: Some(balance.spendable.to_sat()),
			comment: None,
		};
		wallet_api::send(&cfg, send_req).await.unwrap();
		info!("barkd{}: drained {} via OOR send", i, balance.spendable);

		wallet_api::sync(&cfg).await.unwrap();
		let after = wallet_api::balance(&cfg).await.unwrap();
		assert_eq!(after.spendable, bitcoin::Amount::ZERO,
			"barkd{}: balance should be 0 after drain, got {}", i, after.spendable);
	}
}
