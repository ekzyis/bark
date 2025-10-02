use std::iter;

use bitcoin::{FeeRate, Txid};
use bark_json::cli::{ExitProgressResponse, ExitProgressStatus};
use bark_json::exit::ExitState;
use bark_json::exit::states::{ExitTxOrigin, ExitTxStatus};
use bitcoincore_rpc::RpcApi;
use log::warn;

use bark_json::exit::error::ExitError;

use crate::{Bark, TestContext};

fn check_exit_requires_confirmations(exit: &ExitProgressStatus) -> bool {
	match &exit.state {
		ExitState::Processing(s) => {
			s.transactions.iter().any(|s| match s.status {
				ExitTxStatus::AwaitingInputConfirmation { .. } => true,
				ExitTxStatus::BroadcastWithCpfp { .. } => true,
				_ => false,
			})
		},
		ExitState::AwaitingDelta(_) => true,
		ExitState::ClaimInProgress(_) => true,
		_ => false,
	}
}

pub async fn await_exit_propagation(ctx: &TestContext, primary: &Bark, secondary: &Bark) {
	// We have to use the no-sync variant until because there's latency between the broadcasting
	// of a new exit package and esplora syncing the mempool. This causes older lower fee-rate
	// packages to be downloaded instead of keeping the current one. In the real world this wouldn't
	// be much of an issue, but in the testing framework it causes annoying flakiness.
	let child_txs = primary.list_exits_with_details_no_sync().await.into_iter().flat_map(|s| {
		s.transactions.into_iter().filter_map(|package| package.child)
	});
	ctx.await_transactions_across_nodes(
		child_txs.into_iter().map(|child_tx| child_tx.info.txid),
		iter::once(secondary).filter_map(|b| b.bitcoind()),
	).await;
}

pub async fn complete_exit(ctx: &TestContext, bark: &Bark) {
	let mut flip = false;
	let mut previous = None;
	let mut attempts = 0;
	while attempts < 20 {
		attempts += 1;
		let response = bark.progress_exit().await;
		if response.done {
			return;
		}

		// Ideally, we would flip-flop between generating and not generating blocks unless we're
		// explicitly waiting for one
		let mut generate_block = flip;
		flip = !flip;

		// Panic early if an unexpected error occurs
		for exit in &response.exits {
			if let Some(e) = &exit.error {
				match e {
					ExitError::InsufficientConfirmedFunds { .. } => {
						generate_block = true;
					}
					ExitError::ExitPackageBroadcastFailure { txid, error } => {
						warn!("{} failed to broadcast exit {}: {}", bark.name(), txid, error);
					}
					_ => panic!("unexpected exit error: {:?}", e),
				}
			}
		}
		if response.exits.iter().any(check_exit_requires_confirmations) {
			generate_block = true;
		}

		// Fast-forward if we're just waiting for confirmations
		if let Some(height) = response.claimable_height {
			let current = ctx.bitcoind().sync_client().get_block_count().unwrap() as u32;
			let blocks = if current > height { 0 } else { height - current };
			ctx.generate_blocks(blocks).await;
		} else if generate_block {
			ctx.generate_blocks(1).await;
		}

		// Used to allow for an extra iteration if the status has changed
		if let Some(ref previous) = previous {
			if response != *previous {
				attempts -= 1;
			}
		}
		previous = Some(response);
	}
	panic!("failed to finish unilateral exit of bark {}", bark.name());
}

pub async fn verify_wallet_exit_rbf(
	ctx: &TestContext,
	bark: &Bark,
	low_fee: FeeRate,
	mid_fee: FeeRate,
	high_fee: FeeRate,
) {
	assert!(low_fee < mid_fee);
	assert!(mid_fee < high_fee);
	assert_eq!(bark.list_exits().await.len(), 1);
	pub struct ExitPackage {
		pub p2a_txid: Txid,
		pub child: ChildTxid,
	}
	pub struct ChildTxid {
		pub txid: Txid,
		pub origin: ExitTxOrigin,
	}
	pub fn get(response: &ExitProgressResponse) -> ExitPackage {
		// Get the first broadcast exit package.
		let status = response.exits.first().unwrap();
		assert_eq!(status.error, None);
		match &status.state {
			ExitState::Processing(state) => {
				let exit_tx = state.transactions.first().unwrap();
				match &exit_tx.status {
					ExitTxStatus::BroadcastWithCpfp { child_txid, origin } => {
						ExitPackage {
							p2a_txid: exit_tx.txid,
							child: ChildTxid {
								txid: *child_txid,
								origin: *origin,
							},
						}
					}
					s => panic!(
						"Expected ExitTxStatus::BroadcastWithCpfp but found {:?}", s,
					)
				}
			},
			s => panic!("Expected ExitState::Processing but found {:?}", s),
		}
	}

	// Create one exit package at a low fee.
	let p1 = get(&bark.progress_exit_with_fee_rate(low_fee).await);
	assert!(matches!(p1.child.origin, ExitTxOrigin::Wallet { .. }));

	// Ensure the tx isn't replaced because we haven't generated a new block.
	let p2 = get(&bark.progress_exit_with_fee_rate(low_fee).await);
	assert_eq!(p1.p2a_txid, p2.p2a_txid);
	assert_eq!(p1.child.txid, p2.child.txid, "Fee rates should not have changed");

	// Ensure we RBF our wallet tx with a higher fee rate.
	let node = iter::once(bark.bitcoind()).filter_map(|node| node);
	ctx.await_transactions_across_nodes([p1.child.txid], node.clone()).await;
	let p3 = get(&bark.progress_exit_with_fee_rate(mid_fee).await);
	assert_eq!(p1.p2a_txid, p3.p2a_txid);
	assert_ne!(p1.child.txid, p3.child.txid, "RBF should have occurred");
	assert!(matches!(p3.child.origin, ExitTxOrigin::Wallet { .. }));

	// Ensure we RBF our wallet tx with an even higher fee rate
	ctx.await_transactions_across_nodes([p3.child.txid], node.clone()).await;
	let p4 = get(&bark.progress_exit_with_fee_rate(high_fee).await);
	assert_eq!(p1.p2a_txid, p4.p2a_txid);
	assert_ne!(p1.child.txid, p4.child.txid, "RBF should have occurred");
	assert_ne!(p3.child.txid, p4.child.txid, "RBF should have occurred");
	assert!(matches!(p4.child.origin, ExitTxOrigin::Wallet { .. }));

	// Ensure the tx isn't replaced when we specify a lower fee rate
	ctx.await_transactions_across_nodes([p4.child.txid], node.clone()).await;
	let p5 = get(&bark.progress_exit_with_fee_rate(low_fee).await);
	assert_eq!(p1.p2a_txid, p5.p2a_txid);
	assert_eq!(p4.child.txid, p5.child.txid,
		"The broadcast tx should have a higher fee rate so no RBF should occur"
	);

	// Finally, ensure we mine the correct tx
	ctx.generate_blocks(1).await;
	bark.progress_exit_with_fee_rate(low_fee).await;
	let p6 = {
		bark.list_exits_with_details().await;
		let exit = bark.list_exits_with_details().await.first().unwrap().transactions.first().unwrap().clone();
		ExitPackage {
			p2a_txid: exit.exit.txid,
			child: ChildTxid {
				txid: exit.child.as_ref().unwrap().info.txid,
				origin: exit.child.unwrap().origin,
			}
		}
	};
	let tx_info = ctx.bitcoind().sync_client().get_raw_transaction_info(&p6.child.txid, None);
	assert_eq!(p1.p2a_txid, p6.p2a_txid);
	assert_eq!(p4.child.txid, p6.child.txid);
	assert_eq!(p5.child.txid, p6.child.txid);
	assert_eq!(tx_info.unwrap().confirmations.unwrap(), 1);
}
