use std::net::SocketAddr;
use std::sync::{atomic, Arc};
use log::{error, info};
use intman_rpc::intman_protos;

use crate::grpcserver::{RemoteAddrLayer, RpcMethodDetails, ToStatusResult};
use crate::Server;

pub const RPC_SERVICE_INTEGRATION: &'static str = "IntegrationService";

const RPC_SERVICE_INTEGRATION_GET_TOKENS: &'static str = "get_tokens";
const RPC_SERVICE_INTEGRATION_GET_TOKEN_INFO: &'static str = "get_token_info";
const RPC_SERVICE_INTEGRATION_UPDATE_TOKEN: &'static str = "update_token";

pub const RPC_SERVICE_INTEGRATION_METHODS: [&str; 3] = [
	RPC_SERVICE_INTEGRATION_GET_TOKENS,
	RPC_SERVICE_INTEGRATION_GET_TOKEN_INFO,
	RPC_SERVICE_INTEGRATION_UPDATE_TOKEN,
];

#[tonic::async_trait]
impl intman_rpc::intman_server::IntegrationService for Server {
	async fn get_tokens(
		&self,
		req: tonic::Request<intman_protos::TokensRequest>,
	) -> Result<tonic::Response<intman_protos::Tokens>, tonic::Status> {
		let _ = RpcMethodDetails::grpc_intman(RPC_SERVICE_INTEGRATION_GET_TOKENS);
		let client_address =
			if let Some(remote_addr) = req.extensions().get::<SocketAddr>().cloned() {
				Some(remote_addr)
			} else if let Some(remote_addr) = req.remote_addr() {
				Some(remote_addr)
			} else {
				None
			};
		let req = req.into_inner();
		let api_key = uuid::Uuid::try_from(req.api_key.clone()).expect("Invalid API key");

		let tokens = self.get_integration_tokens(
			client_address, api_key, req.r#type().into(), req.count,
		).await.to_status()?;

		// going to assume we aren't creating expired tokens.
		let tokens_response = intman_protos::Tokens {
			tokens: tokens.into_iter().map(|t| {
				let expires_at = t.expires_at.map(|s| s.timestamp() as u64);
				intman_protos::TokenInfo {
					token: t.token,
					r#type: i32::from(t.token_type),
					status: i32::from(t.status),
					since: t.updated_at.timestamp() as u64,
					expires_at,
					expires_after_round: t.expires_after_round,
				}
			}).collect(),
		};

		Ok(tonic::Response::new(tokens_response))
	}

	async fn get_token_info(
		&self,
		req: tonic::Request<intman_protos::TokenInfoRequest>,
	) -> Result<tonic::Response<intman_protos::TokenInfo>, tonic::Status> {
		let _ = RpcMethodDetails::grpc_intman(RPC_SERVICE_INTEGRATION_GET_TOKEN_INFO);
		let client_address =
			if let Some(remote_addr) = req.extensions().get::<SocketAddr>().cloned() {
				Some(remote_addr)
			} else if let Some(remote_addr) = req.remote_addr() {
				Some(remote_addr)
			} else {
				None
			};
		let req = req.into_inner();
		let api_key = uuid::Uuid::try_from(req.api_key).unwrap();

		let (_, _, token) = self.get_integration_token(client_address, api_key, req.token).await.to_status()?;

		let round_lifecycle_id = self.db.get_last_round_lifecycle_id().await.unwrap();

		let status = if token.got_expired(round_lifecycle_id) {
			intman_protos::TokenStatus::Expired as i32
		} else {
			i32::from(token.status)
		};
		let expires_at = token.expires_at.map(|s| s.timestamp() as u64);

		let token_response = intman_protos::TokenInfo {
			token: token.token,
			r#type: i32::from(token.token_type),
			status,
			since: token.updated_at.timestamp() as u64,
			expires_at,
			expires_after_round: token.expires_after_round,
		};

		Ok(tonic::Response::new(token_response))
	}

	async fn update_token(
		&self,
		req: tonic::Request<intman_protos::UpdateTokenRequest>,
	) -> Result<tonic::Response<intman_protos::TokenInfo>, tonic::Status> {
		let _ = RpcMethodDetails::grpc_intman(RPC_SERVICE_INTEGRATION_UPDATE_TOKEN);
		let client_address =
			if let Some(remote_addr) = req.extensions().get::<SocketAddr>().cloned() {
				Some(remote_addr)
			} else if let Some(remote_addr) = req.remote_addr() {
				Some(remote_addr)
			} else {
				None
			};
		let req = req.into_inner();
		let api_key = uuid::Uuid::try_from(req.api_key.clone()).unwrap();

		let token = self.update_integration_token(
			client_address,
			api_key,
			req.token.clone(),
			req.status().into(),
		)
			.await.to_status()?;

		let round_lifecycle_id = self.db.get_last_round_lifecycle_id().await.to_status()?;

		let status = if token.got_expired(round_lifecycle_id) {
			intman_protos::TokenStatus::Expired as i32
		} else {
			i32::from(token.status)
		};
		let expires_at = token.expires_at.map(|s| s.timestamp() as u64);

		let token_response = intman_protos::TokenInfo {
			token: token.token,
			r#type: i32::from(token.token_type),
			status,
			since: token.updated_at.timestamp() as u64,
			expires_at,
			expires_after_round: token.expires_after_round,
		};

		Ok(tonic::Response::new(token_response))
	}
}


/// Run the public gRPC endpoint.
pub async fn run_integration_rpc_server(server: Arc<Server>) -> anyhow::Result<()> {
	crate::grpcserver::RPC_RICH_ERRORS.store(server.config.rpc_rich_errors, atomic::Ordering::Relaxed);

	let _worker = server.rtmgr.spawn_critical("IntegrationRpcServer");

	let addr = server.config.rpc.integration_address.expect("shouldn't call this method otherwise");
	info!("Starting integration gRPC service on address {}", addr);
	let integration_server = intman_rpc::intman_server::IntegrationServiceServer::from_arc(server.clone());

	if server.config.otel_collector_endpoint.is_some() {
		tonic::transport::Server::builder()
			.layer(crate::grpcserver::TelemetryMetricsLayer)
			.layer(RemoteAddrLayer)
			.add_service(integration_server)
			.serve_with_shutdown(addr, server.rtmgr.shutdown_signal()).await
			.map_err(|e| {
				error!("Failed to start admin gRPC server on {}: {}", addr, e);

				e
			})?;
	} else {
		tonic::transport::Server::builder()
			.layer(RemoteAddrLayer)
			.add_service(integration_server)
			.serve_with_shutdown(addr, server.rtmgr.shutdown_signal()).await
			.map_err(|e| {
				error!("Failed to start admin gRPC server on {}: {}", addr, e);

				e
			})?;
	};

	info!("Terminated admin gRPC service on address {}", addr);

	Ok(())
}
