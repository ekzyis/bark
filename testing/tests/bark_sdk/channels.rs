//! Channel lifecycle through the production `bark::Wallet` API against a
//! real captaind: the open action end to end (usable after registration
//! and not before), the crash/restart matrix over its parked states,
//! and the client-side refusal surface.

use std::str::FromStr;
use std::sync::Arc;

use bitcoin::Network;

use ark_testing::{btc, sat, TestContext};
use ark_testing::constants::BOARD_CONFIRMATIONS;
use ark_testing::daemon::captaind::Captaind;
use bark::{OpenWalletArgs, WalletSeed};
use bark::lock_manager::memory::MemoryLockManager;
use bark::persist::sqlite::SqliteClient;

/// A captaind with the channels subsystem enabled AND advertised — the
/// production client discovers the node through `ArkInfo`, never a log.
async fn channels_server(ctx: &TestContext, name: &str) -> Arc<Captaind> {
	let channels_port = ark_testing::ports::pick_port();
	ctx.captaind(name)
		.cfg(move |cfg| {
			cfg.channels = server::config::OptionalService::Enabled(server::channels::Config {
				listen_address: format!("127.0.0.1:{}", channels_port).parse().unwrap(),
				advertise_addresses: vec![format!("127.0.0.1:{}", channels_port)],
				..Default::default()
			});
		})
		.funded(btc(10))
		.create()
		.await
}

/// An SDK wallet over a bark datadir with the channel node enabled: the
/// sqlite persister doubles as the channel-node store, and the on-chain
/// wallet funds the exit-fee reserve check.
async fn channels_client(bark: &ark_testing::Bark) -> bark::Wallet {
	let mnemonic = bip39::Mnemonic::from_str(
		&tokio::fs::read_to_string(bark.datadir().join("mnemonic")).await.unwrap().trim(),
	).unwrap();
	let config_str =
		tokio::fs::read_to_string(bark.datadir().join("config.toml")).await.unwrap();
	let config: bark::Config = toml::from_str(&config_str).unwrap();

	let db = Arc::new(SqliteClient::open(bark.datadir().join("db.sqlite")).unwrap());
	let onchain = bark::onchain::OnchainWallet::load_or_create(
		Network::Regtest, mnemonic.to_seed(""), db.clone(),
	).await.unwrap();

	bark::Wallet::open(
		Network::Regtest,
		WalletSeed::new_from_mnemonic(Network::Regtest, &mnemonic),
		config,
		OpenWalletArgs {
			persister: Some(db.clone()),
			channels: Some(db),
			onchain: Some(Arc::new(tokio::sync::RwLock::new(onchain))),
			lock_manager: Some(Box::new(MemoryLockManager::new())),
			// The daemon runs the channel node's driver (event processing);
			// without it no LDK event is ever handled — this is the
			// production shape.
			run_daemon: true,
			..Default::default()
		},
	).await.unwrap()
}

/// "Crash" the wallet: stop its daemon (which stops the node's driver)
/// and drop it, then reopen from disk.
async fn restart(bark: &ark_testing::Bark, wallet: bark::Wallet) -> bark::Wallet {
	// Drain the daemon fully: the node's driver disconnects its peers on
	// the way out, freeing the server side for the reopened wallet's
	// dial (a real crash frees it by killing the process).
	wallet.stop_daemon_wait().await.unwrap();
	drop(wallet);
	channels_client(bark).await
}

/// Boards enough for a channel and returns the ready-to-open wallet.
async fn boarded_wallet(
	ctx: &TestContext, srv: &Captaind, name: String, board: bitcoin::Amount,
) -> (ark_testing::Bark, bark::Wallet) {
	let bark = ctx.bark(name, srv).funded(btc(1)).create().await;
	bark.board(board).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	let wallet = channels_client(&bark).await;
	wallet.maintenance().await.unwrap();
	(bark, wallet)
}

/// Drives every pending channel open until none remains or `deadline`.
async fn drive_open_to_done(wallet: &bark::Wallet, secs: u64) {
	let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(secs);
	loop {
		wallet.sync_pending_channel_opens().await.unwrap();
		if wallet.channel_opens_in_progress().await.unwrap().is_empty() {
			return;
		}
		assert!(
			tokio::time::Instant::now() < deadline,
			"the channel open did not complete in time",
		);
		tokio::time::sleep(std::time::Duration::from_millis(200)).await;
	}
}

#[tokio::test]
async fn open_channel_end_to_end() {
	let ctx = TestContext::new("bark_sdk/open_channel_end_to_end").await;
	let srv = channels_server(&ctx, "server").await;
	let (_bark, wallet) = boarded_wallet(&ctx, &srv, "bark".to_string(), sat(500_000)).await;

	// Discovery rides ArkInfo (never a daemon log).
	let info = wallet.ark_info().await.unwrap().expect("ark info");
	assert!(info.supports_channels);
	assert!(info.channel_node_id.is_some());
	assert!(!info.channel_addresses.is_empty());
	assert!(info.channel_claim_slack.is_some());

	let action_id = wallet.open_channel(sat(400_000)).await.unwrap();
	assert!(action_id.starts_with("channel-open."));
	drive_open_to_done(&wallet, 60).await;

	// The record carries the pinned exit story and reached `ready`.
	let records = wallet.channel_records().unwrap();
	assert_eq!(records.len(), 1);
	let record = &records[0];
	assert_eq!(record.state, bark::channels::persist::ChannelRecordState::Ready);
	assert!(record.confirmation_fed);
	assert_eq!(record.pinned_exit_delta, info.vtxo_exit_delta);
	assert_eq!(record.pinned_max_vtxo_exit_depth, info.max_vtxo_exit_depth);
	assert!(!record.bridge_signature.is_empty());
	let (_scid_height, scid_tx_index) = record.scid.expect("allocated synthetic position");
	assert!(scid_tx_index >= 2_500, "the synthetic position stays above LDK's alias band");

	// Usable at the BOLT layer, and the change came back as a VTXO.
	assert!(wallet.channel_is_usable(&record.channel_id).unwrap());
	let spendable: bitcoin::Amount = wallet.spendable_vtxos().await.unwrap()
		.iter().map(|v| v.vtxo.amount()).sum();
	assert_eq!(spendable, sat(100_000));

	// The channel-funding VTXO never surfaces as wallet balance.
	assert!(wallet.spendable_vtxos().await.unwrap().iter()
		.all(|v| !matches!(v.vtxo.policy(), ark::VtxoPolicy::ChannelFunding(..))));

	// The movement history: one successful channel-open movement whose
	// balance delta is the channel amount (change came back).
	let movements = wallet.history().await.unwrap();
	let open_movement = movements.iter()
		.find(|m| m.subsystem.name == "bark.channel")
		.expect("a channel movement");
	assert_eq!(open_movement.subsystem.kind, "open");
	assert_eq!(open_movement.status, bark::movement::MovementStatus::Successful);
	assert_eq!(open_movement.intended_balance.to_sat(), -400_000);

	// A restart reloads the node with its monitors, the record stays
	// ready, and usability returns once the daemon re-dials the peer.
	let wallet = restart(&_bark, wallet).await;
	let records = wallet.channel_records().unwrap();
	assert_eq!(records[0].state, bark::channels::persist::ChannelRecordState::Ready);
	await_usable(&wallet, &records[0].channel_id, 30).await;
}

#[tokio::test]
async fn open_channel_restart_matrix() {
	let ctx = TestContext::new("bark_sdk/open_channel_restart_matrix").await;
	let srv = channels_server(&ctx, "server").await;
	let (bark, wallet) = boarded_wallet(&ctx, &srv, "bark".to_string(), sat(500_000)).await;

	// State boundaries to restart at: the action's PARK states (the
	// cosign/register chain runs as one uninterruptible drive, so only
	// these are observable between drives). "Done" restarts once more
	// after completion, covering the post-Done reconcile path.
	let boundaries = ["Funding", "Feeding", "Done"];
	wallet.open_channel(sat(400_000)).await.unwrap();

	let mut wallet = wallet;
	for boundary in boundaries {
		// Drive until the checkpoint reaches (or passes) the boundary,
		// then "crash": drop the wallet mid-flight and reopen.
		let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
		loop {
			let pending = wallet.channel_opens_in_progress().await.unwrap();
			let Some(open) = pending.first() else {
				break; // done — reached (or passed) every later boundary
			};
			if open.progress_name() == boundary {
				break;
			}
			wallet.sync_pending_channel_opens().await.unwrap();
			assert!(
				tokio::time::Instant::now() < deadline,
				"the open never reached the {} boundary", boundary,
			);
			tokio::time::sleep(std::time::Duration::from_millis(100)).await;
		}
		// The gate property where it is observable: any record not yet
		// ready must not be usable at the BOLT layer.
		for record in wallet.channel_records().unwrap() {
			if record.state != bark::channels::persist::ChannelRecordState::Ready {
				assert!(
					!wallet.channel_is_usable(&record.channel_id).unwrap(),
					"no channel may be usable before readiness releases it",
				);
			}
		}
		wallet = restart(&bark, wallet).await;
	}

	// After the final restart the re-driven action completes.
	drive_open_to_done(&wallet, 60).await;
	let records = wallet.channel_records().unwrap();
	assert_eq!(records.len(), 1, "exactly one channel from all those restarts");
	assert_eq!(records[0].state, bark::channels::persist::ChannelRecordState::Ready);
	// Usability additionally needs the re-dialed peer transport, which
	// the daemon re-establishes on its sync cadence.
	await_usable(&wallet, &records[0].channel_id, 30).await;
}

/// Polls until the channel is usable at the BOLT layer (readiness plus a
/// live peer transport, which the daemon re-establishes asynchronously).
async fn await_usable(wallet: &bark::Wallet, channel_id: &str, secs: u64) {
	let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(secs);
	while !wallet.channel_is_usable(channel_id).unwrap() {
		assert!(
			tokio::time::Instant::now() < deadline,
			"the channel never became usable",
		);
		tokio::time::sleep(std::time::Duration::from_millis(200)).await;
	}
}

#[tokio::test]
async fn open_channel_refusals() {
	let ctx = TestContext::new("bark_sdk/open_channel_refusals").await;

	// A server WITHOUT channels: refused at discovery, no RPC fired.
	let plain = ctx.captaind("plain").funded(btc(1)).create().await;
	let (_bark1, wallet1) = boarded_wallet(&ctx, &plain, "bark1".to_string(), sat(300_000)).await;
	let err = wallet1.open_channel(sat(200_000)).await.unwrap_err().to_string();
	assert!(err.contains("does not support channels"), "got: {}", err);

	let srv = channels_server(&ctx, "server").await;
	let (_bark2, wallet2) = boarded_wallet(&ctx, &srv, "bark2".to_string(), sat(300_000)).await;

	// No single VTXO covers the amount.
	let err = wallet2.open_channel(sat(600_000)).await.unwrap_err().to_string();
	assert!(err.contains("refresh or"), "got: {}", err);

	// Dust change.
	let err = wallet2.open_channel(sat(300_000) - bitcoin::Amount::from_sat(50))
		.await.unwrap_err().to_string();
	assert!(err.contains("dust change"), "got: {}", err);

	// All client-side: no open ever reached the server.
	assert!(wallet2.channel_opens_in_progress().await.unwrap().is_empty());
	assert!(wallet2.channel_records().unwrap().is_empty());
}
