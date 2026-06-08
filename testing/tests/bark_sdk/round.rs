use ark::ProtocolEncoding;
use ark::attestations::DelegatedRoundParticipationAttestation;
use ark::tree::signed::UnlockHash;
use bark::movement::MovementStatus;
use bitcoin::hashes::Hash;
use log::info;

use ark_testing::{TestContext, btc, sat, secs};
use ark_testing::constants::{BOARD_CONFIRMATIONS, ROUND_CONFIRMATIONS};
use ark_testing::util::FutureExt;
use server_log::RoundFinished;
use server_rpc::protos;

#[tokio::test]
async fn accept_delegated_participation_via_mailbox() {
	//! Exercise the path where a delegator submits a round participation on
	//! our behalf — the wallet has no local round state, only a
	//! `RoundParticipationCompleted` mailbox message after the round runs.
	//!
	//! We simulate the delegator by registering the input VTXO chains and
	//! invoking `submit_round_participation` directly against the server's
	//! public RPC, with our wallet's own attestations and mailbox identifier.
	//! The wallet sees the participation only after the round runs, via the
	//! mailbox.
	//!
	//! The mailbox handler must then:
	//!   1. Fetch the participation status by `unlock_hash` from the server.
	//!   2. Validate the (still hash-locked) output VTXOs and the fee.
	//!   3. Create a delegated `RoundState` and run it to completion.

	let ctx = TestContext::new(
		"bark_sdk/accept_delegated_participation_via_mailbox",
	).await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;

	let board_amount = sat(800_000);
	let wallet = ctx.bark_sdk("bark", &srv)
		.boarded(board_amount)
		.cfg(|cfg| {
			// Accept the round funding tx as soon as it hits the mempool so
			// the test doesn't need to drive block generation between the
			// trigger and the mailbox sync.
			cfg.round_tx_required_confirmations = 0;
		})
		.create().await;

	let spendable = wallet.spendable_vtxos().await.expect("spendable_vtxos");
	let original_ids: Vec<_> = spendable.iter().map(|v| v.vtxo.id()).collect();
	assert_eq!(original_ids.len(), 1, "test assumes a single boarded vtxo");

	// Build the participation locally but submit it manually so no local
	// round state is created — this is the "delegator on our behalf" case.
	let participation = wallet.build_refresh_participation(original_ids.clone()).await
		.expect("build_refresh_participation")
		.expect("vtxos must be present");

	wallet.register_vtxo_transactions_with_server(&participation.inputs).await
		.expect("register_vtxo_transactions_with_server");

	let mut input_vtxos = Vec::with_capacity(participation.inputs.len());
	for vtxo in participation.inputs.iter() {
		let keypair = wallet.get_vtxo_key(vtxo).await.expect("get_vtxo_key");
		let attestation = DelegatedRoundParticipationAttestation::new(
			vtxo.id(), &participation.outputs, &keypair,
		);
		input_vtxos.push(protos::InputVtxo {
			vtxo_id: vtxo.id().to_bytes().to_vec(),
			attestation: attestation.serialize(),
		});
	}
	let vtxo_requests = participation.outputs.iter()
		.map(|r| protos::VtxoRequest {
			policy: r.policy.serialize(),
			amount: r.amount.to_sat(),
		})
		.collect::<Vec<_>>();

	let mut public_rpc = srv.get_public_rpc().await;
	let mailbox_id = wallet.mailbox_identifier();
	let resp = public_rpc.submit_round_participation(
		protos::RoundParticipationRequest {
			input_vtxos,
			vtxo_requests,
			unblinded_mailbox_id: Some(mailbox_id.serialize()),
		},
	).await.expect("submit_round_participation").into_inner();
	let unlock_hash = UnlockHash::from_slice(&resp.unlock_hash)
		.expect("unlock_hash from server");

	// Sanity: the wallet doesn't know about this participation yet.
	assert!(wallet.pending_round_states().await.unwrap().is_empty(),
		"wallet should have no local round state before the mailbox sync");

	// Trigger the round and wait for it to settle so the server posts the
	// completion message to our mailbox.
	let mut log_round_finished = srv.subscribe_log::<RoundFinished>();
	srv.trigger_round().await;
	log_round_finished.recv().wait(secs(30)).await
		.expect("round should finish");

	// Confirm the round funding tx so the wallet's chain source sees it
	// before we drive the mailbox flow. Otherwise the funding-tx
	// confirmation check inside `progress_delegated` may bail with the
	// tx still NotFound in the chain source.
	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;

	// The full integration path: sync_mailbox -> try_accept_delegated_participation
	// (creates the round state) -> sync_pending_rounds (forfeits inputs and
	// unlocks outputs).
	wallet.sync_mailbox().await.expect("sync_mailbox");

	// Inputs should now be gone and replaced by the round's output VTXO.
	let after = wallet.spendable_vtxos().await.expect("spendable_vtxos after");
	assert_eq!(after.len(), 1, "expected exactly one refreshed vtxo");
	let new_id = after[0].vtxo.id();
	assert_ne!(new_id, original_ids[0],
		"new vtxo should differ from the forfeited input");

	// No pending state should remain after a successful completion.
	assert!(wallet.pending_round_states().await.unwrap().is_empty(),
		"round state should be cleaned up after completion");

	// The unlock_hash should no longer have a pending participation server-side.
	let status = public_rpc.round_participation_status(
		protos::RoundParticipationStatusRequest {
			unlock_hash: unlock_hash.to_byte_array().to_vec(),
		},
	).await.expect("round_participation_status").into_inner();
	assert_eq!(
		status.status,
		protos::RoundParticipationStatus::RoundPartReleased as i32,
		"server should have released the participation",
	);
}

#[tokio::test]
async fn test_delegated_refresh() {
	//! End-to-end delegated refresh from the bark client's view:
	//! submit, trigger, confirm, sync — wallet only learns about the
	//! round on mailbox sync.

	let ctx = TestContext::new("bark_sdk/test_delegated_refresh").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let wallet = ctx.bark_sdk("bark", &srv).boarded(sat(800_000)).create().await;

	let input_id = wallet.spendable_vtxos().await.unwrap()[0].vtxo.id();

	assert!(wallet.refresh_vtxos_delegated([input_id]).await.unwrap(),
		"should submit a delegated participation");

	// Submit doesn't write anything locally and a sync before the round
	// runs is a no-op.
	wallet.sync_pending_rounds().await.expect("sync_pending_rounds");
	assert!(wallet.pending_round_states().await.unwrap().is_empty());
	wallet.sync_pending_rounds().await.expect("sync_pending_rounds");
	assert!(wallet.pending_round_states().await.unwrap().is_empty());

	let mut log_round_finished = srv.subscribe_log::<RoundFinished>();
	srv.trigger_round().await;
	log_round_finished.recv().wait(secs(30)).await.expect("round finished");

	// After the round runs, sync pulls the mailbox completion and
	// accepts the participation locally. The funding tx isn't confirmed
	// yet so the state stays pending — not yet finalized.
	wallet.sync_pending_rounds().await.expect("sync_pending_rounds");
	let pending = wallet.pending_round_states().await.unwrap();
	assert_eq!(pending.len(), 1,
		"sync should have accepted the participation as a pending round");
	let state = pending[0].state();
	assert!(state.unlock_hash().is_some(), "delegated round has an unlock_hash");
	assert!(state.funding_tx().is_none(),
		"funding tx isn't promoted into the state until forfeit completes");
	assert_eq!(state.participation().inputs.len(), 1);
	assert_eq!(state.participation().inputs[0].id(), input_id);
	assert_eq!(state.participation().outputs.len(), 1);
	assert!(state.pending_balance() > sat(0),
		"pending balance reflects the in-flight refresh output");

	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;

	// Funding tx is now confirmed; progressing the pending rounds is
	// enough to complete the round (forfeit + preimage). No mailbox
	// activity needed at this point.
	wallet.sync_pending_rounds().await.expect("sync_pending_rounds");
	assert!(wallet.pending_round_states().await.unwrap().is_empty());

	let output_id = wallet.spendable_vtxos().await.unwrap()[0].vtxo.id();
	assert_ne!(output_id, input_id);

	let refresh = wallet.history().await.unwrap().into_iter()
		.find(|m| m.subsystem.kind == "refresh")
		.expect("refresh movement");
	assert_eq!(refresh.status, MovementStatus::Successful);
	assert_eq!(refresh.input_vtxos, vec![input_id]);
	assert_eq!(refresh.output_vtxos, vec![output_id]);
}

#[tokio::test]
async fn self_signed_takes_priority_over_delegated_refresh() {
	//! When a wallet has both a delegated participation (over {a, b}) and a
	//! self-signed interactive refresh (over {b, c}) referencing the same
	//! vtxo b, the interactive refresh wins: b and c are refreshed in the
	//! triggered round, while a is left untouched and stays spendable.

	let ctx = TestContext::new(
		"bark_sdk/self_signed_takes_priority_over_delegated_refresh",
	).await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let (wallet, mut onchain) = ctx.bark_sdk("bark", &srv)
		.funded(btc(4))
		.create_with_onchain().await;

	// Board three separate 1 BTC vtxos.
	for _ in 0..3 {
		wallet.board_amount(&mut onchain, btc(1)).await.expect("board_amount");
	}
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	wallet.sync().await;

	let mut spendable_ids: Vec<_> = wallet.spendable_vtxos().await.unwrap()
		.iter().map(|v| v.vtxo.id()).collect();
	spendable_ids.sort();
	let [vtxo_a, vtxo_b, vtxo_c]: [_; 3] = spendable_ids.try_into()
		.expect("should have exactly three boarded vtxos");

	// Schedule a delegated refresh for {a, b}.
	assert!(wallet.refresh_vtxos_delegated([vtxo_a, vtxo_b]).await
		.expect("refresh_vtxos_delegated"));

	// Run the self-signed (interactive) refresh of {b, c} in the
	// background; it will subscribe to round events and pick up the
	// in-progress round we trigger below.
	let interactive = {
		let wallet = wallet.clone();
		tokio::spawn(async move {
			wallet.refresh_vtxos([vtxo_b, vtxo_c]).await
		})
	};

	let mut log_round_finished = srv.subscribe_log::<RoundFinished>();
	srv.trigger_round().await;
	let finished = log_round_finished.recv().wait(secs(30)).await
		.expect("round should finish");
	info!("round finished with {} input vtxos", finished.nb_input_vtxos);

	let _ = interactive.await.expect("join interactive task")
		.expect("interactive refresh");

	ctx.generate_blocks(ROUND_CONFIRMATIONS).await;
	wallet.sync().await;

	let after_ids: Vec<_> = wallet.spendable_vtxos().await.unwrap()
		.iter().map(|v| v.vtxo.id()).collect();

	// vtxo_a stays spendable: the delegated participation didn't make
	// it into the round because the interactive flow took priority on
	// the overlapping vtxo b.
	assert!(after_ids.contains(&vtxo_a),
		"vtxo_a should still be spendable (delegated participation didn't proceed)");
	// vtxo_b and vtxo_c are gone — refreshed by the interactive round.
	assert!(!after_ids.contains(&vtxo_b),
		"vtxo_b should have been refreshed by the interactive round");
	assert!(!after_ids.contains(&vtxo_c),
		"vtxo_c should have been refreshed by the interactive round");

	assert_eq!(finished.nb_input_vtxos, 2,
		"round should have forfeited exactly vtxo_b and vtxo_c");
}
