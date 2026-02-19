//! # HTLC Manager
//!
//! Manages HTLC tracking and validation for both Ark VTXOs and Lightning HTLCs.
//!
//! ## HTLC Types
//!
//! - **Ark HTLCs**: VTXOs representing conditional payments on Ark
//! - **CLN HTLCs (outgoing)**: One `xpay` call (CLN may create multiple HTLCs internally)
//! - **CLN HTLCs (incoming)**: Individual HTLCs from CLN's hold plugin
//!
//! ## Conservative Usage Pattern
//!
//! **Callers are responsible for using the HTLC manager conservatively.**
//!
//! The manager provides tracking and validation. However, external systems (Core Lightning,
//! on-chain transactions) actually create and revoke the HTLCs. As a caller, you must ensure the
//! HTLC manager tracks the worst-case behavior. Follow this principle:
//!
//! **"When in doubt, assume the worst."**
//!
//! - **Outgoing HTLCs** (we owe): Assume they exist. Register BEFORE creating.
//! - **Incoming HTLCs** (we receive): Assume they don't exist. Remove ONLY AFTER proven revocation.
//!
//! ### Outgoing HTLC (we grant bitcoin)
//!
//! ```ignore
//! let lock = manager.lock_payment_hash(hash).await;
//! lock.can_grant_outgoing_htlc(amount, expiry, delta).await?;
//! let id = manager.register_htlc(outgoing_htlc).await?;  // Register FIRST
//! create_htlc_on_chain(vtxo_id).await?;                  // Create SECOND
//! ```
//!
//! **Why?** If creation fails after registration, we still track the obligation. Better to
//! track bitcoin we might owe than lose track of bitcoin we definitely owe. This also prevents
//! us from revoking an incoming HTLC when we might have already created a corresponding outgoing
//! HTLC that depends on it.
//!
//! ### Incoming HTLC (we receive bitcoin)
//!
//! ```ignore
//! // Register immediately when received
//! let lock = manager.lock_payment_hash(hash).await;
//! let id = manager.register_htlc(incoming_htlc).await?;
//!
//! // Later: revoke/reject the HTLC
//! revoke_htlc(id).await?;                                // Revoke FIRST
//! verify_revocation_succeeded(id).await?;                // Verify SECOND
//! let lock = manager.lock_payment_hash(hash).await;
//! if lock.can_revoke_incoming(id).await? {
//!     manager.remove_htlc(id).await?;                    // Remove THIRD
//! }
//! ```
//!
//! **Why?** Only remove after proven revocation. Otherwise we might grant new outgoing
//! HTLCs backed by bitcoin that doesn't actually exist.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Context;
use bitcoin::Amount;
use bitcoin::hex::DisplayHex;
use bitcoin_ext::BlockHeight;

use ark::lightning::PaymentHash;

use crate::database::{Db, htlc_manager::{HtlcDirection, HtlcId, HtlcRow, ServerHtlc}};
use crate::database::payment_hash::PaymentHashKind;
use crate::ln::htlc_event_manager::HtlcEventManager;

/// RAII guard for payment hash lock
///
/// Holds the lock while the guard is alive.
/// The lock is automatically released when the guard is dropped.
///
/// While holding the lock, you can validate HTLC operations and register HTLCs
/// for this payment hash.
pub struct PaymentHashLock {
	_lock: Arc<tokio::sync::Mutex<()>>,
	_guard: tokio::sync::OwnedMutexGuard<()>,
	payment_hash: PaymentHash,
	db: Db,
	event_manager: Arc<HtlcEventManager>,
}

impl PaymentHashLock {
	/// Check whether we can safely grant an outgoing HTLC
	///
	/// Checks:
	/// 1. Payment hash is not a hArk forfeit in payment_hash table
	/// 2. Sum of incoming amounts >= sum of existing outgoing amounts + requested amount
	/// 3. Lowest incoming expiry >= requested expiry + htlc_delta
	/// 4. For CLN HTLCs: at most one HTLC with this payment hash on the given node
	///
	/// Note: It's OK if payment hash exists as kind='ln' (Lightning HTLC).
	///
	/// Call this before `HtlcManager::register_htlc()` for outgoing HTLCs.
	pub async fn can_grant_outgoing_htlc(
		&self,
		amount: Amount,
		expiry: BlockHeight,
		htlc_delta: BlockHeight,
	) -> anyhow::Result<()> {
		self.can_grant_outgoing_htlc_inner(amount, expiry, htlc_delta, None).await
	}

	/// Check whether we can safely grant an outgoing CLN HTLC
	///
	/// Same as `can_grant_outgoing_htlc` but also enforces that we can have at most
	/// one HTLC with the same payment hash on the same CLN node.
	pub async fn can_grant_outgoing_cln_htlc(
		&self,
		amount: Amount,
		expiry: BlockHeight,
		htlc_delta: BlockHeight,
		node_id: crate::database::ln::ClnNodeId,
	) -> anyhow::Result<()> {
		self.can_grant_outgoing_htlc_inner(amount, expiry, htlc_delta, Some(node_id)).await
	}

	async fn can_grant_outgoing_htlc_inner(
		&self,
		amount: Amount,
		expiry: BlockHeight,
		htlc_delta: BlockHeight,
		node_id: Option<crate::database::ln::ClnNodeId>,
	) -> anyhow::Result<()> {
		// Check if payment hash is a hArk forfeit - cannot grant outgoing HTLC if so
		if let Some(hash_row) = self.db.hashes().get_hash(self.payment_hash).await? {
			if hash_row.kind == PaymentHashKind::Hark {
				anyhow::bail!(
					"cannot grant outgoing HTLC: payment hash already used for hArk forfeit"
				);
			}
		}

		// Validate that incoming HTLCs can cover this outgoing HTLC
		let htlcs = self.db.htlcs().get_htlcs_by_payment_hash(self.payment_hash).await?;

		// For CLN HTLCs, check that we don't already have an HTLC on this node
		if let Some(node_id) = node_id {
			for htlc_row in &htlcs {
				if let ServerHtlc::Cln(cln_htlc) = &htlc_row.htlc {
					if cln_htlc.node_id == node_id && cln_htlc.direction == HtlcDirection::Outgoing {
						anyhow::bail!(
							"cannot grant outgoing CLN HTLC: already have an outgoing HTLC for payment hash {} on node {}",
							self.payment_hash.as_hex(),
							node_id
						);
					}
				}
			}
		}

		can_grant_outgoing_htlc(&htlcs, amount, expiry, htlc_delta)?;

		Ok(())
	}

	/// Check if an incoming HTLC can be safely revoked
	///
	/// Returns true if removing this incoming HTLC would not leave
	/// outgoing HTLCs underfunded.
	pub async fn can_revoke_incoming(&self, id: HtlcId) -> anyhow::Result<bool> {
		let htlc_row = self.db.htlcs().get_htlc(id).await?
			.context("HTLC not found")?;

		if htlc_row.htlc.direction() != HtlcDirection::Incoming {
			anyhow::bail!("can only revoke incoming HTLCs");
		}

		// Verify this HTLC belongs to our locked payment hash
		if htlc_row.htlc.payment_hash() != self.payment_hash {
			anyhow::bail!("HTLC payment hash doesn't match locked payment hash");
		}

		let amount = htlc_row.htlc.amount();

		// Get all HTLCs for this payment hash
		let htlcs = self.db.htlcs().get_htlcs_by_payment_hash(self.payment_hash).await?;

		Ok(can_revoke_incoming_pure(&htlcs, id, amount))
	}

	/// Register an HTLC for tracking
	///
	/// This validates that the HTLC's payment hash matches the locked payment hash,
	/// then stores it in the database.
	///
	/// You should validate safety first using `can_grant_outgoing_htlc()` before
	/// calling this for outgoing HTLCs.
	pub async fn register_htlc(&self, htlc: ServerHtlc) -> anyhow::Result<HtlcId> {
		// Verify the HTLC's payment hash matches our locked payment hash
		if htlc.payment_hash() != self.payment_hash {
			anyhow::bail!(
				"HTLC payment hash doesn't match locked payment hash: expected {:?}, got {:?}",
				self.payment_hash,
				htlc.payment_hash()
			);
		}

		// Store in database and get checkpoint
		let (id, checkpoint) = match &htlc {
			ServerHtlc::Ark(h) => self.db.htlcs().store_ark_htlc(h).await?,
			ServerHtlc::Cln(h) => self.db.htlcs().store_cln_htlc(h).await?,
		};

		// Notify event subscribers (EventManager handles checkpoint = 0 gracefully)
		self.event_manager.notify(checkpoint);

		Ok(id)
	}
}

/// Manager for HTLCs with locking and matching validation
#[derive(Clone)]
pub struct HtlcManager {
	db: Db,
	locks: Arc<parking_lot::Mutex<HashMap<PaymentHash, Arc<tokio::sync::Mutex<()>>>>>,
	event_manager: Arc<HtlcEventManager>,
}

impl HtlcManager {
	/// Create a new HtlcManager
	pub fn new(db: Db) -> Self {
		Self {
			db,
			locks: Arc::new(parking_lot::Mutex::new(HashMap::new())),
			event_manager: Arc::new(HtlcEventManager::new()),
		}
	}

	/// Get a reference to the event manager for subscriptions
	pub fn event_manager(&self) -> Arc<HtlcEventManager> {
		Arc::clone(&self.event_manager)
	}

	/// Acquire a lock for a payment hash (RAII guard)
	///
	/// While holding the lock, you can validate HTLC operations and register HTLCs
	/// using methods on the returned `PaymentHashLock`.
	pub async fn lock_payment_hash(&self, payment_hash: PaymentHash) -> PaymentHashLock {
		let lock = {
			let mut locks = self.locks.lock();
			locks
				.entry(payment_hash)
				.or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
				.clone()
		};

		// Acquire the actual lock using lock_owned to get an owned guard
		let guard = Arc::clone(&lock).lock_owned().await;
		PaymentHashLock {
			_lock: lock,
			_guard: guard,
			payment_hash,
			db: self.db.clone(),
			event_manager: Arc::clone(&self.event_manager),
		}
	}

	/// Register an HTLC for tracking
	///
	/// This method only ensures we correctly track the HTLC state in the database.
	/// It does NOT perform safety validation - callers are responsible for:
	///
	/// 1. Acquiring a lock on the payment hash via `lock_payment_hash()`
	/// 2. Validating safety using methods on `PaymentHashLock`
	/// 3. Only then calling this method to track the HTLC
	///
	/// This separation ensures we can always accurately track what HTLCs exist,
	/// even in edge cases, while keeping validation logic separate and testable.
	///
	/// Idempotent for Ark HTLCs - registering the same vtxo_id multiple times
	/// returns the existing HTLC ID without creating duplicate events.
	pub async fn register_htlc(&self, htlc: ServerHtlc) -> anyhow::Result<HtlcId> {
		let (id, checkpoint) = match &htlc {
			ServerHtlc::Ark(h) => self.db.htlcs().store_ark_htlc(h).await?,
			ServerHtlc::Cln(h) => self.db.htlcs().store_cln_htlc(h).await?,
		};
		// EventManager handles checkpoint = 0 gracefully (ignores non-increasing values)
		self.event_manager.notify(checkpoint);
		Ok(id)
	}

	/// Remove an HTLC from tracking
	///
	/// Idempotent - removing the same HTLC multiple times is safe.
	pub async fn remove_htlc(&self, id: HtlcId) -> anyhow::Result<()> {
		let checkpoint = self.db.htlcs().remove_htlc(id).await?;
		// EventManager handles checkpoint = 0 gracefully (ignores non-increasing values)
		self.event_manager.notify(checkpoint);
		Ok(())
	}

	/// Reveal a preimage (for settling HTLCs)
	///
	/// Stores the preimage in the database and notifies event subscribers.
	/// This is used when an HTLC is settled with a preimage.
	///
	/// Returns true if this was a new revelation, false if idempotent repeat.
	pub async fn reveal_preimage(&self, preimage: ark::lightning::Preimage) -> anyhow::Result<bool> {
		if let Some(checkpoint) = self.db.hashes().reveal_htlc_preimage(preimage).await? {
			self.event_manager.notify(checkpoint);
			Ok(true)
		} else {
			Ok(false)
		}
	}
}

/// Pure business logic: Check if we can grant an outgoing HTLC
///
/// Given all HTLCs for a payment hash (both incoming and outgoing already granted),
/// checks if we can safely grant a new outgoing HTLC.
///
/// # Parameters
/// * `htlcs` - All HTLCs for this payment hash (incoming and outgoing)
/// * `requested_amount` - Amount for the new outgoing HTLC we want to grant
/// * `requested_expiry` - Expiry height for the new outgoing HTLC
/// * `htlc_delta` - Safety buffer between incoming and outgoing expiries
///
/// # Validates
/// 1. Sum of incoming amounts >= sum of existing outgoing amounts + requested amount
/// 2. Lowest incoming expiry >= requested expiry + htlc_delta
fn can_grant_outgoing_htlc(
	htlcs: &[HtlcRow],
	requested_amount: Amount,
	requested_expiry: BlockHeight,
	htlc_delta: BlockHeight,
) -> anyhow::Result<()> {
	let mut incoming_sum = Amount::ZERO;
	let mut outgoing_sum = Amount::ZERO;
	let mut min_incoming_expiry: Option<BlockHeight> = None;

	for row in htlcs {
		match row.htlc.direction() {
			HtlcDirection::Incoming => {
				incoming_sum = incoming_sum.checked_add(row.htlc.amount())
					.context("incoming amount overflow")?;
				min_incoming_expiry = Some(match min_incoming_expiry {
					None => row.htlc.expiry(),
					Some(e) => e.min(row.htlc.expiry()),
				});
			}
			HtlcDirection::Outgoing => {
				outgoing_sum = outgoing_sum.checked_add(row.htlc.amount())
					.context("outgoing amount overflow")?;
			}
		}
	}

	// Check amount: incoming must cover existing outgoing + new outgoing
	let total_outgoing = outgoing_sum.checked_add(requested_amount)
		.context("total outgoing amount overflow")?;

	if incoming_sum < total_outgoing {
		anyhow::bail!(
			"insufficient incoming HTLCs: have {}, need {}",
			incoming_sum,
			total_outgoing
		);
	}

	// Check expiry: incoming must expire after outgoing + delta
	if let Some(min_expiry) = min_incoming_expiry {
		let required_expiry = requested_expiry.checked_add(htlc_delta)
			.context("expiry overflow")?;

		if min_expiry < required_expiry {
			anyhow::bail!(
				"incoming HTLC expiry too soon: have {}, need >= {}",
				min_expiry,
				required_expiry
			);
		}
	} else {
		anyhow::bail!("no incoming HTLCs found");
	}

	Ok(())
}

/// Pure business logic: Check if an incoming HTLC can be revoked
///
/// Given all HTLCs for a payment hash, checks if we can safely remove
/// an incoming HTLC without leaving outgoing HTLCs underfunded.
///
/// # Parameters
/// * `htlcs` - All HTLCs for this payment hash (incoming and outgoing)
/// * `incoming_id` - The ID of the incoming HTLC we want to revoke
/// * `_incoming_amount` - Amount of the incoming HTLC (unused, kept for API clarity)
///
/// # Returns
/// True if removing this incoming HTLC would still leave enough incoming
/// funds to cover all outgoing HTLCs
fn can_revoke_incoming_pure(
	htlcs: &[HtlcRow],
	incoming_id: HtlcId,
	_incoming_amount: Amount,
) -> bool {
	let mut incoming_sum = Amount::ZERO;
	let mut outgoing_sum = Amount::ZERO;

	for row in htlcs {
		// Skip the HTLC we're considering revoking
		if row.id == incoming_id {
			continue;
		}

		match row.htlc.direction() {
			HtlcDirection::Incoming => {
				incoming_sum = incoming_sum.checked_add(row.htlc.amount()).unwrap_or(Amount::MAX);
			}
			HtlcDirection::Outgoing => {
				outgoing_sum = outgoing_sum.checked_add(row.htlc.amount()).unwrap_or(Amount::MAX);
			}
		}
	}

	// Can revoke if remaining incoming still covers all outgoing
	incoming_sum >= outgoing_sum
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::database::htlc_manager::ClnHtlc;

	// Helper to create test HTLCs
	fn incoming_htlc(id: i64, amount: u64, expiry: u32) -> HtlcRow {
		HtlcRow {
			id: HtlcId(id),
			htlc: ServerHtlc::Cln(ClnHtlc {
				direction: HtlcDirection::Incoming,
				payment_hash: PaymentHash::from([0u8; 32]),
				amount: Amount::from_sat(amount),
				expiry,
				node_id: 1,
			}),
		}
	}

	fn outgoing_htlc(id: i64, amount: u64, expiry: u32) -> HtlcRow {
		HtlcRow {
			id: HtlcId(id),
			htlc: ServerHtlc::Cln(ClnHtlc {
				direction: HtlcDirection::Outgoing,
				payment_hash: PaymentHash::from([0u8; 32]),
				amount: Amount::from_sat(amount),
				expiry,
				node_id: 2,
			}),
		}
	}

	mod can_grant_outgoing_tests {
		use super::*;

		#[test]
		fn test_grant_with_sufficient_incoming() {
			let htlcs = vec![
				incoming_htlc(1, 100_000, 1000),
			];

			let result = can_grant_outgoing_htlc(
				&htlcs,
				Amount::from_sat(50_000),
				900, // requested expiry
				50,  // htlc_delta
			);

			assert!(result.is_ok());
		}

		#[test]
		fn test_grant_fails_insufficient_amount() {
			let htlcs = vec![
				incoming_htlc(1, 100_000, 1000),
			];

			let result = can_grant_outgoing_htlc(
				&htlcs,
				Amount::from_sat(150_000),
				900,
				50,
			);

			assert!(result.is_err());
			assert!(result.unwrap_err().to_string().contains("insufficient incoming"));
		}

		#[test]
		fn test_grant_fails_expiry_too_soon() {
			let htlcs = vec![
				incoming_htlc(1, 100_000, 1000),
			];

			// Requesting expiry 960 with delta 50 = need 1010, but incoming expires at 1000
			let result = can_grant_outgoing_htlc(
				&htlcs,
				Amount::from_sat(50_000),
				960,
				50,
			);

			assert!(result.is_err());
			assert!(result.unwrap_err().to_string().contains("expiry too soon"));
		}

		#[test]
		fn test_grant_with_multiple_incoming() {
			let htlcs = vec![
				incoming_htlc(1, 60_000, 1000),
				incoming_htlc(2, 50_000, 1100),
			];

			let result = can_grant_outgoing_htlc(
				&htlcs,
				Amount::from_sat(100_000),
				940,
				50,
			);

			assert!(result.is_ok());
		}

		#[test]
		fn test_grant_accounts_for_existing_outgoing() {
			let htlcs = vec![
				incoming_htlc(1, 150_000, 1000),
				outgoing_htlc(2, 60_000, 900),
			];

			// Requesting 50k, but already granted 60k, total 110k < 150k incoming
			let result = can_grant_outgoing_htlc(
				&htlcs,
				Amount::from_sat(50_000),
				900,
				50,
			);

			assert!(result.is_ok());
		}

		#[test]
		fn test_grant_fails_with_existing_outgoing_insufficient() {
			let htlcs = vec![
				incoming_htlc(1, 100_000, 1000),
				outgoing_htlc(2, 60_000, 900),
			];

			// Requesting 50k, already granted 60k, total 110k > 100k incoming
			let result = can_grant_outgoing_htlc(
				&htlcs,
				Amount::from_sat(50_000),
				900,
				50,
			);

			assert!(result.is_err());
			assert!(result.unwrap_err().to_string().contains("insufficient incoming"));
		}

		#[test]
		fn test_grant_uses_minimum_incoming_expiry() {
			let htlcs = vec![
				incoming_htlc(1, 60_000, 1100),  // Later expiry
				incoming_htlc(2, 60_000, 1000),  // Earlier expiry (this is the constraint)
			];

			// Should use expiry 1000 (minimum), so need requested + delta <= 1000
			let result = can_grant_outgoing_htlc(
				&htlcs,
				Amount::from_sat(100_000),
				960,
				50,
			);

			assert!(result.is_err());
			assert!(result.unwrap_err().to_string().contains("expiry too soon"));
		}

		#[test]
		fn test_grant_fails_no_incoming() {
			let htlcs = vec![
				outgoing_htlc(1, 50_000, 900),
			];

			let result = can_grant_outgoing_htlc(
				&htlcs,
				Amount::from_sat(50_000),
				900,
				50,
			);

			assert!(result.is_err());
			assert!(result.unwrap_err().to_string().contains("insufficient incoming"));
		}

		#[test]
		fn test_grant_exact_amount_match() {
			let htlcs = vec![
				incoming_htlc(1, 100_000, 1000),
			];

			let result = can_grant_outgoing_htlc(
				&htlcs,
				Amount::from_sat(100_000),
				940,
				50,
			);

			assert!(result.is_ok());
		}

		#[test]
		fn test_grant_exact_expiry_match() {
			let htlcs = vec![
				incoming_htlc(1, 100_000, 1000),
			];

			// Requested 950 + delta 50 = exactly 1000
			let result = can_grant_outgoing_htlc(
				&htlcs,
				Amount::from_sat(50_000),
				950,
				50,
			);

			assert!(result.is_ok());
		}
	}

	mod can_revoke_incoming_tests {
		use super::*;

		#[test]
		fn test_revoke_with_other_incoming_covering() {
			let htlcs = vec![
				incoming_htlc(1, 60_000, 1000),  // This one
				incoming_htlc(2, 50_000, 1000),  // Other incoming
				outgoing_htlc(3, 40_000, 900),   // Outgoing
			];

			// Revoking id=1 (60k) leaves 50k incoming, which covers 40k outgoing
			let can_revoke = can_revoke_incoming_pure(&htlcs, HtlcId(1), Amount::from_sat(60_000));
			assert!(can_revoke);
		}

		#[test]
		fn test_revoke_fails_would_undercover_outgoing() {
			let htlcs = vec![
				incoming_htlc(1, 60_000, 1000),  // This one
				incoming_htlc(2, 30_000, 1000),  // Other incoming
				outgoing_htlc(3, 40_000, 900),   // Outgoing
			];

			// Revoking id=1 (60k) leaves 30k incoming, which doesn't cover 40k outgoing
			let can_revoke = can_revoke_incoming_pure(&htlcs, HtlcId(1), Amount::from_sat(60_000));
			assert!(!can_revoke);
		}

		#[test]
		fn test_revoke_with_no_outgoing() {
			let htlcs = vec![
				incoming_htlc(1, 60_000, 1000),
				incoming_htlc(2, 50_000, 1000),
			];

			// No outgoing, so can always revoke
			let can_revoke = can_revoke_incoming_pure(&htlcs, HtlcId(1), Amount::from_sat(60_000));
			assert!(can_revoke);
		}

		#[test]
		fn test_revoke_last_incoming_with_outgoing() {
			let htlcs = vec![
				incoming_htlc(1, 60_000, 1000),  // This one (only incoming)
				outgoing_htlc(2, 40_000, 900),
			];

			// Revoking the only incoming would leave outgoing uncovered
			let can_revoke = can_revoke_incoming_pure(&htlcs, HtlcId(1), Amount::from_sat(60_000));
			assert!(!can_revoke);
		}

		#[test]
		fn test_revoke_exact_amount_match() {
			let htlcs = vec![
				incoming_htlc(1, 60_000, 1000),
				incoming_htlc(2, 40_000, 1000),
				outgoing_htlc(3, 40_000, 900),
			];

			// Revoking id=1 (60k) leaves exactly 40k incoming to cover 40k outgoing
			let can_revoke = can_revoke_incoming_pure(&htlcs, HtlcId(1), Amount::from_sat(60_000));
			assert!(can_revoke);
		}

		#[test]
		fn test_revoke_with_multiple_outgoing() {
			let htlcs = vec![
				incoming_htlc(1, 100_000, 1000),
				incoming_htlc(2, 50_000, 1000),
				outgoing_htlc(3, 30_000, 900),
				outgoing_htlc(4, 20_000, 900),
			];

			// Revoking id=1 (100k) leaves 50k incoming, covering 50k total outgoing
			let can_revoke = can_revoke_incoming_pure(&htlcs, HtlcId(1), Amount::from_sat(100_000));
			assert!(can_revoke);
		}
	}
}
