use std::sync::Arc;
use std::time::Duration;

use tokio::fs;

use ark::{ProtocolEncoding, Vtxo, VtxoId};
use ark::mailbox::{MailboxAuthorization, MailboxIdentifier};
use ark::vtxo::Full;
use bark::BarkNetwork;
use server_rpc::protos;
use server_rpc::protos::mailbox_server::mailbox_message::Message;

use ark_testing::{btc, require_bark_version, sat, Bark, Captaind, TestContext};
use ark_testing::constants::BOARD_CONFIRMATIONS;
use ark_testing::daemon::captaind::MailboxClient;
use ark_testing::util::{FutureExt, get_bark_chain_source_from_env, TestContextChainSource};

#[ignore] // we removed this functionality, might be added again later
#[tokio::test]
async fn recover_mnemonic() {
	let ctx = TestContext::new("bark/recover_mnemonic").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let bark = ctx.bark("bark", &srv).funded(sat(2_000_000)).create().await;
	bark.board(sat(800_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	// make sure we have a round and an board vtxo (arkoor doesn't work)
	bark.refresh_all().await;
	bark.board(sat(800_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	let onchain = bark.onchain_balance().await;
	let _offchain = bark.spendable_balance().await;

	const MNEMONIC_FILE: &str = "mnemonic";
	let mnemonic = fs::read_to_string(bark.datadir().join(MNEMONIC_FILE)).await.unwrap();
	let _ = bip39::Mnemonic::parse(&mnemonic).expect("invalid mnemonic?");

	// first ensure we need to set a birthday for bitcoin core
	let bitcoind = if ctx.electrs.is_none() {
		Some(Arc::new(ctx.new_bitcoind("bark_recovered_no_birthday_bitcoind").await))
	} else {
		None
	};
	let datadir = ctx.datadir.join("bark_recovered_no_birthday");
	let cfg = ctx.bark_default_cfg(&srv, bitcoind.as_deref());
	let result = Bark::try_new_with_create_opts(
		"bark_recovered_no_birthday",
		datadir,
		BarkNetwork::Regtest,
		cfg,
		bitcoind,
		Some(mnemonic.to_string()),
		None,
		true,
	).await;

	match get_bark_chain_source_from_env() {
		TestContextChainSource::BitcoinCore => {
			// it's not easy to get a grip of what the actual error was
			assert!(result.expect_err("--birthday-height should be required").to_string().contains(
				"You need to set the --birthday-height field when recovering from mnemonic.",
			));
		}
		_ => {
			let balance = result
				.expect("mnemonic should work without birthday")
				.onchain_balance()
				.await;
			assert_eq!(onchain, balance);
		}
	}

	// Now check that specifying a birthday height always succeeds
	let bitcoind = if ctx.electrs.is_none() {
		Some(Arc::new(ctx.new_bitcoind("bark_recovered_no_birthday_bitcoind").await))
	} else {
		None
	};
	let datadir = ctx.datadir.join("bark_recovered_with_birthday");
	let cfg = ctx.bark_default_cfg(&srv, bitcoind.as_deref());
	let recovered = Bark::try_new_with_create_opts(
		"bark_recovered_with_birthday",
		datadir,
		BarkNetwork::Regtest,
		cfg,
		bitcoind,
		Some(mnemonic.to_string()),
		Some(0),
		true,
	).await.expect("mnemonic + birthday should work");
	assert_eq!(onchain, recovered.onchain_balance().await);
	//TODO(stevenroose) implement offchain recovery
	// assert_eq!(offchain, recovered.offchain_balance().await);
}

/// Recover a wallet from `original`'s seed and re-import its vtxos via the
/// recovery mailbox.
///
/// Creates a fresh wallet named `recovered_name` from `original`'s mnemonic,
/// fetches vtxo_ids from the recovery mailbox, fetches the full vtxo data from
/// the server, and best-effort imports them. Returns the recovered wallet.
async fn recover_wallet_from_seed(
	ctx: &TestContext,
	srv: &Captaind,
	original: &Bark,
	recovered_name: &str,
) -> Bark {
	let mnemonic = fs::read_to_string(original.datadir().join("mnemonic")).await.unwrap();

	let bitcoind = if ctx.electrs.is_none() { Some(ctx.bitcoind_arc()) } else { None };
	let datadir = ctx.datadir.join(recovered_name);
	let cfg = ctx.bark_default_cfg(srv, bitcoind.as_deref());
	let recovered = Bark::try_new_with_create_opts(
		recovered_name,
		datadir,
		BarkNetwork::Regtest,
		cfg,
		bitcoind,
		Some(mnemonic),
		Some(0),
		true,
	).await.expect("recovery wallet creation should succeed");
	assert_eq!(recovered.vtxos_no_sync().await.len(), 0, "recovered wallet should start with empty db");

	let recovered_wallet = recovered.client().await;
	let recovery_kp = recovered_wallet.recovery_mailbox_keypair();
	let recovery_mailbox_id = MailboxIdentifier::from_pubkey(recovery_kp.public_key());

	let mut mb_rpc = srv.get_mailbox_public_rpc().await;
	let vtxo_ids = read_recovery_vtxo_ids(&mut mb_rpc, &recovery_kp, &recovery_mailbox_id).await;
	assert!(!vtxo_ids.is_empty(), "recovery mailbox should contain vtxo_ids");

	let mut ark_rpc = srv.get_public_rpc().await;
	let mut imported = 0;
	for vtxo_id in &vtxo_ids {
		// Some vtxo_ids in the mailbox refer to vtxos that have since been
		// spent (e.g. arkoor inputs). The server may no longer have them, or
		// the import may fail validation. We try each and keep what works.
		let resp = ark_rpc.get_vtxo(protos::GetVtxoRequest {
			vtxo_id: vtxo_id.to_bytes().to_vec(),
		}).await;
		let vtxo_bytes = match resp {
			Ok(resp) => resp.into_inner().vtxo,
			Err(e) if e.code() == tonic::Code::NotFound => continue,
			Err(e) => panic!("unexpected error fetching vtxo {}: {}", vtxo_id, e),
		};
		let vtxo = <Vtxo<Full>>::deserialize(&vtxo_bytes).expect("invalid vtxo from server");
		let hex = vtxo.serialize_hex();
		match recovered.try_import_vtxos(&[hex.as_str()]).await {
			Ok(_) => imported += 1,
			Err(e) => log::debug!("Skipping vtxo {} (likely spent): {:#}", vtxo_id, e),
		}
	}
	assert!(imported > 0, "should have imported at least one vtxo");

	recovered.sync().await;
	recovered
}

/// Recover a wallet that received via arkoor — bark2 never spends, exact balance.
#[tokio::test]
async fn recover_arkoor_received() {
	require_bark_version!(> "0.1.4");

	let ctx = TestContext::new("bark/recover_arkoor_received").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;

	let bark1 = ctx.bark("bark1", &srv).funded(btc(5)).create().await;
	let bark2 = ctx.bark("bark2", &srv).create().await;

	bark1.board_and_confirm_and_register(&ctx, btc(3)).await;
	let recv_amount = sat(500_000);
	bark1.send_oor(bark2.address().await, recv_amount).await;
	bark2.maintain().await;
	assert_eq!(bark2.vtxos().await.len(), 1);
	assert_eq!(bark2.spendable_balance().await, recv_amount);

	let recovered = recover_wallet_from_seed(&ctx, &srv, &bark2, "bark2_recovered").await;

	assert_eq!(recovered.vtxos().await.len(), 1, "should have exactly the received arkoor vtxo");
	assert_eq!(recovered.spendable_balance().await, recv_amount);
}

/// Recover a wallet that holds an arkoor change vtxo.
///
/// bark1 boards then sends to bark2 via arkoor, leaving bark1 with a change
/// vtxo. The recovery mailbox includes both the board vtxo (now spent) and the
/// change vtxo, so we only assert the current vtxo is present and use a
/// soft balance check (recovered ≥ original).
#[tokio::test]
async fn recover_arkoor_change() {
	require_bark_version!(> "0.1.4");

	let ctx = TestContext::new("bark/recover_arkoor_change").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;

	let bark1 = ctx.bark("bark1", &srv).funded(btc(5)).create().await;
	let bark2 = ctx.bark("bark2", &srv).create().await;

	bark1.board_and_confirm_and_register(&ctx, btc(3)).await;
	bark1.send_oor(bark2.address().await, sat(500_000)).await;
	assert_eq!(bark1.vtxos().await.len(), 1);
	let original_balance = bark1.spendable_balance().await;
	assert_eq!(original_balance, btc(3) - sat(500_000));
	bark1.sync().await;

	let recovered = recover_wallet_from_seed(&ctx, &srv, &bark1, "bark1_recovered").await;

	let original_ids: Vec<VtxoId> = bark1.vtxos().await.iter().map(|v| v.id).collect();
	let recovered_ids: Vec<VtxoId> = recovered.vtxos().await.iter().map(|v| v.id).collect();
	for id in &original_ids {
		assert!(recovered_ids.contains(id), "change vtxo {} missing from recovered wallet", id);
	}
	assert!(
		recovered.spendable_balance().await >= original_balance,
		"recovered balance should be at least the change amount",
	);
}

/// Recover a wallet that received via lightning — no spends, exact balance.
#[tokio::test]
async fn recover_lightning_received() {
	require_bark_version!(> "0.1.4");

	let ctx = TestContext::new("bark/recover_lightning_received").await;
	let lightning = ctx.new_lightning_setup("lightningd").await;
	let srv = ctx.captaind("server")
		.lightningd(&lightning.internal)
		.funded(btc(10))
		.create()
		.await;

	let bark = ctx.bark("bark", &srv).create().await;
	srv.wait_for_vtxopool(&ctx).await;

	let recv_amount = sat(200_000);
	let invoice_info = bark.bolt11_invoice(recv_amount).await;
	lightning.sync().await;
	tokio::join!(
		lightning.external.pay_bolt11(&invoice_info.invoice),
		bark.lightning_receive(&invoice_info.invoice).wait_millis(10_000),
	);
	assert_eq!(bark.vtxos().await.len(), 1);
	assert_eq!(bark.spendable_balance().await, recv_amount);
	bark.sync().await;

	let recovered = recover_wallet_from_seed(&ctx, &srv, &bark, "bark_recovered").await;

	assert_eq!(recovered.vtxos().await.len(), 1, "should have exactly the lightning receive vtxo");
	assert_eq!(recovered.spendable_balance().await, recv_amount);
}

/// Recover a wallet that holds a lightning-send change vtxo.
///
/// Like the arkoor change test, the mailbox contains the board vtxo (now used
/// as input to the lightning send) plus the change vtxo. Soft balance check.
#[tokio::test]
async fn recover_lightning_change() {
	require_bark_version!(> "0.1.4");

	let ctx = TestContext::new("bark/recover_lightning_change").await;
	let lightning = ctx.new_lightning_setup("lightningd").await;
	let srv = ctx.captaind("server")
		.lightningd(&lightning.internal)
		.funded(btc(10))
		.create()
		.await;

	let bark = ctx.bark("bark", &srv).funded(btc(5)).create().await;
	bark.board_and_confirm_and_register(&ctx, btc(3)).await;

	lightning.sync().await;
	let send_amount = sat(100_000);
	let invoice = lightning.external.invoice(Some(send_amount), "test", "test").await;
	bark.pay_lightning_wait(invoice, None).await;
	assert_eq!(bark.vtxos().await.len(), 1);
	let original_balance = bark.spendable_balance().await;
	assert_eq!(original_balance, btc(3) - send_amount);
	bark.sync().await;

	let recovered = recover_wallet_from_seed(&ctx, &srv, &bark, "bark_recovered").await;

	let original_ids: Vec<VtxoId> = bark.vtxos().await.iter().map(|v| v.id).collect();
	let recovered_ids: Vec<VtxoId> = recovered.vtxos().await.iter().map(|v| v.id).collect();
	for id in &original_ids {
		assert!(recovered_ids.contains(id), "change vtxo {} missing from recovered wallet", id);
	}
	assert!(
		recovered.spendable_balance().await >= original_balance,
		"recovered balance should be at least the change amount",
	);
}

/// Helper to read all vtxo_ids from a recovery mailbox.
async fn read_recovery_vtxo_ids(
	mb_rpc: &mut MailboxClient,
	recovery_kp: &bitcoin::secp256k1::Keypair,
	recovery_mailbox_id: &MailboxIdentifier,
) -> Vec<VtxoId> {
	let expiry = chrono::Local::now() + Duration::from_secs(60);
	let mailbox_auth = MailboxAuthorization::new(recovery_kp, expiry);

	let req = protos::mailbox_server::MailboxRequest {
		authorization: Some(mailbox_auth.serialize().to_vec()),
		unblinded_id: recovery_mailbox_id.serialize(),
		checkpoint: 0,
	};

	let resp = mb_rpc.read_mailbox(req).await.unwrap().into_inner();

	let mut vtxo_ids = Vec::new();
	for msg in resp.messages {
		if let Some(Message::RecoveryVtxoIds(recovery_msg)) = msg.message {
			for id_bytes in recovery_msg.vtxo_ids {
				vtxo_ids.push(VtxoId::from_slice(&id_bytes).unwrap());
			}
		}
	}
	vtxo_ids
}
