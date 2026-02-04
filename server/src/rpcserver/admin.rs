use std::str::FromStr;
use std::sync::{atomic, Arc};

use chrono::{Local, TimeZone};
use futures::TryFutureExt;
use tonic_tracing_opentelemetry::middleware::server::OtelGrpcLayer;
use tracing::{error, info, trace, warn};
use server_rpc::{self as rpc, protos};
use server_rpc::TryFromBytes;

use crate::rpcserver::{middleware, StatusContext, ToStatusResult, RPC_RICH_ERRORS};
use crate::Server;

#[async_trait]
impl rpc::server::WalletAdminService for Server {
	#[tracing::instrument(skip(self, _req))]
	async fn wallet_sync(
		&self,
		_req: tonic::Request<protos::Empty>,
	) -> Result<tonic::Response<protos::Empty>, tonic::Status> {

		self.sync_wallets().await.to_status()?;

		Ok(tonic::Response::new(protos::Empty {}))
	}

	#[tracing::instrument(skip(self, _req))]
	async fn wallet_status(
		&self,
		_req: tonic::Request<protos::Empty>,
	) -> Result<tonic::Response<protos::WalletStatusResponse>, tonic::Status> {

		let rounds = async {
			Ok(self.rounds_wallet.lock().await.status())
		};
		let forfeits = async {
			if let Some(ref fw) = self.forfeits {
				Some(fw.wallet_status().await).transpose()
			} else {
				Ok(None)
			}
		};

		let (rounds, forfeits) = tokio::try_join!(rounds, forfeits).to_status()?;

		Ok(tonic::Response::new(protos::WalletStatusResponse {
			rounds: Some(rounds.into()),
			forfeits: forfeits.map(|f| f.into()),
		}))
	}
}

#[async_trait]
impl rpc::server::VtxoAdminService for Server {
	#[tracing::instrument(skip(self, _req))]
	async fn reload_vtxo_ban_list(
		&self,
		_req: tonic::Request<protos::Empty>,
	) -> Result<tonic::Response<protos::Empty>, tonic::Status> {
		self.vtxo_bans.reload().await.to_status()?;
		Ok(tonic::Response::new(protos::Empty {}))
	}
	#[tracing::instrument(skip(self, req))]
	async fn set_vtxo_ban_status(
		&self,
		req: tonic::Request<protos::SetVtxoBanStatusRequest>,
	) -> Result<tonic::Response<protos::Empty>, tonic::Status> {
		let req = req.into_inner();

		// Parse vtxo_ids from bytes
		let vtxo_ids = req.vtxo_ids.iter()
			.map(|v| ark::VtxoId::from_bytes(v))
			.collect::<Result<Vec<_>, _>>()
			.map_err(|e| tonic::Status::invalid_argument(e.to_string()))?;

		// Validate status input
		let status = protos::VtxoBanStatus::try_from(req.status)
			.map_err(|_| tonic::Status::invalid_argument("Invalid status"))?;

		match status {
			protos::VtxoBanStatus::Ban => {
				let expires_at = if let Some(epoch_time) = req.expires_at {
					// Convert epoch time to DateTime
					Local.timestamp_opt(epoch_time as i64, 0)
						.single()
						.unwrap_or_else(|| Local::now() + chrono::Duration::seconds(86400))
				} else {
					// Default to 24 hours from now
					Local::now() + chrono::Duration::seconds(86400)
				};

				self.vtxo_bans.ban(vtxo_ids.clone(), expires_at)
					.map_err(|e| tonic::Status::already_exists(e.to_string())).await?;
			},
			protos::VtxoBanStatus::BanRemoved => {
				self.vtxo_bans.unban(vtxo_ids).await
					.map_err(|e| tonic::Status::invalid_argument(e.to_string()))?;
			},
			protos::VtxoBanStatus::Clean |
			protos::VtxoBanStatus::BanExpired => {
				return Err(tonic::Status::invalid_argument(
					"Cannot set status to CLEAN nor BAN_EXPIRED"
				));
			},
		}

		Ok(tonic::Response::new(protos::Empty {}))
	}

	#[tracing::instrument(skip(self, req))]
	async fn vtxo_ban_list(
		&self,
		req: tonic::Request<protos::VtxoBanListRequest>,
	) -> Result<tonic::Response<protos::VtxoBanListResponse>, tonic::Status> {
		let req = req.into_inner();

		let requested_ids: Option<std::collections::HashSet<ark::VtxoId>> = if req.vtxo_ids.is_empty() {
			None
		} else {
			let ids = req.vtxo_ids.iter()
				.map(|v| ark::VtxoId::from_bytes(v))
				.collect::<Result<Vec<_>, _>>()
				.map_err(|e| tonic::Status::invalid_argument(e.to_string()))?;
			Some(ids.into_iter().collect())
		};

		let no_or_empty_ids = requested_ids.is_none() || requested_ids.as_ref().unwrap().is_empty();
		if no_or_empty_ids {
			if let Some(ref ban) = req.ban {
				if !ban {
					return Err(tonic::Status::invalid_argument("Cannot request clean entries without specifying vtxo_ids"));
				}
			} else {
				return Err(tonic::Status::invalid_argument("Cannot request entries without specifying vtxo_ids"));
			}
		}

		let vtxo_bans = self.vtxo_bans.vtxos().await.into_iter()
			.filter(|(id, _)| {
				// Filter by requested IDs if provided
				if let Some(ref requested) = requested_ids {
					requested.contains(id)
				} else {
					true
				}
			})
			.map(|(_, ban)| ban)
			.collect::<Vec<_>>();
		let vtxo_bans_vtxo_ids = vtxo_bans.iter().map(|vtxo_ban| vtxo_ban.vtxo_id).collect();

		let mut response_list = vtxo_bans.iter().map(|vtxo_ban| {
			protos::VtxoBan {
				vtxo_id: vtxo_ban.vtxo_id.as_ref().to_vec(),
				status: protos::VtxoBanStatus::Ban as i32,
				created_at: Some(vtxo_ban.created_at.timestamp() as u64),
				expires_at: Some(vtxo_ban.expires_at.timestamp() as u64),
				updated_at: Some(vtxo_ban.updated_at.timestamp() as u64),
			}
		}).collect::<Vec<_>>();

		if no_or_empty_ids || (req.ban.is_some() && req.ban.unwrap()) {
			// return ban-only list
			return Ok(tonic::Response::new(protos::VtxoBanListResponse {
				list: response_list,
			}))
		}

		if req.ban.is_some() && !req.ban.unwrap() {
			response_list.clear();
		}

		let missing_ids = requested_ids.unwrap().difference(&vtxo_bans_vtxo_ids).cloned().collect::<Vec<_>>();
		let missing_bans = self.db.get_vtxo_bans_by_ids(missing_ids.as_slice()).await.to_status()?;

		for missing_id in missing_ids {
			if let Some(db_ban) = missing_bans.iter().find(|b| b.vtxo_id == missing_id) {
				// Found in the database, add with its status
				response_list.push(protos::VtxoBan {
					vtxo_id: missing_id.as_ref().to_vec(),
					status: match db_ban.status {
						crate::database::vtxo_bans::VtxoBanStatus::Ban => {
							error!("found banned vtxo_id {} in database, but it should be removed", db_ban.vtxo_id);
							protos::VtxoBanStatus::Ban as i32
						},
						crate::database::vtxo_bans::VtxoBanStatus::Removed => protos::VtxoBanStatus::BanRemoved as i32,
						crate::database::vtxo_bans::VtxoBanStatus::Expired => protos::VtxoBanStatus::BanExpired as i32,
						crate::database::vtxo_bans::VtxoBanStatus::Clean => {
							error!("found clean vtxo_id {} in database, but it should not be possible", db_ban.vtxo_id);
							protos::VtxoBanStatus::Clean as i32
						},
					},
					created_at: Some(db_ban.created_at.timestamp() as u64),
					expires_at: Some(db_ban.expires_at.timestamp() as u64),
					updated_at: Some(db_ban.updated_at.timestamp() as u64),
				});
			} else {
				// Not found in the database, adding as clean
				response_list.push(protos::VtxoBan {
					vtxo_id: missing_id.as_ref().to_vec(),
					status: protos::VtxoBanStatus::Clean as i32,
					created_at: None,
					expires_at: None,
					updated_at: None,
				});
			}
		}

		Ok(tonic::Response::new(protos::VtxoBanListResponse {
			list: response_list,
		}))
	}
}

#[async_trait]
impl rpc::server::RoundAdminService for Server {
	#[tracing::instrument(skip(self, _req))]
	async fn trigger_round(
		&self,
		_req: tonic::Request<protos::Empty>,
	) -> Result<tonic::Response<protos::Empty>, tonic::Status> {

		match self.rounds.round_trigger_tx.try_send(()) {
			Err(tokio::sync::mpsc::error::TrySendError::Closed(())) => {
				panic!("round scheduler closed");
			},
			Err(e) => warn!("Failed to send round trigger: {:?}", e),
			Ok(_) => trace!("round scheduler not closed"),
		}

		Ok(tonic::Response::new(protos::Empty{}))
	}
}

#[async_trait]
impl rpc::server::LightningAdminService for Server {
	#[tracing::instrument(skip(self, req))]
	async fn start_lightning_node(
		&self,
		req: tonic::Request<protos::LightningNodeUri>,
	) -> Result<tonic::Response<protos::Empty>, tonic::Status> {
		let req = req.into_inner();
		let uri = http::Uri::from_str(req.uri.as_str()).unwrap();
		let _ = self.cln.activate(uri);
		Ok(tonic::Response::new(protos::Empty{}))
	}

	#[tracing::instrument(skip(self, req))]
	async fn stop_lightning_node(
		&self,
		req: tonic::Request<protos::LightningNodeUri>,
	) -> Result<tonic::Response<protos::Empty>, tonic::Status> {
		let req = req.into_inner();
		let uri = http::Uri::from_str(req.uri.as_str()).unwrap();
		let _ = self.cln.disable(uri);
		Ok(tonic::Response::new(protos::Empty{}))
	}
}

#[async_trait]
impl rpc::server::SweepAdminService for Server {
	#[tracing::instrument(skip(self, _req))]
	async fn trigger_sweep(
		&self,
		_req: tonic::Request<protos::Empty>,
	) -> Result<tonic::Response<protos::Empty>, tonic::Status> {

		if let Some(ref vs) = self.vtxo_sweeper {
			vs.trigger_sweep().context("VtxoSweeper down")?;
			Ok(tonic::Response::new(protos::Empty{}))
		} else {
			Err(tonic::Status::unavailable("VtxoSweeper disabled"))
		}
	}
}

/// Run the public gRPC endpoint.
pub async fn run_rpc_server(srv: Arc<Server>) -> anyhow::Result<()> {
	RPC_RICH_ERRORS.store(srv.config.rpc_rich_errors, atomic::Ordering::Relaxed);

	let _worker = srv.rtmgr.spawn_critical("AdminRpcServer");

	let addr = srv.config.rpc.admin_address.expect("shouldn't call this method otherwise");
	info!("Starting admin gRPC service on address {}", addr);

	let routes = tonic::service::Routes::default()
		.add_service(rpc::server::WalletAdminServiceServer::from_arc(srv.clone()))
		.add_service(rpc::server::VtxoAdminServiceServer::from_arc(srv.clone()))
		.add_service(rpc::server::RoundAdminServiceServer::from_arc(srv.clone()))
		.add_service(rpc::server::LightningAdminServiceServer::from_arc(srv.clone()))
		.add_service(rpc::server::SweepAdminServiceServer::from_arc(srv.clone()));

	tonic::transport::Server::builder()
		.layer(OtelGrpcLayer::default())
		.layer(middleware::TelemetryMetricsLayer)
		.add_routes(routes)
		.serve_with_shutdown(addr, srv.rtmgr.shutdown_signal()).await?;

	info!("Terminated admin gRPC service on address {}", addr);

	Ok(())
}
