//! Presigning emergency (unilateral) exit chains.
//!
//! Every not-yet-confirmed transaction in a VTXO's exit chain is zero-fee and carries a P2A
//! anchor, so each needs a fee-paying CPFP child to be broadcast.
//! [Exit::presign_emergency_exit] signs those children up front and returns the
//! `(exit, child)` packages, ready to broadcast later from cold storage or by a third party.
//! See [PresignedExits] for the broadcast rules and the wallet state this touches.

use bitcoin::{Amount, FeeRate, Transaction, Txid, Weight};

use ark::VtxoId;
use bitcoin_ext::FeeRateExt;

use crate::Wallet;
use crate::exit::{Exit, ExitError, FeeInfo, TransactionInfo};

/// How much of a [PresignedExit]'s remaining broadcast work could be funded and signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresignedExitStatus {
	/// Every package has a signed child (or nothing is left to broadcast).
	FullySigned,
	/// Confirmed onchain funds ran out mid-chain; only a leading run of packages is signed.
	PartiallySigned,
	/// No package could be funded.
	Unsigned,
}

/// An `(exit, child)` transaction package of a presigned exit, to be broadcast as one unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresignedExitPackage {
	/// The zero-fee exit transaction.
	pub exit: TransactionInfo,
	/// The signed CPFP child paying for `exit`; `None` when confirmed funds ran out.
	pub child: Option<PresignedExitChildInfo>,
}

/// A signed CPFP child transaction and the fee it commits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresignedExitChildInfo {
	pub txid: Txid,
	pub tx: Transaction,
	/// The exit transaction is zero-fee, so this is the fee of the whole package.
	pub fee_info: FeeInfo,
}

/// The presigned broadcast work for one VTXO.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresignedExit {
	pub vtxo_id: VtxoId,
	pub status: PresignedExitStatus,
	/// The packages still needing broadcast, in order. Omits transactions already confirmed
	/// onchain and those listed under an earlier exit in the same result (shared ancestry).
	pub transactions: Vec<PresignedExitPackage>,
	/// Total fee committed by this exit's children, over the combined weight of its packages.
	/// `Some` exactly when `status` is [PresignedExitStatus::FullySigned].
	pub fee_info: Option<FeeInfo>,
}

/// Presigned emergency-exit chains for a set of VTXOs, in requested order.
///
/// The children form one serial chain across the whole result: each is funded by the previous
/// child's change, so packages must be broadcast in order — across exits, not just within one —
/// and each child must confirm before the next package (TRUC allows one unconfirmed ancestor).
/// Only a leading run of packages is safe to broadcast.
///
/// Presigning reserves no funds, so a later spend from the onchain wallet can invalidate the
/// remaining children. It does reveal the change addresses those children pay to.
///
/// Where signing stopped is reported by each exit's `status` and by which packages carry a
/// child; how much more funding is needed is not, because adding funds changes which coins the
/// next child selects and therefore what it costs. Use the fee estimate for that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresignedExits {
	/// One entry per requested VTXO, in request order.
	pub exits: Vec<PresignedExit>,
}

impl Exit {
	/// Signs a CPFP child for every exit transaction that still needs broadcasting for the
	/// given VTXOs, in the given order, for as long as confirmed onchain funds last.
	///
	/// Nothing is broadcast and no funds are reserved, but the onchain wallet does reveal the
	/// change addresses the children pay to — unlike fee estimation, which leaves it untouched.
	/// See [PresignedExits] for the broadcast rules the result must follow. Duplicate ids
	/// resolve to their first occurrence; `fee_rate` defaults to [Exit::default_exit_fee_rate].
	///
	/// # Errors
	/// - [ExitError::UnknownVtxo] if a VTXO id isn't known to the wallet.
	/// - [ExitError::VtxoAlreadyExited] if a VTXO has already completed its exit.
	/// - [ExitError::VtxoAlreadySpent] if a VTXO was already spent (e.g. forfeited in a round).
	/// - [ExitError::InvalidWalletState] if the wallet has no onchain wallet configured.
	pub async fn presign_emergency_exit(
		&self,
		vtxos: &[VtxoId],
		wallet: &Wallet,
		fee_rate: Option<FeeRate>,
	) -> anyhow::Result<PresignedExits, ExitError> {
		let fee_rate = match fee_rate {
			Some(fr) => fr,
			None => self.default_exit_fee_rate().await,
		};

		let groups = self.collect_unconfirmed_exit_parents(vtxos, fee_rate).await?;
		let parents = groups.iter()
			.flat_map(|g| g.parents.iter().cloned())
			.collect::<Vec<_>>();

		let onchain = wallet.onchain()
			.ok_or_else(|| ExitError::InvalidWalletState {
				error: "no onchain wallet configured; cannot presign exit children".into(),
			})?;

		// The walk signs one child per parent against a replica of the onchain wallet, funding
		// each from the previous child's change, stopping when confirmed funds run out. The
		// children come back in parent order, so they can be zipped onto the leading parents.
		// Unlike estimation, the presign walk also reveals the change addresses the children
		// pay to, so one wallet sync recognizes the whole chain once it is broadcast.
		let walk = onchain.write().await
			.presign_p2a_cpfp_walk(&parents).await
			.map_err(|e| ExitError::InternalError { error: e.to_string() })?;

		let mut children = walk.children.into_iter();
		let mut exits = Vec::with_capacity(groups.len());
		for group in groups {
			let mut transactions = Vec::with_capacity(group.parents.len());
			let mut signed = 0;
			let mut total_fee = Amount::ZERO;
			let mut total_weight = Weight::ZERO;
			for (parent, _) in group.parents {
				let child = children.next().map(|(tx, fee)| {
					let package_weight = parent.weight() + tx.weight();
					signed += 1;
					total_fee += fee;
					total_weight += package_weight;
					PresignedExitChildInfo {
						txid: tx.compute_txid(),
						fee_info: FeeInfo {
							fee_rate: FeeRate::from_amount_and_weight_ceil(fee, package_weight)
								.expect("package weight is non-zero"),
							total_fee: fee,
						},
						tx,
					}
				});
				transactions.push(PresignedExitPackage {
					exit: TransactionInfo { txid: parent.compute_txid(), tx: parent },
					child,
				});
			}

			let (status, fee_info) = if signed == transactions.len() {
				let fee_rate = FeeRate::from_amount_and_weight_ceil(total_fee, total_weight)
					.unwrap_or(FeeRate::ZERO);
				(PresignedExitStatus::FullySigned, Some(FeeInfo { fee_rate, total_fee }))
			} else if signed > 0 {
				(PresignedExitStatus::PartiallySigned, None)
			} else {
				(PresignedExitStatus::Unsigned, None)
			};

			exits.push(PresignedExit {
				vtxo_id: group.vtxo.id(),
				status,
				transactions,
				fee_info,
			});
		}

		Ok(PresignedExits { exits })
	}
}

impl Wallet {
	/// Presign the CPFP children needed to unilaterally (emergency) exit the given VTXOs.
	///
	/// Thin wrapper over [Exit::presign_emergency_exit]; see it and [PresignedExits] for the
	/// broadcast rules and the wallet state this touches.
	pub async fn presign_emergency_exit(
		&self,
		vtxos: &[VtxoId],
		fee_rate: Option<FeeRate>,
	) -> anyhow::Result<PresignedExits, ExitError> {
		self.exit_mgr().presign_emergency_exit(vtxos, self, fee_rate).await
	}
}
