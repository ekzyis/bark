use crate::database::{Db, htlc_manager::{EventCheckpoint, HtlcEvent}};

/// Manager for HTLC event subscriptions
///
/// Provides a subscription mechanism for HTLC events (htlc_created, htlc_deleted, preimage_revealed).
/// Broadcasts the latest checkpoint to all subscribers.
pub struct HtlcEventManager {
	sender: tokio::sync::watch::Sender<EventCheckpoint>,
}

impl HtlcEventManager {
	pub fn new() -> Self {
		let (tx, _rx) = tokio::sync::watch::channel(0);
		Self { sender: tx }
	}

	/// Subscribe to the tip checkpoint
	///
	/// Returns a watch::Receiver that will be notified of new event checkpoints.
	/// Subscribers can use this to poll for the latest checkpoint.
	pub fn subscribe_tip(&self) -> tokio::sync::watch::Receiver<EventCheckpoint> {
		self.sender.subscribe()
	}

	/// Subscribe to HTLC events starting from a given checkpoint
	///
	/// Returns an mpsc::Receiver that streams HtlcEvent items.
	/// The spawned task automatically stops when the receiver is dropped.
	/// 
	/// Events are fetched from the database in batches of up to 20 to ensure
	/// back-pressure is maintained.
	pub fn subscribe(
		&self,
		db: Db,
		since: EventCheckpoint,
	) -> tokio::sync::mpsc::Receiver<Result<HtlcEvent, anyhow::Error>> {
		let (tx, rx) = tokio::sync::mpsc::channel(100);
		let mut tip_rx = self.sender.subscribe();

		tokio::spawn(async move {
			let mut last_processed = since;
			const MIN_BATCH_SIZE: usize = 50;

			loop {
				// Check if we're caught up with the tip
				let tip_checkpoint = *tip_rx.borrow_and_update();
				if last_processed >= tip_checkpoint {
					// Wait for new checkpoint notification
					if tip_rx.changed().await.is_err() {
						break; // Manager dropped
					}
					continue;
				}

				// Determine batch size based on available channel capacity
				let capacity = tx.capacity();
				let batch_size = capacity.max(MIN_BATCH_SIZE);

				// Wait until the channel can accept at least MIN_BATCH_SIZE messages
				// This reserves capacity and provides back-pressure if the receiver is slow
				let mut permits = match tx.reserve_many(batch_size).await {
					Ok(permits) => permits,
					Err(_) => break, // Receiver dropped
				};

				// Fetch up to batch_size events
				let events = match db.htlcs().get_events_since(last_processed, batch_size).await {
					Ok(events) => events,
					Err(e) => {
						// Send error using one permit
						if let Some(permit) = permits.next() {
							permit.send(Err(e));
						}
						continue;
					}
				};

				// Send events to subscriber using the reserved permits
				for (event, permit) in events.into_iter().zip(&mut permits) {
					last_processed = event.checkpoint;
					permit.send(Ok(event));
				}
			}
		});

		rx
	}

	/// Notify subscribers of a new event checkpoint
	///
	/// Only updates the watch if the checkpoint is greater than the current value.
	/// This ensures checkpoints are monotonically increasing and handles idempotent
	/// operations that return checkpoint = 0.
	pub(crate) fn notify(&self, checkpoint: EventCheckpoint) {
		// Only update if checkpoint is greater than current value
		// This handles idempotent operations (checkpoint = 0) gracefully
		if checkpoint > *self.sender.borrow() {
			let _ = self.sender.send(checkpoint);
		}
	}
}
