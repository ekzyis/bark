use server::database::Db;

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

	// The manager store: NotFound before any write, round-trip after,
	// list reflects presence, and any non-manager key fails loudly.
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
	assert_eq!(read, b"manager-blob");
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
