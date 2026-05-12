use std::str::FromStr;

use ark::lightning::{Invoice, PaymentHash};
use ark::vtxo::{VtxoId, VtxoPolicyKind};
use bark_json::movements::{MovementDestination, MovementStatus, PaymentMethod};
use bark_json::exit::ExitState;
use bark_json::primitives::VtxoStateInfo;
use bitcoin_ext::rpc::BitcoinRpcExt;
use server_rpc::protos::{self, lightning_payment_status};

use ark_testing::{TestContext, btc, require_bark_version, sat, signed_sat};
use ark_testing::constants::BOARD_CONFIRMATIONS;
use ark_testing::daemon::captaind::{self, ArkClient};
use ark_testing::exit::complete_exit;

// Stays on `bark_cli`: the daemon's autonomous maintenance loop schedules
// a refresh on the change VTXO once it's near expiry, which leaves it in
// the `Locked` state long after `complete_exit` returns. The test's final
// "no locked vtxos" assertion is therefore not satisfiable against the
// daemon without rewriting it to tolerate ongoing maintenance, which would
// weaken what it actually checks. The CLI has no autonomous maintenance
// loop, so the assertion holds there.
#[tokio::test]
async fn bark_should_exit_a_pending_htlc_out_that_server_refuse_to_revoke() {
	require_bark_version!(> "0.2.0");

	let ctx = TestContext::new("exit/bark_should_exit_a_pending_htlc_out_that_server_refuse_to_revoke").await;

	let lightning = ctx.new_lightning_setup_no_channel("lightningd").await;
	// No channels are created so that payment will fail

	// Start a server and link it to our cln installation
	let srv = ctx.captaind("server").lightningd(&lightning.internal).funded(btc(10)).create().await;

	/// This proxy will refuse to revoke the htlc out.
	#[derive(Clone)]
	struct Proxy;

	#[async_trait::async_trait]
	impl captaind::proxy::ArkRpcProxy for Proxy {
		async fn initiate_lightning_payment(
			&self, _upstream: &mut ArkClient, _req: protos::InitiateLightningPaymentRequest,
		) -> Result<protos::Empty, tonic::Status> {
			Ok(protos::Empty {})
		}

		async fn check_lightning_payment(
			&self, _upstream: &mut ArkClient,
			_req: protos::CheckLightningPaymentRequest,
		) -> Result<protos::LightningPaymentStatus, tonic::Status> {
			Ok(protos::LightningPaymentStatus {
				payment_status: Some(lightning_payment_status::PaymentStatus::Pending(protos::Empty {})),
			})
		}

		async fn request_lightning_pay_htlc_revocation(
			&self, _upstream: &mut ArkClient,
			_req: protos::ArkoorPackageCosignRequest,
		) -> Result<protos::ArkoorPackageCosignResponse, tonic::Status> {
			Err(tonic::Status::internal("Refused to revoke htlc out"))
		}
	}

	let proxy = srv.start_proxy_no_mailbox(Proxy).await;

	// Start a bark and create a VTXO
	let onchain_amount = btc(3);
	let board_amount = btc(2);
	let bark_1 = ctx.bark_cli("bark-1", &proxy.address).funded(onchain_amount).create().await;

	// Board funds into the Ark
	bark_1.board(board_amount).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	// Create a payable invoice
	let invoice_amount = btc(1);
	let invoice = Invoice::from_str(
		&lightning.external.invoice(Some(invoice_amount), "test_payment", "A test payment").await,
	).unwrap();

	// Try send coins through lightning
	assert_eq!(bark_1.spendable_balance().await, board_amount);
	bark_1.pay_lightning(invoice.to_string(), None).await;

	// We need to ensure the HTLC expires so an exit will be triggered.
	let tip = ctx.bitcoind().sync_client().tip().unwrap();
	let desired_height = {
		let bark = bark_1.client().await;
		let htlc = bark.vtxos().await.unwrap().into_iter().find(
			|v| v.policy_type() == VtxoPolicyKind::ServerHtlcSend
		).unwrap();
		htlc.expiry_height() - bark.config().vtxo_refresh_expiry_threshold + 1
	};
	ctx.generate_blocks(desired_height - tip.height).await;
	bark_1.sync().await;

	// Should start an exit. sync() may already advance it from Start to
	// Processing, so accept either state, but still pin the height it recorded.
	let exit_state = &bark_1.list_exits().await[0].state;
	let tip_height = match exit_state {
		ExitState::Start(s) => s.tip_height,
		ExitState::Processing(s) => s.tip_height,
		other => panic!("expected exit to be starting/processing, got {:?}", other),
	};
	assert_eq!(tip_height, desired_height);
	complete_exit(&ctx, &bark_1).await;

	bark_1.claim_all_exits(bark_1.get_onchain_address().await).await;
	ctx.generate_blocks(1).await;
	assert_eq!(bark_1.onchain_balance().await, sat(199_994_174));

	assert_eq!(bark_1.offchain_balance().await.pending_lightning_send, btc(0));
	let vtxos = bark_1.vtxos().await;
	assert!(!vtxos.iter().any(|v| matches!(v.state, VtxoStateInfo::Locked { .. })), "should not be any locked vtxo left");

	// Check that we have a lightning send -> exit movement chain. Locate
	// each movement by subsystem rather than positionally — barkd's
	// autonomous loop may insert a `bark.round/refresh (pending)` entry
	// when an HTLC VTXO is approaching its expiry threshold, which the
	// CLI never produced.
	let movements = bark_1.history().await;
	let send_movement = movements.iter()
		.find(|m| m.subsystem.name == "bark.lightning_send")
		.expect("expected a lightning_send movement");
	let exit_movement = movements.iter()
		.find(|m| m.subsystem.name == "bark.exit")
		.expect("expected an exit movement");

	// Verify send movement
	assert_eq!(send_movement.status, MovementStatus::Failed);
	assert_eq!(send_movement.subsystem.name, "bark.lightning_send");
	assert_eq!(send_movement.subsystem.kind, "send");
	assert_eq!(send_movement.intended_balance, -invoice_amount.to_signed().unwrap());
	assert_eq!(send_movement.effective_balance, signed_sat(0));
	assert_eq!(send_movement.offchain_fee, sat(0));
	assert_eq!(send_movement.sent_to.len(), 1);
	assert_eq!(send_movement.sent_to.first().unwrap(), &MovementDestination {
		destination: PaymentMethod::Invoice(invoice.to_string()),
		amount: invoice_amount,
	});
	assert_eq!(send_movement.received_on.len(), 0);
	assert_eq!(send_movement.input_vtxos.len(), 1);
	assert_eq!(send_movement.output_vtxos.len(), 1); // HTLC VTXOs aren't included here
	assert_eq!(send_movement.exited_vtxos.len(), 1); // HTLC VTXO is included here
	assert_eq!(send_movement.time.completed_at.is_some(), true);

	assert_eq!(send_movement.metadata.is_some(), true);
	let metadata = send_movement.metadata.as_ref().unwrap();
	let payment_hash = metadata.get("payment_hash").map(|ph| serde_json::from_value::<PaymentHash>(ph.clone()).unwrap());
	let htlc_vtxos = metadata.get("htlc_vtxos").map(|v| serde_json::from_value::<Vec<VtxoId>>(v.clone()).unwrap()).unwrap();
	assert_eq!(payment_hash, Some(invoice.payment_hash()));
	assert_eq!(htlc_vtxos.len(), 1);
	assert_eq!(send_movement.exited_vtxos, htlc_vtxos);

	// Verify exit movement
	assert_eq!(exit_movement.status, MovementStatus::Successful);
	assert_eq!(exit_movement.subsystem.name, "bark.exit");
	assert_eq!(exit_movement.subsystem.kind, "start");
	assert_eq!(exit_movement.intended_balance, -invoice_amount.to_signed().unwrap());
	assert_eq!(exit_movement.effective_balance, -invoice_amount.to_signed().unwrap());
	assert_eq!(exit_movement.offchain_fee, sat(0));
	assert_eq!(exit_movement.sent_to.len(), 1);
	let sent_to = exit_movement.sent_to.first().unwrap();
	assert!(matches!(sent_to.destination, PaymentMethod::Bitcoin(_))); // TODO: Can we rebuild the output address with VtxoInfo?
	assert_eq!(exit_movement.received_on.len(), 0);
	assert_eq!(exit_movement.input_vtxos.len(), 1);
	assert_eq!(exit_movement.input_vtxos, htlc_vtxos);
	assert_eq!(exit_movement.output_vtxos.len(), 0);
	assert_eq!(exit_movement.exited_vtxos.len(), 0);
	assert_eq!(exit_movement.time.completed_at.is_some(), true);
	assert_eq!(exit_movement.metadata.is_none(), true);
}
