
pub(crate) mod pay;

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;
use anyhow::Context;
use bitcoin::secp256k1::PublicKey;
use chrono::{DateTime, Utc};
use tonic::transport::Channel;

use cln_rpc::node_client::NodeClient;

use crate::{database, App, Config};
use crate::cln::pay::payment_integration;
use crate::config::Lightningd;

#[derive(Debug, Clone, Hash, Eq, PartialEq)]
pub enum LightningNodeState {
	Bootstrapping(DateTime<Utc>),
	Online(DateTime<Utc>),
	Offline(DateTime<Utc>),
	Invalid(DateTime<Utc>, String),
	Failure(DateTime<Utc>, String),
}

#[derive(Debug, Clone, Copy)]
enum LightningNodeEvent {
	Booting,
	Booted,
	Crashed,
	NonRecoverableError,
}

impl LightningNodeState {
	fn next(self, event: LightningNodeEvent, note: Option<String>) -> LightningNodeState {
		match (self, event) {
			(LightningNodeState::Bootstrapping(_), LightningNodeEvent::Booted) => {
				LightningNodeState::Online(Utc::now())
			},
			(LightningNodeState::Offline(_), LightningNodeEvent::Booting) => {
				LightningNodeState::Bootstrapping(Utc::now())
			}
			(LightningNodeState::Bootstrapping(_), LightningNodeEvent::Crashed) |
			(LightningNodeState::Online(_), LightningNodeEvent::Crashed) => {
				LightningNodeState::Offline(Utc::now())
			}
			(LightningNodeState::Bootstrapping(_), LightningNodeEvent::NonRecoverableError) |
			(LightningNodeState::Online(_), LightningNodeEvent::NonRecoverableError) |
			(LightningNodeState::Offline(_), LightningNodeEvent::NonRecoverableError) => {
				LightningNodeState::Invalid(Utc::now(), note.unwrap_or_else(|| "Non Recoverable Error".to_string()))
			}
			(s, e) => {
				LightningNodeState::Failure(
					Utc::now(),
					format!("Wrong lightning node state, event combination: {:#?} {:#?}",
							s, e).to_string(),
				)
			}
		}
	}
}

type ClnGrpcClient = NodeClient<Channel>;

#[derive(Clone)]
pub struct ClnInstance {
	pub id: i64,
	pub public_key: PublicKey,
	// Lowest number has the highest priority.
	pub priority: u8,
	pub state: LightningNodeState,
	pub client: Option<ClnGrpcClient>,
}

pub struct ClnApp {
	db: database::Db,
	network: bitcoin::Network,
	configs: HashMap<tonic::transport::Uri, Lightningd>,
	ids: HashMap<tonic::transport::Uri, i64>,
	instances: HashMap<i64, ClnInstance>,
}

impl ClnApp {
	pub fn new(db: database::Db, config: Config) -> ClnApp {
		ClnApp {
			db,
			network: config.network,
			configs: config.cln_array.iter().map(|c| (c.uri.clone(), c.clone())).collect(),
			ids: HashMap::new(),
			instances: HashMap::new(),
		}
	}

	pub async fn connect(
		&mut self,
		uri: tonic::transport::Uri,
	) -> anyhow::Result<()> {
		let mut client = match self.get_or_create_node_client(uri.clone()).await
			.context("Failed to connect to lightningd over grpc") {
			Ok(client) => client,
			Err(e) => {
				error!("Failed to connect to lightningd at {}: {}", uri, e);
				self.node_down(uri.clone(), LightningNodeEvent::Crashed,
					"gRPC: client".to_string(),
				);

				return Err(e);
			}
		};

		let info = match client.getinfo(cln_rpc::GetinfoRequest {}).await {
			Ok(info) => info,
			Err(e) => {
				error!("Failed to fetch info from lightningd at {}: {}", uri, e);
				self.node_down(uri.clone(), LightningNodeEvent::Crashed,
					"gRPC: get info".to_string(),
				);

				bail!("Lightningd node could not fetch info")
			}
		};

		let info = info.into_inner();

		let network = match bitcoin::Network::from_str(info.network.as_str()) {
			Ok(n) => n,
			Err(e) => {
				error!("Invalid network string from lightningd at {}: {} => permanently ignored",
					uri, e
				);
				self.node_down(uri.clone(), LightningNodeEvent::NonRecoverableError,
					"gRPC: network invalid".to_string(),
				);

				bail!("Lightningd node's network is invalid");
			}
		};

		if network != self.network {
			error!("CLN (with uri {}) is on network {} instead of {} => permanently ignored",
				uri, network, self.network,
			);
			self.node_down(uri.clone(), LightningNodeEvent::NonRecoverableError,
				"gRPC: network mismatch".to_string(),
			);

			bail!("Lightningd node's network doesn't match configuration")
		}

		let public_key = match PublicKey::from_slice(&info.id.to_vec()) {
			Ok(pk) => pk,
			Err(e) => {
				error!("Invalid public key from lightningd at {}: {} => permanently ignored",
					uri, e,
				);
				self.node_down(uri.clone(), LightningNodeEvent::NonRecoverableError,
					"gRPC: invalid public key".to_string(),
				);

				bail!("Lightningd node's public key is invalid")
			}
		};

		let (lightning_node_id, _) = self.db.store_lightning_node(public_key).await?;
		self.node_event_booting(uri, lightning_node_id, public_key, client);

		Ok(())
	}

	pub fn get_highest_priority(&self) -> Option<ClnInstance> {
		let highest_priority_id = self
			.instances
			.iter()
			.filter_map(|(id, cln_instance)| {
				if let LightningNodeState::Online(_) = cln_instance.state {
					Some((id, cln_instance.priority))
				} else {
					None
				}
			})
			.min_by_key(|&(_, priority)| priority)
			.map(|(id, _)| id.clone());
		if let Some(highest_priority_id) = highest_priority_id {
			self.instances.get(&highest_priority_id).cloned()
		} else {
			None
		}
	}

	pub fn get_details(&self, lightning_node_uri: tonic::transport::Uri) -> Option<ClnInstance> {
		let lightning_node_id = self.ids.get(&lightning_node_uri);
		if let Some(lightning_node_id) = lightning_node_id {
			self.instances.get(lightning_node_id).cloned()
		} else {
			None
		}
	}

	fn node_event_booting(
		&mut self,
		lightning_node_uri: tonic::transport::Uri,
		lightning_node_id: i64,
		public_key: PublicKey,
		client: ClnGrpcClient,
	) {
		info!("Marking lightning node with uri {}: {:#?}.",
			lightning_node_uri, LightningNodeEvent::Booting,
		);

		let config = self.configs.get(&lightning_node_uri);
		self.ids.insert(lightning_node_uri.clone(), lightning_node_id);
		self.instances.insert(lightning_node_id, ClnInstance {
			id: lightning_node_id,
			public_key,
			priority: config.unwrap().priority,
			state: LightningNodeState::Bootstrapping(Utc::now()),
			client: Some(client),
		});
	}

	fn node_event_booted(&mut self, lightning_node_uri: tonic::transport::Uri) {
		error!("Marking lightning node with uri {}: {:#?}.",
			lightning_node_uri, LightningNodeEvent::Booted,
		);

		let lightning_node_id = *self.ids.get(&lightning_node_uri)
			.expect("Lightning node cannot transition to online for anything other then bootstrapping");

		let cln_instance = self.instances.get(&lightning_node_id.clone())
			.expect("Lightning node instance must exist for known ID");

		let mut state = cln_instance.state.clone();
		state = state.next(LightningNodeEvent::Booted, None);
		if let LightningNodeState::Online(bootstrapping_since) = state {
			trace!("Marking lightning node {} as online, it was bootstrapping since {}",
				lightning_node_id, bootstrapping_since,
			);
		} else {
			panic!("Lightning node cannot transition to online for anything other then bootstrapping");
		}

		self.instances.insert(lightning_node_id, ClnInstance {
			id: lightning_node_id,
			public_key: cln_instance.public_key,
			priority: cln_instance.priority,
			state,
			client: cln_instance.client.clone(),
		});
	}

	/// Only use this for Offline and Invalid otherwise it will panic.
	fn node_down(
		&mut self,
		lightning_node_uri: tonic::transport::Uri,
		event: LightningNodeEvent,
		note: String,
	) {
		let lightning_node_id = self.ids.remove(&lightning_node_uri);
		if let Some(lightning_node_id) = lightning_node_id {
			let cln_instance = self.instances.remove(&lightning_node_id);
			if let Some(cln_instance) = cln_instance {
				let mut state = cln_instance.state.clone();
				state = state.next(event, Some(note.to_string()));

				self.instances.insert(lightning_node_id, ClnInstance {
					id: lightning_node_id,
					public_key: cln_instance.public_key,
					priority: cln_instance.priority,
					state,
					client: None,
				});
			}
		}

		error!("Marking lightning node with uri {}: {:#?} ({}).", lightning_node_uri, event, note);
	}

	pub async fn get_or_create_node_client(
		&self,
		uri: tonic::transport::Uri,
	) -> anyhow::Result<NodeClient<Channel>> {
		let lightning_node_id = self.ids.get(&uri);
		if let Some(lightning_node_id) = lightning_node_id {
			let cln_instance = self.instances.get(lightning_node_id);
			if let Some(cln_instance) = cln_instance {
				if let Some(cln_client) = cln_instance.client.clone() {
					return Ok(cln_client.clone());
				}
			}
		}

		let config = self.configs.get(&uri);
		if let Some(config) = config {
			// Build new client
			let new_client = Lightningd::build_grpc_client(
				config.uri.clone(),
				config.server_cert_path.clone(),
				config.client_cert_path.clone(),
				config.client_key_path.clone(),
			).await?;

			return Ok(new_client);
		}

		bail!("Lightning node client not found")
	}
}

pub async fn run_cln_integration(
	app: Arc<App>,
	lightning_node_uri: tonic::transport::Uri,
) -> anyhow::Result<()> {
	let name = format!("run_cln_integration_{}", lightning_node_uri);
	let _worker = app.rtmgr.spawn(name);

	let mut retry_interval = tokio::time::interval(app.config.cln_check_interval);
	// Initially there will be nothing yet, so initiating an attempt to connect.
	trace!("Lightning node with uri {}: Constructing the details.", lightning_node_uri);
	let registration_result = {
		info!("Attempting to connect to lightningd for uri {}", lightning_node_uri);
		let mut cln_app = app.cln.write().await;
		cln_app.connect(lightning_node_uri.clone()).await
	};
	if let Err(e) = registration_result {
		error!("Failed to check lightning node with uri {}: {}", lightning_node_uri, e);
	}

	loop {
		tokio::select! {
			_ = app.rtmgr.shutdown_signal() => {
				info!("Run CLN integration received shutdown signal. Exiting.");
				break;
			}
			_ = retry_interval.tick() => {}
		}

		let lightning_node_uri = lightning_node_uri.clone();
		let cln_instance = {
			trace!("Lightning node with uri {}: Obtaining the details.", lightning_node_uri);
			let cln_app = app.cln.read().await;
			cln_app.get_details(lightning_node_uri.clone())
		};
		if cln_instance.is_none() {
			bail!("Lightning node with uri {}: Is invalid.", lightning_node_uri);
		}
		
		let cln_instance = cln_instance.unwrap();
		let state = cln_instance.clone().state;

		match state {
			LightningNodeState::Bootstrapping(_since) => {
				if  cln_instance.client.is_none() {
					bail!("Lightning node with uri {} has no client", lightning_node_uri);
				}
			}
			LightningNodeState::Online(_since) => {
				bail!("Lightning node process is already online");
			}
			LightningNodeState::Offline(_since) => {
				let registration_result = {
					info!("Attempting to connect to lightningd for uri {}", lightning_node_uri);
					let mut cln_app = app.cln.write().await;
					cln_app.connect(lightning_node_uri.clone()).await
				};
				if let Err(e) = registration_result {
					error!("Failed to check lightning node with uri {}: {}", lightning_node_uri, e);

					continue;
				}
			}
			LightningNodeState::Invalid(_since, _error_msg) => {
				bail!("Lightning node is not valid");
			}
			LightningNodeState::Failure(_since, _error_msg) => {
				bail!("Lightning node transitioned into a failure state");
			}
		}

		{
			info!("Booting payment integration so marking CLN node online for uri {}.",
				lightning_node_uri,
			);
			let mut cln_app = app.cln.write().await;
			cln_app.node_event_booted(lightning_node_uri.clone());
		}

		let mut error_msg = "".to_string();
		let pir = payment_integration(app.clone(), &lightning_node_uri, cln_instance).await;
		if pir.is_err() {
			error_msg = pir.err().unwrap().to_string();
			error!("Payment integration failed: {:#?}", error_msg);
		}

		{
			info!("Payment integration ended so marking CLN node offline for uri {}",
				lightning_node_uri,
			);
			let mut cln_app = app.cln.write().await;
			cln_app.node_down(lightning_node_uri, LightningNodeEvent::Crashed, error_msg);
		}
	}

	Ok(())
}
