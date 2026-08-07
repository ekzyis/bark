//! End-to-end test of the client-pathfound Lightning send path. There is no RGS
//! server in the test env, so we synthesize a v1 snapshot from the regtest
//! topology (see [`ark_testing::rgs`]) and feed it to the wallet; a captaind
//! proxy verifies the client took the onion path rather than falling back.
//! SDK test: needs the `client-pathfinding` feature, which the `bark` CLI omits.

use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bitcoin::constants::ChainHash;
use bitcoin::secp256k1::PublicKey;

use ark::lightning::Invoice;
use ark_testing::{TestContext, btc, sat};
use ark_testing::context::LightningPaymentSetup;
use ark_testing::daemon::captaind::{self, ArkClient, Captaind};
use ark_testing::daemon::captaind::proxy::ArkRpcProxyServer;
use ark_testing::rgs::{self, ChannelPolicy, RgsChannel};
use bark::actions::lightning::pay::LightningSendState;
use server_rpc::protos;

/// Captaind proxy that records which lightning-send path it saw: onion
/// `parts` (client-pathfound) or an invoice (server-routed), so tests can
/// assert the client didn't silently take the other path.
#[derive(Clone)]
struct OnionSpyProxy {
	saw_onion: Arc<AtomicBool>,
	saw_invoice: Arc<AtomicBool>,
}

impl OnionSpyProxy {
	fn new() -> OnionSpyProxy {
		OnionSpyProxy {
			saw_onion: Arc::new(AtomicBool::new(false)),
			saw_invoice: Arc::new(AtomicBool::new(false)),
		}
	}
}

#[async_trait::async_trait]
impl captaind::proxy::ArkRpcProxy for OnionSpyProxy {
	async fn initiate_lightning_payment(
		&self, upstream: &mut ArkClient, req: protos::InitiateLightningPaymentRequest,
	) -> Result<protos::Empty, tonic::Status> {
		self.saw_invoice.store(true, Ordering::SeqCst);
		#[allow(deprecated)]
		Ok(upstream.initiate_lightning_payment(req).await?.into_inner())
	}

	async fn initiate_client_pathfound_lightning_payment(
		&self, upstream: &mut ArkClient,
		req: protos::InitiateClientPathfoundLightningPaymentRequest,
	) -> Result<protos::Empty, tonic::Status> {
		self.saw_onion.store(true, Ordering::SeqCst);
		Ok(upstream.initiate_client_pathfound_lightning_payment(req).await?.into_inner())
	}
}

/// Captaind proxy that mutates the onion parts of a client-pathfound
/// initiate and asserts the server rejects the result with `expect_err`.
#[derive(Clone)]
struct OnionMutatingProxy {
	mutate: Arc<dyn Fn(&mut protos::OnionPart) + Send + Sync>,
	expect_err: &'static str,
	rejected: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl captaind::proxy::ArkRpcProxy for OnionMutatingProxy {
	async fn initiate_client_pathfound_lightning_payment(
		&self, upstream: &mut ArkClient,
		mut req: protos::InitiateClientPathfoundLightningPaymentRequest,
	) -> Result<protos::Empty, tonic::Status> {
		for part in req.parts.iter_mut() {
			(self.mutate)(part);
		}
		let err = upstream.initiate_client_pathfound_lightning_payment(req).await
			.expect_err("server accepted a mutated onion part");
		assert!(
			err.message().contains(self.expect_err),
			"unexpected rejection for mutated onion: {err:?}",
		);
		self.rejected.store(true, Ordering::SeqCst);
		Err(err)
	}
}

/// The single-gateway client-pathfinding scaffold, held together so the proxy
/// and daemons outlive the test body.
struct PathfindingRig {
	lightning: LightningPaymentSetup,
	_srv: Arc<Captaind>,
	_proxy: ArkRpcProxyServer,
	wallet: bark::Wallet,
}

/// Spin up a gateway CLN node (the server's) plus an external payee behind
/// `proxy`, and a pathfinding-enabled wallet with a graph injected. With
/// `with_channel` the graph mirrors the real gateway->payee channel; without
/// it the nodes share no channel and the graph advertises a phantom one, so
/// routing succeeds but emission at the gateway must fail.
async fn pathfinding_rig(
	ctx: &TestContext,
	proxy: impl captaind::proxy::ArkRpcProxy,
	with_channel: bool,
) -> PathfindingRig {
	let lightning = if with_channel {
		ctx.new_lightning_setup("lightningd").await
	} else {
		ctx.new_lightning_setup_no_channel("lightningd").await
	};
	let srv = ctx.captaind("server").lightningd(&lightning.internal).create().await;
	let proxy = srv.start_proxy_no_mailbox(proxy).await;

	let wallet = ctx.bark_sdk("bark", &proxy)
		.cfg(|c| c.enable_local_ln_pathfinding = true)
		.funded(btc(7))
		.boarded(btc(5))
		.create().await;

	lightning.sync().await;

	let gateway_bytes = lightning.internal.id().await;
	let external_bytes = lightning.external.id().await;
	let gateway_id = PublicKey::from_slice(&gateway_bytes).expect("gateway pubkey");
	let external_id = PublicKey::from_slice(&external_bytes).expect("external pubkey");

	let channel = if with_channel {
		// Mirror the real regtest topology from the gateway's gossip.
		let channels = lightning.internal.list_channels().await;
		let ch = channels.iter()
			.find(|c| c.source == gateway_bytes && c.destination == external_bytes)
			.expect("gateway->external channel not in gossip (did the channel confirm+announce?)");
		RgsChannel {
			short_channel_id: rgs::parse_scid(&ch.short_channel_id),
			node_a: gateway_id,
			node_b: external_id,
			policy: ChannelPolicy {
				cltv_expiry_delta: ch.delay as u16,
				htlc_minimum_msat: ch.htlc_minimum_msat.map(|a| a.msat).unwrap_or(0),
				htlc_maximum_msat: ch.htlc_maximum_msat.or(ch.amount_msat).map(|a| a.msat)
					.unwrap_or(2_100_000_000_000_000_000),
				fee_base_msat: ch.base_fee_millisatoshi,
				fee_proportional_millionths: ch.fee_per_millionth,
			},
		}
	} else {
		// A phantom channel that exists only in the wallet's graph.
		RgsChannel {
			short_channel_id: rgs::parse_scid("150x1x0"),
			node_a: gateway_id,
			node_b: external_id,
			policy: ChannelPolicy {
				cltv_expiry_delta: 40,
				htlc_minimum_msat: 0,
				htlc_maximum_msat: 2_100_000_000_000_000_000,
				fee_base_msat: 1_000,
				fee_proportional_millionths: 10,
			},
		}
	};
	let snapshot = rgs::build_snapshot_v1(
		ChainHash::REGTEST,
		SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as u32,
		&[channel],
	);
	wallet.apply_lightning_gossip_snapshot(&snapshot).await.expect("apply RGS snapshot");

	PathfindingRig { lightning, _srv: srv, _proxy: proxy, wallet }
}

/// Pay an invoice that must NOT settle, drive the send to its terminal state,
/// and assert the collateral came back: no pending send, spendable restored.
async fn expect_failed_and_recovered(wallet: &bark::Wallet, bolt11: &str) {
	let payment_hash = Invoice::from_str(bolt11).expect("invoice").payment_hash();
	let spendable_before = wallet.balance().await.expect("balance").spendable;

	// The drive may surface the failure as an Err or as a non-Paid terminal
	// state; either way revocation must return the collateral.
	if wallet.pay_lightning_invoice(bolt11.to_owned(), None, true).await.is_ok() {
		match wallet.check_lightning_payment(payment_hash, true).await.expect("check payment") {
			LightningSendState::Paid(_) => panic!("payment must not settle"),
			_ => {},
		}
	}

	for _ in 0..60 {
		let balance = wallet.balance().await.expect("balance");
		if balance.pending_lightning_send == sat(0) && balance.spendable == spendable_before {
			return;
		}
		// Nudge the action towards its terminal state and try again.
		let _ = wallet.check_lightning_payment(payment_hash, false).await;
		tokio::time::sleep(Duration::from_millis(500)).await;
	}
	let balance = wallet.balance().await.expect("balance");
	panic!(
		"collateral was not recovered: pending {}, spendable {} (was {})",
		balance.pending_lightning_send, balance.spendable, spendable_before,
	);
}

#[tokio::test]
async fn bark_sdk_pay_ln_client_pathfound() {
	let ctx = TestContext::new("bark_sdk/bark_sdk_pay_ln_client_pathfound").await;

	// Route the wallet through a proxy so we can confirm the onion path is taken.
	let spy = OnionSpyProxy::new();
	let saw_onion = spy.saw_onion.clone();
	let rig = pathfinding_rig(&ctx, spy, true).await;

	let invoice_amount = btc(1);
	let bolt11 = rig.lightning.external.invoice(Some(invoice_amount), "client_pathfound", "client-pathfound onion").await;

	let spendable_before = rig.wallet.balance().await.expect("balance").spendable;

	let invoice: Invoice = rig.wallet.pay_lightning_invoice(bolt11, None, true).await
		.expect("client-pathfound lightning payment failed");
	let payment_hash = invoice.payment_hash();

	match rig.wallet.check_lightning_payment(payment_hash, false).await.expect("check payment") {
		LightningSendState::Paid(paid) => assert_eq!(paid.payment_hash, payment_hash),
		other => panic!("expected Paid, got {:?}", other),
	}
	assert!(saw_onion.load(Ordering::SeqCst), "server never received onion parts; client fell back to server routing");

	let spendable_after = rig.wallet.balance().await.expect("balance").spendable;
	assert!(
		spendable_after <= spendable_before - invoice_amount,
		"spendable {} did not drop by at least the {} payment",
		spendable_after, invoice_amount,
	);
	assert_eq!(rig.wallet.balance().await.expect("balance").pending_lightning_send, sat(0));
}

/// The collateral cap is the only guard stopping the gateway from fronting
/// more than the client locked up; an inflated first-hop amount must be
/// rejected, and the client must recover its collateral.
#[tokio::test]
async fn server_refuses_onion_first_hop_exceeding_collateral() {
	let ctx = TestContext::new("bark_sdk/server_refuses_onion_first_hop_exceeding_collateral").await;
	let rejected = Arc::new(AtomicBool::new(false));
	let rig = pathfinding_rig(&ctx, OnionMutatingProxy {
		mutate: Arc::new(|p| p.first_hop_amount_msat = p.first_hop_amount_msat.saturating_mul(100)),
		// The server bounds the fronted amount twice: against the raw HTLC VTXO sum
		// and, after subtracting its fee, against what's left. Test fees are zero, so
		// the two bounds coincide and the first one is what we can assert on.
		expect_err: "exceeds HTLC VTXO sum",
		rejected: rejected.clone(),
	}, true).await;

	let bolt11 = rig.lightning.external.invoice(Some(btc(1)), "inflated", "inflated first hop").await;
	expect_failed_and_recovered(&rig.wallet, &bolt11).await;
	assert!(rejected.load(Ordering::SeqCst), "the mutated onion never reached the server");
}

/// A first-hop CLTV at or below the server's tip must be rejected: the delay
/// conversion for CLN would floor at zero and the HTLC could never resolve
/// in order.
#[tokio::test]
async fn server_refuses_onion_cltv_at_or_below_tip() {
	let ctx = TestContext::new("bark_sdk/server_refuses_onion_cltv_at_or_below_tip").await;
	let rejected = Arc::new(AtomicBool::new(false));
	let rig = pathfinding_rig(&ctx, OnionMutatingProxy {
		mutate: Arc::new(|p| p.first_hop_cltv = 1),
		expect_err: "at/before current height",
		rejected: rejected.clone(),
	}, true).await;

	let bolt11 = rig.lightning.external.invoice(Some(btc(1)), "low_cltv", "cltv at tip").await;
	expect_failed_and_recovered(&rig.wallet, &bolt11).await;
	assert!(rejected.load(Ordering::SeqCst), "the mutated onion never reached the server");
}

/// A first-hop CLTV that eats into the htlc_expiry_delta settlement margin
/// must be rejected: the LN HTLC could otherwise settle right as the client's
/// revocation window opens, leaving the gateway no time to claim collateral.
#[tokio::test]
async fn server_refuses_onion_cltv_too_close_to_htlc_expiry() {
	let ctx = TestContext::new("bark_sdk/server_refuses_onion_cltv_too_close_to_htlc_expiry").await;
	let rejected = Arc::new(AtomicBool::new(false));
	let rig = pathfinding_rig(&ctx, OnionMutatingProxy {
		mutate: Arc::new(|p| p.first_hop_cltv = 1_000_000),
		expect_err: "leaves less than htlc_expiry_delta",
		rejected: rejected.clone(),
	}, true).await;

	let bolt11 = rig.lightning.external.invoice(Some(btc(1)), "high_cltv", "cltv past expiry margin").await;
	expect_failed_and_recovered(&rig.wallet, &bolt11).await;
	assert!(rejected.load(Ordering::SeqCst), "the mutated onion never reached the server");
}

/// A route the graph advertises but the gateway cannot emit (phantom channel,
/// no peer): SendOnion fails at CLN, the prompt reconcile marks the attempt
/// failed, and the client recovers its collateral via revocation. This pins
/// the fund-recovery story of the feature deterministically, without relying
/// on regtest routing flakes.
#[tokio::test]
async fn failed_onion_emission_revokes_and_recovers_collateral() {
	let ctx = TestContext::new("bark_sdk/failed_onion_emission_revokes_and_recovers_collateral").await;
	let spy = OnionSpyProxy::new();
	let saw_onion = spy.saw_onion.clone();
	let rig = pathfinding_rig(&ctx, spy, false).await;

	let bolt11 = rig.lightning.external.invoice(Some(btc(1)), "phantom", "phantom channel").await;
	expect_failed_and_recovered(&rig.wallet, &bolt11).await;
	assert!(saw_onion.load(Ordering::SeqCst), "client never took the onion path");
}

/// Captaind proxy that re-issues every onion initiate a second time,
/// mimicking a client that crashed before checkpointing and re-drove the
/// action. The duplicate must be treated as success (idempotent), not
/// re-validated or re-emitted.
#[derive(Clone)]
struct DoubleInitiateProxy {
	doubled: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl captaind::proxy::ArkRpcProxy for DoubleInitiateProxy {
	async fn initiate_client_pathfound_lightning_payment(
		&self, upstream: &mut ArkClient,
		req: protos::InitiateClientPathfoundLightningPaymentRequest,
	) -> Result<protos::Empty, tonic::Status> {
		let dup = req.clone();
		let resp = upstream.initiate_client_pathfound_lightning_payment(req).await?.into_inner();
		upstream.initiate_client_pathfound_lightning_payment(dup).await
			.expect("duplicate onion initiate must be treated as success");
		self.doubled.store(true, Ordering::SeqCst);
		Ok(resp)
	}
}

/// A re-driven onion initiate must be idempotent: the duplicate returns
/// success without emitting a second HTLC.
#[tokio::test]
async fn duplicate_onion_initiate_is_idempotent() {
	let ctx = TestContext::new("bark_sdk/duplicate_onion_initiate_is_idempotent").await;
	let doubled = Arc::new(AtomicBool::new(false));
	let rig = pathfinding_rig(&ctx, DoubleInitiateProxy { doubled: doubled.clone() }, true).await;

	let bolt11 = rig.lightning.external.invoice(Some(btc(1)), "dup", "duplicated initiate").await;
	let invoice: Invoice = rig.wallet.pay_lightning_invoice(bolt11, None, true).await
		.expect("payment with duplicated initiate failed");
	let payment_hash = invoice.payment_hash();

	match rig.wallet.check_lightning_payment(payment_hash, true).await.expect("check payment") {
		LightningSendState::Paid(_) => {},
		other => panic!("expected Paid, got {:?}", other),
	}
	assert!(doubled.load(Ordering::SeqCst), "the duplicate initiate never ran");

	let pays = rig.lightning.internal.grpc_client().await
		.list_pays(cln_rpc::ListpaysRequest {
			payment_hash: Some(payment_hash.to_vec()),
			..Default::default()
		}).await.expect("listpays").into_inner().pays;
	assert_eq!(pays.len(), 1, "gateway emitted more than one payment for the hash");
}

/// With strict privacy (fallback disabled) and no usable graph, the send must
/// fail closed before anything is locked or cosigned.
#[tokio::test]
async fn strict_privacy_fails_closed_without_locking() {
	let ctx = TestContext::new("bark_sdk/strict_privacy_fails_closed_without_locking").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;
	let srv = ctx.captaind("server").lightningd(&lightning.internal).create().await;
	// No graph is ever injected: pathfinding must fail with an empty graph.
	let wallet = ctx.bark_sdk("bark", &srv)
		.cfg(|c| c.enable_local_ln_pathfinding = true)
		.funded(btc(7))
		.boarded(btc(5))
		.create().await;
	lightning.sync().await;

	let balance_before = wallet.balance().await.expect("balance");
	let bolt11 = lightning.external.invoice(Some(btc(1)), "strict", "strict privacy").await;
	let err = wallet.pay_lightning_invoice(bolt11, None, true).await
		.expect_err("send must fail closed with no graph and fallback disabled");
	assert!(
		err.to_string().contains("fallback is disabled"),
		"unexpected error: {err:#}",
	);

	let balance = wallet.balance().await.expect("balance");
	assert_eq!(balance.spendable, balance_before.spendable);
	assert_eq!(balance.pending_lightning_send, sat(0));
}

/// With the fallback allowed, a send that can't be routed locally falls back
/// to server-side routing (revealing the invoice) and settles.
#[tokio::test]
async fn pathfinding_falls_back_to_server_routing_when_allowed() {
	let ctx = TestContext::new("bark_sdk/pathfinding_falls_back_to_server_routing_when_allowed").await;

	let lightning = ctx.new_lightning_setup("lightningd").await;
	let srv = ctx.captaind("server").lightningd(&lightning.internal).create().await;
	let spy = OnionSpyProxy::new();
	let (saw_onion, saw_invoice) = (spy.saw_onion.clone(), spy.saw_invoice.clone());
	let proxy = srv.start_proxy_no_mailbox(spy).await;

	// No graph is ever injected, so local pathfinding fails and falls back.
	let wallet = ctx.bark_sdk("bark", &proxy)
		.cfg(|c| {
			c.enable_local_ln_pathfinding = true;
			c.allow_ln_pathfinding_fallback = true;
		})
		.funded(btc(7))
		.boarded(btc(5))
		.create().await;
	lightning.sync().await;

	let bolt11 = lightning.external.invoice(Some(btc(1)), "fallback", "fallback to server").await;
	let invoice: Invoice = wallet.pay_lightning_invoice(bolt11, None, true).await
		.expect("fallback payment failed");

	match wallet.check_lightning_payment(invoice.payment_hash(), false).await.expect("check payment") {
		LightningSendState::Paid(_) => {},
		other => panic!("expected Paid, got {:?}", other),
	}
	assert!(saw_invoice.load(Ordering::SeqCst), "server never saw the invoice");
	assert!(!saw_onion.load(Ordering::SeqCst), "fallback send must not carry onion parts");
}

/// Multi-hop client-pathfound send over gateway -> mid -> payee (no direct channel),
/// exercising stacked CLTV and an intermediate routing fee. The fee only works
/// because the client pathfinds before cosigning and sizes collateral to the
/// onion's first-hop total.
#[tokio::test]
async fn bark_sdk_pay_ln_client_pathfound_multihop() {
	let ctx = TestContext::new("bark_sdk/bark_sdk_pay_ln_client_pathfound_multihop").await;

	// Build gateway -- mid -- payee. The gateway is the server's LN node.
	let gateway = ctx.lightningd("mh_gateway").create().await;
	let mid = ctx.lightningd("mh_mid").create().await;
	let payee = ctx.lightningd("mh_payee").create().await;

	ctx.fund_lightning(&gateway, btc(12)).await;
	ctx.fund_lightning(&mid, btc(12)).await;
	let h = ctx.generate_blocks(6).await;
	gateway.wait_for_block(h).await;
	mid.wait_for_block(h).await;

	// Open gateway->mid and mid->payee (each funded by the left node).
	gateway.connect(&mid).await;
	let t1 = gateway.fund_channel(&mid, btc(5)).await;
	mid.connect(&payee).await;
	let t2 = mid.fund_channel(&payee, btc(5)).await;
	ctx.await_transaction(t1).await;
	ctx.await_transaction(t2).await;
	ctx.generate_blocks(6).await;
	// The gateway must see both channels to route to the payee.
	gateway.wait_for_gossip(2).await;

	// Warm up the two-hop route so both channels are forwarding-ready; without
	// this the first HTLC can hit a not-yet-ready intermediate channel (flaky).
	let warmup = payee.invoice(Some(sat(1000)), "warmup", "route warmup").await;
	gateway.pay_bolt11(warmup).await;

	let srv = ctx.captaind("server").lightningd(&gateway).create().await;
	let spy = OnionSpyProxy::new();
	let saw_onion = spy.saw_onion.clone();
	let proxy = srv.start_proxy_no_mailbox(spy).await;

	let board_amount = btc(5);
	let wallet = ctx.bark_sdk("bark", &proxy)
		.cfg(|c| c.enable_local_ln_pathfinding = true)
		.funded(btc(7)).boarded(board_amount).create().await;

	// Feed the client every channel the gateway gossips (both hops), so
	// find_route can build the two-hop path.
	let channels = gateway.list_channels().await;
	let mut by_scid: std::collections::BTreeMap<u64, RgsChannel> = std::collections::BTreeMap::new();
	for c in &channels {
		let scid = rgs::parse_scid(&c.short_channel_id);
		if by_scid.contains_key(&scid) {
			continue;
		}
		by_scid.insert(scid, RgsChannel {
			short_channel_id: scid,
			node_a: PublicKey::from_slice(&c.source).expect("source pubkey"),
			node_b: PublicKey::from_slice(&c.destination).expect("dest pubkey"),
			policy: ChannelPolicy {
				cltv_expiry_delta: c.delay as u16,
				htlc_minimum_msat: c.htlc_minimum_msat.map(|a| a.msat).unwrap_or(0),
				htlc_maximum_msat: c.htlc_maximum_msat.or(c.amount_msat).map(|a| a.msat)
					.unwrap_or(2_100_000_000_000_000_000),
				fee_base_msat: c.base_fee_millisatoshi,
				fee_proportional_millionths: c.fee_per_millionth,
			},
		});
	}
	let graph_channels: Vec<RgsChannel> = by_scid.into_values().collect();
	assert!(graph_channels.len() >= 2, "expected >=2 gossiped channels, got {}", graph_channels.len());
	let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as u32;
	let snapshot = rgs::build_snapshot_v1(ChainHash::REGTEST, timestamp, &graph_channels);
	wallet.apply_lightning_gossip_snapshot(&snapshot).await.expect("apply RGS snapshot");

	let invoice_amount = btc(1);
	let spendable_before = wallet.balance().await.expect("balance").spendable;

	// v1 is single-shot (no re-route), and a fresh regtest channel can transiently
	// fail to forward, so retry a few times with a fresh invoice each attempt. We
	// assert only that a multi-hop client-pathfound payment can settle, proving the
	// collateral covers the routing fee.
	let mut settled = false;
	for attempt in 0..5 {
		let bolt11 = payee.invoice(
			Some(invoice_amount), format!("mh-{attempt}"), "multi-hop client-pathfound",
		).await;
		let invoice: Invoice = match wallet.pay_lightning_invoice(bolt11, None, true).await {
			Ok(inv) => inv,
			Err(e) => {
				eprintln!("multi-hop attempt {attempt} errored, retrying: {e:#}");
				continue;
			},
		};
		let payment_hash = invoice.payment_hash();
		// Drive this same payment to a terminal state (wait=true) before deciding to
		// retry: retrying a still-pending payment would mint a second invoice while
		// the first is live, and both could settle.
		match wallet.check_lightning_payment(payment_hash, true).await.expect("check payment") {
			LightningSendState::Paid(paid) => {
				assert_eq!(paid.payment_hash, payment_hash);
				settled = true;
				break;
			},
			other => eprintln!("multi-hop attempt {attempt} did not settle ({other:?}), retrying"),
		}
	}
	assert!(settled, "client-pathfound multi-hop payment did not settle within 5 attempts");
	assert!(saw_onion.load(Ordering::SeqCst), "server never received onion parts; client fell back to server routing");

	// The one settled payment left spendable below the starting balance
	// (revoked attempts returned their funds), and nothing is left pending.
	let balance = wallet.balance().await.expect("balance");
	assert!(balance.spendable < spendable_before, "spendable did not drop after settlement");
	assert_eq!(balance.pending_lightning_send, sat(0));
}
