use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use bark::daemon::DaemonNotification;
use bark_json::cli::RoundStatus;
use bark_json::web::PendingRoundInfo;
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::RestServer;

/// WebSocket handler for notifications
pub async fn handler(
	ws: WebSocketUpgrade,
	State(server): State<RestServer>,
) -> Response {
	ws.on_upgrade(|socket| handle_socket(socket, server))
}

#[derive(Serialize, Deserialize, ToSchema)]
pub enum SerdeDaemonNotification {
	Ping(chrono::DateTime<chrono::Utc>),
	RegisteredBoards(u32),
	ReceivedArkoors(u32),
	ClaimedLightningSends(u32),
	ClaimedLightningReceives(u32),
	MaintenanceRefresh(RoundStatus),
	NewRoundStateUpdates(Vec<PendingRoundInfo>),
}

impl From<DaemonNotification> for SerdeDaemonNotification {
	fn from(notification: DaemonNotification) -> Self {
		match notification {
			DaemonNotification::Ping => Self::Ping(chrono::Utc::now()),
			DaemonNotification::RegisteredBoards(count) => {
				Self::RegisteredBoards(count)
			},
			DaemonNotification::ReceivedArkoors(count) => {
				Self::ReceivedArkoors(count)
			},
			DaemonNotification::ClaimedLightningSends(count) => {
				Self::ClaimedLightningSends(count)
			},
			DaemonNotification::ClaimedLightningReceives(count) => {
				Self::ClaimedLightningReceives(count)
			},
			DaemonNotification::MaintenanceRefresh(status) => {
				Self::MaintenanceRefresh(status.into())
			}
			DaemonNotification::NewRoundStateUpdates(states) => {
				let states = states.iter().map(|state| state.into()).collect();
				Self::NewRoundStateUpdates(states)
			}
		}
	}
}

/// Handle a websocket connection and forward notifications
async fn handle_socket(socket: WebSocket, server: RestServer) {
	let (mut sender, mut receiver) = socket.split();

	// Create a new subscription to the notification channel
	let mut notification_rx = server.notification_rx.resubscribe();

	// Spawn a task to forward notifications from the channel to the websocket
	let mut send_task = tokio::spawn(async move {
		while let Ok(notification) = notification_rx.recv().await {
			let notification = SerdeDaemonNotification::from(notification);
			let json = serde_json::to_string(&notification).unwrap();

			// Send the notification as a text message
			if sender.send(Message::Text(json.into())).await.is_err() {
				break;
			}
		}
	});

	// Handle incoming messages from the client (close connection on close message)
	// Pings are handled automatically by axum/tokio-tungstenite
	let mut recv_task = tokio::spawn(async move {
		while let Some(Ok(msg)) = receiver.next().await {
			if matches!(msg, Message::Close(_)) {
				break;
			}
		}
	});

	// Wait for either task to complete
	tokio::select! {
		_ = &mut send_task => {
			recv_task.abort();
		}
		_ = &mut recv_task => {
			send_task.abort();
		}
	}
}

