//! Fuzz `ArkoorPackageBuilder::new_with_checkpoints(inputs, outputs)` and the
//! `allocate_outputs_to_inputs` splitting loop (`lib/src/arkoor/package.rs`).
//! Captaind builds an arkoor package from client-supplied output amounts on
//! every cosign request; a panic in the splitting loop or an `Ok` that violates
//! conservation of value breaks round integrity.
//!
//! The client controls the output amounts unbounded: `server-rpc` builds each
//! `ArkoorDestination` straight from the wire u64 (`convert.rs`, no cap), and
//! the allocator sums them with `Amount`'s panicking `sum` (`package.rs`). So
//! two near-`u64::MAX` outputs are a reachable overflow DoS. Two amount modes:
//! * **bounded** — amounts reduced to the total input, so the balanced `Ok`
//!   path (and the conservation oracle) is reachable.
//! * **unbounded** — raw u64 amounts, so the overflow path is reachable.
//!
//! Inputs are drawn from a pool of distinct-amount pubkey-policy fixture VTXOs
//! (all valid arkoor inputs), so the cross-input splitting branches see uneven
//! input sizes. Oracle: on `Ok`, outputs sum exactly to the inputs.

use std::sync::LazyLock;

use honggfuzz::fuzz;

use ark::VtxoPolicy;
use ark::arkoor::ArkoorDestination;
use ark::arkoor::package::ArkoorPackageBuilder;
use ark::test_util::VTXO_VECTORS;
use ark::vtxo::{Full, Vtxo};
use bitcoin::Amount;

const MAX_OUTPUTS: usize = 8;
const MAX_INPUTS: usize = 4;

struct Fixture {
	/// Distinct-amount, pubkey-policy VTXOs (all valid arkoor inputs).
	pool: Vec<Vtxo<Full>>,
	policy: VtxoPolicy,
}

static FIXTURE: LazyLock<Fixture> = LazyLock::new(|| {
	// board = 10_000, arkoor2 = 8_000, arkoor3 = 10_000 sat — all Pubkey policy.
	let pool = vec![
		VTXO_VECTORS.board_vtxo.clone(),
		VTXO_VECTORS.arkoor2_vtxo.clone(),
		VTXO_VECTORS.arkoor3_vtxo.clone(),
	];
	for v in &pool {
		assert!(v.amount().to_sat() > 0, "fixture input must have a non-zero amount");
	}
	let policy = pool[0].policy().clone();
	Fixture { pool, policy }
});

fn main() {
	LazyLock::force(&FIXTURE);
	loop {
		fuzz!(|data| {
			bark_fuzz::harness::guard("arkoor_allocate", data, do_test);
		});
	}
}

fn do_test(data: &[u8]) {
	if data.len() < 3 {
		return;
	}
	let f = &*FIXTURE;

	// data[0]: flags — bit0 selects unbounded amounts; bits1.. seed input choice.
	// data[1]: output count. data[2..]: little-endian u64 output amounts.
	let flags = data[0];
	let unbounded = flags & 1 == 1;
	let seed = (flags >> 1) as usize;
	let n_inputs = (data[1] as usize % MAX_INPUTS) + 1;
	let n_outputs = (data[2] as usize % MAX_OUTPUTS) + 1;

	// Pick inputs from the pool starting at `seed` so amounts vary between runs.
	let inputs: Vec<Vtxo<Full>> = (0..n_inputs)
		.map(|i| f.pool[(seed + i) % f.pool.len()].clone())
		.collect();
	let total_input_sat: u128 = inputs.iter().map(|v| v.amount().to_sat() as u128).sum();

	let mut rest = &data[3..];
	let mut outputs = Vec::with_capacity(n_outputs);
	for _ in 0..n_outputs {
		if rest.len() < 8 {
			break;
		}
		let raw = u64::from_le_bytes(rest[..8].try_into().unwrap());
		rest = &rest[8..];
		// Bounded mode reduces to the total input so the balanced `Ok` path is
		// reachable; unbounded mode passes raw amounts so the summing-overflow
		// path is reachable.
		let sat = if unbounded {
			raw
		} else {
			(raw as u128 % (total_input_sat + 1)) as u64
		};
		outputs.push(ArkoorDestination {
			total_amount: Amount::from_sat(sat),
			policy: f.policy.clone(),
		});
	}
	if outputs.is_empty() {
		return;
	}

	let result = ArkoorPackageBuilder::new_with_checkpoints(inputs, outputs.clone());

	if result.is_ok() {
		// Conservation of value: a successful build means the allocator matched
		// outputs to the inputs exactly. Sum in u128 so the oracle can't overflow
		// (the allocator's own Amount sum would have panicked first otherwise).
		let total: u128 = outputs.iter()
			.map(|o| o.total_amount.to_sat() as u128)
			.sum();
		bark_fuzz::oracle_assert_eq!(
			total, total_input_sat,
			"new_with_checkpoints returned Ok but outputs do not sum to inputs",
		);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Drive both amount modes across input/output shapes with amounts small
	/// enough never to overflow the allocator's sum. do_test asserts the
	/// conservation oracle on every `Ok`, so this fails if a build panics on a
	/// well-formed input or returns an unbalanced `Ok`.
	#[test]
	fn conservation_oracle_holds() {
		for flags in [0u8, 1, 2, 3, 5, 7] {
			for n_outputs in 1u8..=MAX_OUTPUTS as u8 {
				let mut input = vec![flags, MAX_INPUTS as u8, n_outputs];
				for k in 0..n_outputs {
					input.extend_from_slice(&((k as u64) * 1_000 + 500).to_le_bytes());
				}
				do_test(&input);
			}
		}
	}
}
