use ark_testing::util::ToAltString;
use bitcoin::Txid;
use bitcoin::hashes::Hash;

use ark::ServerVtxo;
use ark::test_util::VTXO_VECTORS;

use server::database::Db;
use server::database::{OnchainSpentKind, SpendState};
use server::database::tree::VtxoTreeUpdate;

use ark_testing::TestContext;

/// Helper: create a db for a test.
async fn test_db(name: &str) -> (TestContext, Db) {
	let mut ctx = TestContext::new_minimal(&format!("postgresd/tree/{}", name)).await;
	ctx.init_central_postgres().await;
	let postgres_cfg = ctx.new_postgres(&ctx.test_name).await;
	Db::create(&postgres_cfg).await.expect("Database created");
	let db = Db::connect(&postgres_cfg).await.expect("Connected to database");
	(ctx, db)
}

/// Helper: dummy txid (different from any vtxo-related txid).
fn dummy_txid(byte: u8) -> Txid {
	Txid::from_byte_array([byte; 32])
}

/// Helper: insert a dummy round row and return its id.
/// Required because spent_in_round has a foreign key to round.id.
async fn insert_dummy_round(db: &Db, seq: i64) -> i64 {
	let funding_txid = dummy_txid(seq as u8);
	db.write(async |t| {
		let row = t.query_one(
			"INSERT INTO round (seq, funding_txid, funding_tx, signed_tree, expiry, created_at)
			VALUES ($1, $2, '\\x00', '\\x00', 1000, NOW())
			RETURNING id",
			&[&seq, &funding_txid.to_string()],
		).await.expect("insert dummy round");
		Ok(row.get::<_, i64>("id"))
	}).await.expect("connection")
}

#[tokio::test]
async fn insert_spendable_vtxos() {
	let (_ctx, db) = test_db("insert_spendable_vtxos").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());

	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([vtxo.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("insert succeeded");

	let state = db.read(async |t| t.get_user_vtxo_by_id(vtxo.id()).await).await.expect("vtxo found");
	assert_eq!(state.vtxo_id, vtxo.id());
}

#[tokio::test]
async fn insert_spendable_is_idempotent() {
	let (_ctx, db) = test_db("insert_spendable_is_idempotent").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());

	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([vtxo.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("first insert");

	// Second insert with same vtxo should succeed (ON CONFLICT DO NOTHING)
	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([vtxo.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("idempotent insert");
}

#[tokio::test]
async fn insert_oor_spent_vtxos() {
	let (_ctx, db) = test_db("insert_oor_spent_vtxos").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());
	let spending_txid = dummy_txid(0xaa);

	let update = VtxoTreeUpdate::new()
		.insert_oor_spent_vtxos([(vtxo.clone(), spending_txid)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("insert succeeded");

	let state = db.read(async |t| t.get_user_vtxo_by_id(vtxo.id()).await).await.expect("vtxo found");
	assert_eq!(state.oor_spent_txid, Some(spending_txid));
}

#[tokio::test]
async fn insert_oor_spent_is_idempotent() {
	let (_ctx, db) = test_db("insert_oor_spent_is_idempotent").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());
	let spending_txid = dummy_txid(0xaa);

	let update = VtxoTreeUpdate::new()
		.insert_oor_spent_vtxos([(vtxo.clone(), spending_txid)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("first insert");

	// Re-inserting the same vtxo with the same spending txid is a no-op.
	let update = VtxoTreeUpdate::new()
		.insert_oor_spent_vtxos([(vtxo.clone(), spending_txid)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("idempotent insert");

	let state = db.read(async |t| t.get_user_vtxo_by_id(vtxo.id()).await).await.expect("vtxo found");
	assert_eq!(state.oor_spent_txid, Some(spending_txid));
}

#[tokio::test]
async fn insert_oor_spent_double_spend_fails() {
	let (_ctx, db) = test_db("insert_oor_spent_double_spend_fails").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());

	let update = VtxoTreeUpdate::new()
		.insert_oor_spent_vtxos([(vtxo.clone(), dummy_txid(0x01))]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("first insert");

	// A second oor-spent insert for the same vtxo with a different txid
	// would silently authorize a double-spend under ON CONFLICT DO NOTHING.
	let update = VtxoTreeUpdate::new()
		.insert_oor_spent_vtxos([(vtxo.clone(), dummy_txid(0x02))]);
	let err = db.write(async |t| t.execute_vtxo_tree_update(update).await).await.unwrap_err();
	assert!(err.to_alt_string().contains("already spent"), "got: {}", err);
}

#[tokio::test]
async fn mark_oor_spent() {
	let (_ctx, db) = test_db("mark_oor_spent").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());
	let spending_txid = dummy_txid(0xbb);

	// First insert as spendable
	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([vtxo.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("insert");

	// Then mark as oor spent
	let update = VtxoTreeUpdate::new()
		.mark_vtxos_oor_spent([(vtxo.id(), spending_txid)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("mark oor spent");

	let state = db.read(async |t| t.get_user_vtxo_by_id(vtxo.id()).await).await.expect("vtxo found");
	assert_eq!(state.oor_spent_txid, Some(spending_txid));
}

#[tokio::test]
async fn mark_oor_spent_is_idempotent() {
	let (_ctx, db) = test_db("mark_oor_spent_is_idempotent").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());
	let spending_txid = dummy_txid(0xcc);

	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([vtxo.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("insert");

	let update = VtxoTreeUpdate::new()
		.mark_vtxos_oor_spent([(vtxo.id(), spending_txid)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("first mark");

	// Same mark again should succeed
	let update = VtxoTreeUpdate::new()
		.mark_vtxos_oor_spent([(vtxo.id(), spending_txid)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("idempotent mark");
}

#[tokio::test]
async fn mark_oor_spent_double_spend_fails() {
	let (_ctx, db) = test_db("mark_oor_spent_double_spend_fails").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());

	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([vtxo.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("insert");

	let update = VtxoTreeUpdate::new()
		.mark_vtxos_oor_spent([(vtxo.id(), dummy_txid(0x01))]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("first spend");

	// Try to spend with a different txid
	let err = VtxoTreeUpdate::new()
		.mark_vtxos_oor_spent([(vtxo.id(), dummy_txid(0x02))]);
	let err = db.write(async |t| t.execute_vtxo_tree_update(err).await).await.unwrap_err();
	assert!(err.to_alt_string().contains("unspendable"), "got: {}", err);
}

#[tokio::test]
async fn mark_oor_spent_missing_vtxo_fails() {
	let (_ctx, db) = test_db("mark_oor_spent_missing_vtxo_fails").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());

	let err = VtxoTreeUpdate::new()
		.mark_vtxos_oor_spent([(vtxo.id(), dummy_txid(0xdd))]);
	let err = db.write(async |t| t.execute_vtxo_tree_update(err).await).await.unwrap_err();
	assert!(err.to_alt_string().contains("unspendable"), "got: {}", err);
}

#[tokio::test]
async fn insert_and_mark_in_single_update() {
	let (_ctx, db) = test_db("insert_and_mark_in_single_update").await;

	let input_vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());
	let output_vtxo = ServerVtxo::from(VTXO_VECTORS.round1_vtxo.clone());
	let spending_txid = dummy_txid(0xee);

	// Insert the input as spendable first
	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([input_vtxo.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("insert input");

	// Arkoor-style update: insert output + internal vtxos, mark input spent
	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([output_vtxo.clone()])
		.insert_oor_spent_vtxos([(ServerVtxo::from(VTXO_VECTORS.arkoor2_vtxo.clone()), spending_txid)])
		.mark_vtxos_oor_spent([(input_vtxo.id(), spending_txid)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("arkoor update");

	// Input should be spent
	let state = db.read(async |t| t.get_user_vtxo_by_id(input_vtxo.id()).await).await.expect("input found");
	assert_eq!(state.oor_spent_txid, Some(spending_txid));

	// Output should exist
	db.read(async |t| t.get_user_vtxo_by_id(output_vtxo.id()).await).await.expect("output found");
}

#[tokio::test]
async fn mark_round_spent() {
	let (_ctx, db) = test_db("mark_round_spent").await;
	let round_id = insert_dummy_round(&db, 1).await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());

	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([vtxo.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("insert");

	let update = VtxoTreeUpdate::new()
		.mark_vtxos_round_spent([(vtxo.id(), round_id)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("mark round spent");

	let state = db.read(async |t| t.get_user_vtxo_by_id(vtxo.id()).await).await.expect("vtxo found");
	assert_eq!(state.spent_in_round, Some(round_id));
}

#[tokio::test]
async fn mark_round_spent_double_spend_fails() {
	let (_ctx, db) = test_db("mark_round_spent_double_spend_fails").await;
	let round_id_1 = insert_dummy_round(&db, 1).await;
	let round_id_2 = insert_dummy_round(&db, 2).await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());

	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([vtxo.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("insert");

	let update = VtxoTreeUpdate::new()
		.mark_vtxos_round_spent([(vtxo.id(), round_id_1)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("first spend");

	let err = VtxoTreeUpdate::new()
		.mark_vtxos_round_spent([(vtxo.id(), round_id_2)]);
	let err = db.write(async |t| t.execute_vtxo_tree_update(err).await).await.unwrap_err();
	assert!(err.to_alt_string().contains("unspendable"), "got: {}", err);
}

#[tokio::test]
async fn mark_offboard_spent() {
	let (_ctx, db) = test_db("mark_offboard_spent").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());
	let offboard_txid = dummy_txid(0xff);
	let forfeit_txid = dummy_txid(0xaa);

	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([vtxo.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("insert");

	let update = VtxoTreeUpdate::new()
		.mark_vtxos_offboard_spent([(vtxo.id(), offboard_txid, forfeit_txid)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("mark offboard spent");

	let state = db.read(async |t| t.get_user_vtxo_by_id(vtxo.id()).await).await.expect("vtxo found");
	assert_eq!(state.offboarded_in, Some(offboard_txid));
	assert_eq!(state.oor_spent_txid, Some(forfeit_txid));
}

#[tokio::test]
async fn mark_offboard_spent_double_spend_fails() {
	let (_ctx, db) = test_db("mark_offboard_spent_double_spend_fails").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());

	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([vtxo.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("insert");

	let update = VtxoTreeUpdate::new()
		.mark_vtxos_offboard_spent([(vtxo.id(), dummy_txid(0x01), dummy_txid(0x11))]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("first spend");

	let err = VtxoTreeUpdate::new()
		.mark_vtxos_offboard_spent([(vtxo.id(), dummy_txid(0x02), dummy_txid(0x22))]);
	let err = db.write(async |t| t.execute_vtxo_tree_update(err).await).await.unwrap_err();
	assert!(err.to_alt_string().contains("unspendable"), "got: {}", err);
}

#[tokio::test]
async fn round_forfeit_after_round_spend() {
	let (_ctx, db) = test_db("round_forfeit_after_round_spend").await;
	let round_id = insert_dummy_round(&db, 1).await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());
	let forfeit_txid = dummy_txid(0xab);

	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([vtxo.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("insert");

	let update = VtxoTreeUpdate::new()
		.mark_vtxos_round_spent([(vtxo.id(), round_id)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("round spend");

	let update = VtxoTreeUpdate::new()
		.mark_vtxos_round_forfeited([(vtxo.id(), forfeit_txid)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("round forfeit");

	let state = db.read(async |t| t.get_user_vtxo_by_id(vtxo.id()).await).await.expect("vtxo found");
	assert_eq!(state.spent_in_round, Some(round_id));
	assert_eq!(state.oor_spent_txid, Some(forfeit_txid));
}

#[tokio::test]
async fn round_forfeit_without_round_spend_fails() {
	let (_ctx, db) = test_db("round_forfeit_without_round_spend_fails").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());

	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([vtxo.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("insert");

	let err = VtxoTreeUpdate::new()
		.mark_vtxos_round_forfeited([(vtxo.id(), dummy_txid(0xcd))]);
	let err = db.write(async |t| t.execute_vtxo_tree_update(err).await).await.unwrap_err();
	assert!(
		err.to_alt_string().contains("vtxo not round-spent or already forfeited differently"),
		"got: {}", err,
	);
}

#[tokio::test]
async fn unclaimed_then_claimed() {
	let (_ctx, db) = test_db("unclaimed_then_claimed").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());

	let update = VtxoTreeUpdate::new()
		.insert_unclaimed_vtxos([vtxo.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("insert unclaimed");

	let update = VtxoTreeUpdate::new()
		.mark_vtxos_claimed([vtxo.id()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("claim");
}

#[tokio::test]
async fn claim_is_idempotent() {
	let (_ctx, db) = test_db("claim_is_idempotent").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());

	let update = VtxoTreeUpdate::new()
		.insert_unclaimed_vtxos([vtxo.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("insert unclaimed");

	let update = VtxoTreeUpdate::new()
		.mark_vtxos_claimed([vtxo.id()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("first claim");

	// Already claimed — should still succeed
	let update = VtxoTreeUpdate::new()
		.mark_vtxos_claimed([vtxo.id()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.expect("idempotent claim");
}

// -- On-chain spend status tests --

/// register_vtxo_spend sets onchain_dead_by_txid on the directly-spent
/// vtxo (= the spending txid).
#[tokio::test]
async fn onchain_spent_sets_dead_by_txid_on_root() {
	let (_ctx, db) = test_db("onchain_spent_sets_dead_by_txid_on_root").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());
	db.write(async |t| t.upsert_vtxos(&[vtxo.clone()]).await).await.unwrap();
	db.write(async |t| t.add_vtxo_to_frontier(vtxo.id()).await).await.unwrap();
	db.write(async |t| t.register_vtxo_confirmation(vtxo.id(), 100).await).await.unwrap();

	let spend_txid = dummy_txid(0xaa);
	db.write(async |t| t.register_vtxo_spend(vtxo.id(), 101, spend_txid).await).await.unwrap();

	let state = db.read(async |t| t.get_server_vtxo_by_id(vtxo.id()).await).await.unwrap();
	assert_eq!(state.onchain_dead_by_txid, Some(spend_txid));
}

/// Non-continuation spend (txid != oor_spent_txid) cascades
/// onchain_dead_by_txid to forfeit descendants.
#[tokio::test]
async fn onchain_dead_by_txid_cascades_to_forfeits() {
	let (_ctx, db) = test_db("onchain_dead_by_txid_cascades_to_forfeits").await;

	let input = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());
	let forfeit_txid = dummy_txid(0xbb);

	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([input.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.unwrap();
	let update = VtxoTreeUpdate::new()
		.mark_vtxos_oor_spent([(input.id(), forfeit_txid)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.unwrap();

	let forfeit_vtxo = ServerVtxo::from(VTXO_VECTORS.round1_vtxo.clone());
	db.write(async |t| {
		t.execute(&format!("
			INSERT INTO vtxo (vtxo_id, vtxo_txid, vtxo, expiry, exit_delta, policy_type, policy,
				server_pubkey, amount, anchor_point, spend_state, created_at, updated_at)
			VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, '{}', NOW(), NOW())
		", SpendState::RoundForfeit), &[
			&forfeit_vtxo.id().to_string(),
			&forfeit_txid.to_string(),
			&ark::ProtocolEncoding::serialize(&forfeit_vtxo),
			&(forfeit_vtxo.expiry_height() as i32),
			&(forfeit_vtxo.exit_delta() as i32),
			&forfeit_vtxo.policy_type().to_string(),
			&ark::ProtocolEncoding::serialize(forfeit_vtxo.policy()),
			&forfeit_vtxo.server_pubkey().to_string(),
			&(forfeit_vtxo.amount().to_sat() as i64),
			&forfeit_vtxo.chain_anchor().to_string(),
		]).await?;
		Ok(())
	}).await.unwrap();

	db.write(async |t| t.add_vtxo_to_frontier(input.id()).await).await.unwrap();
	db.write(async |t| t.register_vtxo_confirmation(input.id(), 100).await).await.unwrap();

	let spend_txid = dummy_txid(0xcc);
	db.write(async |t| t.register_vtxo_spend(input.id(), 101, spend_txid).await).await.unwrap();

	let input_state = db.read(async |t| t.get_server_vtxo_by_id(input.id()).await).await.unwrap();
	assert_eq!(input_state.onchain_dead_by_txid, Some(spend_txid));

	let forfeit_state = db.read(async |t| t.get_server_vtxo_by_id(forfeit_vtxo.id()).await).await.unwrap();
	assert_eq!(forfeit_state.onchain_dead_by_txid, Some(spend_txid),
		"forfeit descendant inherits onchain_dead_by_txid");
}

/// Continuation case: when the spending txid matches the vtxo's
/// oor_spent_txid, the root is marked dead but descendants stay alive.
#[tokio::test]
async fn continuation_does_not_cascade_dead() {
	let (_ctx, db) = test_db("continuation_does_not_cascade_dead").await;

	let input = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());
	let oor_txid = dummy_txid(0xee);

	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([input.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.unwrap();
	let update = VtxoTreeUpdate::new()
		.mark_vtxos_oor_spent([(input.id(), oor_txid)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.unwrap();

	let forfeit_vtxo = ServerVtxo::from(VTXO_VECTORS.round1_vtxo.clone());
	db.write(async |t| {
		t.execute(&format!("
			INSERT INTO vtxo (vtxo_id, vtxo_txid, vtxo, expiry, exit_delta, policy_type, policy,
				server_pubkey, amount, anchor_point, spend_state, created_at, updated_at)
			VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, '{}', NOW(), NOW())
		", SpendState::RoundForfeit), &[
			&forfeit_vtxo.id().to_string(),
			&oor_txid.to_string(),
			&ark::ProtocolEncoding::serialize(&forfeit_vtxo),
			&(forfeit_vtxo.expiry_height() as i32),
			&(forfeit_vtxo.exit_delta() as i32),
			&forfeit_vtxo.policy_type().to_string(),
			&ark::ProtocolEncoding::serialize(forfeit_vtxo.policy()),
			&forfeit_vtxo.server_pubkey().to_string(),
			&(forfeit_vtxo.amount().to_sat() as i64),
			&forfeit_vtxo.chain_anchor().to_string(),
		]).await?;
		Ok(())
	}).await.unwrap();

	db.write(async |t| t.add_vtxo_to_frontier(input.id()).await).await.unwrap();
	db.write(async |t| t.register_vtxo_confirmation(input.id(), 100).await).await.unwrap();
	db.write(async |t| t.register_vtxo_spend(input.id(), 101, oor_txid).await).await.unwrap();

	let input_state = db.read(async |t| t.get_server_vtxo_by_id(input.id()).await).await.unwrap();
	assert_eq!(input_state.onchain_dead_by_txid, Some(oor_txid),
		"root is dead (its own UTXO was consumed)");

	let forfeit_state = db.read(async |t| t.get_server_vtxo_by_id(forfeit_vtxo.id()).await).await.unwrap();
	assert_eq!(forfeit_state.onchain_dead_by_txid, None,
		"continuation must not cascade dead marker to descendants");
}

/// Chain extension inserted AFTER a non-continuation on-chain spend
/// inherits onchain_dead_by_txid via propagate_onchain_dead.
#[tokio::test]
async fn chain_extension_inherits_onchain_dead_by_txid() {
	let (_ctx, db) = test_db("chain_extension_inherits_onchain_dead_by_txid").await;

	let input = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());
	let output = ServerVtxo::from(VTXO_VECTORS.round1_vtxo.clone());
	let spending_txid = output.point().txid;

	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([input.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.unwrap();
	let update = VtxoTreeUpdate::new()
		.mark_vtxos_oor_spent([(input.id(), spending_txid)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.unwrap();

	// Non-continuation: spend_txid differs from oor_spent_txid.
	db.write(async |t| t.add_vtxo_to_frontier(input.id()).await).await.unwrap();
	db.write(async |t| t.register_vtxo_confirmation(input.id(), 100).await).await.unwrap();
	let spend_txid = dummy_txid(0xff);
	db.write(async |t| t.register_vtxo_spend(input.id(), 101, spend_txid).await).await.unwrap();

	// Insert child after parent was on-chain-spent. propagate_onchain_dead
	// must mark it as dead.
	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([output.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.unwrap();

	let state = db.read(async |t| t.get_server_vtxo_by_id(output.id()).await).await.unwrap();
	assert_eq!(state.onchain_dead_by_txid, Some(spend_txid));
}

/// Reorg clears onchain_dead_by_txid on rolled-back rows AND on
/// descendants whose dead-marker root just got rolled back.
#[tokio::test]
async fn reorg_clears_onchain_dead_by_txid() {
	let (_ctx, db) = test_db("reorg_clears_onchain_dead_by_txid").await;

	let input = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());
	let forfeit_txid = dummy_txid(0xbb);

	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([input.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.unwrap();
	let update = VtxoTreeUpdate::new()
		.mark_vtxos_oor_spent([(input.id(), forfeit_txid)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.unwrap();

	let forfeit_vtxo = ServerVtxo::from(VTXO_VECTORS.round1_vtxo.clone());
	db.write(async |t| {
		t.execute(&format!("
			INSERT INTO vtxo (vtxo_id, vtxo_txid, vtxo, expiry, exit_delta, policy_type, policy,
				server_pubkey, amount, anchor_point, spend_state, created_at, updated_at)
			VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, '{}', NOW(), NOW())
		", SpendState::RoundForfeit), &[
			&forfeit_vtxo.id().to_string(),
			&forfeit_txid.to_string(),
			&ark::ProtocolEncoding::serialize(&forfeit_vtxo),
			&(forfeit_vtxo.expiry_height() as i32),
			&(forfeit_vtxo.exit_delta() as i32),
			&forfeit_vtxo.policy_type().to_string(),
			&ark::ProtocolEncoding::serialize(forfeit_vtxo.policy()),
			&forfeit_vtxo.server_pubkey().to_string(),
			&(forfeit_vtxo.amount().to_sat() as i64),
			&forfeit_vtxo.chain_anchor().to_string(),
		]).await?;
		Ok(())
	}).await.unwrap();

	db.write(async |t| t.add_vtxo_to_frontier(input.id()).await).await.unwrap();
	db.write(async |t| t.register_vtxo_confirmation(input.id(), 100).await).await.unwrap();
	let spend_txid = dummy_txid(0xcc);
	db.write(async |t| t.register_vtxo_spend(input.id(), 101, spend_txid).await).await.unwrap();

	let forfeit_state = db.read(async |t| t.get_server_vtxo_by_id(forfeit_vtxo.id()).await).await.unwrap();
	assert_eq!(forfeit_state.onchain_dead_by_txid, Some(spend_txid));

	db.write(async |t| t.reorg_frontier(100).await).await.unwrap();

	let input_state = db.read(async |t| t.get_server_vtxo_by_id(input.id()).await).await.unwrap();
	assert_eq!(input_state.onchain_dead_by_txid, None,
		"root cleared on reorg");

	let forfeit_state = db.read(async |t| t.get_server_vtxo_by_id(forfeit_vtxo.id()).await).await.unwrap();
	assert_eq!(forfeit_state.onchain_dead_by_txid, None,
		"descendant cleared on reorg via cascade");
}

/// register_vtxo_spend sets onchain_spent_kind = Continuation inline
/// when the spending txid matches oor_spent_txid.
#[tokio::test]
async fn register_vtxo_spend_marks_continuation_inline() {
	let (_ctx, db) = test_db("register_vtxo_spend_continuation_inline").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());

	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([vtxo.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.unwrap();

	let oor_txid = dummy_txid(0xee);
	let update = VtxoTreeUpdate::new()
		.mark_vtxos_oor_spent([(vtxo.id(), oor_txid)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.unwrap();

	db.write(async |t| t.add_vtxo_to_frontier(vtxo.id()).await).await.unwrap();
	db.write(async |t| t.register_vtxo_confirmation(vtxo.id(), 100).await).await.unwrap();
	db.write(async |t| t.register_vtxo_spend(vtxo.id(), 101, oor_txid).await).await.unwrap();

	let state = db.read(async |t| t.get_server_vtxo_by_id(vtxo.id()).await).await.unwrap();
	assert_eq!(state.onchain_spent_kind, Some(OnchainSpentKind::Continuation));
}

/// Non-continuation register_vtxo_spend leaves kind NULL — the watchman
/// classifies it later via bitcoind.
#[tokio::test]
async fn register_vtxo_spend_leaves_kind_null_for_non_continuation() {
	let (_ctx, db) = test_db("register_vtxo_spend_kind_null_non_continuation").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());

	let update = VtxoTreeUpdate::new()
		.insert_spendable_vtxos([vtxo.clone()]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.unwrap();

	let oor_txid = dummy_txid(0x11);
	let update = VtxoTreeUpdate::new()
		.mark_vtxos_oor_spent([(vtxo.id(), oor_txid)]);
	db.write(async |t| t.execute_vtxo_tree_update(update).await).await.unwrap();

	let exit_txid = dummy_txid(0x22);
	db.write(async |t| t.add_vtxo_to_frontier(vtxo.id()).await).await.unwrap();
	db.write(async |t| t.register_vtxo_confirmation(vtxo.id(), 100).await).await.unwrap();
	db.write(async |t| t.register_vtxo_spend(vtxo.id(), 101, exit_txid).await).await.unwrap();

	let state = db.read(async |t| t.get_server_vtxo_by_id(vtxo.id()).await).await.unwrap();
	assert_eq!(state.onchain_spent_kind, None,
		"non-continuation: kind stays NULL until the watchman classifies");
}

/// set_onchain_spent_kind updates only the directly-spent vtxo.
#[tokio::test]
async fn set_onchain_spent_kind_updates_direct() {
	let (_ctx, db) = test_db("set_onchain_spent_kind_updates_direct").await;

	let vtxo = ServerVtxo::from(VTXO_VECTORS.board_vtxo.clone());
	db.write(async |t| t.upsert_vtxos(&[vtxo.clone()]).await).await.unwrap();
	db.write(async |t| t.add_vtxo_to_frontier(vtxo.id()).await).await.unwrap();
	db.write(async |t| t.register_vtxo_confirmation(vtxo.id(), 100).await).await.unwrap();

	let spend_txid = dummy_txid(0xdd);
	db.write(async |t| t.register_vtxo_spend(vtxo.id(), 101, spend_txid).await).await.unwrap();

	db.write(async |t| t.set_onchain_spent_kind(spend_txid, OnchainSpentKind::Swept).await).await.unwrap();

	let state = db.read(async |t| t.get_server_vtxo_by_id(vtxo.id()).await).await.unwrap();
	assert_eq!(state.onchain_spent_kind, Some(OnchainSpentKind::Swept));
}
