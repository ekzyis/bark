//! Boarding from a funding transaction bark neither built nor broadcasts.
//!
//! This is the payjoin shape. In BIP-77 the boarding party is the payjoin
//! *receiver*: it publishes a board funding address, receives a PSBT built by the
//! sender, optionally contributes its own input, and hands the proposal back. The
//! **sender** adds the final signatures and broadcasts. So bark must be able to
//! cosign a board against a transaction whose layout it did not choose and whose
//! broadcast it does not own.
//!
//! These tests deliberately mirror `board.rs`, which already drives `board_tx`
//! with externally-built PSBTs (`board_tx_rejects_wrong_funding_address`). The
//! only new capability under test is `Wallet::cosign_and_store_board`.
//!
//! See `MINIMUM.md` for the five-edit change set these tests specify.

use bitcoin::{Amount, Psbt};

use bark::onchain::OnchainWalletTrait;
use bark_json::primitives::VtxoStateInfo;
use bitcoin_ext::rpc::RpcApi;

use ark_testing::{require_bark_version, sat, TestContext};
use ark_testing::constants::BOARD_CONFIRMATIONS;
use ark_testing::util::ToAltString;

/// Move the output paying `script` to the end of the output list.
///
/// A payjoin sender builds the transaction, carries its own change and may
/// reorder outputs for privacy, so the board output is not at vout 0. Reordering
/// before signing (rather than after) keeps the PSBT valid.
fn move_board_output_last(psbt: &mut Psbt, script: &bitcoin::ScriptBuf) {
	let idx = psbt
		.unsigned_tx
		.output
		.iter()
		.position(|o| &o.script_pubkey == script)
		.expect("psbt must pay to the board address");
	let out = psbt.unsigned_tx.output.remove(idx);
	psbt.unsigned_tx.output.push(out);
	let meta = psbt.outputs.remove(idx);
	psbt.outputs.push(meta);
}

fn in_mempool(ctx: &TestContext, txid: bitcoin::Txid) -> bool {
	ctx.bitcoind()
		.sync_client()
		.call::<Vec<String>>("getrawmempool", &[])
		.expect("getrawmempool")
		.iter()
		.any(|t| t == &txid.to_string())
}

/// The board output need not sit at vout 0.
///
/// This is the assumption that blocks payjoin today: `board_tx` reads
/// `output[BOARD_FUNDING_TX_VTXO_VOUT]` rather than locating the funding script.
#[tokio::test]
async fn payjoin_board_output_at_nonzero_vout() {
	require_bark_version!(> "0.6.1");

	const BOARD_AMOUNT: u64 = 90_000;
	let ctx = TestContext::new("bark/payjoin_board_output_at_nonzero_vout").await;
	let srv = ctx.captaind("server").create().await;
	let bark1 = ctx.bark("bark1", &srv).funded(sat(300_000)).create().await;

	let wallet = bark1.client().await;
	let mut onchain = bark1.onchain_wallet().await;
	onchain.sync(wallet.chain()).await.unwrap();

	let (keypair, _) = wallet.derive_store_next_keypair().await.unwrap();
	let (board_addr, expiry_height) = wallet.board_funding_address(&keypair).await.unwrap();
	let board_script = board_addr.script_pubkey();

	// Two outputs, board last — the sender's change sits in front of it.
	let other = ctx.bitcoind().get_new_address();
	let fee_rate = wallet.chain().fee_rates().await.regular;
	let mut psbt = onchain
		.prepare_tx(&[(other, sat(20_000)), (board_addr, sat(BOARD_AMOUNT))], fee_rate)
		.await
		.unwrap();
	move_board_output_last(&mut psbt, &board_script);
	let signed = onchain.finish_psbt(psbt).await.unwrap();

	let board_vout = signed
		.unsigned_tx
		.output
		.iter()
		.position(|o| o.script_pubkey == board_script)
		.unwrap();
	assert_ne!(board_vout, 0, "test is meaningless if the board output is at vout 0");

	let pending = wallet
		.cosign_and_store_board(signed, keypair, expiry_height)
		.await
		.expect("board should cosign regardless of output index");

	let [vtxo] = bark1.vtxos().await.try_into().expect("should have one board vtxo");
	assert_eq!(pending.vtxos[0], vtxo.id);
	assert!(matches!(vtxo.state, VtxoStateInfo::Locked { .. }));
}

/// bark must not broadcast a funding transaction it does not own.
#[tokio::test]
async fn payjoin_board_does_not_broadcast() {
	require_bark_version!(> "0.6.1");

	const BOARD_AMOUNT: u64 = 90_000;
	let ctx = TestContext::new("bark/payjoin_board_does_not_broadcast").await;
	let srv = ctx.captaind("server").create().await;
	let bark1 = ctx.bark("bark1", &srv).funded(sat(200_000)).create().await;

	let wallet = bark1.client().await;
	let mut onchain = bark1.onchain_wallet().await;
	onchain.sync(wallet.chain()).await.unwrap();

	let (keypair, _) = wallet.derive_store_next_keypair().await.unwrap();
	let (board_addr, expiry_height) = wallet.board_funding_address(&keypair).await.unwrap();
	let fee_rate = wallet.chain().fee_rates().await.regular;
	let psbt = onchain.prepare_tx(&[(board_addr, sat(BOARD_AMOUNT))], fee_rate).await.unwrap();
	let signed = onchain.finish_psbt(psbt).await.unwrap();
	let txid = signed.unsigned_tx.compute_txid();

	wallet.cosign_and_store_board(signed, keypair, expiry_height).await.unwrap();

	assert!(
		!in_mempool(&ctx, txid),
		"cosign_and_store_board must leave broadcasting to the payjoin sender",
	);

	// The vtxo exists and is locked, so the board is durable even though nothing
	// is on-chain yet.
	let [vtxo] = bark1.vtxos().await.try_into().expect("should have one board vtxo");
	assert!(matches!(vtxo.state, VtxoStateInfo::Locked { .. }));
}

/// Once the sender broadcasts, the existing `Confirming` machinery takes over.
#[tokio::test]
async fn payjoin_board_confirms_when_sender_broadcasts() {
	require_bark_version!(> "0.6.1");

	const BOARD_AMOUNT: u64 = 90_000;
	let ctx = TestContext::new("bark/payjoin_board_confirms_when_sender_broadcasts").await;
	let srv = ctx.captaind("server").create().await;
	let bark1 = ctx.bark("bark1", &srv).funded(sat(200_000)).create().await;

	let wallet = bark1.client().await;
	let mut onchain = bark1.onchain_wallet().await;
	onchain.sync(wallet.chain()).await.unwrap();

	let (keypair, _) = wallet.derive_store_next_keypair().await.unwrap();
	let (board_addr, expiry_height) = wallet.board_funding_address(&keypair).await.unwrap();
	let fee_rate = wallet.chain().fee_rates().await.regular;
	let psbt = onchain.prepare_tx(&[(board_addr, sat(BOARD_AMOUNT))], fee_rate).await.unwrap();
	let signed = onchain.finish_psbt(psbt).await.unwrap();
	let tx = signed.clone().extract_tx().unwrap();

	wallet.cosign_and_store_board(signed, keypair, expiry_height).await.unwrap();

	// The sender broadcasts, not us.
	ctx.bitcoind().sync_client().send_raw_transaction(&tx).unwrap();
	ctx.bitcoind().await_transaction(tx.compute_txid()).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	assert_eq!(sat(BOARD_AMOUNT), bark1.spendable_balance().await);
	assert_eq!(
		bark1.pending_board_balance().await,
		Amount::ZERO,
		"board should have registered once confirmed",
	);
}

/// The amount-obscuring shape: the receiver contributes an input of its own, so
/// the funding transaction has two inputs from two wallets.
#[tokio::test]
async fn payjoin_board_with_receiver_contributed_input() {
	require_bark_version!(> "0.6.1");

	const BOARD_AMOUNT: u64 = 120_000;
	let ctx = TestContext::new("bark/payjoin_board_with_receiver_contributed_input").await;
	let srv = ctx.captaind("server").create().await;
	// Two funded utxos so the transaction genuinely needs two inputs.
	let bark1 = ctx.bark("bark1", &srv).create().await;
	ctx.fund_bark(&bark1, sat(70_000)).await;
	ctx.fund_bark(&bark1, sat(70_000)).await;

	let wallet = bark1.client().await;
	let mut onchain = bark1.onchain_wallet().await;
	onchain.sync(wallet.chain()).await.unwrap();

	let (keypair, _) = wallet.derive_store_next_keypair().await.unwrap();
	let (board_addr, expiry_height) = wallet.board_funding_address(&keypair).await.unwrap();
	let fee_rate = wallet.chain().fee_rates().await.regular;
	let psbt = onchain.prepare_tx(&[(board_addr, sat(BOARD_AMOUNT))], fee_rate).await.unwrap();
	assert!(
		psbt.unsigned_tx.input.len() >= 2,
		"expected the board to need both utxos, got {} input(s)",
		psbt.unsigned_tx.input.len(),
	);
	let signed = onchain.finish_psbt(psbt).await.unwrap();
	let tx = signed.clone().extract_tx().unwrap();

	wallet.cosign_and_store_board(signed, keypair, expiry_height).await.unwrap();
	ctx.bitcoind().sync_client().send_raw_transaction(&tx).unwrap();
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;

	assert_eq!(sat(BOARD_AMOUNT), bark1.spendable_balance().await);
}

/// The `min_board_amount` floor still applies.
///
/// This is not a hypothetical: sub-minimum boards silently rejected by the server
/// are what presented as "cosign hangs" during the cashu payjoin demo.
#[tokio::test]
async fn payjoin_board_rejects_below_minimum() {
	require_bark_version!(> "0.6.1");

	let ctx = TestContext::new("bark/payjoin_board_rejects_below_minimum").await;
	let srv = ctx.captaind("server").cfg(|cfg| {
		cfg.min_board_amount = sat(50_000);
	}).create().await;
	let bark1 = ctx.bark("bark1", &srv).funded(sat(200_000)).create().await;

	let wallet = bark1.client().await;
	let mut onchain = bark1.onchain_wallet().await;
	onchain.sync(wallet.chain()).await.unwrap();

	let (keypair, _) = wallet.derive_store_next_keypair().await.unwrap();
	let (board_addr, expiry_height) = wallet.board_funding_address(&keypair).await.unwrap();
	let fee_rate = wallet.chain().fee_rates().await.regular;
	let psbt = onchain.prepare_tx(&[(board_addr, sat(20_000))], fee_rate).await.unwrap();
	let signed = onchain.finish_psbt(psbt).await.unwrap();

	let err = wallet
		.cosign_and_store_board(signed, keypair, expiry_height)
		.await
		.unwrap_err()
		.to_alt_string();
	assert!(
		err.contains("less than minimum board amount"),
		"should fail fast with the floor, not hang: {err}",
	);
}

/// An externally funded board must never be re-broadcast, because the PSBT bark
/// holds is not the sender's final signed transaction.
#[tokio::test]
async fn payjoin_board_never_rebroadcasts_unsigned_tx() {
	require_bark_version!(> "0.6.1");

	const BOARD_AMOUNT: u64 = 90_000;
	let ctx = TestContext::new("bark/payjoin_board_never_rebroadcasts_unsigned_tx").await;
	let srv = ctx.captaind("server").create().await;
	let bark1 = ctx.bark("bark1", &srv).funded(sat(200_000)).create().await;

	let wallet = bark1.client().await;
	let mut onchain = bark1.onchain_wallet().await;
	onchain.sync(wallet.chain()).await.unwrap();

	let (keypair, _) = wallet.derive_store_next_keypair().await.unwrap();
	let (board_addr, expiry_height) = wallet.board_funding_address(&keypair).await.unwrap();
	let fee_rate = wallet.chain().fee_rates().await.regular;
	let psbt = onchain.prepare_tx(&[(board_addr, sat(BOARD_AMOUNT))], fee_rate).await.unwrap();
	let signed = onchain.finish_psbt(psbt).await.unwrap();
	let txid = signed.unsigned_tx.compute_txid();

	wallet.cosign_and_store_board(signed, keypair, expiry_height).await.unwrap();

	// Drive the board repeatedly while the sender stays silent. The `Confirming`
	// state may not put this transaction on-chain by itself.
	for _ in 0..3 {
		ctx.generate_blocks(1).await;
		let _ = wallet.sync_pending_boards().await;
	}

	assert!(
		!in_mempool(&ctx, txid),
		"an externally funded board must stay watch-only until the sender broadcasts",
	);
}

/// The refactor must not change the ordinary path: `board_tx` still broadcasts.
#[tokio::test]
async fn board_tx_still_broadcasts() {
	require_bark_version!(> "0.6.1");

	const BOARD_AMOUNT: u64 = 90_000;
	let ctx = TestContext::new("bark/board_tx_still_broadcasts").await;
	let srv = ctx.captaind("server").create().await;
	let bark1 = ctx.bark("bark1", &srv).funded(sat(200_000)).create().await;

	let wallet = bark1.client().await;
	let mut onchain = bark1.onchain_wallet().await;
	onchain.sync(wallet.chain()).await.unwrap();

	let (keypair, _) = wallet.derive_store_next_keypair().await.unwrap();
	let (board_addr, expiry_height) = wallet.board_funding_address(&keypair).await.unwrap();
	let fee_rate = wallet.chain().fee_rates().await.regular;
	let psbt = onchain.prepare_tx(&[(board_addr, sat(BOARD_AMOUNT))], fee_rate).await.unwrap();
	let signed = onchain.finish_psbt(psbt).await.unwrap();
	let txid = signed.unsigned_tx.compute_txid();

	wallet.board_tx(signed, keypair, expiry_height).await.unwrap();

	ctx.bitcoind().await_transaction(txid).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	assert_eq!(sat(BOARD_AMOUNT), bark1.spendable_balance().await);
}
