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

/// Opens a ready channel and returns (bark, wallet, channel id hex).
async fn open_ready_channel(
	ctx: &TestContext, srv: &Arc<Captaind>,
) -> (ark_testing::Bark, bark::Wallet, String) {
	let (bark, wallet) = boarded_wallet(ctx, srv, "bark".to_string(), sat(500_000)).await;
	wallet.open_channel(sat(400_000)).await.unwrap();
	drive_open_to_done(&wallet, 60).await;
	let records = wallet.channel_records().unwrap();
	assert_eq!(records[0].state, bark::channels::persist::ChannelRecordState::Ready);
	let channel_id = records[0].channel_id.clone();
	(bark, wallet, channel_id)
}

/// Drives exits + blocks until the exit entry for `vtxo` reaches a state
/// matching `predicate` (or the deadline passes).
async fn drive_exit_until(
	ctx: &TestContext, wallet: &bark::Wallet, vtxo: ark::VtxoId,
	what: &str, secs: u64, predicate: impl Fn(&bark::exit::ExitState) -> bool,
) {
	let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(secs);
	loop {
		ctx.generate_blocks(1).await;
		wallet.sync_onchain().await.unwrap();
		if let Err(e) = wallet.exit_mgr().progress_exits_with_cpfp(wallet, None).await {
			// Transient underfunding/broadcast retries are the loop's job.
			log::warn!("progressing exits: {:#}", e);
		}
		let entry = wallet.exit_entry(&vtxo).await.unwrap();
		if let Some(entry) = &entry {
			if predicate(&entry.state) {
				return;
			}
		}
		assert!(
			tokio::time::Instant::now() < deadline,
			"the exit never reached {} (currently {:?})",
			what, entry.map(|e| e.state.kind()),
		);
		tokio::time::sleep(std::time::Duration::from_millis(200)).await;
	}
}

#[tokio::test]
async fn channel_unilateral_exit_end_to_end() {
	let ctx = TestContext::new("bark_sdk/channel_unilateral_exit_end_to_end").await;
	let srv = channels_server(&ctx, "server").await;
	let (_bark, wallet, channel_id) = open_ready_channel(&ctx, &srv).await;
	let record = wallet.channel_records().unwrap().remove(0);
	let backing = record.backing_vtxo_id;

	// Initiate; the record flips to exiting atomically with the entry.
	wallet.start_channel_exit(&channel_id).await.unwrap();
	let record = wallet.channel_records().unwrap().remove(0);
	assert_eq!(record.state, bark::channels::persist::ChannelRecordState::Exiting);
	// A retry reuses the existing exit rather than resurrecting anything.
	wallet.start_channel_exit(&channel_id).await.unwrap();

	// Genesis chain confirms, the delta runs, the bridge lands (the
	// server's parent-exit watch answers the unroll server-side).
	drive_exit_until(&ctx, &wallet, backing, "the bridge state", 120, |state| {
		matches!(state,
			bark::exit::ExitState::ChannelBridge(_)
			| bark::exit::ExitState::ChannelCommitment(_)
			| bark::exit::ExitState::ChannelSwept(_)
			| bark::exit::ExitState::ChannelClaimed(_),
		)
	}).await;

	// The commitment state: force-close, commitment confirmation, the
	// to_local sweep after its delay.
	drive_exit_until(&ctx, &wallet, backing, "the recovering terminal", 400, |state| {
		matches!(state,
			bark::exit::ExitState::ChannelSwept(_)
			| bark::exit::ExitState::ChannelClaimed(_),
		)
	}).await;

	// Finality depth turns the recovering terminal into the true one;
	// the record closes and the movement finishes.
	drive_exit_until(&ctx, &wallet, backing, "the exit terminal", 400, |state| {
		matches!(state, bark::exit::ExitState::ChannelClaimed(_))
	}).await;
	let record = wallet.channel_records().unwrap().remove(0);
	assert_eq!(record.state, bark::channels::persist::ChannelRecordState::Closed);
	let movements = wallet.history().await.unwrap();
	let exit_movement = movements.iter()
		.find(|m| m.subsystem.name == "bark.channel" && m.subsystem.kind == "exit")
		.expect("an exit movement");
	assert_eq!(exit_movement.status, bark::movement::MovementStatus::Successful);
}

#[tokio::test]
async fn channel_deadline_triggers_exit() {
	let ctx = TestContext::new("bark_sdk/channel_deadline_triggers_exit").await;
	let srv = channels_server(&ctx, "server").await;
	let (_bark, wallet, channel_id) = open_ready_channel(&ctx, &srv).await;
	let record = wallet.channel_records().unwrap().remove(0);

	// Advance the chain to inside the deadline window (floor + the
	// wallet's expiry lead), then let the maintenance trigger fire.
	let floor = record.pinned_max_vtxo_exit_depth as u32
		+ record.pinned_exit_delta as u32
		+ record.pinned_claim_slack as u32;
	let lead = wallet.config().vtxo_refresh_expiry_threshold;
	let tip = ctx.bitcoind().get_block_count().await as u32;
	let target = record.expiry_height.saturating_sub(floor + lead);
	assert!(target > tip, "the channel must start outside its deadline window");
	ctx.generate_blocks(target - tip).await;

	wallet.maintain_channel_deadlines().await.unwrap();
	let record = wallet.channel_records().unwrap().remove(0);
	assert_eq!(
		record.state, bark::channels::persist::ChannelRecordState::Exiting,
		"the deadline must start the exit",
	);
}

#[tokio::test]
async fn channel_exit_recovers_from_commitment_reorg() {
	let ctx = TestContext::new("bark_sdk/channel_exit_recovers_from_commitment_reorg").await;
	let srv = channels_server(&ctx, "server").await;
	let (_bark, wallet, channel_id) = open_ready_channel(&ctx, &srv).await;
	let record = wallet.channel_records().unwrap().remove(0);
	let backing = record.backing_vtxo_id;
	let _ = channel_id;

	wallet.start_channel_exit(&record.channel_id).await.unwrap();

	// Reach a CONFIRMED commitment — the only stably-catchable phase.
	drive_exit_until(&ctx, &wallet, backing, "a confirmed commitment", 400, |state| {
		matches!(state,
			bark::exit::ExitState::ChannelCommitment(
				bark::exit::ExitChannelCommitmentState { confirmed: Some(_), .. },
			)
			| bark::exit::ExitState::ChannelSwept(_),
		)
	}).await;
	let entry = wallet.exit_entry(&backing).await.unwrap().unwrap();
	let confirmed = match &entry.state {
		bark::exit::ExitState::ChannelCommitment(s) => s.confirmed.unwrap(),
		bark::exit::ExitState::ChannelSwept(s) => s.commitment_confirmed,
		other => panic!("unexpected state {:?}", other.kind()),
	};

	// Orphan the commitment's block specifically; mine a longer branch.
	use bitcoin_ext::rpc::RpcApi;
	let rpc = ctx.bitcoind().sync_client();
	rpc.invalidate_block(&confirmed.hash).unwrap();
	ctx.generate_blocks(3).await;

	// Recovery is hash-bound and from the row alone: the exit demotes,
	// re-confirms on the new branch, and completes.
	drive_exit_until(&ctx, &wallet, backing, "recovery to a new block", 400, |state| {
		match state {
			bark::exit::ExitState::ChannelCommitment(s) => {
				s.confirmed.map(|b| b.hash != confirmed.hash).unwrap_or(false)
			},
			bark::exit::ExitState::ChannelSwept(s) => {
				s.commitment_confirmed.hash != confirmed.hash
			},
			bark::exit::ExitState::ChannelClaimed(_) => true,
			_ => false,
		}
	}).await;
	drive_exit_until(&ctx, &wallet, backing, "the exit terminal", 400, |state| {
		matches!(state, bark::exit::ExitState::ChannelClaimed(_))
	}).await;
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

#[tokio::test]
async fn channel_exit_cancel_pre_broadcast() {
	let ctx = TestContext::new("bark_sdk/channel_exit_cancel_pre_broadcast").await;
	let srv = channels_server(&ctx, "server").await;
	let (_bark, wallet, channel_id) = open_ready_channel(&ctx, &srv).await;
	let record = wallet.channel_records().unwrap().remove(0);
	let backing = record.backing_vtxo_id;

	// Initiate, then cancel before anything channel-committing is
	// broadcast: the compound inverse removes the entry, cancels the
	// movement, and restores the record — the channel is open again.
	wallet.start_channel_exit(&channel_id).await.unwrap();
	wallet.cancel_channel_exit(&channel_id).await.unwrap();
	// A repeat cancel is an idempotent no-op.
	wallet.cancel_channel_exit(&channel_id).await.unwrap();

	let record = wallet.channel_records().unwrap().remove(0);
	assert_eq!(record.state, bark::channels::persist::ChannelRecordState::Ready);
	assert!(wallet.exit_entry(&backing).await.unwrap().is_none(),
		"the exit entry must be gone after cancel");
	// Nothing was force-closed and the record is released again, so the
	// channel returns to usable (the daemon re-establishes transport).
	await_usable(&wallet, &channel_id, 30).await;
	let movements = wallet.history().await.unwrap();
	assert!(
		movements.iter().any(|m| m.subsystem.name == "bark.channel"
			&& m.subsystem.kind == "exit"
			&& m.status == bark::movement::MovementStatus::Canceled),
		"the canceled exit movement must be recorded",
	);

	// Re-initiate and drive until the bridge is committed: from there
	// cancel is refused (no un-broadcast exists).
	wallet.start_channel_exit(&channel_id).await.unwrap();
	drive_exit_until(&ctx, &wallet, backing, "the bridge state", 120, |state| {
		matches!(state,
			bark::exit::ExitState::ChannelBridge(_)
			| bark::exit::ExitState::ChannelCommitment(_)
			| bark::exit::ExitState::ChannelSwept(_)
			| bark::exit::ExitState::ChannelClaimed(_),
		)
	}).await;
	assert!(
		wallet.cancel_channel_exit(&channel_id).await.is_err(),
		"cancel must be refused once the exit reached the bridge",
	);
}

#[tokio::test]
async fn mixed_exits_and_second_channel_stays_open() {
	let ctx = TestContext::new("bark_sdk/mixed_exits_and_second_channel_stays_open").await;
	let srv = channels_server(&ctx, "server").await;
	let (_bark, wallet) = boarded_wallet(&ctx, &srv, "bark".to_string(), sat(1_100_000)).await;

	// Two channels from one board — each open carves its change; the
	// remaining change VTXO is the generic exit's input below.
	wallet.open_channel(sat(400_000)).await.unwrap();
	drive_open_to_done(&wallet, 60).await;
	wallet.open_channel(sat(400_000)).await.unwrap();
	drive_open_to_done(&wallet, 60).await;
	let records = wallet.channel_records().unwrap();
	assert_eq!(records.len(), 2, "two channels from one board");
	for record in &records {
		await_usable(&wallet, &record.channel_id, 30).await;
	}
	let exit_rec = records[0].clone();
	let keep_rec = records[1].clone();

	// One channel exit and one generic VTXO exit progress concurrently
	// through the same machine.
	wallet.start_channel_exit(&exit_rec.channel_id).await.unwrap();
	let spare = wallet.vtxos().await.unwrap().into_iter()
		.filter(|v| matches!(v.state.kind(), bark::vtxo::VtxoStateKind::Spendable))
		.min_by_key(|v| v.vtxo.amount())
		.expect("a spendable non-channel VTXO must remain");
	let spare_id = spare.vtxo.id();
	wallet.exit_mgr().start_exit_for_vtxos(&[spare.vtxo.clone()]).await.unwrap();

	// Drive both to their terminals in one loop; the channel exit's
	// CSV + finality horizon dominates the wall clock. The generic exit
	// is CLAIMED once its unrolled output is drained on-chain — the
	// Claimable state only watches, so the loop drains it when it
	// becomes claimable (the same shape the CLI's claim command uses).
	let mut drained = false;
	let mut last_usable = tokio::time::Instant::now();
	let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(1200);
	loop {
		ctx.generate_blocks(1).await;
		wallet.sync_onchain().await.unwrap();
		if let Err(e) = wallet.exit_mgr().progress_exits_with_cpfp(&wallet, None).await {
			log::warn!("progressing exits: {:#}", e);
		}
		if !drained {
			let claimable = wallet.exit_mgr().list_claimable().await;
			if let Some(exit_vtxo) =
				claimable.into_iter().find(|e| e.id() == spare_id)
			{
				use bitcoin_ext::rpc::RpcApi;
				let address = ctx.bitcoind().sync_client()
					.get_new_address(None, None).unwrap().assume_checked();
				let fee_rate = wallet.chain().fee_rates().await.regular;
				let psbt = wallet.exit_mgr()
					.drain_exits(&[exit_vtxo], &wallet, address, Some(fee_rate))
					.await.unwrap();
				let tx = psbt.extract_tx().unwrap();
				wallet.chain().broadcast_tx(&tx).await.unwrap();
				drained = true;
			}
		}
		// The second channel's guarantees are CONTINUOUS, not final-only:
		// its record must never leave Ready (a hard, flap-free property),
		// and usability may only gap as long as a transport re-dial (the
		// daemon re-establishes the shared peer connection on its own
		// cadence after the exiting channel's force-close error).
		let kept_now = wallet.channel_records().unwrap().into_iter()
			.find(|r| r.channel_id == keep_rec.channel_id).unwrap();
		assert_eq!(
			kept_now.state, bark::channels::persist::ChannelRecordState::Ready,
			"the second channel's record must stay Ready throughout",
		);
		if wallet.channel_is_usable(&keep_rec.channel_id).unwrap() {
			last_usable = tokio::time::Instant::now();
		}
		assert!(
			last_usable.elapsed() < std::time::Duration::from_secs(120),
			"the second channel must not stay unusable past a transport re-dial",
		);
		let channel_done = matches!(
			wallet.exit_entry(&exit_rec.backing_vtxo_id).await.unwrap()
				.map(|e| e.state),
			Some(bark::exit::ExitState::ChannelClaimed(_)),
		);
		let generic_done = matches!(
			wallet.exit_entry(&spare_id).await.unwrap().map(|e| e.state),
			Some(bark::exit::ExitState::Claimed(_)),
		);
		if channel_done && generic_done {
			break;
		}
		assert!(
			tokio::time::Instant::now() < deadline,
			"both exits must reach terminal (channel {}, generic {}, drained {})",
			channel_done, generic_done, drained,
		);
		tokio::time::sleep(std::time::Duration::from_millis(200)).await;
	}

	// The exited channel closed; the second channel is untouched.
	let records = wallet.channel_records().unwrap();
	let exited = records.iter().find(|r| r.channel_id == exit_rec.channel_id).unwrap();
	assert_eq!(exited.state, bark::channels::persist::ChannelRecordState::Closed);
	let kept = records.iter().find(|r| r.channel_id == keep_rec.channel_id).unwrap();
	assert_eq!(kept.state, bark::channels::persist::ChannelRecordState::Ready);
	assert!(wallet.channel_is_usable(&kept.channel_id).unwrap(),
		"the untouched channel must stay usable");
}

#[tokio::test]
async fn channel_expiry_race_server_claims() {
	let ctx = TestContext::new("bark_sdk/channel_expiry_race_server_claims").await;
	let srv = channels_server(&ctx, "server").await;
	let (bark, wallet, channel_id) = open_ready_channel(&ctx, &srv).await;
	let record = wallet.channel_records().unwrap().remove(0);
	let backing = record.backing_vtxo_id;
	let anchor = {
		use ark::encode::ProtocolEncoding;
		let vtxo = <ark::Vtxo<ark::vtxo::Full>>::deserialize(&record.backing_vtxo).unwrap();
		vtxo.chain_anchor()
	};

	// The client goes dark: no daemon, no deadline maintenance, no exit.
	wallet.stop_daemon_wait().await.unwrap();
	drop(wallet);

	// Mine past expiry; the server's watchman forecloses the expired
	// tree — its only unilateral recourse — spending the chain anchor.
	{
		use bitcoin_ext::rpc::RpcApi;
		let rpc = ctx.bitcoind().sync_client();
		let tip = ctx.bitcoind().get_block_count().await as u32;
		if record.expiry_height + 1 > tip {
			ctx.generate_blocks(record.expiry_height + 1 - tip).await;
		}
		let sweep_deadline =
			tokio::time::Instant::now() + std::time::Duration::from_secs(180);
		loop {
			let unspent = rpc.get_tx_out(&anchor.txid, anchor.vout, Some(false)).unwrap();
			if unspent.is_none() {
				break; // foreclosed and confirmed
			}
			assert!(
				tokio::time::Instant::now() < sweep_deadline,
				"the server must claim the expired tree",
			);
			ctx.generate_blocks(1).await;
			tokio::time::sleep(std::time::Duration::from_millis(500)).await;
		}
	}

	// The client comes back late and tries to exit anyway: it lost the
	// race by design. The exit must never fabricate a terminal — no
	// ChannelSwept/ChannelClaimed, the record stays exiting — because
	// nothing it broadcasts can confirm over the server's claim.
	let wallet = channels_client(&bark).await;
	wallet.start_channel_exit(&channel_id).await.unwrap();
	let forbidden = |state: &bark::exit::ExitState| matches!(state,
		bark::exit::ExitState::ChannelSwept(_)
		| bark::exit::ExitState::ChannelClaimed(_),
	);
	for _ in 0..30 {
		ctx.generate_blocks(1).await;
		wallet.sync_onchain().await.unwrap();
		// Progress errors are EXPECTED here (nothing the exit broadcasts
		// can confirm over the server's claim); the properties below are
		// asserted every tick regardless.
		if let Err(e) = wallet.exit_mgr().progress_exits_with_cpfp(&wallet, None).await {
			log::warn!("progressing the lost exit (expected to struggle): {:#}", e);
		}
		let entry =
			wallet.exit_entry(&backing).await.unwrap().expect("the exit entry exists");
		assert!(
			!forbidden(&entry.state),
			"a lost expiry race must never produce a claimed terminal 			(state: {:?})",
			entry.state.kind(),
		);
		tokio::time::sleep(std::time::Duration::from_millis(200)).await;
	}
	// The per-tick checks above sample the LIVE state; the persisted
	// history is append-only, so scanning it also rules out any
	// transient forbidden state between samples (ChannelSwept demotes on
	// reorg — a moment of it would linger here).
	let entry = wallet.exit_entry(&backing).await.unwrap().expect("the exit entry exists");
	assert!(
		!entry.history.iter().any(&forbidden) && !forbidden(&entry.state),
		"no forbidden state may ever have been recorded",
	);
	// And the absence must not be vacuous: the exit ENGAGED (progressed
	// beyond Start) and still never fabricated a terminal.
	assert!(
		!matches!(entry.state, bark::exit::ExitState::Start(_)),
		"the exit must have engaged (progressed beyond Start), not sat idle",
	);
	let record = wallet.channel_records().unwrap().remove(0);
	assert_eq!(
		record.state, bark::channels::persist::ChannelRecordState::Exiting,
		"the record must stay exiting, never falsely closed",
	);
}
