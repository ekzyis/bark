use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use clap::Args;
use hickory_resolver::TokioResolver;
use ipnet::IpNet;
use tokio::sync::RwLock;
use tracing::{trace, warn};

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq, Args)]
pub struct Filters {
	#[arg(long, num_args = 0..)]
	#[serde(default)]
	ip: Vec<String>,
	#[arg(long, num_args = 0..)]
	#[serde(default)]
	dns: Vec<String>,
}

impl Filters {
	pub fn new() -> Filters {
		Filters {
			ip: Vec::new(),
			dns: Vec::new(),
		}
	}

	pub fn init(ip: Vec<String>, dns: Vec<String>) -> Filters {
		Filters { ip, dns }
	}

	pub fn dns(&self) -> &[String] {
		&self.dns
	}

	pub fn ip(&self) -> &[String] {
		&self.ip
	}

	pub fn is_empty(&self) -> bool {
		self.ip.is_empty() && self.dns.is_empty()
	}

	pub async fn allowed(
		&self,
		resolved: &ResolvedDns,
		addr: &SocketAddr,
	) -> bool {
		let ip = addr.ip();
		trace!("Filters check for allowing {:?}", addr);

		for entry in &self.ip {
			if let Ok(net) = entry.parse::<IpNet>() {
				if net.contains(&ip) {
					trace!("Filters check allowed via IP network {:?}", net);
					return true;
				}

				continue;
			}

			if let Ok(single) = entry.parse::<IpAddr>() {
				if single == ip {
					trace!("Filters check allowed via IP {:?}", single);
					return true;
				}
			}
		}

		for host in &self.dns {
			if resolved.contains(host, &ip).await {
				trace!("Filters check allowed via dns {:?}", host);
				return true;
			}
		}

		false
	}
}

/// In-memory cache mapping DNS filter names to their currently-resolved IPs.
///
/// Populated and refreshed by a background task on the server so the auth
/// path (`Filters::allowed`) never blocks on a resolver call. Names that
/// haven't been resolved yet (or whose last resolution failed) map to an
/// empty vec, in which case they fail the allowlist check.
///
/// This exists to keep the auth path off the network. Historically
/// `allowed()` called `TokioResolver::lookup_ip` per request, which meant
/// every integration RPC auth check made an outbound DNS query. That's a
/// latency amplifier and a small side channel (an operator putting a name
/// in a filter causes captaind to hit that name's authoritative NS on
/// every matching auth attempt). Refreshing in the background bounds both.
#[derive(Clone)]
pub struct ResolvedDns {
	inner: Arc<RwLock<HashMap<String, Vec<IpAddr>>>>,
}

impl Default for ResolvedDns {
	fn default() -> Self {
		Self::new()
	}
}

impl ResolvedDns {
	pub fn new() -> Self {
		Self { inner: Arc::new(RwLock::new(HashMap::new())) }
	}

	/// Resolve each name via `resolver` and replace the cache contents.
	/// Names that fail to resolve are stored with an empty IP list so the
	/// allowlist check for them just returns false rather than blocking.
	pub async fn refresh<I>(&self, resolver: &TokioResolver, names: I)
	where
		I: IntoIterator<Item = String>,
	{
		let mut map = HashMap::new();
		for name in names {
			match resolver.lookup_ip(&name).await {
				Ok(lookup) => {
					map.insert(name, lookup.iter().collect());
				}
				Err(e) => {
					warn!("filter DNS resolution failed for {}: {}", name, e);
					map.insert(name, Vec::new());
				}
			}
		}
		*self.inner.write().await = map;
	}

	/// Whether `ip` is currently a resolved address of `name` in the cache.
	/// Returns false for unknown names (never resolved, or last resolution
	/// failed).
	pub async fn contains(&self, name: &str, ip: &IpAddr) -> bool {
		self.inner.read().await.get(name).map_or(false, |ips| ips.contains(ip))
	}
}
