use std::fmt;

use anyhow::Context;
use bitcoin::Amount;
use lightning::util::ser::Writeable;
use lnurllib::lightning_address::LightningAddress;
use lnurllib::lnurl::LnUrl;
use log::{info, warn};
use server_rpc::protos;

use ark::lightning::{Bolt12Invoice, Bolt12InvoiceExt, Invoice, Offer, PaymentHash, Preimage};

use crate::Wallet;
use crate::WalletVtxo;
use crate::actions::DriveMode;
use crate::actions::lightning::pay::ln_pay_action_id;
use crate::actions::lightning::pay::{
	Htlcs, LightningSend, LightningSendState, Progress, settle_lightning_send_payment,
	start_lightning_send,
};
use crate::lightning::{lnaddr_invoice, lnurlp_invoice};
use crate::movement::PaymentMethod;

/// Minimum interval between background RGS gossip fetches: RGS servers
/// regenerate snapshots on the order of hours, and each successful fetch can
/// rewrite the multi-MB persisted graph. See
/// [`Wallet::sync_lightning_gossip_best_effort`].
#[cfg(feature = "client-pathfinding")]
const GOSSIP_SYNC_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60 * 60);

impl Wallet {
	/// Returns every in-progress lightning send checkpoint.
	pub async fn pending_lightning_sends(&self) -> anyhow::Result<Vec<LightningSend>> {
		let mut result = Vec::new();
		for cp in self.inner.db.get_all_wallet_action_checkpoints().await? {
			if let Some(ls) = cp.into_lightning_send() {
				result.push(ls);
			}
		}
		Ok(result)
	}

	/// Returns every failed lightning payment currently stuck because revocation has failed. When
	/// HTLC VTXOs approach their expiry, the user should consider starting an exit for each VTXO.
	/// This will only happen automatically if the [Wallet::allow_lightning_send_to_exit] is called.
	pub async fn stuck_failed_lightning_sends(&self) -> anyhow::Result<Vec<LightningSend>> {
		let mut result = Vec::new();
		for send in self.pending_lightning_sends().await? {
			if send.has_failed_revocation() {
				result.push(send);
			}
		}
		Ok(result)
	}

	/// Opts the lightning send identified by `hash` into auto-exiting its
	/// HTLCs once they approach expiry, after revocation has failed.
	///
	/// The flag is persisted on the action checkpoint; the next drive
	/// (e.g. via [`Self::sync_pending_lightning_send_vtxos`] or
	/// [`Self::check_lightning_payment`]) picks it up and exits when
	/// HTLCs are near expiry. See [`LightningSend::has_failed_revocation`].
	pub async fn allow_lightning_send_to_exit(&self, hash: PaymentHash) -> anyhow::Result<()> {
		let key = ln_pay_action_id(hash);
		let _guard = self.inner.lock_manager.try_lock(&key).await
			.context("Payment operation already in progress for this invoice")?;

		let mut send = self.lightning_send_checkpoint(hash).await?
			.with_context(|| format!("no in-progress lightning send for payment hash {hash}"))?;
		send.allow_exit_of_htlcs = true;
		self.inner.db.upsert_wallet_action_checkpoint(&send.id(), &send.into()).await?;
		Ok(())
	}

	/// Returns the VTXOs currently held by any in-progress lightning send.
	pub async fn pending_lightning_send_vtxos(&self) -> anyhow::Result<Vec<WalletVtxo>> {
		let mut vtxos = Vec::new();
		for send in self.pending_lightning_sends().await? {
			let ids: Vec<_> = match &send.progress {
				Progress::Start => send.input_vtxo_ids.clone(),
				Progress::HtlcReceived(h) => h.vtxo_ids.clone(),
				Progress::PaymentInitiated(h) => h.vtxo_ids.clone(),
				Progress::RevocableHtlcs { htlcs, .. } => htlcs.vtxo_ids.clone(),
				Progress::RevocationStuck { htlcs, .. } => htlcs.vtxo_ids.clone(),
			};
			for id in ids {
				vtxos.push(self.get_vtxo_by_id(id).await?);
			}
		}
		Ok(vtxos)
	}

	/// Drives every pending lightning send forward by one step (or to
	/// completion if it's ready). Each action runs to its next park
	/// independently; errors on one don't stop the others.
	pub async fn sync_pending_lightning_send_vtxos(&self) -> anyhow::Result<()> {
		let pending = self.pending_lightning_sends().await?;
		if pending.is_empty() {
			return Ok(());
		}
		info!("Syncing {} pending lightning sends", pending.len());
		for send in pending {
			let id = send.id();
			if let Err(e) = self.drive_action(send, DriveMode::UntilParkOrDone).await {
				warn!("Failed to sync lightning send {}: {:#}", id, e);
			}
		}
		Ok(())
	}

	/// Fetches the current checkpoint for the given payment hash, if any.
	pub async fn lightning_send_checkpoint(&self, hash: PaymentHash)
		-> anyhow::Result<Option<LightningSend>>
	{
		Ok(self.inner.db.get_wallet_action_checkpoint(&ln_pay_action_id(hash)).await?
			.and_then(|cp| cp.into_lightning_send()))
	}

	/// Triage a payment hash: paid, in-progress, or unknown.
	pub async fn lightning_send_state(&self, hash: PaymentHash)
		-> anyhow::Result<LightningSendState>
	{
		if let Some(paid) = self.inner.db.get_paid_invoice(hash).await? {
			return Ok(LightningSendState::Paid(paid));
		}
		if let Some(cp) = self.lightning_send_checkpoint(hash).await? {
			return Ok(LightningSendState::InProgress(cp));
		}
		Ok(LightningSendState::Unknown)
	}

	/// Cheap "has this invoice ever been paid?" check.
	pub async fn is_invoice_paid(&self, hash: PaymentHash) -> anyhow::Result<bool> {
		Ok(self.inner.db.get_paid_invoice(hash).await?.is_some())
	}

	/// Drive a lightning send forward (e.g., to settle a pending one
	/// or revoke a failed one). `wait=true` keeps driving past parks
	/// until the action terminates. Returns the current state.
	pub async fn check_lightning_payment(&self, hash: PaymentHash, wait: bool)
		-> anyhow::Result<LightningSendState>
	{
		let send = match self.lightning_send_state(hash).await? {
			LightningSendState::InProgress(s) => s,
			s => return Ok(s),
		};

		let mode = if wait { DriveMode::UntilDone } else { DriveMode::UntilParkOrDone };
		self.drive_action(send, mode).await?;
		self.lightning_send_state(hash).await
	}

	/// Settle a payment using a preimage we already have (e.g. from a
	/// mailbox notification), skipping the server poll.
	pub(crate) async fn settle_lightning_send_with_preimage(
		&self,
		send: LightningSend,
		htlcs: Htlcs,
		preimage: Preimage,
	) -> anyhow::Result<()> {
		let payment_hash = send.invoice.payment_hash();
		if preimage.compute_payment_hash() != payment_hash {
			bail!("preimage mismatch for payment hash {}", payment_hash);
		}
		settle_lightning_send_payment(self, &send, &htlcs, preimage).await?;
		// Remove the in-progress row now that the paid_invoice record
		// is the source of truth.
		self.inner.db.remove_wallet_action_checkpoint(&ln_pay_action_id(payment_hash)).await?;
		Ok(())
	}

	/// Pays a Lightning [Invoice] using Ark VTXOs.
	///
	/// `wait=true` keeps the call open until the payment settles or
	/// fails; `wait=false` returns once the payment has been kicked off
	/// and lets the background sync drive it to completion. Returns the
	/// parsed [`Invoice`] in either case; callers wanting the preimage
	/// can look up the settled record via [`Self::lightning_send_state`].
	pub async fn pay_lightning_invoice<T>(
		&self,
		invoice: T,
		user_amount: Option<Amount>,
		wait: bool,
	) -> anyhow::Result<Invoice>
	where
		T: TryInto<Invoice>,
		T::Error: std::error::Error + fmt::Display + Send + Sync + 'static,
	{
		let invoice = invoice.try_into().context("failed to parse invoice")?;
		let amount = invoice.get_payment_amount(user_amount)?;
		info!("Sending bolt11 payment of {} to invoice {}", amount, invoice);
		self.make_lightning_payment(&invoice, invoice.clone().into(), user_amount, wait).await?;
		Ok(invoice)
	}

	/// Same as [`Self::pay_lightning_invoice`] but resolves the invoice
	/// from a [`LightningAddress`] first.
	pub async fn pay_lightning_address(
		&self,
		addr: &LightningAddress,
		amount: Amount,
		comment: Option<impl AsRef<str>>,
		wait: bool,
	) -> anyhow::Result<Invoice> {
		let comment = comment.as_ref();
		let invoice: Invoice = lnaddr_invoice(addr, amount, comment).await
			.context("lightning address error")?.into();
		info!("Sending {} to lightning address {}", amount, addr);
		self.make_lightning_payment(&invoice, addr.clone().into(), None, wait).await?;
		info!("Paid invoice {}", invoice);
		Ok(invoice)
	}

	/// Same as [`Self::pay_lightning_address`] but resolves the invoice from a
	/// raw LNURL-pay link (`lnurl1…`) first.
	///
	/// Errors if the link decodes to a non-pay LNURL (auth, withdraw, channel).
	pub async fn pay_lnurl(
		&self,
		lnurl: &LnUrl,
		amount: Amount,
		comment: Option<impl AsRef<str>>,
		wait: bool,
	) -> anyhow::Result<Invoice> {
		let invoice: Invoice = lnurlp_invoice(&lnurl.url, amount, comment).await
			.context("lnurl-pay error")?.into();
		info!("Sending {} to lnurl {}", amount, lnurl);
		self.make_lightning_payment(&invoice, lnurl.clone().into(), None, wait).await?;
		info!("Paid invoice {}", invoice);
		Ok(invoice)
	}

	/// Attempts to pay the given BOLT12 [`Offer`] using offchain funds.
	pub async fn pay_lightning_offer(
		&self,
		offer: Offer,
		user_amount: Option<Amount>,
		wait: bool,
	) -> anyhow::Result<Invoice> {
		let (mut srv, _) = self.require_server().await?;

		let offer_bytes = {
			let mut bytes = Vec::new();
			offer.write(&mut bytes).context("failed to serialize BOLT12 offer")?;
			bytes
		};

		let req = protos::FetchBolt12InvoiceRequest {
			offer: offer_bytes,
			amount_sat: user_amount.map(|a| a.to_sat()),
		};

		if let Some(amt) = user_amount {
			info!("Sending bolt12 payment of {} (user amount) to offer {}", amt, offer);
		} else if let Some(amt) = offer.amount() {
			info!("Sending bolt12 payment of {:?} (invoice amount) to offer {}", amt, offer);
		} else {
			warn!("Paying offer without amount nor user amount provided: {}", offer);
		}

		let resp = srv.client.fetch_bolt12_invoice(req).await?.into_inner();
		let invoice = Bolt12Invoice::try_from(resp.invoice)
			.map_err(|e| anyhow!("invalid invoice: {:?}", e))?;

		invoice.validate_issuance(&offer)
			.context("invalid BOLT12 invoice received from offer")?;

		let invoice: Invoice = invoice.into();
		self.make_lightning_payment(&invoice, offer.into(), None, wait).await?;
		info!("Paid invoice: {}", invoice);
		Ok(invoice)
	}

	/// Low-level lightning payment primitive. Exposed for
	/// [`PaymentMethod::Custom`] use cases (e.g. LNURL-pay).
	pub async fn make_lightning_payment(
		&self,
		invoice: &Invoice,
		original_payment_method: PaymentMethod,
		user_amount: Option<Amount>,
		wait: bool,
	) -> anyhow::Result<()> {
		if !original_payment_method.is_lightning() && !original_payment_method.is_custom() {
			bail!("Invalid original payment method for lightning payment");
		}

		let payment_hash = invoice.payment_hash();
		let mode = if wait { DriveMode::UntilDone } else { DriveMode::UntilParkOrDone };

		if self.is_invoice_paid(payment_hash).await? {
			bail!("Invoice has already been paid");
		}

		let key = ln_pay_action_id(payment_hash);
		let guard = self.inner.lock_manager.try_lock(&key).await
			.context("Payment operation already in progress for this invoice")?;

		// Resume an existing checkpoint, or build a fresh send.
		let action = match self.lightning_send_checkpoint(payment_hash).await? {
			Some(existing) => existing,
			None => {
				let start = start_lightning_send(
					self, invoice.clone(), user_amount, original_payment_method,
				).await?;

				self.inner.db.upsert_wallet_action_checkpoint(
					&start.id(), &start.clone().into()
				).await?;

				start
			},
		};

		self.drive_action_with_guard(action, mode, guard).await
	}

	/// The gateway's LN node id, used as the source node for client-side pathfinding.
	///
	/// Errors when the server has client-side pathfinding disabled or has no
	/// active lightning node: in both cases there is no first hop to route from.
	#[cfg(feature = "client-pathfinding")]
	pub async fn gateway_lightning_node_id(&self)
		-> anyhow::Result<bitcoin::secp256k1::PublicKey>
	{
		let (mut srv, _) = self.require_server().await?;
		let resp = srv.client.get_gateway_routing_info(protos::Empty {})
			.await?.into_inner();
		bitcoin::secp256k1::PublicKey::from_slice(&resp.lightning_node_id)
			.context("invalid gateway lightning node id")
	}

	/// Applies host-fetched RGS snapshot bytes to the network graph and persists
	/// the updated graph, returning the timestamp for the next incremental
	/// `last_seen`.
	#[cfg(feature = "client-pathfinding")]
	pub async fn apply_lightning_gossip_snapshot(&self, snapshot: &[u8]) -> anyhow::Result<u32> {
		let last_ts = self.inner.router.last_sync_timestamp().unwrap_or(0);
		let new_ts = self.inner.router.apply_rgs_snapshot(snapshot)?;
		// Hosts that feed snapshots themselves typically have no rgs_url, so
		// this is their only persistence path; without it the graph would be
		// lost on every restart. Skip the rewrite when nothing new arrived.
		if new_ts != last_ts {
			self.inner.db.store_lightning_gossip_graph(&self.inner.router.serialize_graph()).await
				.context("failed to persist gossip graph")?;
		}
		Ok(new_ts)
	}

	/// Refreshes and persists the network graph from `config.rgs_url` (no-op if
	/// unset). Incremental fetch of `{rgs_url}/{last_sync_timestamp}` (`0` = full);
	/// best-effort, leaving the graph as-is on error.
	#[cfg(feature = "client-pathfinding")]
	pub async fn sync_lightning_gossip(&self) -> anyhow::Result<()> {
		let base = match &self.inner.config.rgs_url {
			Some(url) => url.trim_end_matches('/').to_owned(),
			None => return Ok(()),
		};

		let last_ts = self.inner.router.last_sync_timestamp().unwrap_or(0);
		let url = format!("{}/{}", base, last_ts);

		// Dedicated HTTP client (the chain source may be bitcoind, not esplora),
		// reusing esplora-client's stack. Route through socks5_proxy so a Tor
		// user's RGS fetch doesn't leak their IP/timing.
		let mut builder = esplora_client::Builder::new(&base);
		#[cfg(feature = "socks5-proxy")]
		if let Some(proxy) = &self.inner.config.socks5_proxy {
			builder = builder.proxy(proxy);
		}
		let http = builder.build_async()
			.context("failed to build RGS http client")?;
		let snapshot = http.client()
			.get(&url)
			.send().await.context("RGS snapshot request failed")?
			.error_for_status().context("RGS server returned an error status")?
			.bytes().await.context("failed to read RGS snapshot body")?;

		// Applying a snapshot and re-serializing the graph are CPU-bound (the
		// mainnet graph is tens of MB), so keep them off the async executor on
		// native targets.
		let router = self.inner.router.clone();
		let apply = move || -> anyhow::Result<(u32, Option<Vec<u8>>)> {
			let new_ts = router.apply_rgs_snapshot(&snapshot)
				.context("failed to apply RGS snapshot")?;
			// Rewriting the full persisted graph is the expensive part, so skip
			// it when the snapshot brought nothing new (timestamp unchanged).
			let graph = (new_ts != last_ts).then(|| router.serialize_graph());
			Ok((new_ts, graph))
		};
		#[cfg(not(target_arch = "wasm32"))]
		let (new_ts, graph) = tokio::task::spawn_blocking(apply).await
			.context("gossip apply task panicked")??;
		#[cfg(target_arch = "wasm32")]
		let (new_ts, graph) = apply()?;

		if let Some(graph) = graph {
			self.inner.db.store_lightning_gossip_graph(&graph).await
				.context("failed to persist gossip graph")?;
		}

		log::debug!("Applied RGS snapshot from {url}: gossip graph now synced to timestamp {new_ts}");
		Ok(())
	}

	/// Best-effort wrapper around [`sync_lightning_gossip`](Self::sync_lightning_gossip)
	/// for the concurrent `sync()` join: logs and swallows errors. Fetches at
	/// most once per [`GOSSIP_SYNC_INTERVAL`]; explicit
	/// [`sync_lightning_gossip`](Self::sync_lightning_gossip) calls bypass the
	/// throttle.
	#[cfg(feature = "client-pathfinding")]
	pub(crate) async fn sync_lightning_gossip_best_effort(&self) {
		// Local pathfinding is opt-in: don't fetch gossip unless the user turned
		// it on, so a default (mainnet) wallet doesn't hit the RGS server.
		if !self.config().enable_local_ln_pathfinding {
			return;
		}
		// Throttled to GOSSIP_SYNC_INTERVAL. A failed sync leaves the mark
		// unset, so it retries on the next `sync()`.
		let due = self.inner.last_gossip_sync.lock()
			.map_or(true, |at| at.elapsed() >= GOSSIP_SYNC_INTERVAL);
		if !due {
			return;
		}
		match self.sync_lightning_gossip().await {
			Ok(()) => *self.inner.last_gossip_sync.lock() =
				Some(crate::utils::time::Instant::now()),
			Err(e) => warn!("Error syncing lightning gossip: {:#}", e),
		}
	}

	/// No-op: client pathfinding (and thus gossip sync) is disabled at compile time.
	#[cfg(not(feature = "client-pathfinding"))]
	pub(crate) async fn sync_lightning_gossip_best_effort(&self) {}

	/// Builds the onion for a client-pathfound send. See [`OnionBuildOutcome`]
	/// for how the caller should treat each result; in particular `Failed`
	/// carries the cause and is subject to the `allow_ln_pathfinding_fallback`
	/// privacy gate, while `Delegate` is not.
	#[cfg(feature = "client-pathfinding")]
	pub(crate) async fn try_build_lightning_onion_parts(
		&self, invoice: &Invoice, payment_amount: Amount,
	) -> OnionBuildOutcome {
		if !self.config().enable_local_ln_pathfinding {
			return OnionBuildOutcome::Delegate;
		}
		// The operator's switch is the one gate the client can't decide for
		// itself. Refused is Failed (gated), not Delegate: the user asked for
		// the private path, so silently revealing the invoice needs their
		// explicit `allow_ln_pathfinding_fallback`.
		match self.require_server().await {
			Ok((_, info)) => if !info.accepts_client_ln_pathfinding {
				return OnionBuildOutcome::Failed(
					"the server does not accept client-pathfound lightning payments".to_owned(),
				);
			},
			Err(e) => return OnionBuildOutcome::Failed(
				format!("could not reach the server: {:#}", e),
			),
		}
		let invoice = match invoice {
			Invoice::Bolt11(b) => b.clone(),
			// v1 pathfinds bolt11 only; a bolt12 invoice still leaks its
			// contents when delegated, so this is Failed (gated), not Delegate.
			_ => return OnionBuildOutcome::Failed(
				"bolt12 invoices are not supported by local pathfinding yet".to_owned(),
			),
		};

		let gateway = match self.gateway_lightning_node_id().await {
			Ok(pk) => pk,
			Err(e) => return OnionBuildOutcome::Failed(
				format!("could not fetch the gateway node id: {:#}", e),
			),
		};

		// Intra-Ark: paying the gateway's own node has no route to build
		// (source == destination) and nothing to hide from the server (it is
		// the recipient), so delegating is fine even under strict privacy.
		if invoice.recover_payee_pub_key() == gateway {
			return OnionBuildOutcome::Delegate;
		}

		let cur_height = match self.inner.chain.tip().await {
			Ok(tip) => match u32::try_from(tip + 1) {
				Ok(h) => h,
				Err(_) => return OnionBuildOutcome::Failed(
					format!("chain tip {} out of range", tip),
				),
			},
			Err(e) => return OnionBuildOutcome::Failed(
				format!("could not fetch the chain tip: {:#}", e),
			),
		};
		// Distinguish graph problems from genuine routing failures up front:
		// otherwise never-synced or weeks-stale gossip surfaces as a bare
		// "no route found" (and, under strict privacy, a failed payment).
		if self.inner.router.channel_count() == 0 {
			return OnionBuildOutcome::Failed(
				"the network graph is empty; RGS gossip has never been synced \
				(check rgs_url, or feed a snapshot)".to_owned(),
			);
		}
		const STALE_GOSSIP_SECS: u64 = 14 * 24 * 60 * 60;
		let gossip_age_secs = self.inner.router.last_sync_timestamp().and_then(|ts| {
			let now = crate::utils::time::SystemTime::now()
				.duration_since(crate::utils::time::UNIX_EPOCH).ok()?;
			now.as_secs().checked_sub(u64::from(ts))
		});
		let stale_gossip = gossip_age_secs.map_or(false, |age| age > STALE_GOSSIP_SECS);
		if let (true, Some(age)) = (stale_gossip, gossip_age_secs) {
			warn!("lightning gossip is {} days old; routes may fail or use \
				outdated fees (is the RGS sync working?)", age / 86400);
		}

		let amount_msat = payment_amount.to_sat().saturating_mul(1000);

		// Cap the routing fee (and thus the collateral we lock), mirroring CLN
		// `pay`: max(0.5%, 5000 msat). No fitting route falls back to server routing.
		const MAX_ROUTING_FEE_PPM: u64 = 5_000; // 0.5%
		const EXEMPT_ROUTING_FEE_MSAT: u64 = 5_000; // floor for tiny payments
		let max_fee_msat = (amount_msat.saturating_mul(MAX_ROUTING_FEE_PPM) / 1_000_000)
			.max(EXEMPT_ROUTING_FEE_MSAT);

		// Bound the route's stacked CLTV up front: the server rejects a first-hop
		// CLTV too close to the HTLC-VTXO expiry, and that rejection at initiate
		// costs a full cosign + revocation cycle. The margin absorbs tip skew and
		// blocks mined between prepare and initiate.
		const CLTV_BUDGET_MARGIN: u32 = 6;
		let ark_info = match self.require_server().await {
			Ok((_, info)) => info,
			Err(e) => return OnionBuildOutcome::Failed(
				format!("could not fetch server info: {:#}", e),
			),
		};
		let max_cltv_delta = u32::from(ark_info.htlc_send_expiry_delta)
			.saturating_sub(u32::from(ark_info.htlc_expiry_delta))
			.saturating_sub(1 + CLTV_BUDGET_MARGIN);
		if max_cltv_delta == 0 {
			return OnionBuildOutcome::Failed(format!(
				"the server's HTLC expiry deltas (send {}, margin {}) leave no CLTV \
				budget for a local route",
				ark_info.htlc_send_expiry_delta, ark_info.htlc_expiry_delta,
			));
		}

		match self.inner.router.build_onion(
			&gateway, &invoice, amount_msat, cur_height, Some(max_fee_msat), Some(max_cltv_delta),
		) {
			Ok(part) => OnionBuildOutcome::Built(vec![protos::OnionPart {
				onion: part.onion,
				first_hop_peer_id: part.first_hop_peer_id.serialize().to_vec(),
				first_hop_amount_msat: part.first_hop_amount_msat,
				first_hop_cltv: part.first_hop_cltv,
			}]),
			Err(e) => {
				let mut reason = e.to_string();
				if let (true, Some(age)) = (stale_gossip, gossip_age_secs) {
					reason.push_str(&format!(
						" (note: lightning gossip is {} days old)", age / 86400,
					));
				}
				OnionBuildOutcome::Failed(reason)
			},
		}
	}
}

/// Outcome of trying to build a client-pathfound onion for a send.
#[cfg(feature = "client-pathfinding")]
pub(crate) enum OnionBuildOutcome {
	/// Onion built: send via the client-pathfound path.
	Built(Vec<protos::OnionPart>),
	/// Server routing is inherent to this send (local pathfinding disabled, or
	/// paying the gateway itself): delegating reveals nothing that local
	/// pathfinding could hide, so the strict-privacy gate does not apply.
	Delegate,
	/// Local pathfinding failed for the named reason; falling back to server
	/// routing would reveal the invoice, so the caller must apply the
	/// `allow_ln_pathfinding_fallback` gate.
	Failed(String),
}
