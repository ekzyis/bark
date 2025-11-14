use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Context;
use futures::StreamExt;
use log::{info, trace, warn};
use tokio::sync::{RwLock, broadcast};
use tokio::sync::broadcast::{Receiver, Sender};

use crate::Wallet;
use crate::onchain::OnchainWallet;
use crate::persist::StoredRoundState;
use crate::round::RoundStatus;

#[derive(Debug, Clone)]
pub enum DaemonNotification {
	Ping,
	// TODO: we might use a movement here later
	RegisteredBoards(u32),
	// TODO: we might use a movement here later
	ReceivedArkoors(u32),
	// TODO: we might use a movement here later
	ClaimedLightningSends(u32),
	// TODO: we might use a movement here later
	ClaimedLightningReceives(u32),
	MaintenanceRefresh(RoundStatus),
	NewRoundStateUpdates(Arc<Vec<StoredRoundState>>),
}

lazy_static::lazy_static! {
	static ref FAST_INTERVAL: Duration = Duration::from_secs(10);
	static ref MEDIUM_INTERVAL: Duration = Duration::from_secs(30);
	static ref SLOW_INTERVAL: Duration = Duration::from_secs(60);
}

pub struct Daemon {
	shutdown_rx: tokio::sync::watch::Receiver<()>,

	// We keep the notification to make not part of it dropped
	notification_channel: (Sender<DaemonNotification>, Receiver<DaemonNotification>),

	connected: AtomicBool,
	wallet: Arc<Wallet>,
	onchain: Arc<RwLock<OnchainWallet>>,
}

impl Daemon {
	/// Create a new [Daemon]
	///
	/// Arguments:
	/// - `shutdown_rx`: A signal receive to shutdown the daemon
	/// - `wallet`: The wallet to run the daemon on
	/// - `onchain`: The onchain wallet to run the daemon on
	///
	/// Returns:
	/// - The new [Daemon]
	pub fn new(
		shutdown_rx: tokio::sync::watch::Receiver<()>,
		wallet: Arc<Wallet>,
		onchain: Arc<RwLock<OnchainWallet>>,
	) -> anyhow::Result<Daemon> {
		let (notification_tx, notification_rx) = broadcast::channel(256);

		let daemon = Daemon {
			shutdown_rx,

			notification_channel: (notification_tx, notification_rx),

			connected: AtomicBool::new(false),
			onchain,
			wallet,
		};

		Ok(daemon)
	}

	pub fn push_notification(&self, notification: DaemonNotification) {
		let _ = self.notification_channel.0.send(notification);
	}

	pub fn subscribe_notifications(&self) -> Receiver<DaemonNotification> {
		self.notification_channel.1.resubscribe()
	}

	/// Run lightning sync process
	/// - Try to claim all pending lightning receives
	/// - Sync pending lightning sends
	async fn run_lightning_sync(&self) {
		trace!("Processing pending lightning receives");
		match self.wallet.try_claim_all_lightning_receives().await {
			Ok(claimed) => {
				if claimed > 0 {
					self.push_notification(DaemonNotification::ClaimedLightningReceives(claimed));
				}
				trace!("Claimed {claimed} pending lightning receives");
			},
			Err(e) => {
				warn!("An error occured while checking and claiming pending lightning receives: {e}");
			}
		}

		trace!("Processing pending lightning sends");
		match self.wallet.sync_pending_lightning_send_vtxos().await {
			Ok(claimed) => {
				if claimed > 0 {
					self.push_notification(DaemonNotification::ClaimedLightningSends(claimed));
				}
				trace!("Claimed {claimed} pending lightning sends");
			},
			Err(e) => {
				warn!("An error occured while syncing pending lightning sends: {e}");
			}
		}
	}

	/// Check for incoming arkoors
	async fn run_arkoors_sync(&self) {
		trace!("Syncing oors");

		match self.wallet.sync_oors().await {
			Ok(received_arkoors) => {
				if received_arkoors > 0 {
					self.push_notification(DaemonNotification::ReceivedArkoors(received_arkoors));
				}
			},
			Err(e) => {
				warn!("An error occured while syncing oors: {e}");
			}
		}
	}

	/// Sync pending boards, register new ones if needed
	async fn run_boards_sync(&self) {
		trace!("Syncing pending boards");

		match self.wallet.sync_pending_boards().await {
			Ok(registered_boards) => {
				if registered_boards > 0 {
					self.push_notification(DaemonNotification::RegisteredBoards(registered_boards));
				}
			},
			Err(e) => {
				warn!("An error occured while syncing pending boards: {e}");
			}
		}
	}

	/// Perform library built-in maintenance refresh
	async fn run_maintenance_refresh_process(&self) {
		trace!("Performing maintenance loop");

		match self.wallet.maintenance_refresh().await {
			Ok(round_status) => {
				if let Some(round_status) = round_status {
					self.push_notification(DaemonNotification::MaintenanceRefresh(round_status));
				}
			},
			Err(e) => {
				warn!("An error occured while performing maintenance refresh: {e}");
			}
		}
	}

	/// Progress any ongoing unilateral exits and sync the exit statuses
	async fn run_exits(&self) {
		trace!("Syncing exits");
		let mut onchain = self.onchain.write().await;
		let mut exit_lock = self.wallet.exit.write().await;
		if let Err(e) = exit_lock.progress_exits(&mut *onchain, None).await {
			warn!("An error occured while progressing exits: {e}");
		} else {
			trace!("Progressed exits");
		}
		drop(exit_lock);

		if let Err(e) = self.wallet.sync_exits(&mut *onchain).await {
			warn!("An error occured while syncing exits: {e}");
		} else {
			trace!("Synced exits");
		}
		drop(onchain);
	}

	/// Subscribe to round event stream and process each incoming event
	async fn inner_process_pending_rounds(&self) -> anyhow::Result<()> {
		let mut events = self.wallet.subscribe_round_events().await?;

		loop {
			let event = events.next().await
				.context("events stream broke")?
				.context("error on event stream")?;

			trace!("Processing round event: {:?}", event);

			let updated_states = self.wallet.progress_ongoing_rounds(Some(&event)).await?;
			if updated_states.len() > 0 {
				self.push_notification(
					DaemonNotification::NewRoundStateUpdates(Arc::new(updated_states)),
				);
			}
		}
	}

	/// Recursively resubscribe to round event stream by waiting and
	/// calling [Self::inner_process_pending_rounds] again until
	/// the daemon is shutdown.
	async fn run_round_events_process(&self) {
		loop {
			if self.connected.load(Ordering::Relaxed) {
				trace!("Subscribing to server rounds");
				if let Err(e) = self.inner_process_pending_rounds().await {
					warn!("An error occured while processing pending rounds: {e}");
				}
			}

			tokio::time::sleep(*SLOW_INTERVAL).await;
		}
	}

	/// Run a single connection check and return whether the server is
	/// connected or not
	async fn run_server_connection_check(&self) -> bool {
		if let Err(e) = self.wallet.check_connection().await {
			warn!("Server connection lost: {e}");
			return false
		}

		return true
	}

	/// Run a process that will recursively check the server connection
	///
	/// Backoff grows exponentially until the server is connected again.
	async fn run_server_connection_check_process(&self) {
		let mut exponential_backoff = *FAST_INTERVAL;

		loop {
			tokio::time::sleep(exponential_backoff).await;

			let connected = self.run_server_connection_check().await;

			if !connected {
				exponential_backoff = std::cmp::min(exponential_backoff * 2, *SLOW_INTERVAL)
			} else {
				exponential_backoff = *FAST_INTERVAL;
			}

			self.connected.store(connected, Ordering::Relaxed);
		}
	}

	async fn run_sync_processes(&self) {
		let mut fast_interval = tokio::time::interval(*FAST_INTERVAL);
		fast_interval.reset();
		let mut medium_interval = tokio::time::interval(*MEDIUM_INTERVAL);
		medium_interval.reset();
		let mut slow_interval = tokio::time::interval(*SLOW_INTERVAL);
		slow_interval.reset();

		loop {
			tokio::select! {
				_ = fast_interval.tick() => {
					self.push_notification(DaemonNotification::Ping);
					if !self.connected.load(Ordering::Relaxed) {
						continue;
					}

					self.run_lightning_sync().await;
					self.run_arkoors_sync().await;
					fast_interval.reset();
				},
				_ = medium_interval.tick() => {
					if !self.connected.load(Ordering::Relaxed) {
						continue;
					}

					self.run_boards_sync().await;
					medium_interval.reset();
				},
				_ = slow_interval.tick() => {
					if !self.connected.load(Ordering::Relaxed) {
						continue;
					}

					self.run_maintenance_refresh_process().await;
					self.run_exits().await;
					slow_interval.reset();
				},
			}
		}
	}

	async fn inner_run(self) {
		let connected = self.run_server_connection_check().await;
		self.connected.store(connected, Ordering::Relaxed);

		tokio::join!(
			self.run_server_connection_check_process(),
			self.run_round_events_process(),
			self.run_sync_processes(),
		);
	}

	pub async fn run(self) -> anyhow::Result<()> {
		let connected = self.run_server_connection_check().await;
		self.connected.store(connected, Ordering::Relaxed);

		let mut shutdown_rx = self.shutdown_rx.clone();
		tokio::select! {
			_ = self.inner_run() => {
				return Err(anyhow::anyhow!("Unexpected daemon finish"))
			},
			_ = shutdown_rx.changed() => {
				info!("Shutdown signal received! Shutting down daemon...");
				return Ok(())
			},
		}
	}
}

pub async fn run_daemon(
	shutdown_rx: tokio::sync::watch::Receiver<()>,
	wallet: Arc<Wallet>,
	onchain: Arc<RwLock<OnchainWallet>>,
) -> anyhow::Result<Receiver<DaemonNotification>> {
	let daemon = Daemon::new(shutdown_rx, wallet, onchain)?;
	let notification_rx = daemon.subscribe_notifications();
	tokio::spawn(async move {
		let _ = daemon.run().await;
	});

	Ok(notification_rx)
}