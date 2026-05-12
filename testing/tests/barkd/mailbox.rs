use std::io::{self, BufRead};
use std::time::Duration;

use ark::{ProtocolEncoding, Vtxo};
use server_rpc::protos;

use ark_testing::{btc, sat, TestContext};
use ark_testing::constants::BOARD_CONFIRMATIONS;
use ark_testing::daemon::captaind::{self, MailboxClient};
use server_rpc::protos::mailbox_server::mailbox_message::Message;

#[tokio::test]
async fn reject_arkoor_with_bad_signature() {
	let ctx = TestContext::new("bark/reject_arkoor_with_bad_signature").await;

	#[derive(Clone)]
	struct InvalidSigProxy;

	fn tamper(msg: protos::mailbox_server::MailboxMessage) -> protos::mailbox_server::MailboxMessage {
		use protos::mailbox_server::{mailbox_message, ArkoorMessage};
		let Some(message) = msg.message.as_ref() else { return msg };
		let mut vtxo = match message {
			Message::Arkoor(m) => Vtxo::deserialize(&m.vtxos[0]).unwrap(),
			_ => return msg,
		};
		vtxo.invalidate_final_sig();
		let arkoor = ArkoorMessage { vtxos: vec![vtxo.serialize()] };
		protos::mailbox_server::MailboxMessage {
			message: Some(mailbox_message::Message::Arkoor(arkoor)),
			checkpoint: msg.checkpoint,
		}
	}

	#[async_trait::async_trait]
	impl captaind::proxy::MailboxRpcProxy for InvalidSigProxy {
		// Daemon-backed bark uses `subscribe_mailbox` (streaming). CLI uses
		// `read_mailbox` (one-shot). Tamper both so the test works either
		// way.
		async fn read_mailbox(
			&self, upstream: &mut MailboxClient, req: protos::mailbox_server::MailboxRequest,
		) -> Result<protos::mailbox_server::MailboxMessages, tonic::Status> {
			let response = upstream.read_mailbox(req).await?.into_inner();
			let messages = response.messages.into_iter().map(tamper).collect();
			Ok(protos::mailbox_server::MailboxMessages { messages, have_more: response.have_more })
		}

		async fn subscribe_mailbox(
			&self, upstream: &mut MailboxClient, req: protos::mailbox_server::MailboxRequest,
		) -> Result<Box<dyn futures::Stream<Item = Result<protos::mailbox_server::MailboxMessage, tonic::Status>> + Unpin + Send + 'static>, tonic::Status> {
			use futures::StreamExt;
			let stream = upstream.subscribe_mailbox(req).await?.into_inner();
			Ok(Box::new(stream.map(|res| res.map(tamper))))
		}
	}

	let srv = ctx.captaind("server").funded(btc(10)).create().await;
	// Daemon-backed: the wrapper exposes `command_log_file()` as the
	// daemon's `<datadir>/debug.log`, which captures the same `bark::*`
	// log lines the CLI's `commands.log` would.
	let bark1 = ctx.bark("bark1", &srv).funded(sat(1_000_000)).create().await;

	// board and wait for the daemon to register the spendable vtxo
	bark1.board(sat(200_000)).await;
	ctx.generate_blocks(BOARD_CONFIRMATIONS).await;
	ark_testing::wait::wait_for_boards_synced(bark1.barkd()).await;

	// create a proxy to return an arkoor with invalid signatures
	let proxy = srv.start_proxy_with_mailbox((), InvalidSigProxy).await;

	// create a second wallet behind the proxy to receive the (tampered) arkoor
	let bark2 = ctx.bark("bark2".to_string(), &proxy.address).create().await;
	let bark2_addr = bark2.address().await;

	// Send arkoor package to mailbox
	bark1.send_oor(bark2_addr, sat(10_000)).await;

	// The daemon's autonomous mailbox sync will pull the message and reject
	// the tampered VTXO. Poll the daemon's log file for the rejection
	// message — the line lands once the read+verify cycle has run, which is
	// also our signal that the daemon got far enough to attempt the claim.
	let log_path = bark2.command_log_file();
	let deadline = std::time::Instant::now() + Duration::from_secs(15);
	let mut saw_rejection = false;
	while std::time::Instant::now() < deadline {
		if let Ok(file) = std::fs::File::open(&log_path) {
			if io::BufReader::new(file).lines().any(|line| {
				let line = line.unwrap_or_default();
				line.contains("Received invalid arkoor VTXO") &&
					line.contains("error verifying one of the genesis transitions \
						(idx=2/3 type=arkoor): invalid signature")
			}) {
				saw_rejection = true;
				break;
			}
		}
		tokio::time::sleep(Duration::from_millis(250)).await;
	}
	assert!(saw_rejection, "expected daemon to log the invalid-arkoor rejection");

	// And no VTXO should have been ingested.
	assert_eq!(bark2.vtxos().await.len(), 0);
}
