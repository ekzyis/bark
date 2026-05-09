//! Test client `Bark` that drives the `barkd` daemon over its REST API.
//! Mirrors the public surface of [`crate::BarkCli`] so test bodies can
//! switch between the two backends without source changes.
//!
//! The wrapper does NOT call `barkd.sync()` on behalf of test bodies —
//! tests that depend on fresh state must use the polling helpers in
//! `crate::wait` so the daemon's autonomous background-sync path is
//! exercised rather than papered over.
//!
//! Methods marked `unimplemented!(CLI_ONLY)` have no REST equivalent and
//! are reserved for `BarkCli` use (raw CLI invocation, in-process wallet
//! access, mnemonic recovery, etc.).

pub use bark_json as json;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bitcoin::{Address, Amount, FeeRate};

use ark::{Vtxo, VtxoId};
use ark::vtxo::Full;
use bark::Config;
use bark_json::cli::{InvoiceInfo, LightningReceiveInfo, RoundStatus};
use bark_json::primitives::{UtxoInfo, WalletVtxoInfo};

use crate::Bitcoind;
use crate::context::ToArkUrl;
use crate::daemon::barkd::Barkd;

const CLI_ONLY: &str = "CLI-only — use ctx.bark_cli(...) for tests that need this";

pub struct Bark {
	inner: Barkd,
	datadir: PathBuf,
	config: Config,
	bitcoind: Option<Arc<Bitcoind>>,
	timeout: Option<Duration>,
}

impl fmt::Debug for Bark {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Bark")
			.field("name", &self.inner.name())
			.field("datadir", &self.datadir)
			.finish()
	}
}

impl Bark {
	pub(crate) fn from_barkd(
		inner: Barkd,
		datadir: PathBuf,
		config: Config,
		bitcoind: Option<Arc<Bitcoind>>,
	) -> Self {
		Self { inner, datadir, config, bitcoind, timeout: None }
	}

	/// Access the wrapped daemon. Use sparingly — prefer the wrapper API so
	/// tests stay backend-agnostic.
	pub fn barkd(&self) -> &Barkd {
		&self.inner
	}

	// ── Trivial accessors ──────────────────────────────────────────────

	pub fn name(&self) -> &str {
		self.inner.name()
	}

	pub fn datadir(&self) -> &Path {
		&self.datadir
	}

	pub fn config(&self) -> &Config {
		&self.config
	}

	pub fn timeout(&self) -> Option<Duration> {
		self.timeout
	}

	pub fn set_timeout(&mut self, timeout: Duration) {
		self.timeout = Some(timeout);
	}

	pub fn unset_timeout(&mut self) {
		self.timeout = None;
	}

	pub fn bitcoind(&self) -> Option<&Bitcoind> {
		self.bitcoind.as_deref()
	}

	pub fn command_log_file(&self) -> PathBuf {
		// barkd writes module-tagged log lines to `<datadir>/debug.log` via
		// `init_logging` (see `bark-cli/src/log.rs`). The CLI-equivalent on
		// `BarkCli` is `commands.log`, but for the daemon-backed wrapper this
		// is the closest analogue — it captures the same `bark::*` log lines
		// emitted during /sync, /send etc.
		self.datadir.join("debug.log")
	}

	// ── CLI-only: not callable on the daemon-backed wrapper ────────────

	pub async fn try_client(&self) -> anyhow::Result<bark::Wallet> {
		unimplemented!("{}", CLI_ONLY)
	}

	pub async fn client(&self) -> bark::Wallet {
		unimplemented!("{}", CLI_ONLY)
	}

	pub async fn try_run<I, S>(&self, _args: I) -> anyhow::Result<String>
	where
		I: IntoIterator<Item = S>,
		S: AsRef<std::ffi::OsStr>,
	{
		unimplemented!("{}", CLI_ONLY)
	}

	pub async fn run<I, S>(&self, _args: I) -> String
	where
		I: IntoIterator<Item = S>,
		S: AsRef<std::ffi::OsStr>,
	{
		unimplemented!("{}", CLI_ONLY)
	}

	pub async fn try_run_json<T, I, S>(&self, _args: I) -> anyhow::Result<T>
	where
		T: serde::de::DeserializeOwned,
		I: IntoIterator<Item = S>,
		S: AsRef<std::ffi::OsStr>,
	{
		unimplemented!("{}", CLI_ONLY)
	}

	pub async fn run_json<T, I, S>(&self, _args: I) -> T
	where
		T: serde::de::DeserializeOwned,
		I: IntoIterator<Item = S>,
		S: AsRef<std::ffi::OsStr>,
	{
		unimplemented!("{}", CLI_ONLY)
	}

	pub async fn full_clone(&self, _new_name: &str) -> Bark {
		unimplemented!("{}", CLI_ONLY)
	}

	pub async fn set_ark_url(&self, _srv: &dyn ToArkUrl) {
		// barkd's ark server URL is fixed at wallet-create time; there is
		// no REST endpoint to swap it. Tests that need to point a wallet
		// at a different (e.g. proxied) server must use `BarkCli`.
		unimplemented!("{}", CLI_ONLY)
	}

	// ── Server info ────────────────────────────────────────────────────

	pub async fn ark_info(&self) -> json::cli::ArkInfo {
		self.inner.ark_info().await
	}

	// ── On-chain reads (auto-sync first) ──────────────────────────────

	pub async fn onchain_balance(&self) -> Amount {
		self.inner.onchain_balance().await
	}

	pub async fn onchain_utxos(&self) -> Vec<UtxoInfo> {
		self.inner.onchain_utxos().await
	}

	pub async fn utxos(&self) -> Vec<UtxoInfo> {
		self.onchain_utxos().await
	}

	pub async fn get_onchain_address(&self) -> Address {
		self.inner.onchain_address().await
	}

	// ── Off-chain reads (auto-sync first) ─────────────────────────────

	pub async fn offchain_balance(&self) -> json::cli::Balance {
		self.inner.bark_balance().await
	}

	pub async fn spendable_balance(&self) -> Amount {
		self.inner.bark_balance().await.spendable
	}

	pub async fn spendable_balance_no_sync(&self) -> Amount {
		self.inner.bark_balance().await.spendable
	}

	pub async fn pending_board_balance(&self) -> Amount {
		self.inner.bark_balance().await.pending_board
	}

	pub async fn inround_balance(&self) -> Amount {
		self.inner.bark_balance().await.pending_in_round
	}

	pub async fn vtxos(&self) -> Vec<WalletVtxoInfo> {
		self.inner.vtxos(None).await
	}

	pub async fn vtxos_no_sync(&self) -> Vec<WalletVtxoInfo> {
		self.inner.vtxos(None).await
	}

	pub async fn vtxo_ids(&self) -> Vec<VtxoId> {
		self.vtxos().await.into_iter().map(|v| v.id).collect()
	}

	pub async fn vtxo_ids_no_sync(&self) -> Vec<VtxoId> {
		self.vtxos_no_sync().await.into_iter().map(|v| v.id).collect()
	}

	pub async fn raw_vtxo(&self, vtxo_id: VtxoId) -> Vtxo<Full> {
		use ark::ProtocolEncoding;
		let resp = self.inner.get_vtxo_encoded(&vtxo_id.to_string()).await;
		Vtxo::deserialize_hex(&resp.encoded.0).expect("invalid raw vtxo")
	}

	pub async fn history(&self) -> Vec<json::movements::Movement> {
		// `barkd` returns history newest-first; the bark CLI reverses the list
		// so callers can rely on `last() == newest`. Mirror that here so test
		// bodies stay backend-agnostic. This is a pure ordering adapter — no
		// implicit sync.
		let mut movements = self.inner.history().await;
		movements.reverse();
		movements
	}

	pub async fn address(&self) -> String {
		self.inner.ark_address().await
	}

	pub async fn address_at_idx(&self, idx: u32) -> String {
		self.inner.peek_address(idx).await
	}

	pub async fn history_by_arkoor_addr(
		&self,
		_address: impl fmt::Display,
	) -> Vec<bark_json::movements::Movement> {
		// `bark address lookup --address` is a wallet-internal lookup with
		// no REST equivalent (`/wallet/history` returns the unfiltered
		// movement list). Tests that need this stay on `BarkCli`.
		unimplemented!("{}", CLI_ONLY)
	}

	// ── On-chain sends ────────────────────────────────────────────────

	pub async fn try_send_onchain(
		&self,
		destination: impl fmt::Display,
		amount: Amount,
	) -> anyhow::Result<json::cli::OffboardResult> {
		self.inner.try_send_onchain(destination.to_string(), amount).await
	}

	pub async fn send_onchain(
		&self,
		destination: impl fmt::Display,
		amount: Amount,
	) -> json::cli::OffboardResult {
		self.try_send_onchain(destination, amount).await
			.expect("send_onchain failed")
	}

	pub async fn onchain_send(&self, destination: impl fmt::Display, amount: Amount) {
		self.inner.try_onchain_send(destination.to_string(), amount).await
			.expect("onchain_send failed");
	}

	pub async fn onchain_drain(&self, destination: impl fmt::Display) {
		self.inner.try_onchain_drain(destination.to_string()).await
			.expect("onchain_drain failed");
	}

	pub async fn onchain_send_many<T1, T2>(&self, addresses: T1, amounts: T2)
	where
		T1: IntoIterator<Item = Address>,
		T2: IntoIterator<Item = Amount>,
	{
		let destinations: Vec<String> = addresses
			.into_iter()
			.zip(amounts.into_iter())
			.map(|(a, amt)| format!("{}:{}", a, amt))
			.collect();
		self.inner.try_onchain_send_many(destinations, Some(true)).await
			.expect("onchain_send_many failed");
	}

	// ── Arkoor (off-chain) sends ──────────────────────────────────────

	pub async fn try_send_oor(
		&self,
		dest: impl fmt::Display,
		amount: Amount,
		_sync: bool,
	) -> anyhow::Result<()> {
		// barkd has no `--no-sync` mode for /wallet/send — the daemon's own
		// sync model decides freshness. Pass-through ignores `sync` to keep
		// the wrapper a thin adapter; tests that need fresh state should
		// drive sync explicitly via `bark.sync()` or the `wait::*` helpers.
		self.inner.try_send(dest.to_string(), Some(amount), None).await
	}

	pub async fn send_oor(&self, dest: impl fmt::Display, amount: Amount) {
		self.try_send_oor(dest, amount, true).await
			.expect("send-oor command failed");
	}

	pub async fn send_oor_nosync(&self, dest: impl fmt::Display, amount: Amount) {
		self.try_send_oor(dest, amount, false).await
			.expect("send-oor command failed");
	}

	// ── Lightning ─────────────────────────────────────────────────────

	pub async fn try_pay_lightning(
		&self,
		destination: impl fmt::Display,
		amount: Option<Amount>,
		wait: bool,
	) -> anyhow::Result<()> {
		// barkd's `POST /lightning/pay` already awaits the underlying
		// payment future, so the bytes are off the wire by the time the
		// REST call returns. The daemon's `run_lightning_sync` loop then
		// settles `pending_lightning_send` (and clears the locked VTXO
		// from the balance aggregation) on its `daemon_fast_sync_interval`
		// cadence. The CLI's `--wait` semantics include that settle, so
		// when `wait=true` we observe it here by polling the daemon's
		// own state — no `/sync` call.
		self.inner.try_pay_lightning(destination.to_string(), amount, None).await?;
		if wait {
			crate::wait::wait_for_pending_lightning_send_cleared(&self.inner).await;
		}
		Ok(())
	}

	pub async fn pay_lightning(
		&self,
		destination: impl fmt::Display,
		amount: Option<Amount>,
	) {
		self.try_pay_lightning(destination, amount, false).await
			.expect("pay_lightning failed");
	}

	pub async fn pay_lightning_wait(
		&self,
		destination: impl fmt::Display,
		amount: Option<Amount>,
	) {
		self.try_pay_lightning(destination, amount, true).await
			.expect("pay_lightning_wait failed");
	}

	pub async fn try_bolt11_invoice(&self, amount: Amount) -> anyhow::Result<InvoiceInfo> {
		self.inner.try_lightning_invoice(amount).await
	}

	pub async fn bolt11_invoice(&self, amount: Amount) -> InvoiceInfo {
		self.inner.lightning_invoice(amount).await
	}

	pub async fn try_bolt11_invoice_with_description(
		&self, amount: Amount, description: Option<&str>,
	) -> anyhow::Result<InvoiceInfo> {
		self.inner.try_lightning_invoice_with_description(amount, description).await
	}

	pub async fn bolt11_invoice_with_description(
		&self, amount: Amount, description: &str,
	) -> InvoiceInfo {
		self.inner.lightning_invoice_with_description(amount, Some(description)).await
	}

	/// Wait for a Lightning receive (invoice or payment hash) to finish.
	///
	/// barkd's daemon autonomously calls `try_claim_all_lightning_receives`
	/// in its `run_lightning_sync` loop, so the wrapper does not need to
	/// trigger a claim — it only needs to observe the receive flipping to
	/// `finished_at = Some(_)`. This is the same pattern as the `wait::*`
	/// helpers and does not call `/sync`.
	pub async fn try_lightning_receive(&self, invoice: &str) -> anyhow::Result<()> {
		let timeout = Duration::from_secs(60);
		let poll_interval = Duration::from_millis(500);
		let start = std::time::Instant::now();
		loop {
			let info = self.inner.try_lightning_receive_status(invoice).await?;
			if info.finished_at.is_some() {
				return Ok(());
			}
			if start.elapsed() > timeout {
				anyhow::bail!(
					"lightning receive {} did not finish within {:?}",
					invoice, timeout,
				);
			}
			tokio::time::sleep(poll_interval).await;
		}
	}

	pub async fn lightning_receive(&self, invoice: &str) {
		self.try_lightning_receive(invoice).await
			.expect("lightning_receive failed");
	}

	pub async fn try_lightning_receive_with_token(
		&self,
		_invoice: &str,
		_token: &str,
	) -> anyhow::Result<()> {
		// Per-receive token is a CLI/wallet feature; barkd's REST surface
		// has no equivalent. Tests that need it stay on `BarkCli`.
		unimplemented!("{}", CLI_ONLY)
	}

	/// "no_wait" variant: barkd claims receives autonomously, so there is
	/// nothing to trigger here. We confirm the receive is registered (a
	/// status lookup that fails fast if the invoice is unknown) and return.
	pub async fn try_lightning_receive_no_wait(&self, invoice: &str) -> anyhow::Result<()> {
		self.inner.try_lightning_receive_status(invoice).await?;
		Ok(())
	}

	pub async fn try_lightning_receive_with_token_no_wait(
		&self,
		_invoice: &str,
		_token: &str,
	) -> anyhow::Result<()> {
		unimplemented!("{}", CLI_ONLY)
	}

	pub async fn lightning_receive_no_wait(&self, invoice: &str) {
		self.try_lightning_receive_no_wait(invoice).await
			.expect("lightning_receive_no_wait failed");
	}

	/// Wait for *all* pending Lightning receives to finish — counterpart of
	/// the CLI's `lightning claim --all --wait`.
	pub async fn try_lightning_receive_all(&self) -> anyhow::Result<()> {
		let timeout = Duration::from_secs(60);
		let poll_interval = Duration::from_millis(500);
		let start = std::time::Instant::now();
		loop {
			let pending = self.inner.pending_lightning_receives().await;
			let unfinished = pending.iter()
				.filter(|r| r.finished_at.is_none())
				.count();
			if unfinished == 0 {
				return Ok(());
			}
			if start.elapsed() > timeout {
				anyhow::bail!(
					"{} pending lightning receive(s) did not finish within {:?}",
					unfinished, timeout,
				);
			}
			tokio::time::sleep(poll_interval).await;
		}
	}

	pub async fn lightning_receive_all(&self) {
		self.try_lightning_receive_all().await
			.expect("lightning_receive_all failed");
	}

	pub async fn try_cancel_lightning_receive(&self, payment: &str) -> anyhow::Result<()> {
		self.inner.try_cancel_lightning_receive(payment).await
	}

	pub async fn cancel_lightning_receive(&self, payment: &str) {
		self.try_cancel_lightning_receive(payment).await
			.expect("cancel_lightning_receive failed");
	}

	pub async fn list_lightning_receives(&self) -> Vec<LightningReceiveInfo> {
		self.inner.pending_lightning_receives().await
	}

	/// Look up a single receive by invoice or payment hash. Returns `None`
	/// if the daemon doesn't know the identifier — matches the CLI's
	/// "empty stdout means not found" behaviour.
	pub async fn lightning_receive_status(
		&self,
		filter: impl fmt::Display,
	) -> Option<LightningReceiveInfo> {
		match self.inner.try_lightning_receive_status(&filter.to_string()).await {
			Ok(info) => Some(info),
			Err(_) => None,
		}
	}

	// ── Boarding ──────────────────────────────────────────────────────

	pub async fn try_board(&self, amount: Amount) -> anyhow::Result<json::cli::PendingBoardInfo> {
		self.inner.try_board_amount(amount).await
	}

	pub async fn board(&self, amount: Amount) -> json::cli::PendingBoardInfo {
		self.inner.board_amount(amount).await
	}

	pub async fn board_all(&self) -> json::cli::PendingBoardInfo {
		self.inner.board_all().await
	}

	pub async fn try_board_all(&self) -> anyhow::Result<json::cli::PendingBoardInfo> {
		self.inner.try_board_all().await
	}

	pub async fn sync(&self) {
		self.inner.sync().await;
	}

	pub async fn maintain(&self) {
		// `bark maintain` is a CLI-driven one-shot maintenance pass. barkd
		// has no equivalent endpoint because the daemon runs maintenance
		// autonomously via its background loops (board sync, lightning
		// claim, exit progress). Tests that explicitly trigger maintenance
		// belong on `BarkCli`; tests that observe its effects should use
		// the `wait::*` polling helpers.
		unimplemented!("{}", CLI_ONLY)
	}

	pub async fn maintain_delegated(&self) {
		unimplemented!("{}", CLI_ONLY)
	}

	pub async fn board_and_confirm_and_register(&self, ctx: &crate::TestContext, amount: Amount) {
		self.board(amount).await;
		ctx.generate_blocks(crate::constants::BOARD_CONFIRMATIONS).await;
		crate::wait::wait_for_boards_synced(&self.inner).await;
	}

	pub async fn board_all_and_confirm_and_register(&self, ctx: &crate::TestContext) {
		self.board_all().await;
		ctx.generate_blocks(crate::constants::BOARD_CONFIRMATIONS).await;
		crate::wait::wait_for_boards_synced(&self.inner).await;
	}

	// ── Round / refresh ───────────────────────────────────────────────

	pub async fn try_refresh_all_no_retry(&self) -> anyhow::Result<RoundStatus> {
		use anyhow::{bail, Context};
		let info = self.inner.try_refresh_all().await
			.context("running refresh --all command failed")?;
		if let RoundStatus::Failed { ref error } = info.status {
			bail!("round failed: {}", error);
		}
		// NOTE: `POST /wallet/refresh/all` returns as soon as participation
		// is submitted; the round may still be `Pending` until the round
		// transaction is confirmed. Callers that need to read post-round
		// state should generate the round-confirmation blocks and then
		// `wait_for_rounds_complete(ctx, bark.barkd())`. `ctx.refresh_all`
		// does both for you.
		Ok(info.status)
	}

	pub async fn try_refresh_all_with_retries(
		&self,
		retries: usize,
	) -> anyhow::Result<RoundStatus> {
		let mut last_error = None;
		for _ in 0..=retries {
			match self.try_refresh_all_no_retry().await {
				Ok(status) => return Ok(status),
				Err(e) => last_error = Some(e),
			}
		}
		Err(last_error.unwrap())
	}

	pub async fn refresh_all_with_retries(&self, retries: usize) {
		let res = self.try_refresh_all_with_retries(retries).await
			.expect("refresh failed after retries");
		assert!(res.is_success(), "round failed: {:?}", res);
	}

	pub async fn refresh_all(&self) {
		let _ = self.inner.refresh_all().await;
	}

	pub async fn refresh_all_no_retry(&self) {
		let _ = self.inner.refresh_all().await;
	}

	pub async fn refresh_counterparty(&self) {
		self.inner.try_refresh_counterparty().await
			.expect("refresh_counterparty failed");
	}

	// ── Offboard ──────────────────────────────────────────────────────

	pub async fn try_offboard_all(
		&self,
		address: impl fmt::Display,
	) -> anyhow::Result<json::cli::OffboardResult> {
		self.inner.try_offboard_all(Some(address.to_string())).await
	}

	pub async fn offboard_all(
		&self,
		address: impl fmt::Display,
	) -> json::cli::OffboardResult {
		self.try_offboard_all(address).await.expect("offboard_all failed")
	}

	pub async fn offboard_vtxo(
		&self,
		vtxo: impl fmt::Display,
		address: impl fmt::Display,
	) -> json::cli::OffboardResult {
		self.inner.try_offboard_vtxos(Some(address.to_string()), vec![vtxo.to_string()])
			.await
			.expect("offboard_vtxo failed")
	}

	// ── VTXO management ───────────────────────────────────────────────

	pub async fn drop_vtxos(&self) {
		// Destructive test-only operation; not exposed by barkd's REST
		// surface. Tests that need it must use `BarkCli`.
		unimplemented!("{}", CLI_ONLY)
	}

	pub async fn try_import_vtxos(
		&self,
		vtxo_hexes: &[&str],
	) -> anyhow::Result<Vec<WalletVtxoInfo>> {
		let owned: Vec<String> = vtxo_hexes.iter().map(|s| s.to_string()).collect();
		Ok(self.inner.import_vtxo(owned).await)
	}

	pub async fn import_vtxos(&self, vtxo_hexes: &[&str]) -> Vec<WalletVtxoInfo> {
		self.try_import_vtxos(vtxo_hexes).await.expect("import_vtxos failed")
	}

	// ── Exit ──────────────────────────────────────────────────────────

	pub async fn progress_exit(&self) -> json::cli::ExitProgressResponse {
		self.inner.exit_progress().await
	}

	pub async fn progress_exit_with_fee_rate(
		&self,
		fee_rate: FeeRate,
	) -> json::cli::ExitProgressResponse {
		// `bitcoin::FeeRate` stores sat/kwu; ExitProgressRequest expects
		// sat/kvB. 1 kvB = 4 kwu, so multiply by 4 (same conversion used in
		// `bark-json/src/cli/mod.rs`).
		let sat_per_kvb = fee_rate.to_sat_per_kwu() * 4;
		self.inner.exit_progress_with(Some(sat_per_kvb), None).await
	}

	pub async fn start_exit_all(&self) {
		let _ = self.inner.exit_start_all().await;
	}

	pub async fn start_exit_vtxos<I, T>(&self, vtxos: I)
	where
		I: IntoIterator<Item = T>,
		T: fmt::Display,
	{
		let ids: Vec<String> = vtxos.into_iter().map(|v| v.to_string()).collect();
		let _ = self.inner.exit_start_vtxos(ids).await;
	}

	pub async fn list_exits(&self) -> Vec<json::cli::ExitTransactionStatus> {
		self.inner.get_all_exit_status(None, None).await
	}

	pub async fn list_exits_no_sync(&self) -> Vec<json::cli::ExitTransactionStatus> {
		self.inner.get_all_exit_status(None, None).await
	}

	pub async fn list_exits_with_details(&self) -> Vec<json::cli::ExitTransactionStatus> {
		self.inner.get_all_exit_status(Some(true), Some(true)).await
	}

	pub async fn list_exits_with_details_no_sync(&self) -> Vec<json::cli::ExitTransactionStatus> {
		self.inner.get_all_exit_status(Some(true), Some(true)).await
	}

	pub async fn claim_all_exits(&self, destination: impl fmt::Display) {
		let _ = self.inner.exit_claim_all(&destination.to_string()).await;
	}

	pub async fn claim_exits<I, T>(&self, vtxos: I, destination: impl fmt::Display)
	where
		I: IntoIterator<Item = T>,
		T: fmt::Display,
	{
		let ids: Vec<String> = vtxos.into_iter().map(|v| v.to_string()).collect();
		let _ = self.inner.exit_claim_vtxos(&destination.to_string(), ids).await;
	}

	// ── Fee estimation ────────────────────────────────────────────────

	pub async fn estimate_board_offchain_fee(&self, amount: Amount) -> bark::FeeEstimate {
		let resp = self.inner.try_board_fee(amount).await
			.expect("estimate_board_offchain_fee failed");
		bark::FeeEstimate::new(resp.gross_amount, resp.fee, resp.net_amount, resp.vtxos_spent)
	}

	pub async fn estimate_lightning_receive_fee(&self, amount: Amount) -> bark::FeeEstimate {
		let resp = self.inner.try_lightning_receive_fee(amount).await
			.expect("estimate_lightning_receive_fee failed");
		bark::FeeEstimate::new(resp.gross_amount, resp.fee, resp.net_amount, resp.vtxos_spent)
	}

	pub async fn estimate_lightning_send_fee(&self, amount: Amount) -> bark::FeeEstimate {
		let resp = self.inner.try_lightning_send_fee(amount).await
			.expect("estimate_lightning_send_fee failed");
		bark::FeeEstimate::new(resp.gross_amount, resp.fee, resp.net_amount, resp.vtxos_spent)
	}

	pub async fn estimate_refresh_all(&self) -> bark::FeeEstimate {
		// barkd has no `/fees/refresh` endpoint; tests that need refresh
		// fee estimation must stay on `BarkCli` until one is added.
		unimplemented!("{}", CLI_ONLY)
	}

	pub async fn estimate_offboard_all(&self, address: &Address) -> bark::FeeEstimate {
		let resp = self.inner.try_offboard_all_fee(&address.to_string()).await
			.expect("estimate_offboard_all failed");
		bark::FeeEstimate::new(resp.gross_amount, resp.fee, resp.net_amount, resp.vtxos_spent)
	}

	pub async fn estimate_send_onchain(
		&self,
		address: &Address,
		amount: Amount,
	) -> bark::FeeEstimate {
		let resp = self.inner.try_send_onchain_fee(amount, address.to_string()).await
			.expect("estimate_send_onchain failed");
		bark::FeeEstimate::new(resp.gross_amount, resp.fee, resp.net_amount, resp.vtxos_spent)
	}
}
