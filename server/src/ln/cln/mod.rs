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
use tonic::transport::{Channel, Uri};
use tracing::{debug, error, info, trace, warn};
use ark::lightning::{Bolt12Invoice, Bolt12InvoiceExt, Invoice, Offer, PaymentHash, Preimage};
use cln_rpc::node_client::NodeClient;

use crate::ln::node_manager::{
	CheckContext, NodeInfo, NodeState, OnlineLightningNodeClient,
	PayLightningNodeClient, ReceiveLightningNodeClient,
};
use crate::config::{self, Config};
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

/// Build the configured CLN nodes into backend-tagged [`NodeInfo`]s.
///
/// Adding another backend means adding a sibling builder and merging its
/// iterator into the supervisor's node map.
pub(crate) fn build_nodes(config: &Config) -> impl Iterator<Item = (Uri, NodeInfo)> + '_ {
	let hold_config = ClnHoldConfig {
		invoice_check_interval: config.invoice_check_interval,
		receive_htlc_forward_timeout: config.receive_htlc_forward_timeout,
		track_all_base_delay: config.track_all_base_delay,
		max_track_all_delay: config.max_track_all_delay,
	};
	let xpay_config = ClnXpayConfig {
		invoice_check_interval: config.invoice_check_interval,
		cln_xpay_timeout: config.cln_xpay_timeout,
		check_base_delay: config.invoice_check_base_delay,
		max_check_delay: config.max_invoice_check_delay,
	};

	config.cln_array.iter().map(move |conf| {
		let node = ClnNodeInfo::new(conf.clone(), hold_config.clone(), xpay_config.clone());
		(conf.uri.clone(), NodeInfo::Cln(node))
	})
}

#[derive(Debug)]
pub struct ClnNodeInfo {
	pub(crate) uri: Uri,
	pub(crate) config: config::Lightningd,
	pub(crate) hold_config: ClnHoldConfig,
	pub(crate) xpay_config: ClnXpayConfig,
	pub(crate) state: NodeState<ClnNodeOnlineState>,
}

impl ClnNodeInfo {
	pub(crate) fn new(
		config: config::Lightningd,
		hold_config: ClnHoldConfig,
		xpay_config: ClnXpayConfig,
	) -> ClnNodeInfo {
		ClnNodeInfo {
			uri: config.uri.clone(),
			config,
			hold_config,
			xpay_config,
			state: NodeState::Offline,
		}
	}

	// Read-side seam accessors mirrored by `NodeInfo`; see the note there.
	#[allow(dead_code)]
	pub(crate) fn uri(&self) -> &Uri {
		&self.uri
	}

	#[allow(dead_code)]
	pub(crate) fn priority(&self) -> u8 {
		self.config.priority
	}

	/// The published handle for this node when online, otherwise `None`.
	pub(crate) fn online_handle(&self) -> Option<NodeHandle> {
		self.state.online().map(|state| state.handle(self.config.priority))
	}

	/// Set new status and print a log for the record.
	pub(crate) fn set_state(&mut self, new_state: NodeState<ClnNodeOnlineState>) {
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

	/// Per-node lifecycle step: watch monitor liveness when online, reconnect
	/// when offline/errored, do nothing in terminal states. Returns the node
	/// id when a NEW online connection was established so the supervisor can
	/// refresh its `node_by_id` index.
	pub(crate) async fn check(&mut self, ctx: &CheckContext) -> Option<LightningNodeId> {
		let uri = self.uri.clone();
		match self.state {
			NodeState::Online(ref mut rt) => {
				// check if the monitor is still running
				if !rt.monitor.as_ref().expect("online").is_running() {
					match rt.monitor.take().unwrap().wait().await {
						Ok(Err(e)) => {
							let new_state = NodeState::error(format!("{:?}", e));
							telemetry::set_lightning_node_state(
								uri.clone(), Some(rt.id), Some(rt.pubkey), new_state.kind(),
							);
							self.set_state(new_state)
						},
						Ok(Ok(())) => {
							error!("ClnHold for {uri} unexpectedly exited without error");
							let new_state = NodeState::Offline;
							telemetry::set_lightning_node_state(
								uri.clone(), Some(rt.id), Some(rt.pubkey), new_state.kind(),
							);
							self.set_state(new_state);
						},
						Err(e) => {
							if e.is_panic() {
								error!("ClnHold for {uri} thread paniced!");
							}
							let new_state = NodeState::error(e);
							telemetry::set_lightning_node_state(
								uri.clone(), Some(rt.id), Some(rt.pubkey), new_state.kind(),
							);
							self.set_state(new_state);
						},
					}
				// check if xpay is still running
				} else if !rt.xpay.as_ref().expect("online").is_running() {
					match rt.xpay.take().unwrap().wait().await {
						Ok(Err(e)) => {
							let new_state = NodeState::error(format!("{:?}", e));
							telemetry::set_lightning_node_state(
								uri.clone(), Some(rt.id), Some(rt.pubkey), new_state.kind(),
							);
							self.set_state(new_state)
						},
						Ok(Ok(())) => {
							error!("ClnXpay for {uri} unexpectedly exited without error");
							let new_state = NodeState::Offline;
							telemetry::set_lightning_node_state(
								uri.clone(), Some(rt.id), Some(rt.pubkey), new_state.kind(),
							);
							self.set_state(new_state);
						},
						Err(e) => {
							let msg = e.to_string();
							if let Ok(p) = e.try_into_panic() {
								error!("ClnXpay for {uri} thread paniced!: {:?}", p);
							}
							let new_state = NodeState::error(msg);
							telemetry::set_lightning_node_state(
								uri.clone(), Some(rt.id), Some(rt.pubkey), new_state.kind(),
							);
							self.set_state(new_state);
						},
					}
				}
				None
			},
			NodeState::Offline | NodeState::Error { .. } => {
				trace!("Trying to connect to offline node at {}", uri);
				match self.try_connect(ctx).await {
					Ok(id) => {
						info!("Successfully connected to CLN node at {}", uri);
						Some(id)
					},
					Err(e) => {
						trace!("Failed to connect to CLN node at {}: {:#}", uri, e);
						if let Ok(state) = e.downcast::<NodeState<ClnNodeOnlineState>>() {
							telemetry::set_lightning_node_state(
								uri.clone(), None, None, state.kind(),
							);
							self.set_state(state);
						}
						None
					}
				}
			},
			NodeState::Invalid { .. } | NodeState::Disabled => None, // do nothing anymore
		}
	}

	async fn try_connect(&mut self, ctx: &CheckContext) -> anyhow::Result<LightningNodeId> {
		let mut rpc = self.config.build_grpc_client().await.context("failed to connect rpc")?;
		let hold_rpc = self.config.build_hold_client().await.context("failed to connect hold rpc")?;

		let info = rpc.getinfo(cln_rpc::GetinfoRequest {}).await
			.context("failed to get info from rpc")?
			.into_inner();

		let network = bitcoin::Network::from_str(info.network.as_str())
			.context(NodeState::<ClnNodeOnlineState>::invalid("network invalid"))?;

		if network != ctx.network {
			let msg = format!("network is {network} instead of {}", ctx.network);
			return Err(anyhow::Error::msg(msg.clone())
				.context(NodeState::<ClnNodeOnlineState>::invalid(msg)));
		}

		let pubkey = PublicKey::from_slice(&info.id.to_vec())
			.context(NodeState::<ClnNodeOnlineState>::invalid("malformed pubkey"))?;

		let (id, _) = ctx.db.write(async |t| t.register_lightning_node(&pubkey).await).await?;

		info!("Succesfully connected to cln node with uri {}", self.uri);
		let monitor = ClnHold::start(
			ctx.rtmgr.clone(),
			ctx.waker.clone(),
			ctx.db.clone(),
			ctx.payment_update_tx.clone(),
			id,
			hold_rpc.clone(),
			self.hold_config.clone(),
			ctx.sync_manager.clone(),
			ctx.mailbox_manager.clone(),
		).await.context("failed to start ClnHold")?;

		let xpay = ClnXpay::start(
			ctx.rtmgr.clone(),
			ctx.waker.clone(),
			ctx.db.clone(),
			ctx.payment_update_tx.clone(),
			id,
			rpc.clone(),
			self.xpay_config.clone(),
			ctx.settler.clone(),
			ctx.mailbox_manager.clone(),
		).await.context("failed to start ClnXpay")?;

		let online = ClnNodeOnlineState {
			id, pubkey, rpc, hold_rpc,
			monitor: Some(monitor),
			xpay: Some(xpay),
			xpay_timeout: self.xpay_config.cln_xpay_timeout,
		};
		let new_state = NodeState::Online(online);
		telemetry::set_lightning_node_state(
			self.uri.clone(), Some(id), Some(pubkey), new_state.kind(),
		);
		self.set_state(new_state);

		Ok(id)
	}
}
