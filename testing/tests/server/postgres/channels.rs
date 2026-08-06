use server::database::Db;
use server::database::channels::{ChannelOpeningAdmission, ChannelPromotion};

use ark_testing::TestContext;

#[tokio::test]
async fn ldk_channel_persistence_round_trips() {
	let mut ctx = TestContext::new_minimal("postgresd/ldk_channel_persistence").await;
	ctx.init_central_postgres().await;
	let postgres_cfg = ctx.new_postgres(&ctx.test_name).await;

	Db::create(&postgres_cfg).await.expect("Database created");
	let db = Db::connect(&postgres_cfg).await.expect("Connected to database");

	// Monitors: persist, replace, archive (soft-hide), un-archive on re-persist.
	db.write(async |t| t.upsert_ldk_channel_monitor("mon_a", b"a1").await).await.unwrap();
	db.write(async |t| t.upsert_ldk_channel_monitor("mon_b", b"b1").await).await.unwrap();
	let monitors = db.read(async |t| t.load_ldk_channel_monitors().await).await.unwrap();
	assert_eq!(monitors.len(), 2);

	// A re-persist replaces the blob in place.
	db.write(async |t| t.upsert_ldk_channel_monitor("mon_a", b"a2").await).await.unwrap();
	let monitors = db.read(async |t| t.load_ldk_channel_monitors().await).await.unwrap();
	let mon_a = monitors.iter().find(|(name, _)| name == "mon_a").expect("mon_a present");
	assert_eq!(mon_a.1, b"a2");

	// Archiving hides a monitor from reload without deleting the bytes.
	db.write(async |t| t.archive_ldk_channel_monitor("mon_a").await).await.unwrap();
	let monitors = db.read(async |t| t.load_ldk_channel_monitors().await).await.unwrap();
	assert_eq!(monitors.len(), 1);
	assert_eq!(monitors[0].0, "mon_b");

	// A later persist of the same monitor makes it live again: LDK
	// re-persisting a monitor it knows means the monitor is live.
	db.write(async |t| t.upsert_ldk_channel_monitor("mon_a", b"a3").await).await.unwrap();
	let mut names: Vec<String> =
		db.read(async |t| t.load_ldk_channel_monitors().await).await.unwrap()
			.into_iter().map(|(name, _)| name).collect();
	names.sort();
	assert_eq!(names, ["mon_a", "mon_b"]);

	// The manager singleton: absent until first persisted, then replaced
	// in place.
	let manager = db.read(async |t| t.load_ldk_channel_manager().await).await.unwrap();
	assert!(manager.is_none(), "no manager blob before the node ever persisted one");
	db.write(async |t| t.upsert_ldk_channel_manager(b"mgr1").await).await.unwrap();
	db.write(async |t| t.upsert_ldk_channel_manager(b"mgr2").await).await.unwrap();
	let manager = db.read(async |t| t.load_ldk_channel_manager().await).await.unwrap();
	assert_eq!(manager.as_deref(), Some(&b"mgr2"[..]));
}

/// The dedicated-executor monitor path and the async manager store — the
/// production persistence seams — against real postgres, plus the schema
/// constraints that must refuse malformed rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ldk_persistence_seams_and_constraints() {
	use lightning::util::persist::{
		KVStore, CHANNEL_MANAGER_PERSISTENCE_KEY, CHANNEL_MANAGER_PERSISTENCE_PRIMARY_NAMESPACE,
		CHANNEL_MANAGER_PERSISTENCE_SECONDARY_NAMESPACE,
	};
	use server::channels::{DbExecutor, ManagerStore};

	let mut ctx = TestContext::new_minimal("postgresd/ldk_persistence_seams").await;
	ctx.init_central_postgres().await;
	let postgres_cfg = ctx.new_postgres(&ctx.test_name).await;

	Db::create(&postgres_cfg).await.expect("Database created");
	let db = Db::connect(&postgres_cfg).await.expect("Connected to database");

	// The dedicated executor bridges a synchronous context to its own
	// pool; a write through it must be durable and visible to the shared
	// pool.
	let executor = DbExecutor::new(&postgres_cfg).expect("executor");
	executor.block_on_write(|db| Box::pin(async move {
		db.write(async |t| t.upsert_ldk_channel_monitor("exec_mon", b"blob").await).await
	})).expect("write through the dedicated executor");
	let monitors = db.read(async |t| t.load_ldk_channel_monitors().await).await.unwrap();
	assert_eq!(monitors, vec![("exec_mon".to_owned(), b"blob".to_vec())]);

	// The manager store: NotFound before any write, exact-bytes
	// round-trip after (the KVStore contract — the driver is the sole,
	// sequential writer), list reflects presence, and any non-manager key
	// fails loudly.
	let store = ManagerStore::new(db.clone());
	let read = store.read(
		CHANNEL_MANAGER_PERSISTENCE_PRIMARY_NAMESPACE,
		CHANNEL_MANAGER_PERSISTENCE_SECONDARY_NAMESPACE,
		CHANNEL_MANAGER_PERSISTENCE_KEY,
	).await;
	assert_eq!(read.unwrap_err().kind(), lightning::io::ErrorKind::NotFound);
	assert_eq!(
		store.list(
			CHANNEL_MANAGER_PERSISTENCE_PRIMARY_NAMESPACE,
			CHANNEL_MANAGER_PERSISTENCE_SECONDARY_NAMESPACE,
		).await.unwrap(),
		Vec::<String>::new(),
	);
	store.write(
		CHANNEL_MANAGER_PERSISTENCE_PRIMARY_NAMESPACE,
		CHANNEL_MANAGER_PERSISTENCE_SECONDARY_NAMESPACE,
		CHANNEL_MANAGER_PERSISTENCE_KEY,
		b"manager-blob".to_vec(),
	).await.expect("manager write");
	let read = store.read(
		CHANNEL_MANAGER_PERSISTENCE_PRIMARY_NAMESPACE,
		CHANNEL_MANAGER_PERSISTENCE_SECONDARY_NAMESPACE,
		CHANNEL_MANAGER_PERSISTENCE_KEY,
	).await.expect("manager read");
	assert_eq!(read, b"manager-blob", "exactly the handed bytes persist");
	assert!(store.write("foreign", "", "key", vec![1]).await.is_err());
	assert!(store.remove(
		CHANNEL_MANAGER_PERSISTENCE_PRIMARY_NAMESPACE,
		CHANNEL_MANAGER_PERSISTENCE_SECONDARY_NAMESPACE,
		CHANNEL_MANAGER_PERSISTENCE_KEY,
		false,
	).await.is_err(), "the manager blob is never removed");

	// Schema constraints refuse malformed rows outright.
	let scid_below_band = db.write(async |t| {
		t.execute("
			INSERT INTO channel_scid (channel_id, anchor_hash, height, tx_index)
			VALUES ('aa', 'bb', 100, 100)
		", &[]).await?;
		Ok(())
	}).await;
	assert!(scid_below_band.is_err(), "a tx_index below the 2500 band must be refused");

	let resolution_without_evidence = db.write(async |t| {
		t.execute("
			INSERT INTO channel_parent_watch
				(input_vtxo_id, channel_id, kind, response_txids, resolved_at, resolution_reason)
			VALUES ('vtxo', 'chan', 'upgrade', ARRAY['tx'], NOW(), 'responded')
		", &[]).await?;
		Ok(())
	}).await;
	assert!(
		resolution_without_evidence.is_err(),
		"a resolution without its chain evidence must be refused",
	);

	let empty_response = db.write(async |t| {
		t.execute("
			INSERT INTO channel_parent_watch
				(input_vtxo_id, channel_id, kind, response_txids)
			VALUES ('vtxo2', 'chan', 'upgrade', ARRAY[]::TEXT[])
		", &[]).await?;
		Ok(())
	}).await;
	assert!(empty_response.is_err(), "a watch without a retained response must be refused");

	let advanced_without_pins = db.write(async |t| {
		t.execute("
			INSERT INTO channel_state
				(channel_id, counterparty, funding_satoshis, open_state)
			VALUES ('chan', 'peer', 1000, 'cosigned')
		", &[]).await?;
		Ok(())
	}).await;
	assert!(
		advanced_without_pins.is_err(),
		"a cosigned row without its pinned parameters must be refused",
	);
}

/// The durable open state machine's transitions, driven at the database
/// seam: birth at `opening`, rekey + funding ingredients at
/// `awaiting_upgrade`, the atomic cosigned+watch transition, the per-peer
/// pending bound, and the reaper's refusal to touch post-cosign rows.
#[tokio::test]
async fn channel_state_machine_transitions() {
	let mut ctx = TestContext::new_minimal("postgresd/channel_state_machine").await;
	ctx.init_central_postgres().await;
	let postgres_cfg = ctx.new_postgres(&ctx.test_name).await;
	Db::create(&postgres_cfg).await.expect("Database created");
	let db = Db::connect(&postgres_cfg).await.expect("Connected to database");

	// Birth before accept, keyed by the temporary id.
	let admitted = db
		.write(async |t| t.admit_channel_opening("temp_a", "peer_1", 1_000_000, 4, 64).await)
		.await.expect("opening row");
	assert_eq!(admitted, ChannelOpeningAdmission::Inserted);
	// An exact duplicate is the crash-replay carve-out and proceeds;
	// a mismatched one is a collision and refuses.
	let admitted = db
		.write(async |t| t.admit_channel_opening("temp_a", "peer_1", 1_000_000, 4, 64).await)
		.await.expect("exact replay tolerated");
	assert_eq!(admitted, ChannelOpeningAdmission::ExactReplay);
	db.write(async |t| t.admit_channel_opening("temp_a", "peer_1", 2_000_000, 4, 64).await)
		.await.expect_err("mismatched duplicate refused");

	// The pending bound applies to FRESH opens only: at the cap, a new
	// open is refused while the exact replay still passes.
	for i in 0..4 {
		let temp = format!("temp_cap_{}", i);
		let admitted = db
			.write(async |t| t.admit_channel_opening(&temp, "peer_2", 100_000, 4, 64).await)
			.await.unwrap();
		assert_eq!(admitted, ChannelOpeningAdmission::Inserted);
	}
	let admitted = db
		.write(async |t| t.admit_channel_opening("temp_cap_fresh", "peer_2", 100_000, 4, 64).await)
		.await.unwrap();
	assert_eq!(admitted, ChannelOpeningAdmission::OverLimit);
	let admitted = db
		.write(async |t| t.admit_channel_opening("temp_cap_0", "peer_2", 100_000, 4, 64).await)
		.await.unwrap();
	assert_eq!(admitted, ChannelOpeningAdmission::ExactReplay, "replay-at-cap must pass");

	// Concurrent fresh opens cannot squeeze past the bound together: the
	// count and insert serialize on the admission advisory lock (READ
	// COMMITTED alone would let two concurrent counts both pass).
	let concurrent = (0..8).map(|i| {
		let db = db.clone();
		tokio::spawn(async move {
			let temp = format!("temp_race_{}", i);
			db.write(async |t| t.admit_channel_opening(&temp, "peer_race", 100_000, 4, 64).await)
				.await.unwrap()
		})
	}).collect::<Vec<_>>();
	let mut inserted = 0;
	let mut over = 0;
	for task in concurrent {
		match task.await.unwrap() {
			ChannelOpeningAdmission::Inserted => inserted += 1,
			ChannelOpeningAdmission::OverLimit => over += 1,
			other => panic!("unexpected admission outcome {:?}", other),
		}
	}
	assert_eq!((inserted, over), (4, 4), "exactly the bound may insert");
	let rows: i64 = db.read(async |t| {
		let row = t.query_one(
			"SELECT COUNT(*) FROM channel_state WHERE counterparty = 'peer_race'", &[],
		).await?;
		Ok(row.get(0))
	}).await.unwrap();
	assert_eq!(rows, 4);

	// The per-peer pending bound sees it.
	let pending = db.read(async |t| t.count_pending_channel_opens("peer_1").await).await.unwrap();
	assert_eq!(pending, 1);

	// Rekey to the final id with the funding ingredients.
	let promoted = db.write(async |t| t.promote_channel_to_awaiting_upgrade(
		"temp_a", "chan_a", "52210203", "aa11", 0, "1020",
	).await).await.unwrap();
	assert_eq!(promoted, ChannelPromotion::Promoted);
	// An exact replay of the same promotion (LDK's documented crash-replay
	// window: the handler committed, the event's removal did not) is a
	// no-op, not a contradiction...
	let promoted = db.write(async |t| t.promote_channel_to_awaiting_upgrade(
		"temp_a", "chan_a", "52210203", "aa11", 0, "1020",
	).await).await.unwrap();
	assert_eq!(promoted, ChannelPromotion::AlreadyApplied);
	// ...while a replay whose ingredients mismatch the record is one, as
	// is a promotion for a temporary id that was never tracked.
	let promoted = db.write(async |t| t.promote_channel_to_awaiting_upgrade(
		"temp_a", "chan_a", "52210203", "bb22", 0, "1020",
	).await).await.unwrap();
	assert_eq!(promoted, ChannelPromotion::Contradiction);
	let promoted = db.write(async |t| t.promote_channel_to_awaiting_upgrade(
		"temp_zz", "chan_zz", "52210203", "aa11", 0, "1020",
	).await).await.unwrap();
	assert_eq!(promoted, ChannelPromotion::Contradiction);
	// Rekeying onto an OCCUPIED final id (reachable cross-peer: LDK's own
	// collision check is per-peer) is a contradiction, not an error — an
	// error would replay the event forever.
	let admitted = db
		.write(async |t| t.admit_channel_opening("temp_squat", "peer_2", 100_000, 99, 99).await)
		.await.unwrap();
	assert_eq!(admitted, ChannelOpeningAdmission::Inserted);
	let promoted = db.write(async |t| t.promote_channel_to_awaiting_upgrade(
		"temp_squat", "chan_a", "52210203", "cc33", 0, "1020",
	).await).await.unwrap();
	assert_eq!(promoted, ChannelPromotion::Contradiction);
	// The squatter's force-close then reports the OCCUPIED id — its
	// cleanup must not take the occupying peer's row (deletes are
	// qualified by counterparty), and the squatter's own row goes by its
	// temporary id.
	let deleted = db
		.write(async |t| t.delete_channel_pre_cosign("chan_a", "peer_2").await)
		.await.unwrap();
	assert!(!deleted, "the squatter's close must not delete the occupying peer's row");
	assert!(
		db.read(async |t| t.get_channel_state("chan_a").await).await.unwrap().is_some(),
		"the occupied row survives the squatter's close",
	);
	let deleted = db
		.write(async |t| t.delete_channel_pre_cosign("temp_squat", "peer_2").await)
		.await.unwrap();
	assert!(deleted, "the squatter's own row is dropped");

	let row = db.read(async |t| t.get_channel_state("chan_a").await).await.unwrap().unwrap();
	assert_eq!(row.open_state, "awaiting_upgrade");
	assert_eq!(row.temporary_channel_id.as_deref(), Some("temp_a"));
	assert_eq!(row.funding_satoshis, 1_000_000);
	assert_eq!(row.funding_txid.as_deref(), Some("aa11"));

	// The cosigned transition pins the parameters, binds the backing and
	// writes the (unarmed) watch row atomically.
	let cosigned = db.write(async |t| t.transition_channel_cosigned(
		"chan_a", 144, 48, "vtxo_backing_a", "vtxo_input_a", &["resp_tx".to_owned()],
	).await).await.unwrap();
	assert!(cosigned);
	let row = db.read(async |t| t.get_channel_state("chan_a").await).await.unwrap().unwrap();
	assert_eq!(row.open_state, "cosigned");
	assert_eq!(row.pinned_exit_delta, Some(144));
	assert_eq!(row.backing_vtxo.as_deref(), Some("vtxo_backing_a"));
	// Not in awaiting_upgrade anymore: a repeat transition reports false.
	let again = db.write(async |t| t.transition_channel_cosigned(
		"chan_a", 144, 48, "vtxo_backing_a", "vtxo_input_a", &["resp_tx".to_owned()],
	).await).await.unwrap();
	assert!(!again);
	// The promotion-replay carve-out holds through later states too.
	let promoted = db.write(async |t| t.promote_channel_to_awaiting_upgrade(
		"temp_a", "chan_a", "52210203", "aa11", 0, "1020",
	).await).await.unwrap();
	assert_eq!(promoted, ChannelPromotion::AlreadyApplied);

	// The watch row exists, unarmed, carrying its response.
	let (armed, kind): (Option<chrono::DateTime<chrono::Utc>>, String) =
		db.read(async |t| {
			let row = t.query_one(
				"SELECT armed_at, kind FROM channel_parent_watch WHERE input_vtxo_id = $1",
				&[&"vtxo_input_a"],
			).await?;
			Ok((row.get(0), row.get(1)))
		}).await.unwrap();
	assert!(armed.is_none(), "the watch arms at registration, not at cosign");
	assert_eq!(kind, "upgrade");

	// The reaper touches only pre-cosign rows — and it marks, it does not
	// delete: the row leaves only when the LDK-side close lands.
	let admitted = db
		.write(async |t| t.admit_channel_opening("temp_b", "peer_1", 500_000, 4, 64).await)
		.await.unwrap();
	assert_eq!(admitted, ChannelOpeningAdmission::Inserted);
	let reaping = db.write(async |t| t.mark_stale_channel_openings_reaping(0).await)
		.await.unwrap();
	assert!(
		reaping.contains(&("temp_b".to_owned(), "peer_1".to_owned())),
		"the stale open is marked (got {:?})", reaping,
	);
	assert!(
		!reaping.iter().any(|(id, _)| id == "chan_a"),
		"a cosigned channel is never marked",
	);
	let row = db.read(async |t| t.get_channel_state("temp_b").await).await.unwrap().unwrap();
	assert_eq!(row.open_state, "reaping");
	assert!(
		db.read(async |t| t.get_channel_state("chan_a").await).await.unwrap().is_some(),
		"a cosigned channel is never reaped",
	);
	// Marked rows come back on every call — the close retries until it
	// lands — and still occupy the peer's pending budget meanwhile.
	let reaping = db.write(async |t| t.mark_stale_channel_openings_reaping(0).await)
		.await.unwrap();
	assert!(
		reaping.contains(&("temp_b".to_owned(), "peer_1".to_owned())),
		"a marked row is returned again until its close lands (got {:?})", reaping,
	);
	let pending = db.read(async |t| t.count_pending_channel_opens("peer_1").await).await.unwrap();
	assert_eq!(pending, 1, "a reaping row still counts against its peer");
	// The close landing deletes it like any pre-cosign row — the closed
	// peer's own row only.
	let deleted = db
		.write(async |t| t.delete_channel_pre_cosign("temp_b", "peer_other").await)
		.await.unwrap();
	assert!(!deleted, "another peer's close must not take this row");
	let deleted = db
		.write(async |t| t.delete_channel_pre_cosign("temp_b", "peer_1").await)
		.await.unwrap();
	assert!(deleted);
	assert!(db.read(async |t| t.get_channel_state("temp_b").await).await.unwrap().is_none());
	let pending = db.read(async |t| t.count_pending_channel_opens("peer_1").await).await.unwrap();
	assert_eq!(pending, 0, "cosigned rows are no longer pending");
}

/// One backing output funds at most one channel, ever: admission's
/// row-level checks compare a channel only against ITS OWN recorded
/// backing, so the cross-channel half of the invariant is the database's
/// partial unique index — a second cosign onto an already-bound backing
/// aborts its transaction, and the refused channel is left intact to
/// cosign a different backing.
#[tokio::test]
async fn channel_backing_vtxo_binds_one_channel() {
	let mut ctx = TestContext::new_minimal("postgresd/channel_backing_unique").await;
	ctx.init_central_postgres().await;
	let postgres_cfg = ctx.new_postgres(&ctx.test_name).await;
	Db::create(&postgres_cfg).await.expect("Database created");
	let db = Db::connect(&postgres_cfg).await.expect("Connected to database");

	for (temp, chan, funding) in [("temp_a", "chan_a", "aa11"), ("temp_b", "chan_b", "bb22")] {
		let admitted = db
			.write(async |t| t.admit_channel_opening(temp, "peer_1", 1_000_000, 4, 64).await)
			.await.unwrap();
		assert_eq!(admitted, ChannelOpeningAdmission::Inserted);
		let promoted = db.write(async |t| t.promote_channel_to_awaiting_upgrade(
			temp, chan, "52210203", funding, 0, "1020",
		).await).await.unwrap();
		assert_eq!(promoted, ChannelPromotion::Promoted);
	}

	let cosigned = db.write(async |t| t.transition_channel_cosigned(
		"chan_a", 144, 48, "vtxo_backing_x", "vtxo_input_a", &["resp_a".to_owned()],
	).await).await.unwrap();
	assert!(cosigned);

	// The same backing against a DIFFERENT channel: the unique index
	// refuses, aborting the whole transaction.
	db.write(async |t| t.transition_channel_cosigned(
		"chan_b", 144, 48, "vtxo_backing_x", "vtxo_input_b", &["resp_b".to_owned()],
	).await).await.expect_err("a bound backing must not cosign a second channel");

	// The refusal left channel B untouched and still able to cosign its
	// own backing.
	let row = db.read(async |t| t.get_channel_state("chan_b").await).await.unwrap().unwrap();
	assert_eq!(row.open_state, "awaiting_upgrade");
	assert!(row.backing_vtxo.is_none());
	let cosigned = db.write(async |t| t.transition_channel_cosigned(
		"chan_b", 144, 48, "vtxo_backing_y", "vtxo_input_b", &["resp_b".to_owned()],
	).await).await.unwrap();
	assert!(cosigned);
}

/// The global half of the pending-open bound: node identities are free,
/// so a fresh peer is refused once TOTAL pending opens hit the cap, while
/// the exact-replay carve-out still passes.
#[tokio::test]
async fn channel_pending_open_global_cap() {
	let mut ctx = TestContext::new_minimal("postgresd/channel_global_cap").await;
	ctx.init_central_postgres().await;
	let postgres_cfg = ctx.new_postgres(&ctx.test_name).await;
	Db::create(&postgres_cfg).await.expect("Database created");
	let db = Db::connect(&postgres_cfg).await.expect("Connected to database");

	// Per-peer 4, global 6: two identities fill the global cap without
	// either exhausting its own allowance... (peer_a: 4, peer_b: 2).
	for i in 0..4 {
		let temp = format!("temp_a_{}", i);
		let admitted = db
			.write(async |t| t.admit_channel_opening(&temp, "peer_a", 100_000, 4, 6).await)
			.await.unwrap();
		assert_eq!(admitted, ChannelOpeningAdmission::Inserted);
	}
	for i in 0..2 {
		let temp = format!("temp_b_{}", i);
		let admitted = db
			.write(async |t| t.admit_channel_opening(&temp, "peer_b", 100_000, 4, 6).await)
			.await.unwrap();
		assert_eq!(admitted, ChannelOpeningAdmission::Inserted);
	}

	// ...so a THIRD identity with zero pending opens is refused by the
	// global half alone.
	let admitted = db
		.write(async |t| t.admit_channel_opening("temp_c_0", "peer_c", 100_000, 4, 6).await)
		.await.unwrap();
	assert_eq!(admitted, ChannelOpeningAdmission::OverLimit);
	// peer_b is under ITS bound too: the refusal is global.
	let admitted = db
		.write(async |t| t.admit_channel_opening("temp_b_2", "peer_b", 100_000, 4, 6).await)
		.await.unwrap();
	assert_eq!(admitted, ChannelOpeningAdmission::OverLimit);
	// The crash-replay carve-out bypasses both halves.
	let admitted = db
		.write(async |t| t.admit_channel_opening("temp_a_0", "peer_a", 100_000, 4, 6).await)
		.await.unwrap();
	assert_eq!(admitted, ChannelOpeningAdmission::ExactReplay);
}

#[tokio::test]
async fn channel_registration_transitions() {
	let mut ctx = TestContext::new_minimal("postgresd/channel_registration").await;
	ctx.init_central_postgres().await;
	let postgres_cfg = ctx.new_postgres(&ctx.test_name).await;
	Db::create(&postgres_cfg).await.expect("Database created");
	let db = Db::connect(&postgres_cfg).await.expect("Connected to database");

	// Walk a channel to `cosigned` (which writes the unarmed watch).
	let admitted = db
		.write(async |t| t.admit_channel_opening("temp_r", "peer_r", 700_000, 4, 64).await)
		.await.unwrap();
	assert_eq!(admitted, ChannelOpeningAdmission::Inserted);
	let promoted = db.write(async |t| t.promote_channel_to_awaiting_upgrade(
		"temp_r", "chan_r", "52210203", "dd44", 0, "1020",
	).await).await.unwrap();
	assert_eq!(promoted, ChannelPromotion::Promoted);
	let cosigned = db.write(async |t| t.transition_channel_cosigned(
		"chan_r", 144, 48, "vtxo_backing_r", "vtxo_input_r", &["resp_r".to_owned()],
	).await).await.unwrap();
	assert!(cosigned);

	// The registration path finds the locked row by its backing.
	let row = db
		.write(async |t| t.get_channel_state_by_backing_locked("vtxo_backing_r").await)
		.await.unwrap().expect("row by backing");
	assert_eq!(row.channel_id, "chan_r");
	let none = db
		.write(async |t| t.get_channel_state_by_backing_locked("vtxo_unknown").await)
		.await.unwrap();
	assert!(none.is_none());

	// The watch is on record, unarmed and unresolved.
	let watch = db.read(async |t| t.get_channel_parent_watch("chan_r").await)
		.await.unwrap().expect("watch row");
	assert_eq!(watch.input_vtxo_id, "vtxo_input_r");
	assert!(watch.armed_at.is_none());
	assert!(watch.resolution_reason.is_none());

	// Release marker + armed watch; the marker only fires from `cosigned`,
	// the arm only once.
	assert!(db.write(async |t| t.transition_channel_registered("chan_r").await).await.unwrap());
	assert!(db.write(async |t| t.arm_channel_parent_watch("chan_r").await).await.unwrap());
	let row = db.read(async |t| t.get_channel_state("chan_r").await).await.unwrap().unwrap();
	assert_eq!(row.open_state, "registered");
	let marked: bool = db.read(async |t| {
		let row = t.query_one(
			"SELECT backing_registered_at IS NOT NULL FROM channel_state \
			 WHERE channel_id = $1",
			&[&"chan_r"],
		).await?;
		Ok(row.get(0))
	}).await.unwrap();
	assert!(marked, "the release marker is durable");
	let watch = db.read(async |t| t.get_channel_parent_watch("chan_r").await)
		.await.unwrap().unwrap();
	assert!(watch.armed_at.is_some());
	assert!(
		!db.write(async |t| t.transition_channel_registered("chan_r").await).await.unwrap(),
		"the release marker fires only from cosigned",
	);
	assert!(
		!db.write(async |t| t.arm_channel_parent_watch("chan_r").await).await.unwrap(),
		"an armed watch does not re-arm",
	);

	// The feed work list is level-triggered off the marker; marking fed
	// is one-shot per registration — and the mark is a PER-PROCESS latch:
	// boot clears every mark so registered channels re-feed idempotently
	// against whatever manager snapshot reloaded.
	let awaiting = db.read(async |t| t.channels_awaiting_confirmation_feed().await)
		.await.unwrap();
	assert_eq!(awaiting.len(), 1);
	assert_eq!(awaiting[0].channel_id, "chan_r");
	assert!(db.write(async |t| t.mark_channel_confirmation_fed("chan_r").await).await.unwrap());
	assert!(!db.write(async |t| t.mark_channel_confirmation_fed("chan_r").await).await.unwrap());
	let awaiting = db.read(async |t| t.channels_awaiting_confirmation_feed().await)
		.await.unwrap();
	assert!(awaiting.is_empty());
	let cleared = db.write(async |t| t.clear_channel_confirmation_feed_marks().await)
		.await.unwrap();
	assert_eq!(cleared, 1, "boot clears the latch");
	let awaiting = db.read(async |t| t.channels_awaiting_confirmation_feed().await)
		.await.unwrap();
	assert_eq!(awaiting.len(), 1, "the cleared channel re-enters the feed work list");
	assert!(db.write(async |t| t.mark_channel_confirmation_fed("chan_r").await).await.unwrap());

	// The synthetic SCID position: persisted once, recovered identically
	// (crash-before-feed recovers from this row, never a manager
	// snapshot), and a colliding neighbor walks the band.
	let pos = db.write(async |t| {
		t.get_or_allocate_channel_scid("chan_r", "anchor_aa", 120, 7000).await
	}).await.unwrap();
	assert_eq!(pos, (120, 9500));
	let again = db.write(async |t| {
		// A different base cannot move an existing allocation.
		t.get_or_allocate_channel_scid("chan_r", "anchor_aa", 120, 1).await
	}).await.unwrap();
	assert_eq!(again, pos, "allocation is idempotent per channel");
	let neighbor = db.write(async |t| {
		t.get_or_allocate_channel_scid("chan_other", "anchor_aa", 120, 7000).await
	}).await.unwrap();
	assert_eq!(neighbor, (120, 9501), "a taken position walks the band by one");

	// An allocation whose anchor moved (a reorg between allocating and
	// feeding) is stale: the same channel re-walks against the new
	// anchor, and the old position frees up.
	let moved = db.write(async |t| {
		t.get_or_allocate_channel_scid("chan_other", "anchor_bb", 130, 7000).await
	}).await.unwrap();
	assert_eq!(moved, (130, 9500), "a moved anchor reallocates at the new height");
	let reclaimed = db.write(async |t| {
		t.get_or_allocate_channel_scid("chan_third", "anchor_aa", 120, 7001).await
	}).await.unwrap();
	assert_eq!(reclaimed, (120, 9501), "the stale position was freed");

	// Concurrent same-anchor allocations arbitrate through the uniqueness
	// key: every contender lands on a distinct position in the walk.
	let contenders = (0..8).map(|i| {
		let db = db.clone();
		tokio::spawn(async move {
			let channel = format!("chan_race_{}", i);
			db.write(async |t| {
				t.get_or_allocate_channel_scid(&channel, "anchor_cc", 200, 4000).await
			}).await.unwrap()
		})
	}).collect::<Vec<_>>();
	let mut positions = Vec::new();
	for task in contenders {
		positions.push(task.await.unwrap());
	}
	positions.sort();
	assert_eq!(
		positions,
		(0..8).map(|i| (200, 6500 + i)).collect::<Vec<_>>(),
		"eight contenders fill eight consecutive positions",
	);

	// The band boundary: a base at the 24-bit maximum maps into the band
	// by the modulo walk (2500 + 16_777_215 % 16_774_716 = 4999) and can
	// never mint an index past the wire encoding; a collision bump at
	// that base wraps within the band as well.
	let at_max = db.write(async |t| {
		t.get_or_allocate_channel_scid("chan_max", "anchor_max", 210, 16_777_215).await
	}).await.unwrap();
	assert_eq!(at_max, (210, 4999), "the max base maps into the band");
	let bumped = db.write(async |t| {
		t.get_or_allocate_channel_scid("chan_max_2", "anchor_max", 210, 16_777_215).await
	}).await.unwrap();
	assert_eq!(bumped, (210, 5000), "the collision bump walks across the wrap");

	// The watch lifecycle: unresolved rows are the scan list; resolution
	// carries full evidence, is one-shot, and a reorg above the evidence
	// block reopens it.
	let unresolved = db.read(async |t| t.load_unresolved_channel_parent_watches().await)
		.await.unwrap();
	assert_eq!(unresolved.len(), 1);
	assert_eq!(unresolved[0].input_vtxo_id, "vtxo_input_r");
	assert!(db.write(async |t| t.resolve_channel_parent_watch(
		"vtxo_input_r", "input_final_confirmed", "aa55", "bb66", 500,
	).await).await.unwrap());
	assert!(
		!db.write(async |t| t.resolve_channel_parent_watch(
			"vtxo_input_r", "responded", "aa55", "bb66", 501,
		).await).await.unwrap(),
		"resolution is one-shot",
	);
	assert!(
		db.read(async |t| t.load_unresolved_channel_parent_watches().await)
			.await.unwrap().is_empty(),
	);
	// A reorg BELOW the evidence leaves it; one above reopens it whole.
	let reopened = db.write(async |t| t.reopen_channel_parent_watches_above(500).await)
		.await.unwrap();
	assert!(reopened.is_empty(), "evidence at the fork height survives");
	let reopened = db.write(async |t| t.reopen_channel_parent_watches_above(499).await)
		.await.unwrap();
	assert_eq!(reopened, vec!["chan_r".to_owned()]);
	let watch = db.read(async |t| t.get_channel_parent_watch("chan_r").await)
		.await.unwrap().unwrap();
	assert!(watch.resolution_reason.is_none());
	assert!(watch.spending_txid.is_none());
	assert!(watch.armed_at.is_some(), "reopening does not disarm");
}
