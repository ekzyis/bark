use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ark::VtxoId;
use server_rpc::protos;

use ark_testing::{btc, sat, TestContext};
use ark_testing::daemon::captaind::{self, MailboxClient};
use bark::actions::arkoor_send::Progress;

#[derive(Clone)]
struct ToggleArkoorPosts {
	allowed: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl captaind::proxy::MailboxRpcProxy for ToggleArkoorPosts {
	async fn post_arkoor_message(
		&self,
		upstream: &mut MailboxClient,
		req: protos::mailbox_server::PostArkoorMessageRequest,
	) -> Result<protos::core::Empty, tonic::Status> {
		if !self.allowed.load(Ordering::SeqCst) {
			return Err(tonic::Status::unavailable("arkoor posts disabled by test"));
		}
		Ok(upstream.post_arkoor_message(req).await?.into_inner())
	}
}

#[tokio::test]
async fn send_arkoor_returns_movement_with_recipient_vtxos() {
	let ctx = TestContext::new("bark_sdk/send_arkoor_returns_movement_with_recipient_vtxos").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let sender = ctx.bark_sdk("sender", &srv)
		.boarded(sat(80_000))
		.create().await;
	let receiver = ctx.bark_sdk("receiver", &srv).create().await;

	let address = receiver.new_address().await.expect("new address");
	let movement_id = sender.send_arkoor_payment(&address, sat(80_000)).await
		.expect("send arkoor");
	let movement = sender.get_movement_by_id(movement_id).await
		.expect("get movement");
	assert_eq!(movement.id, movement_id);

	let mut recipient_vtxos = serde_json::from_value::<Vec<VtxoId>>(
		movement.metadata.get("recipient_vtxos").cloned()
			.expect("recipient_vtxos metadata"),
	).expect("valid recipient VTXO IDs");

	receiver.sync().await;
	let mut received_vtxos = receiver.vtxos().await.expect("list receiver VTXOs")
		.into_iter()
		.map(|vtxo| vtxo.id())
		.collect::<Vec<_>>();
	recipient_vtxos.sort();
	received_vtxos.sort();
	assert_eq!(recipient_vtxos, received_vtxos);
}

#[tokio::test]
async fn resumed_legacy_delivery_backfills_recipient_vtxos() {
	let ctx = TestContext::new("bark_sdk/resumed_legacy_delivery_backfills_recipient_vtxos").await;
	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	let posts_allowed = Arc::new(AtomicBool::new(false));
	let proxy = srv.start_proxy_with_mailbox((), ToggleArkoorPosts {
		allowed: posts_allowed.clone(),
	}).await;
	let sender = ctx.bark_sdk("sender", &proxy)
		.boarded(sat(80_000))
		.create().await;
	let receiver = ctx.bark_sdk("receiver", &srv).create().await;
	let address = receiver.new_address().await.expect("new address");

	let send_wallet = sender.clone();
	let send_address = address.clone();
	let send_task = tokio::spawn(async move {
		send_wallet.send_arkoor_payment(&send_address, sat(80_000)).await
	});

	let (movement_id, mut expected_recipient_vtxos) = tokio::time::timeout(
		Duration::from_secs(30),
		async {
			loop {
				let parked = sender.pending_arkoor_sends().await
					.expect("list pending arkoor sends")
					.into_iter()
					.find_map(|send| match send.progress {
						Progress::Delivery {
							movement_id,
							signed_destination_vtxos,
							last_park_error: Some(_),
							..
						} => Some((
							movement_id,
							signed_destination_vtxos.into_iter()
								.map(|vtxo| vtxo.id())
								.collect::<Vec<_>>(),
						)),
						_ => None,
					});
				if let Some(parked) = parked {
					return parked;
				}
				tokio::time::sleep(Duration::from_millis(25)).await;
			}
		},
	).await.expect("arkoor send should park in Delivery");

	// Dropping the live caller leaves the persisted Delivery checkpoint for
	// the normal sync path, as it would be after restarting an older wallet.
	send_task.abort();
	assert!(send_task.await.unwrap_err().is_cancelled());
	sender.update_history_metadata(
		movement_id,
		&serde_json::json!({ "recipient_vtxos": null }),
	).await.expect("remove recipient metadata to emulate legacy movement");
	let legacy_movement = sender.get_movement_by_id(movement_id).await
		.expect("get legacy movement");
	assert!(!legacy_movement.metadata.contains_key("recipient_vtxos"));

	posts_allowed.store(true, Ordering::SeqCst);
	sender.sync_pending_arkoor_sends().await.expect("resume arkoor send");
	assert!(sender.pending_arkoor_sends().await
		.expect("list pending arkoor sends").is_empty());

	let movement = sender.get_movement_by_id(movement_id).await
		.expect("get completed movement");
	let mut recipient_vtxos = serde_json::from_value::<Vec<VtxoId>>(
		movement.metadata.get("recipient_vtxos").cloned()
			.expect("recipient_vtxos metadata"),
	).expect("valid recipient VTXO IDs");
	expected_recipient_vtxos.sort();
	recipient_vtxos.sort();
	assert_eq!(recipient_vtxos, expected_recipient_vtxos);
}
