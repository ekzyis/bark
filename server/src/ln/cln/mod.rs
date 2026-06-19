//! CLN-specific node types: `ClnNodeInfo`, `ClnNodeOnlineState`, and the
//! cloneable [`NodeHandle`] returned by the manager's node getters.
//!
//! Each configured CLN node is tracked as a `ClnNodeInfo` with a state machine:
//! `Offline ↔ Online ↔ Error`, where `Invalid` and `Disabled` are terminal states.
//! The supervisor (see [`crate::ln::node_manager`]) reconnects offline/errored
//! nodes and watches `ClnHold`/`ClnXpay` for crashes. When multiple nodes are
//! online, the highest-priority node is selected for operations.
//!
//! `NodeHandle` carries the cheap RPC clients (gRPC, hold-plugin, xpay client)
//! and is what data-path operations on `LightningManager` use to talk to a
//! node directly. `ClnNodeOnlineState::handle` builds one from the live
//! online-state fields; the supervisor republishes them into the manager's
//! shared snapshot.

pub(crate) mod hold;
pub(crate) mod xpay;

use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use bitcoin::Amount;
use bitcoin::secp256k1::PublicKey;
use bitcoin_ext::{AmountExt, BlockDelta, BlockHeight};
use cln_rpc::plugins::hold::{self as hold_plugin, hold_client::HoldClient};
use lightning_invoice::Bolt11Invoice;
use tokio::sync::{broadcast, Notify};
use tonic::transport::{Channel, Uri};
use tracing::{debug, error, info, warn};
use ark::lightning::{Bolt12Invoice, Bolt12InvoiceExt, Invoice, Offer, PaymentHash, Preimage};
use cln_rpc::node_client::NodeClient;

use crate::ln::node_manager::{
	NodeState, OnlineLightningNodeClient, PayLightningNodeClient, ReceiveLightningNodeClient,
};
use crate::ln::settler::HtlcSettler;
use crate::sync::SyncManager;
use crate::system::RuntimeManager;
use crate::config;
use crate::database;
use crate::database::ln::{LightningHtlcSubscription, LightningNodeId};
use crate::telemetry;

use self::hold::{ClnHold, ClnHoldConfig};
use self::xpay::{ClnXpay, ClnXpayClient, ClnXpayConfig};

type ClnGrpcClient = NodeClient<Channel>;

/// Cheap, cloneable command handle to a running node.
///
/// Returned by the manager's node getters so callers can issue RPCs to the
/// node directly instead of routing a command through the manager task. The
/// manager republishes these handles whenever node state changes, so a handle
/// reflects a node that was online as of the last maintenance pass.
#[derive(Clone)]
pub(crate) struct NodeHandle {
	pub(crate) id: LightningNodeId,
	pub(crate) priority: u8,
	pub(crate) client: Arc<dyn OnlineLightningNodeClient>,
}

impl NodeHandle {
	/// Whether this node can generate (hold) invoices.
	pub(crate) fn supports_invoice_generation(&self) -> bool {
		self.client.receive().is_some()
	}

	/// The node's pay capability, or an error if it cannot send payments.
	fn pay(&self) -> anyhow::Result<&dyn PayLightningNodeClient> {
		self.client.pay().context("node does not support payments")
	}

	/// The node's receive capability, or an error if it cannot receive.
	fn receive(&self) -> anyhow::Result<&dyn ReceiveLightningNodeClient> {
		self.client.receive().context("node does not support receiving")
	}

	pub(crate) async fn get_tip(&self) -> anyhow::Result<BlockHeight> {
		self.pay()?.get_tip().await
	}

	pub(crate) fn send_bolt11_payment(
		&self,
		invoice: Box<Invoice>,
		amount: Amount,
		max_routing_fee: Amount,
		max_cltv_expiry_delta: BlockDelta,
	) -> anyhow::Result<()> {
		self.pay()?.send_bolt11_payment(invoice, amount, max_routing_fee, max_cltv_expiry_delta)
	}

	pub(crate) async fn fetch_bolt12_invoice(
		&self,
		offer: &Offer,
		amount: Amount,
	) -> anyhow::Result<Bolt12Invoice> {
		self.pay()?.fetch_bolt12_invoice(offer, amount).await
	}

	pub(crate) async fn generate_invoice(
		&self,
		existing_invoice: Option<Bolt11Invoice>,
		payment_hash: PaymentHash,
		amount: Amount,
		description: Option<String>,
		cltv_delta: BlockDelta,
		expiry: Duration,
	) -> anyhow::Result<Bolt11Invoice> {
		self.receive()?
			.generate_invoice(existing_invoice, payment_hash, amount, description, cltv_delta, expiry)
			.await
	}

	pub(crate) async fn settle_invoice(&self, preimage: Preimage) -> anyhow::Result<()> {
		self.receive()?.settle_invoice(preimage).await
	}

	pub(crate) async fn cancel_invoice(
		&self,
		subscription: LightningHtlcSubscription,
	) -> anyhow::Result<()> {
		self.receive()?.cancel_invoice(subscription).await
	}
}

#[derive(Debug)]
pub struct ClnNodeOnlineState {
	pub(crate) id: LightningNodeId,
	pub(crate) pubkey: PublicKey,
	pub(crate) rpc: ClnGrpcClient,
	pub(crate) hold_rpc: Option<HoldClient<Channel>>,
	// option so we can take() when marking as down
	pub(crate) monitor: Option<ClnHold>,
	pub(crate) xpay: Option<ClnXpay>,
	pub(crate) xpay_timeout: Duration,
}

impl ClnNodeOnlineState {
	/// Build a cloneable command handle for this node at the given priority.
	///
	/// Online state always carries a live xpay monitor (check_nodes drops the
	/// node from Online if its monitor crashes before publish runs), so it is
	/// safe to expect it here.
	pub(crate) fn handle(&self, priority: u8) -> NodeHandle {
		NodeHandle {
			id: self.id,
			priority,
			client: Arc::new(ClnNodeClient {
				rpc: self.rpc.clone(),
				hold: self.hold_rpc.clone(),
				xpay: self.xpay.as_ref().expect("online node has live xpay monitor").client(),
				xpay_timeout: self.xpay_timeout,
			}),
		}
	}
}

/// Backend-agnostic CLN client carried by a [`NodeHandle`].
///
/// Holds the cheap, cloneable gRPC handles the data path needs and implements
/// the capability traits defined in [`crate::ln::node_manager`].
#[derive(Clone)]
pub(crate) struct ClnNodeClient {
	rpc: ClnGrpcClient,
	hold: Option<HoldClient<Channel>>,
	xpay: Arc<ClnXpayClient>,
	xpay_timeout: Duration,
}

impl OnlineLightningNodeClient for ClnNodeClient {
	fn pay(&self) -> Option<&dyn PayLightningNodeClient> {
		Some(self)
	}

	fn receive(&self) -> Option<&dyn ReceiveLightningNodeClient> {
		self.hold.as_ref().map(|_| self as &dyn ReceiveLightningNodeClient)
	}
}

#[async_trait]
impl PayLightningNodeClient for ClnNodeClient {
	async fn get_tip(&self) -> anyhow::Result<BlockHeight> {
		let tip = self.rpc.clone().getinfo(cln_rpc::GetinfoRequest {}).await
			.context("failed to get info from rpc")?
			.into_inner().blockheight;
		Ok(tip as BlockHeight)
	}

	fn send_bolt11_payment(
		&self,
		invoice: Box<Invoice>,
		amount: Amount,
		max_routing_fee: Amount,
		max_cltv_expiry_delta: BlockDelta,
	) -> anyhow::Result<()> {
		// Fire-and-forget: ClnXpayClient::pay issues the gRPC and reconciles
		// the DB on completion. If the gRPC times out the payment may still
		// succeed; the xpay monitor's sendpay stream is the source of truth.
		let xpay_client = self.xpay.clone();
		let retry_for = self.xpay_timeout;
		tokio::spawn(async move {
			xpay_client.pay(invoice, amount, max_routing_fee, max_cltv_expiry_delta, retry_for).await;
		});

		Ok(())
	}

	async fn fetch_bolt12_invoice(
		&self,
		offer: &Offer,
		amount: Amount,
	) -> anyhow::Result<Bolt12Invoice> {
		let resp = self.rpc.clone().fetch_invoice(cln_rpc::FetchinvoiceRequest {
			offer: offer.to_string(),
			amount_msat: Some(cln_rpc::Amount { msat: amount.to_msat() }),
			quantity: None,
			recurrence_counter: None,
			recurrence_start: None,
			recurrence_label: None,
			timeout: None,
			payer_note: None,
			payer_metadata: None,
			bip353: None,
		}).await?.into_inner();

		Bolt12Invoice::from_str(&resp.invoice)
			.map_err(|e| anyhow!("Invalid bolt12 invoice: {:?}", e))
	}
}

#[async_trait]
impl ReceiveLightningNodeClient for ClnNodeClient {
	async fn generate_invoice(
		&self,
		existing_invoice: Option<Bolt11Invoice>,
		payment_hash: PaymentHash,
		amount: Amount,
		description: Option<String>,
		cltv_delta: BlockDelta,
		expiry: Duration,
	) -> anyhow::Result<Bolt11Invoice> {
		let mut hold = self.hold.clone().context("node doesn't support hold")?;

		// Reuse the invoice from a prior subscription so the payer can settle
		// to the same payment hash.
		if let Some(existing) = existing_invoice {
			hold.inject(hold_plugin::InjectRequest {
				invoice: existing.to_string(),
				min_cltv_expiry: None,
			}).await?;
			return Ok(existing);
		}

		let res = hold.invoice(hold_plugin::InvoiceRequest {
			payment_hash: payment_hash.to_vec(),
			amount_msat: amount.to_msat(),
			min_final_cltv_expiry: Some(cltv_delta as u64),
			expiry: Some(expiry.as_secs()),
			routing_hints: vec![],
			description: description.map(hold_plugin::invoice_request::Description::Memo),
		}).await?.into_inner();

		Ok(Bolt11Invoice::from_str(&res.bolt11)?)
	}

	async fn settle_invoice(&self, preimage: Preimage) -> anyhow::Result<()> {
		let mut hold = self.hold.clone().context("node doesn't support hold")?;
		hold.settle(hold_plugin::SettleRequest {
			payment_preimage: preimage.to_vec(),
		}).await?;
		Ok(())
	}

	async fn cancel_invoice(&self, subscription: LightningHtlcSubscription) -> anyhow::Result<()> {
		let mut hold = self.hold.clone().context("node doesn't support hold")?;
		hold.cancel(hold_plugin::CancelRequest {
			payment_hash: PaymentHash::from(*subscription.invoice.payment_hash()).to_vec(),
		}).await?;
		Ok(())
	}
}

#[derive(Debug)]
pub struct ClnNodeInfo {
	pub(crate) uri: Uri,
	pub(crate) config: config::Lightningd,
	pub(crate) state: NodeState,
}

impl ClnNodeInfo {
	/// Set new status and print a log for the record.
	pub(crate) fn set_state(&mut self, new_state: NodeState) {
		let uri = &self.uri;
		if let NodeState::Invalid { ref msg } = new_state {
			error!("Marking CLN node with URI {uri} as invalid: {msg}");
		} else if let NodeState::Offline = new_state {
			warn!("Marking CLN node with URI {uri} as offline");
		} else {
			debug!("Setting status of CLN node with URI {uri}: {new_state}");
		}
		self.state = new_state;
	}

	pub(crate) async fn try_connect(
		&mut self,
		db: &database::Db,
		expected_network: bitcoin::Network,
		monitor_config: &ClnHoldConfig,
		xpay_config: &ClnXpayConfig,
		payment_update_tx: &broadcast::Sender<PaymentHash>,
		rtmgr: &RuntimeManager,
		waker: &Arc<Notify>,
		sync_manager: &Arc<SyncManager>,
		mailbox_manager: &Arc<crate::mailbox_manager::MailboxManager>,
		settler: &Arc<HtlcSettler>,
	) -> anyhow::Result<LightningNodeId> {
		let mut rpc = self.config.build_grpc_client().await.context("failed to connect rpc")?;
		let hold_rpc = self.config.build_hold_client().await.context("failed to connect hold rpc")?;

		let info = rpc.getinfo(cln_rpc::GetinfoRequest {}).await
			.context("failed to get info from rpc")?
			.into_inner();

		let network = bitcoin::Network::from_str(info.network.as_str())
			.context(NodeState::invalid("network invalid"))?;

		if network != expected_network {
			let msg = format!("network is {network} instead of {expected_network}");
			return Err(anyhow::Error::msg(msg.clone()).context(NodeState::invalid(msg)));
		}

		let pubkey = PublicKey::from_slice(&info.id.to_vec())
			.context(NodeState::invalid("malformed pubkey"))?;

		let (id, _) = db.write(async |t| t.register_lightning_node(&pubkey).await).await?;

		info!("Succesfully connected to cln node with uri {}", self.uri);
		let monitor = ClnHold::start(
			rtmgr.clone(),
			waker.clone(),
			db.clone(),
			payment_update_tx.clone(),
			id,
			hold_rpc.clone(),
			monitor_config.clone(),
			sync_manager.clone(),
			mailbox_manager.clone(),
		).await.context("failed to start ClnHold")?;

		let xpay = ClnXpay::start(
			rtmgr.clone(),
			waker.clone(),
			db.clone(),
			payment_update_tx.clone(),
			id,
			rpc.clone(),
			xpay_config.clone(),
			settler.clone(),
			mailbox_manager.clone(),
		).await.context("failed to start ClnXpay")?;

		let online = ClnNodeOnlineState {
			id, pubkey, rpc, hold_rpc,
			monitor: Some(monitor),
			xpay: Some(xpay),
			xpay_timeout: xpay_config.cln_xpay_timeout,
		};
		let new_state = NodeState::Online(online);
		telemetry::set_lightning_node_state(
			self.uri.clone(), Some(id), Some(pubkey), new_state.kind(),
		);
		self.set_state(new_state);

		Ok(id)
	}
}
