use std::net::SocketAddr;
use std::sync::Arc;

use rpc_proxy::{InterceptRpcRequests, WrappedRpcProxy};
use tokio::task::JoinHandle;

pub mod invalid_sig_proxy;
pub mod rpc_proxy;

use crate::daemon::aspd::{AdminClient, ArkClient, AspUrl};

const PROXY_ADDR: &str = "127.0.0.1";

pub fn run_proxy<S>(wrapper: WrappedRpcProxy<S>) -> JoinHandle<anyhow::Result<()>>
	where S: InterceptRpcRequests + std::marker::Send + 'static
{
	let spec = wrapper.spec().clone();
	tokio::task::spawn(async move {
		let ark_server = wrapper.clone().into_public();
		let ark_jh = tonic::transport::Server::builder()
			.add_service(ark_server)
			.serve(SocketAddr::new(PROXY_ADDR.parse().unwrap(), spec.port_public));

		if let Some(port_admin) = spec.port_admin {
			let admin_server = wrapper.clone().into_admin();
			let admin_jh = tonic::transport::Server::builder()
				.add_service(admin_server)
				.serve(SocketAddr::new(PROXY_ADDR.parse().unwrap(), port_admin));
			let _ = tokio::try_join!(ark_jh, admin_jh)?;
		} else {
			ark_jh.await?;
		}
		Ok::<(), anyhow::Error>(())
	})
}

#[derive(Debug)]
pub struct AspdRpcProxySpec {
	upstream_public: ArkClient,
	port_public: u16,
	upstream_admin: Option<AdminClient>,
	port_admin: Option<u16>,
}

impl AspdRpcProxySpec {
	pub fn new(public: ArkClient, admin: Option<AdminClient>) -> Arc<Self> {
		let public_port = portpicker::pick_unused_port().expect("No ports free");
		let admin_port = admin.clone().and_then(|_| Some(portpicker::pick_unused_port().expect("No ports free")));

		Arc::new(AspdRpcProxySpec {
			upstream_public: public,
			port_public: public_port,
			upstream_admin: admin,
			port_admin: admin_port
		})
	}
}

impl AspUrl for Arc<AspdRpcProxySpec> {
	fn url(&self) -> String { format!("http://{}:{}", PROXY_ADDR, self.port_public) }
}