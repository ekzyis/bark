
use tracing::{info, warn};

use ark::rounds::RoundEvent;
use cosignerd_log::slog;
use server_rpc::protos;

use crate::Daemon;

impl Daemon {
	pub(crate) fn log_round_event(&self, event: protos::RoundEvent) {
		match RoundEvent::try_from(event) {
			Ok(event) => {
				slog!(CosignerRoundEventObserved, kind: event.kind().to_string());
				info!("Observed round event: {}", event);
			}
			Err(e) => warn!("Received unparseable round event: {}", e),
		}
	}
}
