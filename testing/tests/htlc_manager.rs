use std::str::FromStr;

use ark_testing::TestContext;
use bitcoin::Amount;
use bitcoin::secp256k1::PublicKey;

use ark::VtxoId;
use ark::lightning::{PaymentHash, Preimage};

use server::database::htlc_manager::{HtlcDirection, ServerHtlc};

#[tokio::test]
async fn test_store_and_retrieve_ark_htlc() {
	let ctx = TestContext::new("htlc_manager_ark").await;
	let srv = ctx.new_server_with_cfg("server", None, |_| {}).await;
	let db = srv.database();

	let vtxo_id = VtxoId::from_slice(&[1u8; 36]).unwrap();
	let payment_hash = PaymentHash::from([2u8; 32]);
	let user_pubkey = PublicKey::from_str(
		"020000000000000000000000000000000000000000000000000000000000000001"
	).unwrap();

	let htlc = ServerHtlc::ArkHtlc {
		vtxo_id,
		direction: HtlcDirection::Incoming,
		payment_hash,
		amount: Amount::from_sat(50000),
		expiry: 800000,
		user_pubkey,
	};

	let (htlc_id, _checkpoint) = db.htlcs().store_htlc(htlc.clone()).await.unwrap();

	// Retrieve by ID
	let retrieved = db.htlcs().get_htlc(htlc_id).await.unwrap().unwrap();
	assert_eq!(retrieved.id, htlc_id);
	assert_eq!(retrieved.htlc, htlc);

	// Retrieve by payment hash
	let by_hash = db.htlcs().get_htlcs_by_payment_hash(payment_hash).await.unwrap();
	assert_eq!(by_hash.len(), 1);
	assert_eq!(by_hash[0].id, htlc_id);
	assert_eq!(by_hash[0].htlc, htlc);
}

#[tokio::test]
async fn test_store_and_retrieve_cln_htlc() {
	let ctx = TestContext::new("htlc_manager_cln").await;
	let srv = ctx.new_server_with_cfg("server", None, |_| {}).await;
	let db = srv.database();

	let payment_hash = PaymentHash::from([3u8; 32]);

	let htlc = ServerHtlc::ClnHtlc {
		direction: HtlcDirection::Outgoing,
		payment_hash,
		amount: Amount::from_sat(100000),
		expiry: 850000,
		node_id: 1,
	};

	let (htlc_id, _checkpoint) = db.htlcs().store_htlc(htlc.clone()).await.unwrap();

	let retrieved = db.htlcs().get_htlc(htlc_id).await.unwrap().unwrap();
	assert_eq!(retrieved.id, htlc_id);
	assert_eq!(retrieved.htlc, htlc);
}

#[tokio::test]
async fn test_get_htlcs_by_payment_hash_multiple() {
	let ctx = TestContext::new("htlc_manager_multiple").await;
	let srv = ctx.new_server_with_cfg("server", None, |_| {}).await;
	let db = srv.database();

	let payment_hash = PaymentHash::from([4u8; 32]);
	let vtxo_id = VtxoId::from_slice(&[5u8; 36]).unwrap();
	let user_pubkey = PublicKey::from_str(
		"020000000000000000000000000000000000000000000000000000000000000002"
	).unwrap();

	// Store incoming CLN HTLC
	let htlc1 = ServerHtlc::ClnHtlc {
		direction: HtlcDirection::Incoming,
		payment_hash,
		amount: Amount::from_sat(100000),
		expiry: 900000,
		node_id: 1,
	};
	db.htlcs().store_htlc(htlc1.clone()).await.unwrap();

	// Store outgoing Ark HTLC
	let htlc2 = ServerHtlc::ArkHtlc {
		vtxo_id,
		direction: HtlcDirection::Outgoing,
		payment_hash,
		amount: Amount::from_sat(95000),
		expiry: 895000,
		user_pubkey,
	};
	db.htlcs().store_htlc(htlc2.clone()).await.unwrap();

	let htlcs = db.htlcs().get_htlcs_by_payment_hash(payment_hash).await.unwrap();
	assert_eq!(htlcs.len(), 2);
	assert_eq!(htlcs[0].htlc, htlc1);
	assert_eq!(htlcs[1].htlc, htlc2);
}

#[tokio::test]
async fn test_remove_htlc() {
	let ctx = TestContext::new("htlc_manager_remove").await;
	let srv = ctx.new_server_with_cfg("server", None, |_| {}).await;
	let db = srv.database();

	let payment_hash = PaymentHash::from([6u8; 32]);
	let htlc = ServerHtlc::ClnHtlc {
		direction: HtlcDirection::Incoming,
		payment_hash,
		amount: Amount::from_sat(50000),
		expiry: 850000,
		node_id: 1,
	};

	let (htlc_id, _checkpoint) = db.htlcs().store_htlc(htlc).await.unwrap();

	// Verify it exists
	assert!(db.htlcs().get_htlc(htlc_id).await.unwrap().is_some());

	// Remove it
	db.htlcs().remove_htlc(htlc_id).await.unwrap();

	// Verify it's gone
	assert!(db.htlcs().get_htlc(htlc_id).await.unwrap().is_none());
}

#[tokio::test]
async fn test_htlc_store_then_settle() {
	let ctx = TestContext::new("htlc_manager_htlc_settle").await;
	let srv = ctx.new_server_with_cfg("server", None, |_| {}).await;
	let db = srv.database();

	let preimage = Preimage::from([8u8; 32]);
	let payment_hash = preimage.compute_payment_hash();

	// Store HTLC payment hash first (Lightning Network payment, preimage not yet known)
	db.payment_hashes().store_htlc(payment_hash).await.unwrap();

	// Preimage should be None
	assert!(db.payment_hashes().get_revealed_preimage(payment_hash).await.unwrap().is_none());

	// Now settle the HTLC with the preimage
	db.payment_hashes().settle_htlc(preimage).await.unwrap();

	// Retrieve it
	let retrieved = db.payment_hashes().get_revealed_preimage(payment_hash).await.unwrap().unwrap();
	assert_eq!(retrieved, preimage);

	// Settling again is idempotent
	db.payment_hashes().settle_htlc(preimage).await.unwrap();
	let retrieved2 = db.payment_hashes().get_revealed_preimage(payment_hash).await.unwrap().unwrap();
	assert_eq!(retrieved2, preimage);
}

#[tokio::test]
async fn test_settle_htlc_directly() {
	let ctx = TestContext::new("htlc_manager_settle_direct").await;
	let srv = ctx.new_server_with_cfg("server", None, |_| {}).await;
	let db = srv.database();

	let preimage = Preimage::from([9u8; 32]);
	let payment_hash = preimage.compute_payment_hash();

	// Initially no preimage
	assert!(db.payment_hashes().get_revealed_preimage(payment_hash).await.unwrap().is_none());

	// Settle HTLC directly (creates entry with kind='ln')
	db.payment_hashes().settle_htlc(preimage).await.unwrap();

	// Retrieve it
	let retrieved = db.payment_hashes().get_revealed_preimage(payment_hash).await.unwrap().unwrap();
	assert_eq!(retrieved, preimage);
}

#[tokio::test]
async fn test_hark_store_then_reveal() {
	let ctx = TestContext::new("htlc_manager_hark").await;
	let srv = ctx.new_server_with_cfg("server", None, |_| {}).await;
	let db = srv.database();

	let preimage = Preimage::from([10u8; 32]);
	let payment_hash = preimage.compute_payment_hash();

	// Store hArk payment with preimage (not yet revealed)
	db.payment_hashes().store_hark(preimage).await.unwrap();

	// Preimage should NOT be retrievable yet (not revealed)
	assert!(db.payment_hashes().get_revealed_preimage(payment_hash).await.unwrap().is_none());

	// Reveal the hArk payment and get preimage back
	let (revealed, _checkpoint) = db.payment_hashes().reveal_hark(payment_hash).await.unwrap();
	assert_eq!(revealed, preimage);

	// Now preimage should be retrievable
	let retrieved = db.payment_hashes().get_revealed_preimage(payment_hash).await.unwrap().unwrap();
	assert_eq!(retrieved, preimage);

	// Revealing again is idempotent and returns the preimage
	let (revealed_again, _checkpoint) = db.payment_hashes().reveal_hark(payment_hash).await.unwrap();
	assert_eq!(revealed_again, preimage);
}

#[tokio::test]
async fn test_store_htlc_refuses_hark() {
	let ctx = TestContext::new("htlc_manager_refuse_hark").await;
	let srv = ctx.new_server_with_cfg("server", None, |_| {}).await;
	let db = srv.database();

	let preimage = Preimage::from([11u8; 32]);
	let payment_hash = preimage.compute_payment_hash();

	// Store as hArk
	db.payment_hashes().store_hark(preimage).await.unwrap();

	// Attempting to store as HTLC should fail
	let result = db.payment_hashes().store_htlc(payment_hash).await;
	assert!(result.is_err());
}

#[tokio::test]
async fn test_store_hark_refuses_htlc() {
	let ctx = TestContext::new("htlc_manager_refuse_htlc").await;
	let srv = ctx.new_server_with_cfg("server", None, |_| {}).await;
	let db = srv.database();

	let preimage = Preimage::from([12u8; 32]);
	let payment_hash = preimage.compute_payment_hash();

	// Store as HTLC
	db.payment_hashes().store_htlc(payment_hash).await.unwrap();

	// Attempting to store as hArk should fail
	let result = db.payment_hashes().store_hark(preimage).await;
	assert!(result.is_err());
}

#[tokio::test]
async fn test_store_htlc_idempotent() {
	let ctx = TestContext::new("htlc_manager_htlc_idempotent").await;
	let srv = ctx.new_server_with_cfg("server", None, |_| {}).await;
	let db = srv.database();

	let payment_hash = PaymentHash::from([13u8; 32]);

	// Store HTLC multiple times should be idempotent
	db.payment_hashes().store_htlc(payment_hash).await.unwrap();
	db.payment_hashes().store_htlc(payment_hash).await.unwrap();
	db.payment_hashes().store_htlc(payment_hash).await.unwrap();
}

#[tokio::test]
async fn test_store_hark_idempotent() {
	let ctx = TestContext::new("htlc_manager_hark_idempotent").await;
	let srv = ctx.new_server_with_cfg("server", None, |_| {}).await;
	let db = srv.database();

	let preimage = Preimage::from([14u8; 32]);

	// Store hArk multiple times should be idempotent
	db.payment_hashes().store_hark(preimage).await.unwrap();
	db.payment_hashes().store_hark(preimage).await.unwrap();
	db.payment_hashes().store_hark(preimage).await.unwrap();
}

#[tokio::test]
async fn test_get_all_htlcs() {
	let ctx = TestContext::new("htlc_manager_get_all").await;
	let srv = ctx.new_server_with_cfg("server", None, |_| {}).await;
	let db = srv.database();

	let payment_hash1 = PaymentHash::from([9u8; 32]);
	let payment_hash2 = PaymentHash::from([10u8; 32]);

	let htlc1 = ServerHtlc::ClnHtlc {
		direction: HtlcDirection::Incoming,
		payment_hash: payment_hash1,
		amount: Amount::from_sat(50000),
		expiry: 850000,
		node_id: 1,
	};

	let htlc2 = ServerHtlc::ClnHtlc {
		direction: HtlcDirection::Outgoing,
		payment_hash: payment_hash2,
		amount: Amount::from_sat(75000),
		expiry: 860000,
		node_id: 2,
	};

	let (id1, _checkpoint) = db.htlcs().store_htlc(htlc1.clone()).await.unwrap();
	let (id2, _checkpoint) = db.htlcs().store_htlc(htlc2.clone()).await.unwrap();

	let all_htlcs = db.htlcs().get_all_htlcs().await.unwrap();

	// Find our HTLCs
	let found1 = all_htlcs.iter().find(|row| row.id == id1);
	let found2 = all_htlcs.iter().find(|row| row.id == id2);

	assert!(found1.is_some());
	assert!(found2.is_some());
	assert_eq!(found1.unwrap().htlc, htlc1);
	assert_eq!(found2.unwrap().htlc, htlc2);
}
