
use ark::fees::{BoardFees, PpmFeeRate};
use bark_json::movements::MovementStatus;
use bark_json::primitives::VtxoStateInfo;
use bitcoin::Amount;
use server_rpc::protos;

use ark_testing::{btc, sat, TestContext};
use ark_testing::constants::BOARD_CONFIRMATIONS;
use ark_testing::daemon::captaind::{self, ArkClient};

use super::helpers::wait_for_boards_synced;

#[tokio::test]
async fn send_onchain_failure_restores_vtxo_state_barkd() {
	/// Proxy that rejects prepare_offboard while forwarding all other RPCs.
	/// This causes send_onchain to fail AFTER the arkoor consolidation step
	/// has already modified VTXO state (originals marked Spent, new ones Locked).
	#[derive(Clone)]
	struct RejectOffboardProxy;

	#[async_trait::async_trait]
	impl captaind::proxy::ArkRpcProxy for RejectOffboardProxy {
		async fn prepare_offboard(
			&self, _upstream: &mut ArkClient, _req: protos::PrepareOffboardRequest,
		) -> Result<protos::PrepareOffboardResponse, tonic::Status> {
			Err(tonic::Status::internal("simulated offboard failure"))
		}
	}

	let ctx = TestContext::new("barkd/send_onchain_failure_restores_vtxo_state_barkd").await;
	let srv = ctx.captaind("server").funded(btc(10)).cfg(|cfg| {
		cfg.fees.board = BoardFees {
			min_fee: Amount::ZERO,
			base_fee: sat(100),
			ppm: PpmFeeRate::ONE_PERCENT,
		};
	}).create().await;

	// Start proxy before creating barkd so the daemon connects through it.
	let proxy = srv.start_proxy_no_mailbox(RejectOffboardProxy).await;

	let proxy_addr = proxy.address.clone();
	let barkd = ctx.barkd("barkd1", &srv)
		.cfg(move |c| c.server_address = proxy_addr)
		.funded(sat(1_000_000))
		.create().await;

	let board = barkd.board_amount(sat(800_000)).await;
	let expected_net = sat(791_900);
	assert_eq!(board.amount, expected_net, "board net amount should match expected");

	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	wait_for_boards_synced(&barkd).await;

	let balance_before = barkd.bark_balance().await.spendable;
	assert_eq!(balance_before, expected_net,
		"spendable balance should equal boarded net amount after round");

	let dest = barkd.onchain_address().await;
	let result = barkd.try_send_onchain(&dest.to_string(), sat(300_000)).await;
	assert!(result.is_err(), "send_onchain should fail when prepare_offboard is rejected");

	// Check no VTXOs are stuck as Locked
	let vtxos = barkd.vtxos(None).await;
	let locked: Vec<_> = vtxos.iter().filter(|v| {
		matches!(v.state, VtxoStateInfo::Locked { .. })
	}).collect();
	assert!(locked.is_empty(),
		"no VTXOs should be stuck as Locked after failed send_onchain, \
		 found {} locked VTXOs: {:?}", locked.len(), locked);

	// Spendable balance must be fully restored
	let balance_after = barkd.bark_balance().await.spendable;
	assert_eq!(balance_after, expected_net,
		"spendable balance should be restored after failed send_onchain");

	// The failed send_onchain should have created a movement marked as Failed
	let movements = barkd.history().await;
	let failed_offboard = movements.iter().find(|m| {
		m.subsystem.name == "bark.offboard"
			&& m.subsystem.kind == "send_onchain"
			&& m.status == MovementStatus::Failed
	});
	assert!(failed_offboard.is_some(),
		"should have a failed send_onchain movement in history, \
		 found: {:?}", movements.iter().map(|m| (&m.subsystem, &m.status)).collect::<Vec<_>>());
}
