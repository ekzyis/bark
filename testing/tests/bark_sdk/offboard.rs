
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bitcoin::Amount;

use bark::movement::PaymentMethod;
use server_rpc::protos;

use ark_testing::{btc, sat, TestContext};
use ark_testing::daemon::captaind::{self, ArkClient};

/// Sends every prepare_offboard request to the server twice, like a
/// client that lost the first response and retries. The server must
/// replay the same session instead of rejecting the retry because
/// the vtxos are locked by the first request's session.
#[derive(Clone)]
struct ReplayPrepareOffboardProxy;

#[async_trait::async_trait]
impl captaind::proxy::ArkRpcProxy for ReplayPrepareOffboardProxy {
	async fn prepare_offboard(
		&self, upstream: &mut ArkClient, req: protos::PrepareOffboardRequest,
	) -> Result<protos::PrepareOffboardResponse, tonic::Status> {
		let first = upstream.prepare_offboard(req.clone()).await?.into_inner();
		let retry = upstream.prepare_offboard(req).await?.into_inner();
		if first != retry {
			return Err(tonic::Status::internal(format!(
				"prepare_offboard retry got a different response: {:?} vs {:?}",
				first, retry,
			)));
		}
		Ok(retry)
	}
}

#[tokio::test]
async fn offboard_replays_identical_prepare_request() {
	let ctx = TestContext::new("bark_sdk/offboard_replays_identical_prepare_request").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let proxy = srv.start_proxy_no_mailbox(ReplayPrepareOffboardProxy).await;

	let wallet = ctx.bark_sdk("bark", &proxy)
		.boarded(sat(800_000))
		.create().await;

	let address = ctx.bitcoind().get_new_address();
	wallet.offboard_all(address.clone()).await.expect("offboard should succeed");

	assert_eq!(wallet.balance().await.expect("balance").spendable, Amount::ZERO);

	// The offboard must complete through the replayed session and pay out onchain.
	let offb_movement = wallet.history().await.expect("list movements").into_iter()
		.find(|m| m.subsystem.name == "bark.offboard" && m.subsystem.kind == "offboard")
		.expect("expected an offboard movement");
	let sent = offb_movement.sent_to.first().expect("offboard has a destination");
	assert_eq!(sent.destination, PaymentMethod::Bitcoin(address.clone().into_unchecked()));

	ctx.generate_blocks(1).await;
	assert_eq!(ctx.bitcoind().get_received_by_address(&address), sent.amount);
}

/// Forwards prepare_offboard upstream, so the server creates its pending
/// session, but reports failure to the client, which abandons the
/// offboard. The session is left pending on the server, holding the vtxo
/// and wallet UTXO locks. The forwarded request and response are captured
/// so the test can re-send the request directly.
#[derive(Clone)]
struct AbandonOffboardProxy {
	captured: Arc<Mutex<Option<(protos::PrepareOffboardRequest, protos::PrepareOffboardResponse)>>>,
}

#[async_trait::async_trait]
impl captaind::proxy::ArkRpcProxy for AbandonOffboardProxy {
	async fn prepare_offboard(
		&self, upstream: &mut ArkClient, req: protos::PrepareOffboardRequest,
	) -> Result<protos::PrepareOffboardResponse, tonic::Status> {
		let resp = upstream.prepare_offboard(req.clone()).await?.into_inner();
		*self.captured.lock().unwrap() = Some((req, resp));
		Err(tonic::Status::invalid_argument("proxy: abandoning the offboard session"))
	}
}

/// An abandoned offboard session must expire after offboard_session_timeout,
/// releasing the locks it holds on its input vtxos and wallet UTXOs, so
/// that the inputs can be offboarded again with a fresh session.
#[tokio::test]
async fn pending_offboard_session_expires() {
	const SESSION_TIMEOUT: Duration = Duration::from_secs(5);

	let ctx = TestContext::new("bark_sdk/pending_offboard_session_expires").await;
	let srv = ctx.captaind("server")
		.funded(btc(10))
		.cfg(|c| c.offboard_session_timeout = SESSION_TIMEOUT)
		.create().await;

	let captured = Arc::new(Mutex::new(None));
	let proxy = srv.start_proxy_no_mailbox(AbandonOffboardProxy {
		captured: captured.clone(),
	}).await;

	let wallet = ctx.bark_sdk("bark", &proxy)
		.boarded(sat(800_000))
		.create().await;

	let address = ctx.bitcoind().get_new_address();
	wallet.offboard_all(address).await
		.expect_err("the proxy should have failed the offboard");

	let (req, resp) = captured.lock().unwrap().clone()
		.expect("a prepare_offboard request should have been captured");

	// While the session is pending, an identical request is replayed.
	let mut direct = srv.get_public_rpc().await;
	let replayed = direct.prepare_offboard(req.clone()).await
		.expect("identical request should be replayed while the session is pending")
		.into_inner();
	assert_eq!(replayed.offboard_tx, resp.offboard_tx);

	// Once the session expires, the same request must get a fresh session
	// instead: the vtxos are no longer locked and a new tx is built (a new
	// connector key, and thus a new txid).
	let deadline = Instant::now() + 6 * SESSION_TIMEOUT;
	loop {
		tokio::time::sleep(Duration::from_millis(500)).await;
		let fresh = direct.prepare_offboard(req.clone()).await
			.expect("prepare should succeed, via replay or via a fresh session")
			.into_inner();
		if fresh.offboard_tx != resp.offboard_tx {
			break;
		}
		assert!(Instant::now() < deadline,
			"pending offboard session did not expire: the same session is still being replayed",
		);
	}
}
