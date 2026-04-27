use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use ark::{ProtocolEncoding, SECP};
use bark::BarkNetwork;
use bark_cosignerd::daemon::COSIGNER_KEY_PATH;
use bip39::Mnemonic;
use bitcoin::{secp256k1, Amount};
use bitcoin::Network;
use bitcoin::bip32::{DerivationPath, Xpriv};
use bitcoin::secp256k1::PublicKey;
use server::wallet::MNEMONIC_FILE;
use tokio::fs;

use crate::context::ToArkUrl;
use crate::daemon::cosignerd::{Cosignerd, COSIGNERD_MNEMONIC_FILE};
use crate::daemon::watchmand::Watchmand;
use crate::{Bark, Barkd, Bitcoind, Captaind, Lightningd, LightningdConfig};
use crate::daemon::barkd::BarkdChainSource;
use crate::util::FutureExt;
use super::TestContext;

pub struct CaptaindBuilder<'a> {
	ctx: &'a TestContext,
	name: String,
	bitcoind: Option<Arc<Bitcoind>>,
	fund_amount: Option<Amount>,
	lightningd: Option<&'a Lightningd>,
	mod_cfg: Option<Box<dyn FnOnce(&mut server::Config)>>,
}

impl<'a> CaptaindBuilder<'a> {
	pub(super) fn new(ctx: &'a TestContext, name: impl AsRef<str>) -> Self {
		CaptaindBuilder {
			ctx,
			name: name.as_ref().to_string(),
			bitcoind: None,
			fund_amount: None,
			lightningd: None,
			mod_cfg: None,
		}
	}

	pub fn bitcoind(mut self, bitcoind: Arc<Bitcoind>) -> Self {
		self.bitcoind = Some(bitcoind);
		self
	}

	pub fn funded(mut self, amount: Amount) -> Self {
		self.fund_amount = Some(amount);
		self
	}

	pub fn lightningd(mut self, ln: &'a Lightningd) -> Self {
		self.lightningd = Some(ln);
		self
	}

	pub fn cfg(mut self, f: impl FnOnce(&mut server::Config) + 'static) -> Self {
		self.mod_cfg = Some(Box::new(f));
		self
	}

	/// Create the server but do not register it as the main server for the test
	pub async fn create_unregistered(self) -> Captaind {
		let bitcoind = match self.bitcoind {
			Some(bitcoind) => bitcoind,
			None => Arc::new(self.ctx.new_bitcoind(format!("{}_bitcoind", self.name)).await),
		};

		let mut cfg = self.ctx.captaind_default_cfg(
			&self.name, &bitcoind, self.lightningd,
		).await;
		if let Some(mod_cfg) = self.mod_cfg {
			mod_cfg(&mut cfg);
		}

		let mut ret = Captaind::new(&self.name, bitcoind, cfg);
		ret.start().await.unwrap();

		if let Some(amount) = self.fund_amount {
			self.ctx.fund_captaind(&ret, amount).await;
		}

		ret
	}

	/// Create the server and register it as the main server for the test
	pub async fn create(self) -> Arc<Captaind> {
		let ctx = self.ctx;
		let ret = Arc::new(self.create_unregistered().await);
		ctx.register_test_captaind(ret.clone());
		ret
	}
}

pub struct WatchmandBuilder<'a> {
	ctx: &'a TestContext,
	name: String,
	bitcoind: Option<Arc<Bitcoind>>,
	mod_cfg: Option<Box<dyn FnOnce(&mut server::config::watchmand::Config)>>,
}

impl<'a> WatchmandBuilder<'a> {
	pub(super) fn new(ctx: &'a TestContext, name: impl AsRef<str>) -> Self {
		WatchmandBuilder {
			ctx,
			name: name.as_ref().to_string(),
			bitcoind: None,
			mod_cfg: None,
		}
	}

	pub fn bitcoind(mut self, bitcoind: Arc<Bitcoind>) -> Self {
		self.bitcoind = Some(bitcoind);
		self
	}

	pub fn cfg(mut self, f: impl FnOnce(&mut server::config::watchmand::Config) + 'static) -> Self {
		self.mod_cfg = Some(Box::new(f));
		self
	}

	pub async fn create(self, srv: &Captaind) -> Watchmand {
		let bitcoind = match self.bitcoind {
			Some(bitcoind) => bitcoind,
			None => Arc::new(self.ctx.new_bitcoind(format!("{}_bitcoind", self.name)).await),
		};

		let mut cfg = self.ctx.watchmand_default_cfg(
			&self.name, &bitcoind, srv,
		).await;
		if let Some(mod_cfg) = self.mod_cfg {
			mod_cfg(&mut cfg);
		}

		// we need to create the datadir and copy the server mnemonic
		fs::create_dir_all(&cfg.data_dir).await.expect("failed to create watchmand datadir");
		fs::copy(
			srv.config().data_dir.join(MNEMONIC_FILE),
			cfg.data_dir.join(MNEMONIC_FILE),
		).await.expect("failed to copy mnemonic file for watchmand");

		let mut ret = Watchmand::new(&self.name, bitcoind, cfg);
		ret.start().await.unwrap();

		ret
	}
}

// ── BarkdBuilder ────────────────────────────────────────────────────

pub struct BarkdBuilder<'a> {
	ctx: &'a TestContext,
	name: String,
	srv: &'a Captaind,
	mod_cfg: Option<Box<dyn FnOnce(&mut bark::Config)>>,
	fund_amount: Option<Amount>,
}

impl<'a> BarkdBuilder<'a> {
	pub(super) fn new(
		ctx: &'a TestContext,
		name: impl AsRef<str>,
		srv: &'a Captaind,
	) -> Self {
		BarkdBuilder {
			ctx,
			name: name.as_ref().to_string(),
			srv,
			mod_cfg: None,
			fund_amount: None,
		}
	}

	pub fn cfg(mut self, f: impl FnOnce(&mut bark::Config) + 'static) -> Self {
		self.mod_cfg = Some(Box::new(f));
		self
	}

	/// Fund the daemon's onchain wallet with `amount` after the wallet has
	/// been created.
	pub fn funded(mut self, amount: Amount) -> Self {
		self.fund_amount = Some(amount);
		self
	}

	pub async fn create(self) -> Barkd {
		let (chain_source, bitcoind) = if let Some(electrs) = &self.ctx.electrs {
			(BarkdChainSource::Esplora(electrs.rest_url()), None)
		} else {
			let bd = self.ctx.new_bitcoind(format!("{}_bitcoind", self.name)).await;
			let chain_source = BarkdChainSource::Bitcoind {
				url: bd.rpc_url(),
				cookie: bd.rpc_cookie(),
			};
			(chain_source, Some(bd))
		};

		let datadir = self.ctx.datadir.join(&self.name);

		let mut cfg = self.ctx.bark_default_cfg(self.srv, bitcoind.as_ref().map(|b| b as &Bitcoind));
		if let Some(mod_cfg) = self.mod_cfg {
			mod_cfg(&mut cfg);
		}
		std::fs::create_dir_all(&datadir).unwrap();
		let config_toml = toml::to_string(&cfg).unwrap();
		std::fs::write(datadir.join("config.toml"), config_toml).unwrap();

		let mut daemon = Barkd::new(
			&self.name, datadir, self.srv.ark_url(), chain_source, bitcoind,
		);
		daemon.start().await.expect("failed to start barkd");
		daemon.create_wallet().await.expect("failed to create barkd wallet");
		if let Some(amount) = self.fund_amount {
			self.ctx.fund_barkd(&daemon, amount).await;
		}
		daemon
	}
}

// ── BarkBuilder ─────────────────────────────────────────────────────

pub struct BarkBuilder<'a> {
	ctx: &'a TestContext,
	name: String,
	srv: &'a dyn super::ToArkUrl,
	own_bitcoind: bool,
	fund_amount: Option<Amount>,
	server_address: Option<String>,
	chain_address: Option<String>,
	socks5_proxy: Option<String>,
	mod_cfg: Option<Box<dyn FnOnce(&mut bark::Config)>>,
}

impl<'a> BarkBuilder<'a> {
	pub(super) fn new(ctx: &'a TestContext, name: impl AsRef<str>, srv: &'a dyn super::ToArkUrl) -> Self {
		BarkBuilder {
			ctx,
			name: name.as_ref().to_string(),
			srv,
			own_bitcoind: false,
			fund_amount: None,
			server_address: None,
			chain_address: None,
			socks5_proxy: None,
			mod_cfg: None,
		}
	}

	pub fn own_bitcoind(mut self) -> Self {
		self.own_bitcoind = true;
		self
	}

	pub fn funded(mut self, amount: Amount) -> Self {
		self.fund_amount = Some(amount);
		self
	}

	/// Override the Ark server address (e.g. with a .onion address).
	pub fn server_address(mut self, addr: impl Into<String>) -> Self {
		self.server_address = Some(addr.into());
		self
	}

	/// Override the chain source address (esplora or bitcoind, whichever
	/// the test context uses) with e.g. a .onion address.
	pub fn chain_address(mut self, addr: impl Into<String>) -> Self {
		self.chain_address = Some(addr.into());
		self
	}

	/// Route non-local traffic through a SOCKS5 proxy.
	pub fn socks5_proxy(mut self, proxy: impl Into<String>) -> Self {
		self.socks5_proxy = Some(proxy.into());
		self
	}

	pub fn cfg(mut self, f: impl FnOnce(&mut bark::Config) + 'static) -> Self {
		self.mod_cfg = Some(Box::new(f));
		self
	}

	pub async fn create(self) -> Bark {
		self.try_create().await.unwrap()
	}

	pub async fn try_create(self) -> anyhow::Result<Bark> {
		let bitcoind = if self.ctx.electrs.is_some() {
			None
		} else if self.own_bitcoind {
			Some(Arc::new(self.ctx.new_bitcoind(format!("{}_bitcoind", self.name)).await))
		} else {
			Some(self.ctx.bitcoind_arc())
		};

		let mut cfg = self.ctx.bark_default_cfg(self.srv, bitcoind.as_deref());

		if let Some(addr) = self.server_address {
			cfg.server_address = addr;
		}
		if let Some(addr) = self.chain_address {
			if cfg.esplora_address.is_some() {
				cfg.esplora_address = Some(addr);
			} else {
				cfg.bitcoind_address = Some(addr);
			}
		}
		cfg.socks5_proxy = self.socks5_proxy;

		if let Some(mod_cfg) = self.mod_cfg {
			mod_cfg(&mut cfg);
		}

		let datadir = self.ctx.datadir.join(&self.name);
		let bark = Bark::try_new(&self.name, datadir, BarkNetwork::Regtest, cfg, bitcoind).await?;

		if let Some(amount) = self.fund_amount {
			self.ctx.fund_bark(&bark, amount).await;
		}

		Ok(bark)
	}
}

// ── LightningdBuilder ───────────────────────────────────────────────

pub struct LightningdBuilder<'a> {
	ctx: &'a TestContext,
	name: String,
	own_bitcoind: bool,
}

impl<'a> LightningdBuilder<'a> {
	pub(super) fn new(ctx: &'a TestContext, name: impl AsRef<str>) -> Self {
		LightningdBuilder {
			ctx,
			name: name.as_ref().to_string(),
			own_bitcoind: false,
		}
	}

	pub fn own_bitcoind(mut self) -> Self {
		self.own_bitcoind = true;
		self
	}

	pub async fn create(self) -> Lightningd {
		let bitcoind = if self.own_bitcoind {
			Arc::new(self.ctx.new_bitcoind(format!("{}_bitcoind", self.name)).await)
		} else {
			self.ctx.bitcoind_arc()
		};

		// Generate a block with a fresh timestamp so bitcoind exits
		// initialblockdownload mode. Without this, CLN reports
		// "Bitcoind is not up-to-date with network." indefinitely
		// when started from a stale snapshot.
		bitcoind.generate(1).await;

		let cfg = LightningdConfig {
			network: String::from("regtest"),
			bitcoin_dir: bitcoind.datadir(),
			bitcoin_rpcport: bitcoind.rpc_port(),
			lightning_dir: self.ctx.datadir.join(&self.name),
		};

		let mut ret = Lightningd::new(&self.name, bitcoind, cfg);
		ret.start().await.unwrap();

		// wait for grpc to be available
		async {
			loop {
				if ret.try_grpc_client().await.is_ok() {
					break;
				} else {
					tokio::time::sleep(Duration::from_millis(200)).await;
				}
			}
		}.wait_millis(5000).await;

		ret
	}
}

// ── CosignerdBuilder ────────────────────────────────────────────────

pub struct CosignerdBuilder<'a> {
	ctx: &'a TestContext,
	name: String,
	mnemonic: Mnemonic,
	pubkey: PublicKey,
	health_check_interval_secs: u64,
}

impl<'a> CosignerdBuilder<'a> {
	pub(super) fn new(ctx: &'a TestContext, name: impl AsRef<str>) -> Self {
		// Generate a random mnemonic and derive the cosigner pubkey so the
		// caller can add it to captaind's whitelist before starting either
		// daemon.
		let entropy = secp256k1::rand::random::<[u8; 32]>();
		let mnemonic = Mnemonic::from_entropy(&entropy).expect("valid entropy");

		let seed = mnemonic.to_seed("");
		let master = Xpriv::new_master(Network::Regtest, &seed).expect("master key");
		let path = DerivationPath::from_str(COSIGNER_KEY_PATH).expect("hd path");
		let xpriv = master.derive_priv(&*SECP, &path).expect("derive");
		let pubkey = xpriv.private_key.public_key(&*SECP);

		CosignerdBuilder {
			ctx,
			mnemonic,
			pubkey,
			name: name.as_ref().to_string(),
			health_check_interval_secs: 5,
		}
	}

	/// The cosigner's master pubkey (hex). Available before `create` so the caller can add it to
	/// captaind's `cosigner_whitelist`.
	pub fn pubkey_hex(&self) -> String {
		self.pubkey.serialize_hex()
	}

	pub fn health_check_interval_secs(mut self, secs: u64) -> Self {
		self.health_check_interval_secs = secs;
		self
	}

	pub async fn create(self, srv: &dyn ToArkUrl) -> Cosignerd {
		self.try_create(srv).await.unwrap()
	}

	pub async fn try_create(self, srv: &dyn ToArkUrl) -> anyhow::Result<Cosignerd> {
		let datadir = self.ctx.datadir.join(&self.name);
		let mnemonic_file = datadir.join(COSIGNERD_MNEMONIC_FILE);

		let cfg = bark_cosignerd::Config {
			server_url: srv.ark_url(),
			network: Network::Regtest,
			mnemonic_file,
			health_check_interval_secs: self.health_check_interval_secs,
		};

		let mut ret = Cosignerd::new(&self.name, cfg, self.mnemonic.to_string(), self.pubkey);
		ret.start().await?;
		Ok(ret)
	}
}
