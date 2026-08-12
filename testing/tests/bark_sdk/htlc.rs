//! Tests for htlc contracts between two users (see `bark::HtlcWallet`).

use bitcoin::Amount;

use ark::lightning::Preimage;

use ark_testing::{TestContext, btc, sat};
use bark::exit::ExitState;

const HTLC_AMOUNT: Amount = Amount::from_sat(300_000);

#[tokio::test]
async fn htlc_claim_flow() {
	let ctx = TestContext::new("bark_sdk/htlc_claim_flow").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;

	let board_amount = btc(1);
	let alice = ctx.bark_sdk("alice", &srv).boarded(board_amount).create().await;
	let bob = ctx.bark_sdk("bob", &srv).create().await;

	let preimage = Preimage::random();
	let payment_hash = preimage.compute_payment_hash();
	let (bob_keypair, _) = bob.derive_store_next_keypair().await.expect("derive key");

	// Alice funds the contract and hands the vtxo to Bob out-of-band.
	let tip = ctx.generate_blocks(1).await;
	let htlc_vtxo = alice.htlc().create_htlc(
		HTLC_AMOUNT, bob_keypair.public_key(), payment_hash, tip + 64,
	).await.expect("create htlc");

	let balance = alice.balance().await.expect("balance");
	assert_eq!(balance.spendable, board_amount - HTLC_AMOUNT);

	// A preimage that doesn't match the contract is rejected on import.
	let wrong_preimage = Preimage::random();
	bob.htlc().import_htlc(&htlc_vtxo, Some(wrong_preimage)).await
		.expect_err("import with wrong preimage must fail");

	bob.htlc().import_htlc(&htlc_vtxo, None).await.expect("import htlc");
	assert_eq!(bob.htlc().htlc_vtxos().await.expect("htlc vtxos").len(), 1);
	// The htlc vtxo never counts towards the spendable balance.
	assert_eq!(bob.balance().await.expect("balance").spendable, Amount::ZERO);

	// A claim with the wrong preimage doesn't even reach the server.
	bob.htlc().claim_htlc(&[htlc_vtxo.id()], wrong_preimage).await
		.expect_err("claim with wrong preimage must fail");

	// Bob claims the contract by revealing the preimage.
	let claimed = bob.htlc().claim_htlc(&[htlc_vtxo.id()], preimage).await
		.expect("claim htlc");
	assert_eq!(claimed.iter().map(|v| v.amount()).sum::<Amount>(), HTLC_AMOUNT);
	assert_eq!(bob.balance().await.expect("balance").spendable, HTLC_AMOUNT);
	assert!(bob.htlc().htlc_vtxos().await.expect("htlc vtxos").is_empty());

	// The claimed vtxo is a regular spendable vtxo: an onward arkoor
	// send with an htlc transition in its genesis must be accepted.
	let address = alice.new_address().await.expect("new address");
	bob.send_arkoor_payment(&address, sat(100_000)).await.expect("onward send");
}

#[tokio::test]
async fn htlc_refund_flow() {
	let ctx = TestContext::new("bark_sdk/htlc_refund_flow").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;

	let board_amount = btc(1);
	let alice = ctx.bark_sdk("alice", &srv).boarded(board_amount).create().await;
	let bob = ctx.bark_sdk("bob", &srv).create().await;

	let preimage = Preimage::random();
	let (bob_keypair, _) = bob.derive_store_next_keypair().await.expect("derive key");

	let tip = ctx.generate_blocks(1).await;
	let htlc_expiry = tip + 16;
	let htlc_vtxo = alice.htlc().create_htlc(
		HTLC_AMOUNT, bob_keypair.public_key(), preimage.compute_payment_hash(), htlc_expiry,
	).await.expect("create htlc");

	// The server refuses to cosign the refund before the htlc expiry.
	let err = alice.htlc().refund_htlc(&[htlc_vtxo.id()]).await
		.expect_err("refund before expiry must fail");
	assert!(format!("{:#}", err).contains("not expired"), "unexpected error: {:#}", err);

	// Once the expiry passed, the refund is granted without any
	// cooperation from the claim party.
	ctx.generate_blocks(20).await;
	let refunded = alice.htlc().refund_htlc(&[htlc_vtxo.id()]).await
		.expect("refund htlc");
	assert_eq!(refunded.iter().map(|v| v.amount()).sum::<Amount>(), HTLC_AMOUNT);
	assert_eq!(alice.balance().await.expect("balance").spendable, board_amount);
}

#[tokio::test]
async fn htlc_claim_after_expiry_allowed() {
	let ctx = TestContext::new("bark_sdk/htlc_claim_after_expiry_allowed").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;

	let alice = ctx.bark_sdk("alice", &srv).boarded(btc(1)).create().await;
	let bob = ctx.bark_sdk("bob", &srv).create().await;

	let preimage = Preimage::random();
	let (bob_keypair, _) = bob.derive_store_next_keypair().await.expect("derive key");

	let tip = ctx.generate_blocks(1).await;
	let htlc_vtxo = alice.htlc().create_htlc(
		HTLC_AMOUNT, bob_keypair.public_key(), preimage.compute_payment_hash(), tip + 16,
	).await.expect("create htlc");
	bob.htlc().import_htlc(&htlc_vtxo, Some(preimage)).await.expect("import htlc");

	// There is no expiry condition on the claim: after expiry, cooperative
	// execution is first-come-first-served between the two parties.
	ctx.generate_blocks(20).await;
	bob.htlc().claim_htlc(&[htlc_vtxo.id()], preimage).await
		.expect("claim after expiry should still be granted");
	assert_eq!(bob.balance().await.expect("balance").spendable, HTLC_AMOUNT);

	// The refund party is too late now.
	alice.htlc().refund_htlc(&[htlc_vtxo.id()]).await
		.expect_err("refund of a claimed htlc must fail");
}

#[tokio::test]
async fn htlc_expiry_bounds_enforced() {
	let ctx = TestContext::new("bark_sdk/htlc_expiry_bounds_enforced").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;

	let alice = ctx.bark_sdk("alice", &srv).boarded(btc(1)).create().await;
	let bob = ctx.bark_sdk("bob", &srv).create().await;

	let preimage = Preimage::random();
	let (bob_keypair, _) = bob.derive_store_next_keypair().await.expect("derive key");

	// An expiry at or below the chain tip is refused client-side.
	let tip = ctx.generate_blocks(1).await;
	alice.htlc().create_htlc(
		HTLC_AMOUNT, bob_keypair.public_key(), preimage.compute_payment_hash(), tip,
	).await.expect_err("htlc expiry at the chain tip must fail");

	// An expiry beyond the ark expiry of the funding vtxo is refused by
	// the server: the contract cannot outlive the vtxo that funds it.
	// The test context uses a vtxo lifetime of 432 blocks.
	let err = alice.htlc().create_htlc(
		HTLC_AMOUNT, bob_keypair.public_key(), preimage.compute_payment_hash(), tip + 10_000,
	).await.expect_err("htlc expiry past the ark expiry must fail");
	assert!(format!("{:#}", err).contains("ark expiry"), "unexpected error: {:#}", err);
}

/// The refund leaf is guarded by an absolute locktime (`htlc_expiry`) as well
/// as a relative delay. If the exit machinery honours only the relative delay,
/// it reports the refund claimable early and builds a spend whose `lock_time`
/// is below the CLTV — fully signed, but consensus-invalid.
///
/// This is the path a refund party is forced onto when the counterparty
/// vanishes, so it must hold without any cooperation at all.
#[tokio::test]
async fn htlc_refund_unilateral_exit_respects_the_absolute_expiry() {
	let ctx = TestContext::new("bark_sdk/htlc_refund_unilateral_exit_respects_the_absolute_expiry").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;

	let alice = ctx.bark_sdk("alice", &srv).boarded(btc(1)).create().await;
	let bob = ctx.bark_sdk("bob", &srv).create().await;

	let preimage = Preimage::random();
	let (bob_keypair, _) = bob.derive_store_next_keypair().await.expect("derive key");

	let tip = ctx.generate_blocks(1).await;
	// Far enough out that the absolute expiry, and not the exit delta, is the
	// binding constraint on the refund leg.
	let htlc_expiry = tip + 200;
	let htlc_vtxo = alice.htlc().create_htlc(
		HTLC_AMOUNT, bob_keypair.public_key(), preimage.compute_payment_hash(), htlc_expiry,
	).await.expect("create htlc");

	// Bob never claims, and the server is gone, so the cosigned refund is
	// unavailable. The unilateral refund leaf is Alice's only way out.
	srv.stop().await.unwrap();

	alice.exit_mgr().start_exit_for_vtxos(&[htlc_vtxo.to_bare()]).await
		.expect("start unilateral exit");

	// Drive the exit chain onto the chain, one package per depth level.
	for _ in 0..25 {
		alice.progress_exits().await.expect("progress exits");
		ctx.generate_blocks(1).await;
	}

	let ev = alice.exit_mgr().get_exit_vtxo(htlc_vtxo.id()).await
		.expect("exit vtxo is tracked");
	match ev.state() {
		ExitState::AwaitingDelta(s) => assert!(
			s.claimable_height >= htlc_expiry,
			"refund reported claimable at {}, but its CLTV requires {}",
			s.claimable_height, htlc_expiry,
		),
		other => panic!("expected AwaitingDelta while the CLTV is unmet, got {other:?}"),
	}
}
