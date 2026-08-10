
use std::net::SocketAddr;
use std::sync::{atomic, Arc};

use tonic_tracing_opentelemetry::middleware::server::OtelGrpcLayer;
use tracing::{error, info};
use server_rpc::protos;

use crate::intman::is_hardcoded_captaind_key;
use crate::rpcserver::{StatusContext, ToStatusResult, DEFAULT_HTTP2_MAX_PENDING_ACCEPT_RESET_STREAMS};
use crate::Server;

/// Resolve the client address used for auth decisions in the intman
/// handlers.
///
/// For the hardcoded captaind keys we ignore any client-supplied
/// `X-Forwarded-For` (which the middleware may have inserted into
/// extensions) and use the raw TCP peer instead. Those keys' V19/V55
/// filters restrict them to loopback; honouring client-supplied XFF here
/// would let a caller who reached this listener without the deployment's
/// XFF-normalising proxy chain forge a loopback address.
///
/// For every other key we keep the pre-existing preference for the
/// extension-inserted address (the middleware's XFF/peer choice), so
/// legitimate proxied auth flows still see the real client IP.
fn caller_address<T>(
	req: &tonic::Request<T>,
	api_key: uuid::Uuid,
) -> Option<SocketAddr> {
	let raw_peer = req.remote_addr();
	if is_hardcoded_captaind_key(api_key) {
		return raw_peer;
	}
	req.extensions().get::<SocketAddr>().cloned().or(raw_peer)
}

#[async_trait]
impl server_rpc::server::IntegrationService for Server {
	#[tracing::instrument(skip(self, req))]
	async fn get_tokens(
		&self,
		req: tonic::Request<protos::intman::TokensRequest>,
	) -> Result<tonic::Response<protos::intman::Tokens>, tonic::Status> {
		// The extension prefers `X-Forwarded-For`, which is client-
		// controlled. Trustworthy here because the integration listener
		// is reachable only via the traefik->envoy chain (traefik strips
		// client XFF, envoy resolves via `xff_num_trusted_hops: 1`) and
		// UFW closes the raw port. See `RemoteAddrService` docs.
		let client_address =
			if let Some(remote_addr) = req.extensions().get::<SocketAddr>().cloned() {
				Some(remote_addr)
			} else if let Some(remote_addr) = req.remote_addr() {
				Some(remote_addr)
			} else {
				None
			};
		let req = req.into_inner();

		let tokens = self.get_integration_tokens(
			client_address, api_key, req.r#type().into(), req.count,
		).await.to_status()?;

		// going to assume we aren't creating expired tokens.
		let tokens_response = protos::intman::Tokens {
			tokens: tokens.into_iter().map(|t| {
				let expires_at = t.expires_at.timestamp() as u64;
				let token_type: protos::intman::TokenType = t.token_type.into();
				let status: protos::intman::TokenStatus = t.status.into();
				protos::intman::TokenInfo {
					token: t.token,
					r#type: token_type.into(),
					status: status.into(),
					since: t.updated_at.timestamp() as u64,
					expires_at,
				}
			}).collect(),
		};

		Ok(tonic::Response::new(tokens_response))
	}

	#[tracing::instrument(skip(self, req))]
	async fn get_token_info(
		&self,
		req: tonic::Request<protos::intman::TokenInfoRequest>,
	) -> Result<tonic::Response<protos::intman::TokenInfo>, tonic::Status> {
		// The extension prefers `X-Forwarded-For`, which is client-
		// controlled. Trustworthy here because the integration listener
		// is reachable only via the traefik->envoy chain (traefik strips
		// client XFF, envoy resolves via `xff_num_trusted_hops: 1`) and
		// UFW closes the raw port. See `RemoteAddrService` docs.
		let client_address =
			if let Some(remote_addr) = req.extensions().get::<SocketAddr>().cloned() {
				Some(remote_addr)
			} else if let Some(remote_addr) = req.remote_addr() {
				Some(remote_addr)
			} else {
				None
			};
		let req = req.into_inner();

		let (_, _, token) = self.get_integration_token(client_address, api_key, req.token.as_str())
			.await.to_status()?;

		let status = if token.is_expired() {
			protos::intman::TokenStatus::Expired
		} else {
			token.status.into()
		};
		let token_type: protos::intman::TokenType = token.token_type.into();
		let expires_at = token.expires_at.timestamp() as u64;

		let token_response = protos::intman::TokenInfo {
			token: token.token,
			r#type: token_type.into(),
			status: status.into(),
			since: token.updated_at.timestamp() as u64,
			expires_at,
		};

		Ok(tonic::Response::new(token_response))
	}

	#[tracing::instrument(skip(self, req))]
	async fn update_token(
		&self,
		req: tonic::Request<protos::intman::UpdateTokenRequest>,
	) -> Result<tonic::Response<protos::intman::TokenInfo>, tonic::Status> {
		// The extension prefers `X-Forwarded-For`, which is client-
		// controlled. Trustworthy here because the integration listener
		// is reachable only via the traefik->envoy chain (traefik strips
		// client XFF, envoy resolves via `xff_num_trusted_hops: 1`) and
		// UFW closes the raw port. See `RemoteAddrService` docs.
		let client_address =
			if let Some(remote_addr) = req.extensions().get::<SocketAddr>().cloned() {
				Some(remote_addr)
			} else if let Some(remote_addr) = req.remote_addr() {
				Some(remote_addr)
			} else {
				None
			};
		let req = req.into_inner();

		let token = self.update_integration_token(
			client_address,
			api_key,
			req.token.as_str(),
			req.status().into(),
		)
			.await.to_status()?;

		let status = if token.is_expired() {
			protos::intman::TokenStatus::Expired
		} else {
			token.status.into()
		};
		let token_type: protos::intman::TokenType = token.token_type.into();
		let expires_at = token.expires_at.timestamp() as u64;

		let token_response = protos::intman::TokenInfo {
			token: token.token,
			r#type: token_type.into(),
			status: status.into(),
			since: token.updated_at.timestamp() as u64,
			expires_at,
		};

		Ok(tonic::Response::new(token_response))
	}
}


/// Run the integration gRPC endpoint.
///
/// `config.rpc.integration_address` must be reachable only through the
/// trusted proxy chain (traefik -> envoy -> captaind). `RemoteAddrLayer`
/// honours `X-Forwarded-For` unconditionally, so the per-key IP
/// filters downstream are meaningful only while traefik normalises XFF
/// (`trustedIPs: []`), envoy resolves it (`xff_num_trusted_hops: 1`),
/// and UFW blocks direct access to the port.
pub async fn run_rpc_server(server: Arc<Server>) -> anyhow::Result<()> {
	crate::rpcserver::RPC_RICH_ERRORS.store(server.config.rpc_rich_errors, atomic::Ordering::Relaxed);

	let _worker = server.rtmgr.spawn_critical("IntegrationRpcServer");

	let addr = server.config.rpc.integration_address.expect("shouldn't call this method otherwise");
	info!("Starting integration gRPC service on address {}", addr);
	let integration_server = server_rpc::server::IntegrationServiceServer::from_arc(server.clone());

	tonic::transport::Server::builder()
		.http2_max_pending_accept_reset_streams(Some(
			server.config.rpc.max_pending_accept_reset_streams
				.unwrap_or(DEFAULT_HTTP2_MAX_PENDING_ACCEPT_RESET_STREAMS)
		))
		.layer(OtelGrpcLayer::default())
		.layer(crate::rpcserver::middleware::TelemetryMetricsLayer)
		.layer(crate::rpcserver::middleware::RemoteAddrLayer)
		.add_service(integration_server)
		.serve_with_shutdown(addr, server.rtmgr.shutdown_signal()).await
		.map_err(|e| {
			error!("Failed to start admin gRPC server on {}: {}", addr, e);

			e
		})?;

	info!("Terminated admin gRPC service on address {}", addr);

	Ok(())
}
