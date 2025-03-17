
#[macro_use] extern crate anyhow;

use std::str::FromStr;
use std::time::Duration;

use bitcoin::Address;
use bitcoin::params::Params;
use bitcoin_ext::TaprootSpendInfoExt;
use bitcoincore_rpc::bitcoin::amount::Amount;
use bitcoincore_rpc::RpcApi;
use log::trace;

use ark::vtxo::exit_taproot;
use aspd_rpc::{self as rpc, protos};
use bark_json::cli::ExitProgressResponse;
use bark_json::exit::error::ExitError;

use ark_testing::{TestContext, Bark, btc, sat};
use ark_testing::constants::BOARD_CONFIRMATIONS;
use ark_testing::daemon::aspd;
use ark_testing::daemon::aspd::proxy::AspdRpcProxyServer;

async fn try_complete_exit(ctx: &TestContext, bark: &Bark) -> anyhow::Result<()> {
	let mut flip = false;
	let mut did_generate_block = false;
	let mut previous : Option<ExitProgressResponse> = None;
	let mut attempts = 0;
	while attempts < 50 {
		attempts += 1;
		let response = bark.progress_exit().await;
		if !did_generate_block && previous.is_some() {
			// Progressing without generating blocks should be a no-op
			assert_eq!(response, *previous.as_ref().unwrap());
		}
		if response.done {
			return Ok(());
		}

		// Ideally, we would flip-flop between generating and not generating blocks unless we're
		// explicitly waiting for one
		let mut generate_block = flip;
		flip = !flip;

		// Panic early if an unexpected error occurs
		for exit in &response.exits {
			if let Some(e) = &exit.error {
				match e {
					ExitError::InsufficientConfirmedFunds { .. } => {
						generate_block = true;
					}
					_ => panic!("unexpected exit error: {:?}", e),
				}
			}
		}
		if response.exits.iter().any(|t| t.state.requires_confirmations()) {
			generate_block = true;
		}

		// Fast-forward if we're just waiting for confirmations
		let current = ctx.bitcoind().sync_client().get_block_count().unwrap() as u32;
		let gen = response.spendable_height.unwrap_or(0)
			.checked_sub(current).unwrap_or(generate_block as u32);
		if gen > 0 {
			ctx.generate_blocks(gen).await;
			did_generate_block = true;
		}
		tokio::time::sleep(Duration::from_millis(rand::random_range(500..1000))).await;

		// Used to allow for an extra iteration if the status has changed
		if let Some(previous) = &previous {
			if response != *previous {
				attempts -= 1;
			}
		}
		previous = Some(response);
	}
	Err(anyhow!("failed to finish unilateral exit of bark {}", bark.name()))
}

async fn complete_exit(ctx: &TestContext, bark: &Bark) {
	try_complete_exit(ctx, bark).await.expect("complete_exit failed");
}

#[tokio::test]
async fn simple_exit() {
	let random_addr = Address::from_str(
		"bcrt1phrqwzmu8yvudewqefjatk20lh23vqqqnn3l57l0u2m98kd3zd70sjn2kqx"
	).unwrap().assume_checked();

	// Initialize the test
	let ctx = TestContext::new("exit/simple_exit").await;
	let aspd = ctx.new_aspd_with_funds("aspd", None, btc(10)).await;
	let bark = ctx.new_bark_with_funds("bark1".to_string(), &aspd, sat(1_000_000)).await;
	ctx.generate_blocks(1).await;

	bark.board(sat(500_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	bark.refresh_all().await;
	let vtxo = &bark.vtxos().await[0];

	aspd.stop().await.unwrap();
	bark.start_exit_all().await;
	complete_exit(&ctx, &bark).await;
	ctx.generate_blocks(1).await;

	// Wallet has 1_000_000 sats of funds minus fees
	assert_eq!(bark.onchain_balance().await, sat(997_627));

	// Verify exit output is considered as part of the wallets
	let utxos = bark.utxos().await;
	assert!(
		utxos.iter().any(|u| u.outpoint == vtxo.utxo && u.amount == vtxo.amount),
		"vtxo={:?}; utxos: {:?}", vtxo, utxos,
	);

	// Verify we can send exited utxo
	// Sending sats more than vtxo amount ensure we spend all available utxos
	// (vtxo output and cpfp change)
	bark.onchain_send(&random_addr, vtxo.amount + Amount::ONE_SAT).await;
}

#[tokio::test]
async fn fail_handshake() {
	//! Test that we can still access our balance and exit if server handshake fails.
	let ctx = TestContext::new("exit/fail_handshake").await;

	#[derive(Clone)]
	struct NoHandshakeProxy(rpc::ArkServiceClient<tonic::transport::Channel>);

	#[tonic::async_trait]
	impl aspd::proxy::AspdRpcProxy for NoHandshakeProxy {
		fn upstream(&self) -> rpc::ArkServiceClient<tonic::transport::Channel> { self.0.clone() }

		async fn handshake(&mut self, _: protos::HandshakeRequest) -> Result<protos::HandshakeResponse, tonic::Status>  {
			Ok(protos::HandshakeResponse {
				psa: None,
				error: Some("don't like you".into()),
				ark_info: None,
			})
		}
	}

	let aspd = ctx.new_aspd_with_funds("aspd", None, btc(10)).await;
	let bark = ctx.new_bark_with_funds("bark", &aspd, sat(100_000)).await;

	bark.board(sat(90_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	bark.refresh_all().await;
	ctx.generate_blocks(1).await;
	assert_eq!(sat(90_000), bark.offchain_balance().await);

	// now create bad proxy
	let proxy = AspdRpcProxyServer::start(NoHandshakeProxy(aspd.get_public_client().await)).await;
	bark.set_asp(&proxy).await;
	assert_eq!(sat(90_000), bark.offchain_balance().await);
	bark.start_exit_all().await;
	complete_exit(&ctx, &bark).await;
	assert_eq!(bark.onchain_balance().await, sat(98_906));
}

#[tokio::test]
async fn exit_round() {
	let random_addr = Address::from_str(
		"bcrt1phrqwzmu8yvudewqefjatk20lh23vqqqnn3l57l0u2m98kd3zd70sjn2kqx"
	).unwrap().assume_checked();

	// Initialize the test
	let ctx = TestContext::new("exit/exit_round").await;
	let aspd = ctx.new_aspd("aspd", None).await;

	// Fund the asp
	ctx.fund_asp(&aspd, btc(10)).await;

	// Create a few clients
	let barks = futures::future::join_all(
		(0..8).map(|i| ctx.new_bark(format!("bark{}", i), &aspd))
	).await;

	futures::future::join_all(barks.iter().map(|bark| {
		ctx.fund_bark(bark, sat(1_000_000))
	})).await;
	ctx.generate_blocks(1).await;

	futures::future::join_all(barks.iter().map(|bark| {
		bark.board(sat(500_000))
	})).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	futures::future::join_all(barks.iter().map(|bark| {
		bark.refresh_all()
	})).await;

	let vtxos = futures::future::join_all(barks.iter().map(|bark| async {
		bark.vtxos().await.into_iter().next().unwrap()
	})).await;

	// We don't need ASP for exits.
	aspd.stop().await.unwrap();

	//TODO(stevenroose) parallelize this central part as well
	// let results = futures::future::join_all(barks.iter().map(|bark| async {
	// 	bark.start_exit_all().await;
	// 	tokio::time::sleep(Duration::from_millis(rand::random_range(3_000..10_000))).await;
	// 	try_complete_exit(&ctx, bark).await
	// })).await;
	// let successes = results.iter().filter(|r| r.is_ok()).count();
	// assert_eq!(successes, barks.len(), "error: {:?}",
	// 	results.into_iter().filter_map(|r| r.err()).next().unwrap(),
	// );
	for bark in &barks {
		bark.start_exit_all().await;
		try_complete_exit(&ctx, bark).await
			.expect(&format!("exit failed for bark {}", bark.name()));
	}

	// All wallets have 1_000_000 sats of funds minus fees
	//
	// However, what fees are paid by which client is not fully predictable
	// This depends on the shape of the tree and the order of the exit
	//
	// We can't control the shape of the tree in the test.
	// The order of the exit is also somewhat random
	futures::future::join_all(barks.iter().zip(&vtxos).map(|(bark, vtxo)| async {
		assert!(bark.onchain_balance().await >= vtxo.amount + Amount::ONE_SAT);
	})).await;

	// Verify exit outputs are considered as part of the wallets
	futures::future::join_all(barks.iter().zip(&vtxos).map(|(bark, vtxo)| async {
		assert!(bark.utxos().await.iter()
			.any(|u| u.outpoint == vtxo.utxo && u.amount == vtxo.amount));
	})).await;

	// Verify we can send exited utxos
	// Sending sats more than vtxo amount ensure we spend all available utxos (vtxo output and cpfp change)
	futures::future::join_all(barks.iter().zip(&vtxos).map(|(bark, vtxo)| async {
		bark.onchain_send(&random_addr, vtxo.amount + Amount::ONE_SAT).await;
	})).await;
}

#[tokio::test]
async fn exit_vtxo() {
	let ctx = TestContext::new("exit/exit_vtxo").await;
	let aspd = ctx.new_aspd_with_funds("aspd", None, btc(10)).await;

	let bark = ctx.new_bark_with_funds("bark", &aspd, sat(1_000_000)).await;

	ctx.generate_blocks(1).await;

	bark.board(sat(900_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	bark.refresh_all().await;

	// By calling bark vtxos we ensure the wallet is synced
	// This ensures bark knows the vtxo exists
	let vtxos = bark.vtxos().await;
	assert_eq!(vtxos.len(), 1, "We have refreshed one vtxo");
	let vtxo = &vtxos[0];

	// We stop the asp
	aspd.stop().await.unwrap();

	// Make bark exit and check the balance
	bark.start_exit_vtxo(vtxo.id).await;
	complete_exit(&ctx, &bark).await;

	// Verify exit output is considered as part of the wallet
	let utxos = bark.utxos().await;
	assert_eq!(utxos.len(), 2, "We have cpfp change (spent in exit process) + exited utxo");
	assert!(utxos.iter().any(|u| u.outpoint == vtxo.utxo && u.amount == vtxo.amount));

	// Verify we can send both utxos
	bark.onchain_send(bark.get_onchain_address().await, vtxo.amount + Amount::ONE_SAT).await;
}

#[tokio::test]
async fn exit_after_board() {
	let random_addr = Address::from_str(
		"bcrt1phrqwzmu8yvudewqefjatk20lh23vqqqnn3l57l0u2m98kd3zd70sjn2kqx"
	).unwrap().assume_checked();

	let ctx = TestContext::new("exit/exit_after_board").await;
	let aspd = ctx.new_aspd("aspd", None).await;

	// Fund the bark instance
	let bark = ctx.new_bark_with_funds("bark", &aspd, sat(1_000_000)).await;

	// board funds
	bark.board(sat(900_000)).await;

	let board_vtxo = &bark.vtxos().await[0];

	// Exit unilaterally
	aspd.stop().await.unwrap();
	bark.start_exit_all().await;
	complete_exit(&ctx, &bark).await;

	let balance = bark.onchain_balance().await;
	assert!(balance > sat(900_000), "balance: {balance}");

	// Verify exit output is considered as part of the wallet
	let utxos = bark.utxos().await;
	assert_eq!(utxos.len(), 2, "We have cpfp change (spent in exit process) + exited utxo");
	assert!(utxos.iter().any(|u| u.outpoint == board_vtxo.utxo && u.amount == board_vtxo.amount));

	// Verify we can send both utxos
	bark.onchain_send(random_addr, board_vtxo.amount + Amount::ONE_SAT).await;
}

#[tokio::test]
async fn exit_oor() {
	let ctx = TestContext::new("exit/exit_oor").await;
	let aspd = ctx.new_aspd("aspd", None).await;

	// Bark1 will pay bark2 oor.
	// Bark2 will attempt an exit
	let bark1 = ctx.new_bark_with_funds("bark1", &aspd, sat(1_000_000)).await;
	let bark2 = ctx.new_bark_with_funds("bark2", &aspd, sat(1_000_000)).await;

	ctx.generate_blocks(1).await;

	// Bark1 board funds and sends some part to bark2
	bark1.board(sat(900_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	let bark2_pubkey = bark2.vtxo_pubkey().await;
	bark1.send_oor(bark2_pubkey, sat(100_000)).await;

	// By calling bark2 vtxos we ensure the wallet is synced
	// This ensures bark2 knows the vtxo exists
	let vtxos = bark2.vtxos().await;
	assert_eq!(vtxos.len(), 1, "We have received one vtxo");
	let oor_vtxo = &vtxos[0];

	// We stop the asp
	aspd.stop().await.unwrap();

	// Make bark2 exit and check the balance
	// It should be FUND_AMOUNT + VTXO_AMOUNT - fees
	bark2.start_exit_all().await;
	complete_exit(&ctx, &bark2).await;
	assert_eq!(bark2.onchain_balance().await, sat(1_096_586));

	// Verify exit output is considered as part of the wallet
	let utxos = bark2.utxos().await;
	assert_eq!(utxos.len(), 2, "We have cpfp change (spent in exit process) + exited utxo");
	assert!(utxos.iter().any(|u| u.outpoint == oor_vtxo.utxo && u.amount == oor_vtxo.amount));

	// Verify we can send both utxos
	bark2.onchain_send(bark1.get_onchain_address().await, oor_vtxo.amount + Amount::ONE_SAT).await;
}

#[tokio::test]
async fn double_exit_call() {
	let ctx = TestContext::new("exit/double_exit_call").await;
	let aspd = ctx.new_aspd_with_funds("aspd", None, btc(10)).await;
	let bark1 = ctx.new_bark_with_funds("bark1", &aspd, sat(1_000_000)).await;
	let bark2 = ctx.new_bark_with_funds("bark2", &aspd, sat(1_000_000)).await;

	bark2.board(sat(800_000)).await;

	// refresh vtxo
	bark1.board(sat(200_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	bark1.refresh_all().await;

	// board vtxo
	bark1.board(sat(300_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	// oor vtxo
	bark2.send_oor(&bark1.vtxo_pubkey().await, sat(330_000)).await;


	let vtxos = bark1.vtxos().await;

	bark1.start_exit_all().await;
	complete_exit(&ctx, &bark1).await;
	assert_eq!(bark1.onchain_balance().await, sat(1_321_840));

	let movements = bark1.list_movements().await;
	assert_eq!(movements.len(), 7);

	let last_moves = &movements[0..=2];
	assert!(
		vtxos.iter().all(|v| last_moves.iter().any(|m| {
				let exit_spk = exit_taproot(v.user_pubkey, v.asp_pubkey, v.exit_delta).script_pubkey();
				let address = Address::from_script(&exit_spk, Params::REGTEST)
					.unwrap().to_string();
				m.spends.first().unwrap().id == v.id &&
					m.recipients[0].recipient == address.to_string()
			})
		),
		"each exited vtxo should be linked to a movement with exit_spk as destination"
	);
	assert_eq!(bark1.vtxos().await.len(), 0, "all vtxos should be marked as spent");

	// create a new vtxo to exit
	bark2.send_oor(bark1.vtxo_pubkey().await, sat(145_000)).await;
	let vtxos = bark1.vtxos().await;
	assert_eq!(vtxos.len(), 1);
	let vtxo = vtxos.first().unwrap();

	bark1.start_exit_all().await;
	complete_exit(&ctx, &bark1).await;

	let movements = bark1.list_movements().await;
	assert_eq!(movements.len(), 9);

	// check we only exited last vtxo
	let last_move = movements.first().unwrap();
	assert_eq!(last_move.spends.len(), 1, "we should only exit last spendable vtxo");
	assert_eq!(last_move.spends.first().unwrap().id, vtxo.id);

	let exit_spk = exit_taproot(vtxo.user_pubkey, vtxo.asp_pubkey, vtxo.exit_delta).script_pubkey();
	let address = Address::from_script(&exit_spk, Params::REGTEST).unwrap().to_string();
	assert_eq!(last_move.recipients[0].recipient, address, "movement destination should be exit_spk");

	assert_eq!(bark1.vtxos().await.len(), 0, "vtxo should be marked as spent");

	bark1.start_exit_all().await;
	complete_exit(&ctx, &bark1).await;
	assert_eq!(bark1.list_movements().await.len(), 9, "should not create new movement when no new vtxo to exit");
}

#[tokio::test]
async fn exit_bolt11_change() {
	let ctx = TestContext::new("exit/exit_bolt11_change").await;

	// Start 2 lightning nodes
	// And connect them in a line.
	trace!("Start lightningd-1, lightningd-2, ...");
	let lightningd_1 = ctx.new_lightningd("lightningd-1").await;
	let lightningd_2 = ctx.new_lightningd("lightningd-2").await;

	trace!("Funding all lightning-nodes");
	ctx.fund_lightning(&lightningd_1, btc(10)).await;
	ctx.generate_blocks(6).await;
	lightningd_1.wait_for_block_sync().await;

	trace!("Creating channel between lightning nodes");
	lightningd_1.connect(&lightningd_2).await;
	let txid = lightningd_1.fund_channel(&lightningd_2, btc(8)).await;

	ctx.await_transaction(&txid).await;
	ctx.generate_blocks(6).await;

	lightningd_1.wait_for_gossip(1).await;

	// Start an aspd and link it to our cln installation
	let aspd_1 = ctx.new_aspd("aspd-1", Some(&lightningd_1)).await;

	// Start a bark and create a VTXO
	let bark_1 = ctx.new_bark_with_funds("bark-1", &aspd_1, btc(7)).await;

	let board_amount = btc(5);
	bark_1.board(board_amount).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	let invoice_amount = btc(2);
	let invoice = lightningd_2.invoice(Some(invoice_amount), "test_payment", "A test payment").await;

	assert_eq!(bark_1.offchain_balance().await, board_amount);
	bark_1.send_bolt11(invoice, None).await;
	assert_eq!(bark_1.offchain_balance().await, btc(3));

	// We try to perform an exit for ln payment change
	let vtxo = &bark_1.vtxos().await[0];

	aspd_1.stop().await.unwrap();
	bark_1.start_exit_all().await;
	complete_exit(&ctx, &bark_1).await;

	assert_eq!(bark_1.offchain_balance().await, Amount::ZERO);
	assert!(bark_1.onchain_balance().await >= vtxo.amount + Amount::ONE_SAT);
	assert!(bark_1.utxos().await.iter().any(|u| u.outpoint == vtxo.utxo && u.amount == vtxo.amount));
}

#[tokio::test]
async fn exit_revoked_lightning_payment() {
	let ctx = TestContext::new("exit/exit_revoked_lightning_payment").await;

	// Start a three lightning nodes
	// And connect them in a line.
	trace!("Start lightningd-1, lightningd-2, ...");
	let lightningd_1 = ctx.new_lightningd("lightningd-1").await;
	let lightningd_2 = ctx.new_lightningd("lightningd-2").await;

	// No channels are created so that payment will fail

	// Start an aspd and link it to our cln installation
	let aspd_1 = ctx.new_aspd("aspd-1", Some(&lightningd_1)).await;

	// Start a bark and create a VTXO
	let onchain_amount = btc(3);
	let board_amount = btc(2);
	let bark_1 = ctx.new_bark_with_funds("bark-1", &aspd_1, onchain_amount).await;

	// Board funds into the Ark
	bark_1.board(board_amount).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	// Create a payable invoice
	let invoice_amount = btc(1);
	let invoice = lightningd_2.invoice(Some(invoice_amount), "test_payment", "A test payment").await;

	// Try send coins through lightning
	assert_eq!(bark_1.offchain_balance().await, board_amount);
	bark_1.try_send_bolt11(invoice, None).await.expect_err("The payment fails");

	let vtxos = bark_1.vtxos().await;
	let [vtxo_a, vtxo_b] = vtxos.try_into().expect("should have 2 vtxos");

	aspd_1.stop().await.unwrap();
	bark_1.start_exit_all().await;
	complete_exit(&ctx, &bark_1).await;

	assert_eq!(bark_1.offchain_balance().await, Amount::ZERO);

	assert!(bark_1.onchain_balance().await >= vtxo_a.amount + vtxo_b.amount + Amount::ONE_SAT);

	// check both change and revocation VTXOs were exited
	assert!(bark_1.utxos().await.iter().any(|u| u.outpoint == vtxo_a.utxo && u.amount == vtxo_a.amount));
	assert!(bark_1.utxos().await.iter().any(|u| u.outpoint == vtxo_b.utxo && u.amount == vtxo_b.amount));
}
