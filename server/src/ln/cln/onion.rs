
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use ark::mailbox::MailboxIdentifier;
use cln_rpc::plugins::hold::{self, hold_client::HoldClient};
use lightning::offers::invoice_request::InvoiceRequest;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_stream::StreamExt;
use tonic::transport::Channel;
use tracing::{debug, error, info, warn};

use crate::database;
use crate::database::ln::LightningNodeId;
use crate::invoice_request_manager::{InvoiceRequestManager, INVOICE_REQUEST_REPLY_TIMEOUT};
use crate::mailbox_manager::MailboxManager;
use crate::system::RuntimeManager;

pub struct OnionMessageMonitor {
	ctrl_tx: mpsc::Sender<Ctrl>,
	jh: JoinHandle<anyhow::Result<()>>,
}

impl OnionMessageMonitor {
	pub fn start(
		rtmgr: RuntimeManager,
		node_id: LightningNodeId,
		hold_rpc: HoldClient<Channel>,
		invoice_request_manager: Arc<InvoiceRequestManager>,
		db: database::Db,
		mailbox_manager: Arc<MailboxManager>,
	) -> OnionMessageMonitor {
		let (ctrl_tx, ctrl_rx) = mpsc::channel(4);
		let proc = OnionMessageMonitorProcess {
			node_id, hold_rpc, ctrl_rx, invoice_request_manager, db, mailbox_manager,
		};

		let jh = tokio::spawn(async move {
			let ret = proc.run(rtmgr).await;
			if let Err(ref e) = ret {
				error!("OnionMessageMonitor exited with error: {:?}", e);
			}
			ret
		});

		OnionMessageMonitor { ctrl_tx, jh }
	}

	pub fn is_running(&self) -> bool {
		!self.jh.is_finished()
	}

	/// Wait for the monitor task to end. Mirrors [`super::hold::ClnHold::wait`]
	/// so `check_nodes` can observe an onion-monitor death the same way it
	/// observes the hold and xpay monitors.
	pub async fn wait(self) -> Result<anyhow::Result<()>, tokio::task::JoinError> {
		self.jh.await
	}

	#[allow(unused)]
	pub async fn stop(self) -> anyhow::Result<()> {
		let _ = self.ctrl_tx.send(Ctrl::Stop).await;
		self.jh.await?
	}
}

impl fmt::Debug for OnionMessageMonitor {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str("OnionMessageMonitor")
	}
}

enum Ctrl {
	Stop,
}

struct OnionMessageMonitorProcess {
	node_id: LightningNodeId,
	hold_rpc: HoldClient<Channel>,
	ctrl_rx: mpsc::Receiver<Ctrl>,
	invoice_request_manager: Arc<InvoiceRequestManager>,
	db: database::Db,
	mailbox_manager: Arc<MailboxManager>,
}

impl OnionMessageMonitorProcess {
	async fn run(mut self, rtmgr: RuntimeManager) -> anyhow::Result<()> {
		info!("Starting OnionMessageMonitor for node {}", self.node_id);

		loop {
			// The hold plugin's OnionMessages is a bidirectional stream.
			// We send OnionMessageResponse for each received message.
			let (tx, rx) = mpsc::channel::<hold::OnionMessageResponse>(64);
			let rx_stream = tokio_stream::wrappers::ReceiverStream::new(rx);

			let mut stream = match self.hold_rpc.onion_messages(rx_stream).await {
				Ok(resp) => resp.into_inner(),
				Err(e) => {
					warn!("Failed to connect OnionMessages stream for node {}: {:#}",
						self.node_id, e,
					);
					tokio::select! {
						_ = rtmgr.shutdown_signal() => return Ok(()),
						ctrl = self.ctrl_rx.recv() => match ctrl {
							None | Some(Ctrl::Stop) => return Ok(()),
						},
						_ = tokio::time::sleep(std::time::Duration::from_secs(5)) => continue,
					}
				}
			};

			info!("Connected to OnionMessages stream for node {}", self.node_id);

			loop {
				tokio::select! {
					_ = rtmgr.shutdown_signal() => return Ok(()),
					ctrl = self.ctrl_rx.recv() => match ctrl {
						None | Some(Ctrl::Stop) => return Ok(()),
					},
					msg = stream.next() => match msg {
						Some(Ok(onion_msg)) => {
							info!("Received onion message id={} from hold plugin \
								(has_invoice_request={}, has_invoice={}, has_reply_path={})",
								onion_msg.id,
								onion_msg.invoice_request.is_some(),
								onion_msg.invoice.is_some(),
								onion_msg.reply_blindedpath.is_some(),
							);
							let action = self.handle_onion_message(&onion_msg).await;
							info!("Responding to onion message id={} with action={:?}",
								onion_msg.id, action);
							let _ = tx.send(hold::OnionMessageResponse {
								id: onion_msg.id,
								action: action as i32,
							}).await;
						}
						Some(Err(e)) => {
							warn!("OnionMessages stream error for node {}: {:#}",
								self.node_id, e,
							);
							break;
						}
						None => {
							warn!("OnionMessages stream ended for node {}", self.node_id);
							break;
						}
					},
				}
			}
		}
	}

	/// Handle an incoming onion message. Returns the hook action:
	/// - Resolve for invoice_requests targeting a registered offer
	/// - Continue for everything else
	async fn handle_onion_message(&self, msg: &hold::OnionMessage) -> hold::HookAction {
		if msg.invoice_request.is_some() && msg.invoice.is_some() {
			warn!("Received onion message with both invoice_request and invoice, ignoring");
			return hold::HookAction::Continue;
		}

		if let Some(ref ir_bytes) = msg.invoice_request {
			info!("Received invoice request: {:?}", ir_bytes);
			return self.handle_invoice_request(ir_bytes, msg).await;
		}

		if let Some(ref inv_bytes) = msg.invoice {
			info!("Received onion invoice ({} bytes)", inv_bytes.len());
			return hold::HookAction::Continue;
		}

		if let Some(ref err_bytes) = msg.invoice_error {
			info!("Received onion invoice_error ({} bytes)", err_bytes.len());
		}

		hold::HookAction::Continue
	}

	async fn handle_invoice_request(
		&self,
		ir_bytes: &[u8],
		msg: &hold::OnionMessage,
	) -> hold::HookAction {
		let inv_req = match InvoiceRequest::try_from(ir_bytes.to_vec()) {
			Ok(ir) => ir,
			Err(e) => {
				warn!("Failed to parse invoice_request: {:?}", e);
				debug!("Raw invoice_request len: {}", ir_bytes.len());
				return hold::HookAction::Continue;
			}
		};

		let issuer_pubkey = match inv_req.issuer_signing_pubkey() {
			Some(pk) => pk,
			None => {
				warn!("Invoice request has no issuer_signing_pubkey, cannot dispatch");
				return hold::HookAction::Continue;
			}
		};

		info!("Received invoice_request: amount={:?} payer_id={} issuer_pubkey={}",
			inv_req.amount_msats(), inv_req.payer_signing_pubkey(), issuer_pubkey,
		);

		// Check if we have a registered offer for this issuer signing pubkey
		let offer = match self.db.get_bolt12_offer_by_issuer_signing_pubkey(
			&issuer_pubkey.to_string(),
		).await {
			Ok(Some(offer)) => offer,
			Ok(None) => {
				info!("No registered offer for issuer pubkey {}", issuer_pubkey);
				return hold::HookAction::Continue;
			}
			Err(e) => {
				warn!("Failed to query bolt12 offer: {:#}", e);
				return hold::HookAction::Continue;
			}
		};

		// Store the reply path so we can send the invoice back later
		use crate::invoice_request_manager::InvoiceReplyPath;
		let payer_pubkey = inv_req.payer_signing_pubkey();
		if let Some(ref reply_path) = msg.reply_blindedpath {
			self.invoice_request_manager.store_reply_path(
				issuer_pubkey,
				payer_pubkey,
				InvoiceReplyPath::Onion(reply_path.clone()),
			);
		} else {
			warn!("Invoice request has no reply_blindedpath, cannot dispatch");
			return hold::HookAction::Continue;
		}

		// Deliver the invoice request to the bark wallet via its mailbox
		let mailbox_id = match MailboxIdentifier::from_str(&offer.mailbox_id) {
			Ok(id) => id,
			Err(e) => {
				warn!("Invalid mailbox_id for offer {}: {:?}", offer.offer_id, e);
				return hold::HookAction::Continue;
			}
		};

		let checkpoint = match self.db.write(async |tx| {
			tx.store_invoice_request_in_mailbox(mailbox_id, ir_bytes).await
		}).await {
			Ok(cp) => cp,
			Err(e) => {
				warn!("Failed to store invoice request in mailbox: {:#}", e);
				return hold::HookAction::Continue;
			}
		};

		self.mailbox_manager.notify(mailbox_id, checkpoint);
		info!("Stored invoice request in mailbox {} at checkpoint {}", mailbox_id, checkpoint);

		// Evict the stored reply path if the client never responds, so the
		// in-memory map can't grow unboundedly (offline client, or spammed
		// requests for a known offer). If the client does respond first,
		// start_bolt12_lightning_receive takes the entry and this is a no-op.
		let irm = self.invoice_request_manager.clone();
		tokio::spawn(async move {
			tokio::time::sleep(INVOICE_REQUEST_REPLY_TIMEOUT).await;
			if irm.take_reply_path(issuer_pubkey, payer_pubkey).is_some() {
				warn!("Evicted unanswered bolt12 invoice request reply path for issuer {}",
					issuer_pubkey);
			}
		});

		// Resolve: we're handling this invoice request, don't let CLN's
		// offers plugin process it.
		hold::HookAction::Resolve
	}
}
