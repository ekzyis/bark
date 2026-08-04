//! Boot (or re-boot) of the embedded channel node.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context};
use bitcoin::bip32;
use bitcoin::secp256k1::rand;
use bitcoin::Network;

use lightning::chain::chaininterface::{ConfirmationTarget, FeeEstimator as LdkFeeEstimatorTrait};
use lightning::chain::BestBlock;
use lightning::ln::channelmanager::ChainParameters;
use lightning::sign::KeysManager;
use lightning::util::logger::{Logger, Record};

use bark_channels::node::{Handles, NodeLogger, Seams};
use bitcoin_ext::BlockRef;

use crate::database::Db;
use crate::fee_estimator::FeeEstimator;
use crate::system::RuntimeManager;
use crate::channels::broadcaster::CaptureBroadcaster;
use crate::channels::db_executor::DbExecutor;
use crate::channels::persist::MonitorPersister;
use crate::SECP;

/// The BIP32 child index the channel node's `KeysManager` seed derives at.
///
/// Number picked as hash of "channels" string, matching the wallet child
/// index convention; see the unit test.
pub const BIP32_IDX_CHANNELS: bip32::ChildNumber =
	bip32::ChildNumber::Hardened { index: 1480909095 };

/// Forwards LDK's log records into the server's tracing subscriber.
struct TracingLogger;

impl Logger for TracingLogger {
	fn log(&self, record: Record) {
		use lightning::util::logger::Level;
		let module = record.module_path;
		let line = record.line;
		let args = record.args;
		match record.level {
			Level::Gossip | Level::Trace => {
				tracing::trace!(target: "ldk", "[{}:{}] {}", module, line, args)
			},
			Level::Debug => tracing::debug!(target: "ldk", "[{}:{}] {}", module, line, args),
			Level::Info => tracing::info!(target: "ldk", "[{}:{}] {}", module, line, args),
			Level::Warn => tracing::warn!(target: "ldk", "[{}:{}] {}", module, line, args),
			Level::Error => tracing::error!(target: "ldk", "[{}:{}] {}", module, line, args),
		}
	}
}

/// Answers LDK's feerate queries from the server's own fee estimator.
///
/// With zero-fee commitment transactions the commitment-feerate targets
/// are moot; what still matters are the floor targets (never below LDK's
/// own minimum) and the sweep/close targets, mapped to the estimator's
/// fast/regular tiers.
struct NodeFeeEstimator {
	fee_estimator: Arc<FeeEstimator>,
}

impl LdkFeeEstimatorTrait for NodeFeeEstimator {
	fn get_est_sat_per_1000_weight(&self, target: ConfirmationTarget) -> u32 {
		let rate = match target {
			ConfirmationTarget::MaximumFeeEstimate
			| ConfirmationTarget::UrgentOnChainSweep => self.fee_estimator.fast(),
			ConfirmationTarget::MinAllowedAnchorChannelRemoteFee
			| ConfirmationTarget::MinAllowedNonAnchorChannelRemoteFee
			| ConfirmationTarget::ChannelCloseMinimum => self.fee_estimator.slow(),
			ConfirmationTarget::AnchorChannelFee
			| ConfirmationTarget::NonAnchorChannelFee
			| ConfirmationTarget::OutputSpendingFee => self.fee_estimator.regular(),
		};
		// LDK floors feerates at 253 sat/kw itself; clamp on our side too
		// so a zeroed estimator can never propagate a zero.
		(rate.to_sat_per_kwu() as u32).max(253)
	}
}

/// The channel node's identity seed: a dedicated hardened child of the
/// server's master key, distinct from every wallet's child index.
pub fn node_seed(master_xpriv: &bip32::Xpriv) -> [u8; 32] {
	let xpriv = master_xpriv.derive_priv(&*SECP, &[BIP32_IDX_CHANNELS]).expect("can't error");
	xpriv.private_key.secret_bytes()
}

/// Loads the node from persisted state, or builds a fresh one if this
/// server never ran the subsystem before.
///
/// Reload is fail-fast (any undecodable blob panics — a fresh manager
/// would silently drop the justice monitors) and the returned node is
/// dormant either way: the caller re-establishes the chain view through
/// the block feed before events run, and starts the driver.
pub async fn load_or_build(
	db: &Db, executor: DbExecutor, rtmgr: RuntimeManager, fee_estimator: Arc<FeeEstimator>,
	network: Network, deep_tip: BlockRef, master_xpriv: &bip32::Xpriv,
) -> anyhow::Result<(Handles, Arc<CaptureBroadcaster>, NodeLogger)> {
	let broadcaster = Arc::new(CaptureBroadcaster::new());
	let logger: NodeLogger = Arc::new(TracingLogger);
	let seams = Seams {
		broadcaster: broadcaster.clone(),
		fee_estimator: Arc::new(NodeFeeEstimator { fee_estimator }),
		logger: logger.clone(),
		persist: Arc::new(MonitorPersister::new(executor, rtmgr)),
	};

	// Same seed every boot; a FRESH starting time per instance (strictly
	// increasing wall clock), per KeysManager's uniqueness contract —
	// existing channels re-derive their signers from their persisted
	// channel_keys_id, independent of this instance's time.
	let seed = node_seed(master_xpriv);
	let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("post-epoch");
	let keys_manager =
		Arc::new(KeysManager::new(&seed, now.as_secs(), now.subsec_nanos(), false));

	let mut ephemeral_bytes = [0u8; 32];
	rand::Rng::fill(&mut rand::thread_rng(), &mut ephemeral_bytes[..]);

	let user_config = bark_channels::config::base_user_config(1);

	let manager = db.read(async |tx| tx.load_ldk_channel_manager().await).await
		.context("loading persisted channel manager")?;
	let monitors = db.read(async |tx| tx.load_ldk_channel_monitors().await).await
		.context("loading persisted channel monitors")?;

	let handles = match manager {
		Some(manager_bytes) => {
			tracing::info!(
				"restoring channel node: {} monitors, manager blob of {} bytes",
				monitors.len(), manager_bytes.len(),
			);
			bark_channels::node::reload(
				seams,
				keys_manager,
				user_config,
				network,
				&manager_bytes,
				monitors.into_iter().map(|(_, bytes)| bytes),
				now.as_secs() as u32,
				&ephemeral_bytes,
			)
		},
		None => {
			if !monitors.is_empty() {
				// Monitors are written strictly before the manager ever
				// includes their channels; monitors WITHOUT any manager
				// blob means the manager's persistence was lost, and
				// running a fresh manager would drop the justice state
				// those monitors carry.
				bail!(
					"{} channel monitors persisted but no channel manager: refusing \
					to run a fresh node over existing justice state",
					monitors.len(),
				);
			}
			tracing::info!("building fresh channel node at {:?}", deep_tip);
			bark_channels::node::build(
				seams,
				keys_manager,
				user_config,
				ChainParameters {
					network,
					best_block: BestBlock::new(deep_tip.hash, deep_tip.height),
				},
				now.as_secs() as u32,
				&ephemeral_bytes,
			)
		},
	};

	Ok((handles, broadcaster, logger))
}

#[cfg(test)]
mod test {
	use super::*;
	use bitcoin::hashes::{sha256, siphash24, Hash};

	#[test]
	fn bip32_channels_index() {
		// Mirrors the wallet child-index convention (see wallet::test).
		const MASK_U31: u64 = 0x7FFF_FFFF;
		let sha = sha256::Hash::hash("channels".as_bytes());
		let sip = siphash24::Hash::hash(&sha[..]);
		let idx = (sip.as_u64() & MASK_U31) as u32;
		let expected = bip32::ChildNumber::from_hardened_idx(idx).expect("31 bit mask");
		assert_eq!(expected, BIP32_IDX_CHANNELS);
	}
}
