//! The open-by-upgrade admission: the server half of the open-time checks,
//! driven over the public cosign endpoint against a running captaind.
//!
//! The channel rows are seeded through the same database methods the
//! server's own open state machine runs (the LDK-side establishment that
//! normally writes them has its own tests); everything from the cosign
//! request onward — the twelve admission checks, the bridge
//! reconstruction, the partial the client must be able to verify, the
//! atomic cosigned transition with its watch duty — is the production
//! path end to end.

use bitcoin::hashes::hex::DisplayHex;
use bitcoin::hashes::Hash;
use bitcoin::secp256k1::Keypair;

use lightning::chain::Confirm;

use ark::arkoor::package::{ArkoorPackageBuilder, ArkoorPackageCosignRequest};
use ark::arkoor::{ArkoorDestination, BridgeCosignRequest, ChannelAuthorization};
use ark::{musig, Vtxo, VtxoPolicy, SECP};
use ark::vtxo::Full;
use server_rpc::protos;
use server::database::Db;

use ark_testing::constants::BOARD_CONFIRMATIONS;
use ark_testing::{btc, sat, Captaind, TestContext};

/// The channels test daemon: subsystem enabled on an ephemeral port, and a
/// small exit-depth bound so the split-headroom refusal is constructible
/// with shallow VTXOs (budget = 4 - 2: a pass-through upgrade lands at
/// depth 2, a checkpointed one at 3).
async fn channels_captaind(ctx: &TestContext) -> std::sync::Arc<Captaind> {
	ctx.captaind("server")
		.cfg(|cfg| {
			cfg.rpc.public_address = "127.0.0.1:0".parse().unwrap();
			cfg.max_vtxo_exit_depth = 4;
			cfg.channels = server::config::OptionalService::Enabled(server::channels::Config {
				listen_address: "127.0.0.1:0".parse().unwrap(),
				..Default::default()
			});
		})
		.funded(btc(10))
		.create()
		.await
}

struct UpgradeSetup {
	vtxo: Vtxo<Full>,
	vtxo_keypair: Keypair,
	channel_id: [u8; 32],
	channel_id_hex: String,
	funding_keypair_1: Keypair,
	funding_keypair_2: Keypair,
}

/// Builds the client's upgrade cosign request for `setup` (nonces
/// generated, bridge fields attached) and mirrors the reconstruction to
/// derive the channel VTXO.
fn plan_upgrade(
	setup: &UpgradeSetup, use_checkpoint: bool, bridge_nonce: musig::PublicNonce,
) -> (ArkoorPackageCosignRequest<Vtxo<Full>>, Vtxo<Full>) {
	let dest = ArkoorDestination {
		total_amount: setup.vtxo.amount(),
		policy: VtxoPolicy::new_channel_funding(setup.vtxo_keypair.public_key()),
	};
	let builder = if use_checkpoint {
		ArkoorPackageBuilder::new_with_checkpoints(
			[setup.vtxo.clone()], vec![dest], ChannelAuthorization::UpgradeOutput,
		).unwrap()
	} else {
		ArkoorPackageBuilder::new_without_checkpoints(
			[setup.vtxo.clone()], vec![dest], ChannelAuthorization::UpgradeOutput,
		).unwrap()
	};
	let channel_vtxo = builder.build_unsigned_vtxos()
		.find(|v| matches!(v.policy(), VtxoPolicy::ChannelFunding(..)))
		.expect("one channel destination");
	let mut request =
		builder.generate_user_nonces(&[setup.vtxo_keypair]).unwrap().cosign_request();
	request.requests[0].bridge = Some(BridgeCosignRequest {
		channel_id: setup.channel_id,
		pub_nonce: bridge_nonce,
	});
	(request, channel_vtxo)
}

/// Polls the daemon's block cursor until it has indexed `target_height`.
async fn await_daemon_height(db: &Db, target_height: i64) {
	let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
	loop {
		let indexed: i64 = db.read(async |t| {
			let row = t.query_one(
				"SELECT COALESCE(MAX(height), 0) FROM captaind_block", &[],
			).await?;
			Ok(row.get(0))
		}).await.expect("cursor query");
		if indexed >= target_height {
			return;
		}
		if std::time::Instant::now() > deadline {
			panic!("captaind never indexed height {}", target_height);
		}
		tokio::time::sleep(std::time::Duration::from_millis(200)).await;
	}
}

/// Seeds an `awaiting_upgrade` row whose funding outpoint binds to the
/// bridge over `channel_vtxo`, through the same database methods the open
/// state machine runs.
async fn seed_awaiting_upgrade(
	db: &Db, setup: &UpgradeSetup, channel_vtxo: &Vtxo<Full>,
	funding_satoshis: i64,
) {
	let redeem = lightning::ln::chan_utils::make_funding_redeemscript(
		&setup.funding_keypair_1.public_key(),
		&setup.funding_keypair_2.public_key(),
	);
	let bridge = ark::channel::bridge_tx(
		channel_vtxo.point(),
		channel_vtxo.amount(),
		setup.funding_keypair_1.public_key(),
		setup.funding_keypair_2.public_key(),
		channel_vtxo.exit_delta(),
	);
	let temp_hex = [0x42u8; 32].as_hex().to_string();
	let counterparty = setup.funding_keypair_1.public_key().to_string();
	let chan_hex = setup.channel_id_hex.clone();
	let redeem_hex = redeem.as_bytes().as_hex().to_string();
	let bridge_txid = bridge.compute_txid().to_string();
	db.write(async |t| {
		// A fresh temp key per seed: reuse the channel id bytes.
		let temp = format!("{}{}", temp_hex, chan_hex);
		let admitted = t.admit_channel_opening(&temp, &counterparty, funding_satoshis, 4, 64).await?;
		anyhow::ensure!(
			admitted == server::database::channels::ChannelOpeningAdmission::Inserted,
			"seed insert",
		);
		let promoted = t.promote_channel_to_awaiting_upgrade(
			&temp, &chan_hex, &redeem_hex, &bridge_txid, 0, "1020",
		).await?;
		anyhow::ensure!(
			promoted == server::database::channels::ChannelPromotion::Promoted,
			"seed promotion",
		);
		Ok(())
	}).await.expect("seeded");
}

#[tokio::test]
async fn open_by_upgrade_admission() {
	let ctx = TestContext::new("server/open_by_upgrade_admission").await;
	let srv = channels_captaind(&ctx).await;
	let db = Db::connect_pool_only(&srv.config().postgres.clone()).await.expect("db");
	let mut rpc = srv.get_public_rpc().await;

	let bark = ctx.bark("bark".to_string(), &srv).funded(sat(3_000_000)).create().await;
	bark.board(sat(500_000)).await;
	bark.board(sat(400_000)).await;
	bark.board(sat(300_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	let bark_client = bark.client().await;
	bark_client.maintenance().await.unwrap();

	let mut vtxos = bark_client.vtxos().await.unwrap().into_iter();
	let mut next_setup = || {
		let bare = vtxos.next().expect("a vtxo").vtxo;
		let channel_id: [u8; 32] = *bitcoin::hashes::sha256::Hash::hash(
			bare.id().to_string().as_bytes(),
		).as_byte_array();
		(bare, channel_id)
	};

	// ------------------------------------------------------------------
	// Refusal: a bridge naming a channel this server is not opening.
	// ------------------------------------------------------------------
	let (bare, channel_id) = next_setup();
	let vtxo_keypair = bark_client.pubkey_keypair(&bare.user_pubkey()).await.unwrap().unwrap().1;
	let setup = UpgradeSetup {
		vtxo: bark_client.get_full_vtxo(bare.id()).await.unwrap(),
		vtxo_keypair,
		channel_id,
		channel_id_hex: channel_id.as_hex().to_string(),
		funding_keypair_1: Keypair::new(&SECP, &mut bitcoin::secp256k1::rand::thread_rng()),
		funding_keypair_2: Keypair::new(&SECP, &mut bitcoin::secp256k1::rand::thread_rng()),
	};

	let (_sn0, pn0) = musig::nonce_pair(&setup.vtxo_keypair);
	let (request, channel_vtxo) = plan_upgrade(&setup, false, pn0);
	let err = rpc.request_arkoor_cosign(protos::ArkoorPackageCosignRequest::from(request.clone()))
		.await.unwrap_err();
	assert!(err.message().contains("no channel this server is opening"), "err: {err}");

	// ------------------------------------------------------------------
	// Refusal: amount != the negotiated funding amount.
	// ------------------------------------------------------------------
	seed_awaiting_upgrade(&db, &setup, &channel_vtxo, channel_vtxo.amount().to_sat() as i64 - 1)
		.await;
	let err = rpc.request_arkoor_cosign(protos::ArkoorPackageCosignRequest::from(request.clone()))
		.await.unwrap_err();
	assert!(err.message().contains("negotiated funding amount"), "err: {err}");

	// Fix the row to the true amount for the cases below.
	db.write(async |t| {
		t.execute(
			"UPDATE channel_state SET funding_satoshis = $2 WHERE channel_id = $1",
			&[&setup.channel_id_hex, &(channel_vtxo.amount().to_sat() as i64)],
		).await?;
		Ok(())
	}).await.unwrap();

	// ------------------------------------------------------------------
	// Refusal: a checkpointed upgrade would land past the split headroom
	// (depth 3 > 4 - 2).
	// ------------------------------------------------------------------
	let (_n, chk_nonce) = musig::nonce_pair(&setup.vtxo_keypair);
	let (chk_request, _chk_vtxo) = plan_upgrade(&setup, true, chk_nonce);
	let err = rpc.request_arkoor_cosign(protos::ArkoorPackageCosignRequest::from(chk_request))
		.await.unwrap_err();
	assert!(err.message().contains("split headroom"), "err: {err}");

	// ------------------------------------------------------------------
	// The happy path: pass-through upgrade, bridge partial the client can
	// finish, the atomic cosigned transition, the unarmed watch duty.
	// ------------------------------------------------------------------
	let (sec_nonce, pub_nonce) = musig::nonce_pair(&setup.vtxo_keypair);
	let (request, _) = plan_upgrade(&setup, false, pub_nonce);
	let response = rpc
		.request_arkoor_cosign(protos::ArkoorPackageCosignRequest::from(request.clone()))
		.await.expect("admitted").into_inner();
	let response = ark::arkoor::package::ArkoorPackageCosignResponse::try_from(response)
		.expect("decodable response");
	let bridge_response = response.responses[0].bridge.clone()
		.expect("the response carries the bridge cosign");

	// The client's half: verify + aggregate the bridge signature.
	let server_pubkey = {
		let info = srv.ark_info().await;
		info.server_pubkey
	};
	let bridge = ark::channel::bridge_tx(
		channel_vtxo.point(),
		channel_vtxo.amount(),
		setup.funding_keypair_1.public_key(),
		setup.funding_keypair_2.public_key(),
		channel_vtxo.exit_delta(),
	);
	let sighash = ark::channel::bridge_sighash(&bridge, bitcoin::TxOut {
		value: channel_vtxo.amount(),
		script_pubkey: channel_vtxo.output_script_pubkey(),
	});
	ark::channel::finish_bridge_cosign(
		&setup.vtxo_keypair,
		sec_nonce,
		&pub_nonce,
		server_pubkey,
		&bridge_response.pub_nonce,
		&bridge_response.partial_sig,
		channel_vtxo.output_taproot().tap_tweak(),
		sighash,
	).expect("the server's bridge partial must verify and aggregate");

	// The durable transition: cosigned, pinned, backed, watch on record.
	let row = db.read(async |t| t.get_channel_state(&setup.channel_id_hex).await)
		.await.unwrap().expect("row");
	assert_eq!(row.open_state, "cosigned");
	assert_eq!(row.pinned_exit_delta, Some(setup.vtxo.exit_delta() as i32));
	assert_eq!(row.pinned_max_vtxo_exit_depth, Some(4));
	assert_eq!(row.backing_vtxo.as_deref(), Some(channel_vtxo.id().to_string().as_str()));
	let (armed, responses): (Option<chrono::DateTime<chrono::Utc>>, Vec<String>) =
		db.read(async |t| {
			let row = t.query_one(
				"SELECT armed_at, response_txids FROM channel_parent_watch \
				 WHERE channel_id = $1",
				&[&setup.channel_id_hex],
			).await?;
			Ok((row.get(0), row.get(1)))
		}).await.unwrap();
	assert!(armed.is_none(), "the watch arms at registration, not at cosign");
	assert_eq!(
		responses, vec![channel_vtxo.point().txid.to_string()],
		"the watch's response is exactly the transfer spending the input",
	);

	// ------------------------------------------------------------------
	// A byte-identical duplicate (the SAME request, client nonces and
	// all): admitted, and the bridge partial comes back under a FRESH
	// server nonce — never a replayed one.
	// ------------------------------------------------------------------
	let dup = rpc.request_arkoor_cosign(protos::ArkoorPackageCosignRequest::from(request.clone()))
		.await.expect("byte-identical retry admitted").into_inner();
	let dup = ark::arkoor::package::ArkoorPackageCosignResponse::try_from(dup).unwrap();
	let dup_bridge = dup.responses[0].bridge.clone().expect("bridge cosign on the retry");
	assert_ne!(
		dup_bridge.pub_nonce.serialize(), bridge_response.pub_nonce.serialize(),
		"a duplicate request must be re-signed under a fresh server nonce",
	);

	// ------------------------------------------------------------------
	// Idempotent re-cosign of the same binding: fresh nonces, same state.
	// ------------------------------------------------------------------
	let (_sec2, pub2) = musig::nonce_pair(&setup.vtxo_keypair);
	let (retry, _) = plan_upgrade(&setup, false, pub2);
	let second = rpc
		.request_arkoor_cosign(protos::ArkoorPackageCosignRequest::from(retry))
		.await.expect("idempotent retry accepted").into_inner();
	let second = ark::arkoor::package::ArkoorPackageCosignResponse::try_from(second).unwrap();
	assert!(second.responses[0].bridge.is_some());
	let watch_rows: i64 = db.read(async |t| {
		let row = t.query_one(
			"SELECT COUNT(*) FROM channel_parent_watch WHERE channel_id = $1",
			&[&setup.channel_id_hex],
		).await?;
		Ok(row.get(0))
	}).await.unwrap();
	assert_eq!(watch_rows, 1, "the retry does not duplicate the watch duty");

	// ------------------------------------------------------------------
	// The self-spend binding: a channel destination keyed to anyone but
	// the input's user is refused before any state is even consulted.
	// ------------------------------------------------------------------
	let (bare3, channel_id3) = next_setup();
	let vtxo_keypair3 =
		bark_client.pubkey_keypair(&bare3.user_pubkey()).await.unwrap().unwrap().1;
	let mut setup3 = UpgradeSetup {
		vtxo: bark_client.get_full_vtxo(bare3.id()).await.unwrap(),
		vtxo_keypair: vtxo_keypair3,
		channel_id: channel_id3,
		channel_id_hex: channel_id3.as_hex().to_string(),
		funding_keypair_1: Keypair::new(&SECP, &mut bitcoin::secp256k1::rand::thread_rng()),
		funding_keypair_2: Keypair::new(&SECP, &mut bitcoin::secp256k1::rand::thread_rng()),
	};
	let rogue = Keypair::new(&SECP, &mut bitcoin::secp256k1::rand::thread_rng());
	let (_sn, pn) = musig::nonce_pair(&setup3.vtxo_keypair);
	let (mut rogue_request, _) = plan_upgrade(&setup3, false, pn);
	rogue_request.requests[0].outputs[0].policy =
		VtxoPolicy::new_channel_funding(rogue.public_key());
	let err = rpc.request_arkoor_cosign(protos::ArkoorPackageCosignRequest::from(rogue_request))
		.await.unwrap_err();
	assert!(err.message().contains("self-spend"), "err: {err}");

	// ------------------------------------------------------------------
	// A different backing against an already-cosigned channel: refused —
	// only the identical binding may retry.
	// ------------------------------------------------------------------
	setup3.channel_id = setup.channel_id;
	setup3.channel_id_hex = setup.channel_id_hex.clone();
	let (_sn, pn) = musig::nonce_pair(&setup3.vtxo_keypair);
	let (other_backing, _) = plan_upgrade(&setup3, false, pn);
	let err = rpc.request_arkoor_cosign(protos::ArkoorPackageCosignRequest::from(other_backing))
		.await.unwrap_err();
	assert!(err.message().contains("not awaiting its upgrade"), "err: {err}");

	// ------------------------------------------------------------------
	// A malformed funding binding: the recorded outpoint does not match
	// the reconstructed bridge's txid:0.
	// ------------------------------------------------------------------
	setup3.channel_id = *bitcoin::hashes::sha256::Hash::hash(b"wrong-binding").as_byte_array();
	setup3.channel_id_hex = setup3.channel_id.as_hex().to_string();
	{
		let redeem = lightning::ln::chan_utils::make_funding_redeemscript(
			&setup3.funding_keypair_1.public_key(),
			&setup3.funding_keypair_2.public_key(),
		);
		let redeem_hex = redeem.as_bytes().as_hex().to_string();
		let chan_hex = setup3.channel_id_hex.clone();
		let amount = setup3.vtxo.amount().to_sat() as i64;
		db.write(async |t| {
			let temp = format!("77{}", &chan_hex[2..]);
			let admitted = t.admit_channel_opening(&temp, "peer_wrong_binding", amount, 4, 64).await?;
			anyhow::ensure!(
				admitted == server::database::channels::ChannelOpeningAdmission::Inserted,
				"seed insert",
			);
			let promoted = t.promote_channel_to_awaiting_upgrade(
				&temp, &chan_hex, &redeem_hex, &"aa".repeat(32), 0, "1020",
			).await?;
			anyhow::ensure!(
				promoted == server::database::channels::ChannelPromotion::Promoted,
				"seed promotion",
			);
			Ok(())
		}).await.expect("seeded with a wrong funding txid");
	}
	let (_sn, pn) = musig::nonce_pair(&setup3.vtxo_keypair);
	let (wrong_binding, _) = plan_upgrade(&setup3, false, pn);
	let err = rpc.request_arkoor_cosign(protos::ArkoorPackageCosignRequest::from(wrong_binding))
		.await.unwrap_err();
	assert!(err.message().contains("reconstructed bridge"), "err: {err}");

	// ------------------------------------------------------------------
	// The reap race: a row that left `awaiting_upgrade` under admission's
	// feet refuses WITHOUT marking the input spent — and once the row is
	// awaiting again, the very same input cosigns fine.
	// ------------------------------------------------------------------
	setup3.channel_id = *bitcoin::hashes::sha256::Hash::hash(b"reap-race").as_byte_array();
	setup3.channel_id_hex = setup3.channel_id.as_hex().to_string();
	let (sec3, pn3) = musig::nonce_pair(&setup3.vtxo_keypair);
	let (race_request, channel_vtxo3) = plan_upgrade(&setup3, false, pn3);
	seed_awaiting_upgrade(&db, &setup3, &channel_vtxo3, channel_vtxo3.amount().to_sat() as i64)
		.await;
	// Hold the channel row's lock from a second connection while the
	// admission runs: its early screen reads `awaiting_upgrade`, its
	// authoritative in-transaction lookup then blocks on this lock — and
	// once the reaper's mark commits under it, admission must re-decide on
	// the row as the reaper left it and roll everything back.
	let (locked_tx, locked_rx) = tokio::sync::oneshot::channel::<i32>();
	let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
	let lock_holder = {
		let db = db.clone();
		let chan_hex = setup3.channel_id_hex.clone();
		tokio::spawn(async move {
			db.write(async move |t| {
				let pid: i32 = t.query_one("SELECT pg_backend_pid()", &[]).await?.get(0);
				t.execute(
					"SELECT id FROM channel_state WHERE channel_id = $1 FOR UPDATE",
					&[&chan_hex],
				).await?;
				let _ = locked_tx.send(pid);
				let _ = release_rx.await;
				t.execute(
					"UPDATE channel_state SET open_state = 'reaping' WHERE channel_id = $1",
					&[&chan_hex],
				).await?;
				Ok(())
			}).await
		})
	};
	let holder_pid = locked_rx.await.expect("row locked");
	let rpc_task = {
		let mut rpc = srv.get_public_rpc().await;
		let request = race_request.clone();
		tokio::spawn(async move {
			rpc.request_arkoor_cosign(protos::ArkoorPackageCosignRequest::from(request)).await
		})
	};
	// Release only once the admission is OBSERVED blocked on OUR held row
	// lock — the authoritative locked lookup, correlated to THIS test's
	// lock holder (pg_stat_activity is cluster-wide; an uncorrelated
	// predicate could match a parallel test and release early) — so this
	// cannot silently degrade to an early-screen refusal.
	{
		let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
		loop {
			let waiting: i64 = db.read(async |t| {
				let row = t.query_one(
					"SELECT COUNT(*) FROM pg_stat_activity \
					 WHERE datname = current_database() \
						AND wait_event_type = 'Lock' \
						AND query ILIKE '%channel_state%FOR UPDATE%' \
						AND $1 = ANY(pg_blocking_pids(pid))",
					&[&holder_pid],
				).await?;
				Ok(row.get(0))
			}).await.expect("pg_stat_activity");
			if waiting >= 1 {
				break;
			}
			assert!(
				std::time::Instant::now() < deadline,
				"the admission never blocked on the held row lock",
			);
			tokio::time::sleep(std::time::Duration::from_millis(50)).await;
		}
	}
	release_tx.send(()).expect("release the lock holder");
	lock_holder.await.expect("lock holder").expect("mark committed");
	let err = rpc_task.await.expect("rpc task").unwrap_err();
	assert!(err.message().contains("not awaiting its upgrade"), "err: {err}");
	let spent: Option<String> = db.read(async |t| {
		let row = t.query_one(
			"SELECT oor_spent_txid FROM vtxo WHERE vtxo_id = $1",
			&[&setup3.vtxo.id().to_string()],
		).await?;
		Ok(row.get(0))
	}).await.unwrap();
	assert_eq!(spent, None, "a state refusal must leave the input unspent");
	db.write(async |t| {
		t.execute(
			"UPDATE channel_state SET open_state = 'awaiting_upgrade' WHERE channel_id = $1",
			&[&setup3.channel_id_hex],
		).await?;
		Ok(())
	}).await.unwrap();
	let raced = rpc
		.request_arkoor_cosign(protos::ArkoorPackageCosignRequest::from(race_request))
		.await.expect("the raced input cosigns once the row awaits again").into_inner();
	let raced = ark::arkoor::package::ArkoorPackageCosignResponse::try_from(raced).unwrap();
	let raced_bridge = raced.responses[0].bridge.clone().expect("bridge cosign");
	let bridge3 = ark::channel::bridge_tx(
		channel_vtxo3.point(),
		channel_vtxo3.amount(),
		setup3.funding_keypair_1.public_key(),
		setup3.funding_keypair_2.public_key(),
		channel_vtxo3.exit_delta(),
	);
	let sighash3 = ark::channel::bridge_sighash(&bridge3, bitcoin::TxOut {
		value: channel_vtxo3.amount(),
		script_pubkey: channel_vtxo3.output_script_pubkey(),
	});
	ark::channel::finish_bridge_cosign(
		&setup3.vtxo_keypair,
		sec3,
		&pn3,
		server_pubkey,
		&raced_bridge.pub_nonce,
		&raced_bridge.partial_sig,
		channel_vtxo3.output_taproot().tap_tweak(),
		sighash3,
	).expect("the post-race bridge partial must verify and aggregate");
	let row3 = db.read(async |t| t.get_channel_state(&setup3.channel_id_hex).await)
		.await.unwrap().expect("row");
	assert_eq!(row3.open_state, "cosigned");

	// ------------------------------------------------------------------
	// Refusal: the runway no longer exceeds the exit-possibility floor
	// (floor = 4 + 12 + 18 = 34 at this daemon's config).
	// ------------------------------------------------------------------
	let (bare2, channel_id2) = next_setup();
	let vtxo_keypair2 =
		bark_client.pubkey_keypair(&bare2.user_pubkey()).await.unwrap().unwrap().1;
	let setup2 = UpgradeSetup {
		vtxo: bark_client.get_full_vtxo(bare2.id()).await.unwrap(),
		vtxo_keypair: vtxo_keypair2,
		channel_id: channel_id2,
		channel_id_hex: channel_id2.as_hex().to_string(),
		funding_keypair_1: Keypair::new(&SECP, &mut bitcoin::secp256k1::rand::thread_rng()),
		funding_keypair_2: Keypair::new(&SECP, &mut bitcoin::secp256k1::rand::thread_rng()),
	};
	let (_sn, pn) = musig::nonce_pair(&setup2.vtxo_keypair);
	let (request2, channel_vtxo2) = plan_upgrade(&setup2, false, pn);
	seed_awaiting_upgrade(&db, &setup2, &channel_vtxo2, channel_vtxo2.amount().to_sat() as i64)
		.await;

	// Age the scope: mine until the remaining runway is inside the floor.
	let tip = ctx.bitcoind().get_block_count().await as u32;
	let expiry = setup2.vtxo.expiry_height();
	let target = expiry.saturating_sub(30); // runway 30 <= floor 34
	assert!(target > tip, "test math: target {} tip {}", target, tip);
	ctx.generate_blocks(target - tip).await;
	await_daemon_height(&db, target as i64).await;

	let err = rpc.request_arkoor_cosign(protos::ArkoorPackageCosignRequest::from(request2))
		.await.unwrap_err();
	assert!(err.message().contains("exit-possibility floor"), "err: {err}");
}

// ---------------------------------------------------------------------------
// The open state machine, driven by a real Lightning establishment
// ---------------------------------------------------------------------------

mod client_node {
	//! A minimal client-side Lightning node over the bark-channels
	//! assembly: enough to open a channel against captaind. Its doubles
	//! never persist and never broadcast — this client's whole life is one
	//! test.

	use std::sync::Arc;
	use std::time::{Duration, SystemTime, UNIX_EPOCH};

	use lightning::chain::chaininterface::{
		BroadcasterInterface, ConfirmationTarget, FeeEstimator,
	};
	use lightning::chain::chainmonitor::Persist;
	use lightning::chain::channelmonitor::{ChannelMonitor, ChannelMonitorUpdate};
	use lightning::chain::ChannelMonitorUpdateStatus;
	use lightning::events::{Event, ReplayEvent};
	use lightning::sign::KeysManager;
	use lightning::util::logger::{Logger, Record};
	use lightning::util::persist::MonitorName;

	use bark_channels::node::{build, Handles, Seams, Signer};

	struct NoopBroadcaster;
	impl BroadcasterInterface for NoopBroadcaster {
		fn broadcast_transactions(&self, txs: &[&bitcoin::Transaction]) {
			panic!("the test client must broadcast nothing, got {} txs", txs.len());
		}
	}

	struct FixedFees;
	impl FeeEstimator for FixedFees {
		fn get_est_sat_per_1000_weight(&self, _target: ConfirmationTarget) -> u32 {
			1000
		}
	}

	struct TestLogger;
	impl Logger for TestLogger {
		fn log(&self, record: Record) {
			log::trace!("client-ldk: {}", record.args);
		}
	}

	struct EphemeralPersist;
	impl Persist<Signer> for EphemeralPersist {
		fn persist_new_channel(
			&self, _name: MonitorName, _monitor: &ChannelMonitor<Signer>,
		) -> ChannelMonitorUpdateStatus {
			ChannelMonitorUpdateStatus::Completed
		}
		fn update_persisted_channel(
			&self, _name: MonitorName, _update: Option<&ChannelMonitorUpdate>,
			_monitor: &ChannelMonitor<Signer>,
		) -> ChannelMonitorUpdateStatus {
			ChannelMonitorUpdateStatus::Completed
		}
		fn archive_persisted_channel(&self, _name: MonitorName) {}
	}

	pub struct ClientNode {
		pub handles: Handles,
		pub events: tokio::sync::mpsc::UnboundedReceiver<Event>,
	}

	pub async fn start(best_block: lightning::chain::BestBlock) -> ClientNode {
		let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
		let keys_manager = Arc::new(KeysManager::new(
			&[0xc1; 32], now.as_secs(), now.subsec_nanos(), false,
		));
		let handles = build(
			Seams {
				broadcaster: Arc::new(NoopBroadcaster),
				fee_estimator: Arc::new(FixedFees),
				logger: Arc::new(TestLogger),
				persist: Arc::new(EphemeralPersist),
			},
			keys_manager,
			bark_channels::config::base_user_config(6),
			lightning::ln::channelmanager::ChainParameters {
				network: bitcoin::Network::Regtest,
				best_block,
			},
			now.as_secs() as u32,
			&[0xc2; 32],
		);

		let (tx, events) = tokio::sync::mpsc::unbounded_channel();
		{
			let cm = handles.channel_manager.clone();
			let monitor = handles.chain_monitor.clone();
			let pm = handles.peer_manager.clone();
			tokio::spawn(async move {
				loop {
					cm.process_pending_htlc_forwards();
					let tx_cm = tx.clone();
					cm.process_pending_events_async(move |event: Event| {
						let _ = tx_cm.send(event);
						std::future::ready(Ok::<(), ReplayEvent>(()))
					}).await;
					let tx_mon = tx.clone();
					monitor.process_pending_events_async(move |event: Event| {
						let _ = tx_mon.send(event);
						std::future::ready(Ok::<(), ReplayEvent>(()))
					}).await;
					pm.process_events();
					tokio::time::sleep(Duration::from_millis(10)).await;
				}
			});
		}
		ClientNode { handles, events }
	}
}

/// The open state machine driven by a REAL Lightning establishment: a
/// client node dials captaind's peer listener, negotiates the designated
/// type, manually funds at the planned bridge outpoint, and the server's
/// row walks opening → awaiting_upgrade with the funding ingredients its
/// two events carry — then the cosign completes the composed happy path,
/// and no ChannelReady exists anywhere (the release is the registration
/// gate's job, which does not exist yet).
#[tokio::test]
async fn open_state_machine_via_real_establishment() {
	let ctx = TestContext::new("server/open_state_machine_via_real_establishment").await;
	let channels_port = ark_testing::ports::pick_port();
	let srv = ctx.captaind("server")
		.cfg(move |cfg| {
			cfg.rpc.public_address = "127.0.0.1:0".parse().unwrap();
			cfg.max_vtxo_exit_depth = 4;
			cfg.channels = server::config::OptionalService::Enabled(server::channels::Config {
				listen_address: format!("127.0.0.1:{}", channels_port).parse().unwrap(),
				..Default::default()
			});
		})
		.funded(btc(10))
		.create()
		.await;
	// The startup event fired during boot, before any waiter could
	// register; read it back from the daemon's structured log.
	let started = {
		let log = std::fs::read_to_string(srv.config().data_dir.join("stdout.log")).unwrap();
		let line = log.lines()
			.find(|l| l.contains("\"slog_id\":\"ChannelsSubsystemStarted\""))
			.expect("subsystem startup event in the daemon log");
		let value: serde_json::Value = serde_json::from_str(line).unwrap();
		serde_json::from_value::<server_log::ChannelsSubsystemStarted>(
			value["slog_data"].clone(),
		).expect("decodable startup event")
	};
	let db = Db::connect_pool_only(&srv.config().postgres.clone()).await.expect("db");
	let mut rpc = srv.get_public_rpc().await;

	let bark = ctx.bark("bark".to_string(), &srv).funded(sat(2_000_000)).create().await;
	bark.board(sat(500_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	let bark_client = bark.client().await;
	bark_client.maintenance().await.unwrap();

	let bare = bark_client.vtxos().await.unwrap().into_iter().next().unwrap().vtxo;
	let vtxo_keypair = bark_client.pubkey_keypair(&bare.user_pubkey()).await.unwrap().unwrap().1;
	let vtxo = bark_client.get_full_vtxo(bare.id()).await.unwrap();

	// The client node, chain view at the real tip.
	let tip_height = ctx.bitcoind().get_block_count().await as u32;
	let tip_hash = {
		use bitcoin_ext::rpc::RpcApi;
		ctx.bitcoind().sync_client().get_block_hash(tip_height as u64).unwrap()
	};
	let mut client = client_node::start(
		lightning::chain::BestBlock::new(tip_hash, tip_height),
	).await;
	let stream = tokio::net::TcpStream::connect(started.listen_address).await
		.expect("dial the channels listener");
	tokio::spawn(lightning_net_tokio::setup_outbound(
		client.handles.peer_manager.clone(),
		started.node_id,
		stream.into_std().unwrap(),
	));
	let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
	while client.handles.peer_manager.peer_by_node_id(&started.node_id).is_none() {
		assert!(std::time::Instant::now() < deadline, "noise handshake");
		tokio::time::sleep(std::time::Duration::from_millis(20)).await;
	}

	// Plan the upgrade first: the funding outpoint IS the planned
	// bridge's txid, needed before establishment can complete.
	let channel_id_bytes: [u8; 32] =
		*bitcoin::hashes::sha256::Hash::hash(b"real-establishment").as_byte_array();
	let setup = UpgradeSetup {
		vtxo: vtxo.clone(),
		vtxo_keypair,
		channel_id: channel_id_bytes, // replaced by the REAL id below
		channel_id_hex: String::new(),
		funding_keypair_1: Keypair::new(&SECP, &mut bitcoin::secp256k1::rand::thread_rng()),
		funding_keypair_2: Keypair::new(&SECP, &mut bitcoin::secp256k1::rand::thread_rng()),
	};
	let (_sn_plan, pn_plan) = musig::nonce_pair(&setup.vtxo_keypair);
	let (_plan_request, channel_vtxo) = plan_upgrade(&setup, false, pn_plan);

	client.handles.channel_manager.create_channel(
		started.node_id,
		channel_vtxo.amount().to_sat(),
		0,
		1,
		None,
		None,
	).expect("create_channel");

	// FundingGenerationReady carries the REAL funding script; the bridge
	// is the planned transfer's output spent into it.
	let (temp_id, funding_script) = loop {
		let event = tokio::time::timeout(
			std::time::Duration::from_secs(10), client.events.recv(),
		).await.expect("funding event").expect("open events");
		if let lightning::events::Event::FundingGenerationReady {
			temporary_channel_id, output_script, ..
		} = event {
			break (temporary_channel_id, output_script);
		}
	};
	let bridge = bitcoin::Transaction {
		version: bitcoin::transaction::Version(3),
		lock_time: bitcoin::absolute::LockTime::ZERO,
		input: vec![bitcoin::TxIn {
			previous_output: channel_vtxo.point(),
			script_sig: bitcoin::ScriptBuf::new(),
			sequence: bitcoin::Sequence::from_height(channel_vtxo.exit_delta()),
			witness: bitcoin::Witness::new(),
		}],
		output: vec![
			bitcoin::TxOut {
				value: channel_vtxo.amount(),
				script_pubkey: funding_script.clone(),
			},
			bitcoin_ext::fee::fee_anchor(),
		],
	};
	client.handles.channel_manager.unsafe_manual_funding_transaction_generated(
		temp_id,
		started.node_id,
		lightning::chain::transaction::OutPoint { txid: bridge.compute_txid(), index: 0 },
	).expect("manual funding");

	// The client reaches ChannelPending; so does captaind, whose state
	// machine promotes the row with the funding ingredients.
	let real_channel_id = loop {
		let event = tokio::time::timeout(
			std::time::Duration::from_secs(10), client.events.recv(),
		).await.expect("pending event").expect("open events");
		if let lightning::events::Event::ChannelPending { channel_id, .. } = event {
			break channel_id;
		}
	};
	let chan_hex = real_channel_id.0.as_hex().to_string();
	let row = {
		let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
		loop {
			let row = db.read(async |t| t.get_channel_state(&chan_hex).await).await.unwrap();
			if let Some(row) = row {
				if row.open_state == "awaiting_upgrade" {
					break row;
				}
			}
			assert!(std::time::Instant::now() < deadline, "row promotion");
			tokio::time::sleep(std::time::Duration::from_millis(100)).await;
		}
	};
	assert_eq!(row.funding_txid.as_deref(), Some(bridge.compute_txid().to_string().as_str()));
	assert_eq!(row.funding_vout, Some(0));
	assert_eq!(row.funding_satoshis, channel_vtxo.amount().to_sat() as i64);
	let stored_script = bitcoin::ScriptBuf::from_hex(row.funding_redeem_script.as_deref().unwrap())
		.unwrap();
	assert_eq!(
		stored_script.to_p2wsh(), funding_script,
		"the stored redeem script must hash to the negotiated funding script",
	);

	// The composed happy path: cosign against the REAL channel id.
	let mut setup = setup;
	setup.channel_id = real_channel_id.0;
	setup.channel_id_hex = chan_hex.clone();
	let (sec_nonce, pub_nonce) = musig::nonce_pair(&setup.vtxo_keypair);
	let (request, channel_vtxo) = plan_upgrade(&setup, false, pub_nonce);
	let response = rpc
		.request_arkoor_cosign(protos::ArkoorPackageCosignRequest::from(request))
		.await.expect("admitted").into_inner();
	let response = ark::arkoor::package::ArkoorPackageCosignResponse::try_from(response).unwrap();
	let bridge_response = response.responses[0].bridge.clone().expect("bridge cosign");
	let sighash = ark::channel::bridge_sighash(&bridge, bitcoin::TxOut {
		value: channel_vtxo.amount(),
		script_pubkey: channel_vtxo.output_script_pubkey(),
	});
	let bridge_sig = ark::channel::finish_bridge_cosign(
		&setup.vtxo_keypair,
		sec_nonce,
		&pub_nonce,
		srv.ark_info().await.server_pubkey,
		&bridge_response.pub_nonce,
		&bridge_response.partial_sig,
		channel_vtxo.output_taproot().tap_tweak(),
		sighash,
	).expect("the bridge signature aggregates over the real establishment");
	let row = db.read(async |t| t.get_channel_state(&chan_hex).await).await.unwrap().unwrap();
	assert_eq!(row.open_state, "cosigned");

	// No release without registration: the gate does not exist yet, so no
	// ChannelReady may appear anywhere.
	let quiet = tokio::time::timeout(std::time::Duration::from_secs(3), async {
		loop {
			if let Some(lightning::events::Event::ChannelReady { .. }) =
				client.events.recv().await
			{
				return;
			}
		}
	}).await;
	assert!(quiet.is_err(), "ChannelReady must not appear before registration releases it");
	assert!(
		client.handles.channel_manager.list_usable_channels().is_empty(),
		"the channel must not be usable before the release",
	);

	// ------------------------------------------------------------------
	// A peer CLAIMING readiness must not move the server either: hand the
	// client a fabricated confirmation chain carrying the REAL, fully
	// signed bridge (a funder's LDK checks the confirmed funding is
	// witness-complete), so it sends an early `channel_ready`. The
	// server's feed withholds the funding until registration, so it must
	// neither reciprocate nor treat the claim as fatal.
	// ------------------------------------------------------------------
	let bridge = {
		let mut signed = bridge;
		signed.input[0].witness.push(bridge_sig.as_ref());
		signed
	};
	let mut prev_hash = tip_hash;
	for i in 0..3u32 {
		let header = bitcoin::block::Header {
			version: bitcoin::block::Version::TWO,
			prev_blockhash: prev_hash,
			merkle_root: bitcoin::TxMerkleNode::all_zeros(),
			time: 1_700_000_000 + i,
			bits: bitcoin::CompactTarget::from_consensus(0x207fffff),
			nonce: i,
		};
		let height = tip_height + 1 + i;
		if i == 0 {
			client.handles.channel_manager
				.transactions_confirmed(&header, &[(1, &bridge)], height);
			client.handles.chain_monitor
				.transactions_confirmed(&header, &[(1, &bridge)], height);
		}
		client.handles.channel_manager.best_block_updated(&header, height);
		client.handles.chain_monitor.best_block_updated(&header, height);
		prev_hash = header.block_hash();
	}
	let quiet = tokio::time::timeout(std::time::Duration::from_secs(3), async {
		loop {
			match client.events.recv().await {
				Some(lightning::events::Event::ChannelReady { .. }) =>
					panic!("ChannelReady leaked through a peer-claimed confirmation"),
				Some(lightning::events::Event::ChannelClosed { .. }) =>
					panic!("an early channel_ready must not be treated as fatal"),
				_ => {},
			}
		}
	}).await;
	assert!(quiet.is_err(), "the claim must move nothing");
	assert!(
		client.handles.channel_manager.list_usable_channels().is_empty(),
		"the channel must stay unusable on a peer-claimed confirmation",
	);
	let row = db.read(async |t| t.get_channel_state(&chan_hex).await).await.unwrap().unwrap();
	assert_eq!(row.open_state, "cosigned");

	// ------------------------------------------------------------------
	// Open-side refusals: value pushed server-ward, and an announced
	// channel. Each is rejected at the open request — the client sees its
	// channel die and no row is ever born.
	// ------------------------------------------------------------------
	let pending_before = db.read(async |t| {
		let row = t.query_one("SELECT COUNT(*) FROM channel_state", &[]).await?;
		Ok(row.get::<_, i64>(0))
	}).await.unwrap();

	client.handles.channel_manager.create_channel(
		started.node_id, 200_000, 1_000, 2, None, None,
	).expect("create_channel with push");
	let mut announce_config = bark_channels::config::base_user_config(6);
	announce_config.channel_handshake_config.announce_for_forwarding = true;
	client.handles.channel_manager.create_channel(
		started.node_id, 200_000, 0, 3, None, Some(announce_config),
	).expect("create_channel announced");

	let mut refusals = 0;
	while refusals < 2 {
		let event = tokio::time::timeout(
			std::time::Duration::from_secs(10), client.events.recv(),
		).await.expect("refusal events").expect("open events");
		if let lightning::events::Event::ChannelClosed { user_channel_id, .. } = event {
			assert!(
				user_channel_id == 2 || user_channel_id == 3,
				"only the refused opens may close",
			);
			refusals += 1;
		}
	}
	let pending_after = db.read(async |t| {
		let row = t.query_one("SELECT COUNT(*) FROM channel_state", &[]).await?;
		Ok(row.get::<_, i64>(0))
	}).await.unwrap();
	assert_eq!(pending_before, pending_after, "refused opens must leave no record");
}
