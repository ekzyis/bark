//! The channel node's fee estimation: a cached rate the wallet's chain
//! source refreshes on its sync cadence. LDK's [`FeeEstimator`] is
//! synchronous while the chain source is not, so the node reads a cache
//! that is updated from outside.

use std::sync::atomic::{AtomicU32, Ordering};

use lightning::chain::chaininterface::{ConfirmationTarget, FeeEstimator};

/// The consensus-minimum relay feerate LDK requires as a floor.
const FLOOR_SAT_PER_KW: u32 = 253;

/// A fee estimate cache in sat/kW, refreshed by the daemon's sync tick
/// from the wallet's chain source; every confirmation target reads the
/// same cached value (the node originates no time-sensitive claims of
/// its own — no HTLC can exist, and fee competition rides the wallet's
/// own CPFP machinery, not LDK's estimates).
pub struct CachedFeeEstimator {
	sat_per_kw: AtomicU32,
}

impl CachedFeeEstimator {
	pub fn new(initial_sat_per_kw: u32) -> Self {
		Self { sat_per_kw: AtomicU32::new(initial_sat_per_kw.max(FLOOR_SAT_PER_KW)) }
	}

	pub fn update(&self, sat_per_kw: u32) {
		self.sat_per_kw.store(sat_per_kw.max(FLOOR_SAT_PER_KW), Ordering::Relaxed);
	}

	/// The current cached rate, for callers outside LDK's trait.
	pub fn current_sat_per_kw(&self) -> u32 {
		self.sat_per_kw.load(Ordering::Relaxed)
	}
}

impl FeeEstimator for CachedFeeEstimator {
	fn get_est_sat_per_1000_weight(&self, _confirmation_target: ConfirmationTarget) -> u32 {
		self.sat_per_kw.load(Ordering::Relaxed)
	}
}
