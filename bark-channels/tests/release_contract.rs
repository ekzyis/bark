//! Release-contract tests for the pinned `lightning` crates.io version.
//!
//! These pin, against the exact `lightning` 0.2.4 / `lightning-net-tokio`
//! 0.2.0 crates.io release in the lockfile, every behavior the
//! virtual-funding harness depends on: a channel whose funding
//! transaction is manually supplied and never broadcast,
//! application-fed confirmations, a capture-only broadcaster, and
//! external-input fee bumping.
//!
//! See `tests/common/mod.rs` for the shared two-node harness.

mod common;

use std::collections::HashSet;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use bitcoin::{Amount, OutPoint as BitcoinOutPoint};
use lightning::events::bump_transaction::{
	BumpTransactionEvent, BumpTransactionEventHandler, Wallet, WalletSource,
};
use lightning::events::{ClosureReason, Event};
use lightning::ln::channelmanager::{PaymentId, RecipientOnionFields, Retry};
use lightning::routing::router::{Path, PaymentParameters, Route, RouteHop, RouteParameters};
use lightning::types::features::{ChannelFeatures, NodeFeatures};
use lightning::util::persist::{
	CHANNEL_MANAGER_PERSISTENCE_KEY, CHANNEL_MANAGER_PERSISTENCE_PRIMARY_NAMESPACE,
	CHANNEL_MANAGER_PERSISTENCE_SECONDARY_NAMESPACE,
};
use tokio_util::sync::CancellationToken;

use common::{MemoryKVStore, TestWalletSource};

/// Manual-funding open, gated on the zero-fee-commitment channel type being
/// negotiated on both sides, all the way through to a ready, usable channel
/// whose `ChannelDetails.channel_type` reflects that same negotiation on
/// both sides too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_manual_funding_zero_fee_commitments_open() {
	let (mut client, mut server, mut chain) = common::setup_two_nodes().await;

	let artifacts =
		common::open_channel_up_to_pending(&mut client, &mut server, 1_000_000, 0, 0x10).await;

	// open_channel_up_to_pending already asserted anchor_zero_fee_commitments
	// support at every step (OpenChannelRequest.channel_type, each side's
	// own ChannelPending.channel_type); re-assert on the returned artifacts
	// too so this test is a complete, standalone record of the open flow.
	assert!(artifacts.client_channel_type.supports_anchor_zero_fee_commitments());
	assert!(artifacts.server_channel_type.supports_anchor_zero_fee_commitments());
	assert_eq!(artifacts.channel_value_satoshis, 1_000_000);
	assert_eq!(artifacts.funding_outpoint.txid, artifacts.bridge_tx.compute_txid());
	assert_eq!(artifacts.funding_outpoint.index, 0);

	common::confirm_channel_open(&mut client, &mut server, &mut chain, &artifacts, 1).await;

	let client_channel_type = client
		.channel_manager
		.list_channels()
		.into_iter()
		.find(|c| c.channel_id == artifacts.channel_id)
		.and_then(|c| c.channel_type)
		.expect("client ChannelDetails.channel_type present once ready");
	let server_channel_type = server
		.channel_manager
		.list_channels()
		.into_iter()
		.find(|c| c.channel_id == artifacts.channel_id)
		.and_then(|c| c.channel_type)
		.expect("server ChannelDetails.channel_type present once ready");
	assert!(client_channel_type.supports_anchor_zero_fee_commitments());
	assert!(server_channel_type.supports_anchor_zero_fee_commitments());

	// The negotiated type must be EXACTLY the designated type, on both
	// sides' views -- this is what the server's admission gate will compare
	// against, so the gate provably accepts what real negotiation produces.
	assert!(bark_channels::config::is_designated_channel_type(&client_channel_type));
	assert!(bark_channels::config::is_designated_channel_type(&server_channel_type));
}

/// The load-bearing pin: `ChannelReady` (and channel usability) is strictly
/// gated on the application feeding the funding confirmation through
/// `Confirm` -- nothing happens on its own. Watches both nodes' event
/// queues concurrently so an unrelated event on one side can't stall
/// detection of a premature `ChannelReady` on the other, checks
/// `ChannelDetails.is_channel_ready` directly, and drives a mid-window
/// `timer_tick_occurred` to confirm that doesn't manufacture readiness
/// either.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_channel_ready_gated_on_fed_confirmation() {
	let (mut client, mut server, mut chain) = common::setup_two_nodes().await;

	let artifacts =
		common::open_channel_up_to_pending(&mut client, &mut server, 1_000_000, 0, 0x11).await;

	let half_window = Duration::from_millis(1500);
	common::expect_no_channel_ready_during(&mut client.events, &mut server.events, half_window).await;

	let is_ready = |node: &common::Node| {
		node.channel_manager
			.list_channels()
			.into_iter()
			.find(|c| c.channel_id == artifacts.channel_id)
			.map(|c| c.is_channel_ready)
	};
	assert_eq!(
		is_ready(&client),
		Some(false),
		"client's channel should exist but not be ready before the funding confirms"
	);
	assert_eq!(
		is_ready(&server),
		Some(false),
		"server's channel should exist but not be ready before the funding confirms"
	);
	assert!(
		client.channel_manager.list_usable_channels().is_empty(),
		"client should have no usable channels before the funding confirms"
	);
	assert!(
		server.channel_manager.list_usable_channels().is_empty(),
		"server should have no usable channels before the funding confirms"
	);
	assert!(client.broadcaster.is_empty(), "nothing should have been broadcast yet");
	assert!(server.broadcaster.is_empty(), "nothing should have been broadcast yet");

	// A timer tick mid-window is the one input a hand-rolled pump doesn't
	// otherwise exercise on every loop iteration; confirm it doesn't
	// somehow manufacture readiness either.
	client.channel_manager.timer_tick_occurred();
	server.channel_manager.timer_tick_occurred();

	common::expect_no_channel_ready_during(&mut client.events, &mut server.events, half_window).await;
	assert!(client.channel_manager.list_usable_channels().is_empty());
	assert!(server.channel_manager.list_usable_channels().is_empty());

	// Now feed the confirmation: both sides should light up.
	common::confirm_channel_open(&mut client, &mut server, &mut chain, &artifacts, 1).await;

	let client_usable = client.channel_manager.list_usable_channels();
	let server_usable = server.channel_manager.list_usable_channels();
	assert_eq!(client_usable.len(), 1);
	assert_eq!(server_usable.len(), 1);
	assert_eq!(client_usable[0].channel_id, artifacts.channel_id);
	assert_eq!(server_usable[0].channel_id, artifacts.channel_id);
}

/// A payment in each direction over the manually-funded channel, then a
/// cooperative close whose closing transaction is captured (never relayed)
/// identically on both sides -- and whose broadcast is pinned to have been
/// observed strictly before the `ChannelClosed` event that reports it, on
/// each node's own shared broadcast/event sequence timeline.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_payment_and_cooperative_close_capture() {
	let (mut client, mut server, mut chain) = common::setup_two_nodes().await;

	let artifacts =
		common::open_and_confirm_channel(&mut client, &mut server, &mut chain, 1_000_000, 0, 0x12)
			.await;

	// Both directions settle before the channel closes.
	common::send_and_claim_payment(&mut client, &mut server, 50_000_000).await;
	common::send_and_claim_payment(&mut server, &mut client, 20_000_000).await;

	client
		.channel_manager
		.close_channel(&artifacts.channel_id, &server.node_id)
		.expect("close_channel");

	let client_closed =
		common::expect_event!(client.events, Duration::from_secs(10), Event::ChannelClosed { .. });
	let server_closed =
		common::expect_event!(server.events, Duration::from_secs(10), Event::ChannelClosed { .. });

	for (who, ev) in [("client", &client_closed), ("server", &server_closed)] {
		match ev {
			Event::ChannelClosed { reason, last_local_balance_msat, .. } => {
				assert!(
					matches!(
						reason,
						ClosureReason::CounterpartyInitiatedCooperativeClosure
							| ClosureReason::LocallyInitiatedCooperativeClosure
					),
					"{} closed for an unexpected non-cooperative reason: {:?}",
					who,
					reason
				);
				assert!(
					last_local_balance_msat.is_some(),
					"{} ChannelClosed should carry a last_local_balance_msat",
					who
				);
			},
			_ => unreachable!(),
		}
	}

	// Exactly one package captured on each side -- the closing tx, and
	// nothing was ever broadcast before it.
	assert_eq!(client.broadcaster.num_packages(), 1, "client should have broadcast exactly once");
	assert_eq!(server.broadcaster.num_packages(), 1, "server should have broadcast exactly once");

	let client_pkg = &client.broadcaster.packages()[0];
	let server_pkg = &server.broadcaster.packages()[0];
	assert_eq!(client_pkg.len(), 1, "the only broadcast should be a single closing tx");
	assert_eq!(server_pkg.len(), 1, "the only broadcast should be a single closing tx");

	let funding_outpoint = artifacts.funding_outpoint.into_bitcoin_outpoint();
	let client_closing_tx = client
		.broadcaster
		.find_spender_of(funding_outpoint)
		.expect("client should have captured a spend of the funding outpoint");
	let server_closing_tx = server
		.broadcaster
		.find_spender_of(funding_outpoint)
		.expect("server should have captured a spend of the funding outpoint");
	assert_eq!(
		client_closing_tx.compute_txid(),
		server_closing_tx.compute_txid(),
		"both sides should have captured the identical closing transaction"
	);

	// Ordering pin: on each node, the closing tx's broadcast was observed
	// strictly before the ChannelClosed event that reports the closure --
	// both are stamped from the same shared per-node sequence counter (see
	// CaptureBroadcaster / spawn_event_pump), so this is a real ordering
	// guarantee rather than a timing coincidence. It's what makes it safe
	// for a caller to assume "once I've observed ChannelClosed, the
	// closing tx is already in hand" -- an in-process observability
	// ordering, not a claim about on-disk durability.
	let client_broadcast_seq = client.broadcaster.packages_with_seq()[0].0;
	let server_broadcast_seq = server.broadcaster.packages_with_seq()[0].0;
	let client_closed_seq =
		client.last_channel_closed_seq.lock().unwrap().expect("client ChannelClosed seq recorded");
	let server_closed_seq =
		server.last_channel_closed_seq.lock().unwrap().expect("server ChannelClosed seq recorded");
	assert!(
		client_broadcast_seq < client_closed_seq,
		"client's closing-tx broadcast (seq {}) should precede its ChannelClosed event (seq {})",
		client_broadcast_seq,
		client_closed_seq
	);
	assert!(
		server_broadcast_seq < server_closed_seq,
		"server's closing-tx broadcast (seq {}) should precede its ChannelClosed event (seq {})",
		server_broadcast_seq,
		server_closed_seq
	);
}

/// Force-close with an unclaimed in-flight HTLC. Structurally (not by full
/// consensus/script validation -- see the scope note on
/// `common::assert_p2wpkh_witness_valid`) pins both fee-bumping legs from
/// FIRST PRINCIPLES: every value used in a fee computation is read from a
/// transaction this test already holds and trusts on independent grounds
/// (the funding value we ourselves fabricated, the commitment tx's own
/// outputs, `TestWalletSource`'s own UTXO set) rather than from the
/// bump event's self-reported numbers, which are only cross-checked, never
/// assumed. `BumpTransactionEvent::ChannelClose` must drive a CPFP anchor
/// spend that is nVersion=3, whose anchor input matches the commitment's
/// own P2A output, whose wallet inputs are cryptographically verified
/// P2WPKH spends of known UTXOs, and whose [commitment, anchor] package fee
/// (computed from those prevouts) meets the event's target feerate.
/// `BumpTransactionEvent::HTLCResolution` (once the HTLC's CLTV expiry has
/// passed) must drive an HTLC-timeout claim that is ALSO nVersion=3, whose
/// HTLC inputs bind to the commitment's own HTLC outputs by script hash,
/// whose wallet inputs are likewise verified, and whose fee is sane.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_force_close_bump_and_htlc_resolution() {
	let (mut client, mut server, mut chain) = common::setup_two_nodes().await;

	let artifacts =
		common::open_and_confirm_channel(&mut client, &mut server, &mut chain, 1_000_000, 0, 0x13)
			.await;

	// Send a payment server-ward but never claim it: an in-flight HTLC.
	let (payment_hash, payment_secret) = server
		.channel_manager
		.create_inbound_payment(Some(10_000_000), 3600, None)
		.expect("create_inbound_payment");
	client
		.channel_manager
		.send_payment(
			payment_hash,
			RecipientOnionFields::secret_only(payment_secret),
			PaymentId(payment_hash.0),
			RouteParameters::from_payment_params_and_value(
				PaymentParameters::from_node_id(server.node_id, 144),
				10_000_000,
			),
			Retry::Attempts(0),
		)
		.expect("send_payment");
	common::expect_event!(server.events, Duration::from_secs(10), Event::PaymentClaimable { .. });
	// Deliberately not claimed.

	client
		.channel_manager
		.force_close_broadcasting_latest_txn(
			&artifacts.channel_id,
			&server.node_id,
			"test force close".to_string(),
		)
		.expect("force_close_broadcasting_latest_txn");

	// GOTCHA: for zero-fee commitments there is NO separate, eager broadcast
	// of the bare commitment transaction on force-close (it carries 0 fee,
	// so relaying it alone would be pointless / rejected as below the relay
	// floor). `ChannelClosed.reason` still reports
	// `HolderForceClosed { broadcasted_latest_txn: Some(true), .. }` and the
	// monitor logs "Registering claiming request" for the funding outpoint,
	// but nothing actually reaches `BroadcasterInterface` until the
	// `BumpTransactionEvent::ChannelClose` is handled below and the
	// [commitment, anchor] package is submitted together. So we pull the
	// commitment tx out of the bump event itself rather than the
	// broadcaster.
	let close_bump_event = common::expect_event!(
		client.events,
		Duration::from_secs(10),
		Event::BumpTransaction(BumpTransactionEvent::ChannelClose { .. })
	);
	let close_bump = match close_bump_event {
		Event::BumpTransaction(bte @ BumpTransactionEvent::ChannelClose { .. }) => bte,
		_ => unreachable!(),
	};
	let (commitment_tx, htlc_cltv_expiry) = match &close_bump {
		BumpTransactionEvent::ChannelClose { commitment_tx, pending_htlcs, .. } => {
			let cltv_expiry = pending_htlcs
				.first()
				.expect("the in-flight HTLC should be a pending, non-dust output")
				.cltv_expiry;
			(commitment_tx.clone(), cltv_expiry)
		},
		_ => unreachable!(),
	};
	let funding_outpoint = artifacts.funding_outpoint.into_bitcoin_outpoint();
	assert_eq!(
		commitment_tx.input.len(),
		1,
		"the commitment tx should have exactly one input: the funding outpoint"
	);
	assert_eq!(
		commitment_tx.input[0].previous_output, funding_outpoint,
		"the force-closed commitment tx should spend the funding outpoint"
	);
	assert!(client.broadcaster.is_empty(), "nothing should be broadcast before the bump handler runs");

	// First-principles commitment fee: we fabricated the bridge tx
	// ourselves, so the funding value (the commitment's sole input) is
	// KNOWN independent of anything LDK reports. Cross-check the event's
	// own `commitment_tx_fee_satoshis` against this rather than trusting
	// it as the source of truth.
	let funding_value = Amount::from_sat(artifacts.channel_value_satoshis);
	let commitment_output_value: Amount = commitment_tx.output.iter().map(|o| o.value).sum();
	assert!(
		funding_value >= commitment_output_value,
		"commitment tx outputs ({}) exceed the known funding value ({})",
		commitment_output_value,
		funding_value
	);
	let commitment_fee = funding_value - commitment_output_value;

	// Cross-check the event's anchor_descriptor against the commitment tx
	// we already hold, rather than trusting it blindly: locate the P2A
	// output ourselves and confirm the event agrees on where it is and
	// what it's worth.
	let (p2a_vout, p2a_txout) = common::find_p2a_output(&commitment_tx);
	let (package_target_feerate, commitment_tx_fee_sat, anchor_outpoint, anchor_value) =
		match &close_bump {
			BumpTransactionEvent::ChannelClose {
				package_target_feerate_sat_per_1000_weight,
				commitment_tx_fee_satoshis,
				anchor_descriptor,
				..
			} => (
				*package_target_feerate_sat_per_1000_weight,
				*commitment_tx_fee_satoshis,
				anchor_descriptor.outpoint,
				anchor_descriptor.value,
			),
			_ => unreachable!(),
		};
	assert_eq!(
		anchor_outpoint,
		BitcoinOutPoint { txid: commitment_tx.compute_txid(), vout: p2a_vout },
		"event's anchor_descriptor.outpoint should match the commitment's own P2A output position"
	);
	assert_eq!(
		anchor_value, p2a_txout.value,
		"event's anchor_descriptor.value should match the commitment's own P2A output value"
	);
	assert_eq!(
		commitment_fee.to_sat(),
		commitment_tx_fee_sat,
		"cross-check: our first-principles commitment fee should match the event's own declared \
		 commitment_tx_fee_satoshis"
	);

	let wallet_source = Arc::new(TestWalletSource::new(0x20, &[1_000_000, 1_000_000]));
	// The erased-seam `Wallet` type wants the source and logger as trait
	// objects, so coerce at construction.
	let wallet = Arc::new(Wallet::new(
		wallet_source.clone() as Arc<dyn WalletSource + Send + Sync>,
		client.logger.clone() as bark_channels::node::NodeLogger,
	));
	let bump_handler: common::MyBumpTransactionEventHandler = BumpTransactionEventHandler::new(
		client.broadcaster.clone(),
		wallet,
		client.keys_manager.clone(),
		client.logger.clone(),
	);

	// --- ChannelClose leg: CPFP anchor spend ---

	let packages_before = client.broadcaster.num_packages();
	bump_handler.handle_event(&close_bump).await;
	common::wait_until(|| client.broadcaster.num_packages() > packages_before, Duration::from_secs(5))
		.await;

	let bump_pkg = client.broadcaster.packages().last().unwrap().clone();
	assert_eq!(
		bump_pkg.len(),
		2,
		"the bump handler should broadcast a [commitment, anchor] package, got {} txs",
		bump_pkg.len()
	);
	assert_eq!(
		bump_pkg[0].compute_txid(),
		commitment_tx.compute_txid(),
		"the commitment tx must be broadcast first"
	);

	let anchor_tx = &bump_pkg[1];
	assert_eq!(
		anchor_tx.version,
		bitcoin::transaction::Version::non_standard(3),
		"zero-fee-commitment anchor spends must be TRUC (nVersion=3)"
	);
	assert_eq!(
		anchor_tx.input[0].previous_output, anchor_outpoint,
		"the anchor tx's first input must be exactly the event's own anchor outpoint"
	);
	assert!(
		anchor_tx.input.len() >= 2,
		"the anchor tx should spend the anchor outpoint plus at least one wallet UTXO, got {} inputs",
		anchor_tx.input.len()
	);
	common::assert_no_duplicate_outpoints(anchor_tx);

	// The P2A anchor output is spendable by anyone with an empty witness by
	// consensus rule, and LDK's own zero-fee-commitment anchor-spend code
	// path never assigns it one (`AnchorDescriptor::tx_input_witness` only
	// produces a real signature for the OLDER keyed-anchor channel type) --
	// so it alone is expected to carry an empty witness. Every
	// wallet-contributed input, in contrast, is cryptographically verified:
	// we hold the key, so we reconstruct the BIP-143 sighash and check the
	// witness's signature against its own embedded pubkey with secp256k1.
	assert!(
		anchor_tx.input[0].witness.is_empty(),
		"the P2A anchor input is spent with an empty witness by design"
	);
	let mut anchor_wallet_input_value = Amount::from_sat(0);
	for (i, txin) in anchor_tx.input.iter().enumerate().skip(1) {
		let prevout = wallet_source.utxo_prevout(txin.previous_output).unwrap_or_else(|| {
			panic!(
				"anchor tx input {} ({:?}) is neither the anchor outpoint nor a known wallet UTXO",
				i, txin.previous_output
			)
		});
		common::assert_p2wpkh_witness_valid(anchor_tx, i, &prevout.script_pubkey, prevout.value);
		anchor_wallet_input_value += prevout.value;
	}

	// Anchor input value comes from the commitment's own P2A output (now
	// verified equal to the event's claim above), not from the event
	// directly.
	let anchor_total_input = p2a_txout.value + anchor_wallet_input_value;
	let anchor_total_output: Amount = anchor_tx.output.iter().map(|o| o.value).sum();
	assert!(
		anchor_total_input >= anchor_total_output,
		"anchor tx outputs ({}) exceed its inputs ({})",
		anchor_total_output,
		anchor_total_input
	);
	let anchor_tx_fee = anchor_total_input - anchor_total_output;

	let package_weight_wu = commitment_tx.weight().to_wu() + anchor_tx.weight().to_wu();
	let package_fee_sat = commitment_fee.to_sat() + anchor_tx_fee.to_sat();
	let min_package_fee_sat = common::fee_for_weight(package_target_feerate, package_weight_wu);
	assert!(
		package_fee_sat >= min_package_fee_sat,
		"the [commitment, anchor] package should pay at least {} sat ({} sat/kW over {} WU), actually paid {} sat",
		min_package_fee_sat,
		package_target_feerate,
		package_weight_wu,
		package_fee_sat
	);

	// --- HTLCResolution leg: HTLC-timeout claim ---

	// Confirm the commitment, then mine exactly past the HTLC's *actual*
	// absolute CLTV expiry (read off `pending_htlcs` above -- empirically
	// this landed at height 186 for a `final_cltv_expiry_delta` of 144 sent
	// at height 1, i.e. LDK adds its own latency/grace buffer on top of the
	// delta the payer requested. Rather than hard-code that margin, mine
	// exactly `htlc_cltv_expiry - current_height + 2` blocks so this stays
	// correct even if the buffer changes upstream).
	let (_, height_after_commitment_confirms) =
		chain.mine_block(&client, &server, &[(1, &commitment_tx)]);
	let blocks_to_expiry = (htlc_cltv_expiry + 2).saturating_sub(height_after_commitment_confirms);
	chain.mine_empty(&client, &server, blocks_to_expiry);

	let htlc_bump_event = common::expect_event!(
		client.events,
		Duration::from_secs(10),
		Event::BumpTransaction(BumpTransactionEvent::HTLCResolution { .. })
	);
	let htlc_bump = match htlc_bump_event {
		Event::BumpTransaction(bte @ BumpTransactionEvent::HTLCResolution { .. }) => bte,
		_ => unreachable!(),
	};
	let (htlc_target_feerate, htlc_tx_lock_time, htlc_outpoints) = match &htlc_bump {
		BumpTransactionEvent::HTLCResolution {
			target_feerate_sat_per_1000_weight, tx_lock_time, htlc_descriptors, ..
		} => {
			let outpoints: Vec<_> = htlc_descriptors.iter().map(|d| d.outpoint()).collect();
			(*target_feerate_sat_per_1000_weight, *tx_lock_time, outpoints)
		},
		_ => unreachable!(),
	};

	let packages_before_htlc = client.broadcaster.num_packages();
	bump_handler.handle_event(&htlc_bump).await;
	common::wait_until(
		|| client.broadcaster.num_packages() > packages_before_htlc,
		Duration::from_secs(5),
	)
	.await;

	let htlc_pkg = client.broadcaster.packages().last().unwrap().clone();
	assert_eq!(
		htlc_pkg.len(),
		1,
		"HTLC resolution should broadcast a single, standalone transaction, got {}",
		htlc_pkg.len()
	);
	let htlc_tx = &htlc_pkg[0];

	assert_eq!(
		htlc_tx.version,
		bitcoin::transaction::Version::non_standard(3),
		"zero-fee-commitment HTLC claims must be TRUC (nVersion=3), same as the anchor spend"
	);
	assert_eq!(
		htlc_tx.lock_time, htlc_tx_lock_time,
		"the HTLC tx must carry the event's declared tx_lock_time"
	);
	assert!(
		htlc_tx.input.len() >= htlc_outpoints.len(),
		"htlc tx should have at least one input per htlc_descriptor"
	);
	common::assert_no_duplicate_outpoints(htlc_tx);

	// HTLC input values (and the script each HTLC input must bind to) come
	// from the commitment's OWN outputs -- looked up by the outpoint's own
	// vout -- not from the event's self-reported `htlc.amount_msat`.
	let mut htlc_input_value = Amount::from_sat(0);
	for (i, outpoint) in htlc_outpoints.iter().enumerate() {
		assert_eq!(
			outpoint.txid,
			commitment_tx.compute_txid(),
			"htlc descriptor {} should reference our own known commitment tx",
			i
		);
		let htlc_txout = &commitment_tx.output[outpoint.vout as usize];
		htlc_input_value += htlc_txout.value;
		assert_eq!(
			&htlc_tx.input[i].previous_output, outpoint,
			"htlc tx input {} should be htlc_descriptors[{}]'s own outpoint",
			i, i
		);
		// LDK-signed P2WSH input: bind the witness to the exact script the
		// commitment's own output committed to (no further script/signature
		// interpretation -- see the module-level scope note in common.rs).
		common::assert_p2wsh_script_hash_binding(htlc_tx, i, &htlc_txout.script_pubkey);
	}

	let mut htlc_wallet_input_value = Amount::from_sat(0);
	for (i, txin) in htlc_tx.input.iter().enumerate().skip(htlc_outpoints.len()) {
		let prevout = wallet_source.utxo_prevout(txin.previous_output).unwrap_or_else(|| {
			panic!(
				"htlc tx input {} ({:?}) is neither an htlc outpoint nor a known wallet UTXO",
				i, txin.previous_output
			)
		});
		common::assert_p2wpkh_witness_valid(htlc_tx, i, &prevout.script_pubkey, prevout.value);
		htlc_wallet_input_value += prevout.value;
	}

	let htlc_total_input = htlc_input_value + htlc_wallet_input_value;
	let htlc_total_output: Amount = htlc_tx.output.iter().map(|o| o.value).sum();
	assert!(
		htlc_total_input >= htlc_total_output,
		"htlc tx outputs ({}) exceed its inputs ({})",
		htlc_total_output,
		htlc_total_input
	);
	let htlc_tx_fee_sat = (htlc_total_input - htlc_total_output).to_sat();
	let htlc_tx_weight_wu = htlc_tx.weight().to_wu();
	let min_htlc_fee_sat = common::fee_for_weight(htlc_target_feerate, htlc_tx_weight_wu);
	assert!(
		htlc_tx_fee_sat >= min_htlc_fee_sat,
		"the HTLC resolution tx should pay at least {} sat ({} sat/kW over {} WU), actually paid {} sat",
		min_htlc_fee_sat,
		htlc_target_feerate,
		htlc_tx_weight_wu,
		htlc_tx_fee_sat
	);
}

/// Feeding `transaction_unconfirmed` for the funding outpoint on an
/// already-ready channel closes it. Pins the exact stock reaction (LDK
/// treats a disappeared funding as a simulated one-block reorg back below
/// `minimum_depth`, surfaced as a local processing error -- a
/// force-close-family reason, not a cooperative one), that the channel is
/// fully gone (not merely unusable) afterward, and that the client's local
/// commitment still gets handed off for CPFP exactly as any other
/// force-close would.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_funding_unconfirmation_closes_channel() {
	let (mut client, mut server, mut chain) = common::setup_two_nodes().await;

	let artifacts =
		common::open_and_confirm_channel(&mut client, &mut server, &mut chain, 1_000_000, 0, 0x14)
			.await;

	let txid = artifacts.bridge_tx.compute_txid();
	chain.unconfirm(&client, &server, &txid);

	let client_closed = common::expect_event!(
		client.events,
		Duration::from_secs(10),
		Event::ChannelClosed { channel_id, .. } if *channel_id == artifacts.channel_id
	);
	let server_closed = common::expect_event!(
		server.events,
		Duration::from_secs(10),
		Event::ChannelClosed { channel_id, .. } if *channel_id == artifacts.channel_id
	);

	let expected_message = "Funding transaction was un-confirmed. Locked at 1 confs, now have 0 confs.";
	for (who, ev) in [("client", &client_closed), ("server", &server_closed)] {
		match ev {
			Event::ChannelClosed { reason: ClosureReason::ProcessingError { err }, .. } => {
				assert_eq!(err, expected_message, "{} closed with an unexpected message", who);
			},
			Event::ChannelClosed { reason, .. } => {
				panic!("{} expected a ProcessingError close, got {:?}", who, reason);
			},
			_ => unreachable!(),
		}
	}

	assert!(client.channel_manager.list_usable_channels().is_empty());
	assert!(server.channel_manager.list_usable_channels().is_empty());
	assert!(
		!client.channel_manager.list_channels().iter().any(|c| c.channel_id == artifacts.channel_id),
		"channel should be fully gone from client's list_channels, not just unusable"
	);
	assert!(
		!server.channel_manager.list_channels().iter().any(|c| c.channel_id == artifacts.channel_id),
		"channel should be fully gone from server's list_channels, not just unusable"
	);

	// The client's local commitment is handed off via the usual
	// zero-fee-commitment CPFP path, exactly as for any other force-close.
	let close_bump_event = common::expect_event!(
		client.events,
		Duration::from_secs(10),
		Event::BumpTransaction(BumpTransactionEvent::ChannelClose { .. })
	);
	let commitment_tx = match &close_bump_event {
		Event::BumpTransaction(BumpTransactionEvent::ChannelClose { commitment_tx, .. }) => {
			commitment_tx.clone()
		},
		_ => unreachable!(),
	};
	let funding_outpoint = artifacts.funding_outpoint.into_bitcoin_outpoint();
	assert!(
		commitment_tx.input.iter().any(|txin| txin.previous_output == funding_outpoint),
		"the handed-off commitment tx should spend the (virtual) funding outpoint"
	);
}

/// Two channels between the same pair, whose bridge transactions confirm in
/// the SAME block at different `index_in_block` values, must not panic and
/// must be assigned distinct `short_channel_id`s.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_distinct_scids_same_height() {
	let (mut client, mut server, mut chain) = common::setup_two_nodes().await;

	let artifacts1 =
		common::open_channel_up_to_pending(&mut client, &mut server, 1_000_000, 0, 0x15).await;
	let artifacts2 =
		common::open_channel_up_to_pending(&mut client, &mut server, 1_000_000, 0, 0x16).await;

	chain.mine_block(
		&client,
		&server,
		&[(1, &artifacts1.bridge_tx), (2, &artifacts2.bridge_tx)],
	);

	let mut client_ready: HashSet<_> = HashSet::new();
	for _ in 0..2 {
		let ev =
			common::expect_event!(client.events, Duration::from_secs(10), Event::ChannelReady { .. });
		match ev {
			Event::ChannelReady { channel_id, .. } => {
				client_ready.insert(channel_id);
			},
			_ => unreachable!(),
		}
	}
	assert!(client_ready.contains(&artifacts1.channel_id));
	assert!(client_ready.contains(&artifacts2.channel_id));

	let mut server_ready: HashSet<_> = HashSet::new();
	for _ in 0..2 {
		let ev =
			common::expect_event!(server.events, Duration::from_secs(10), Event::ChannelReady { .. });
		match ev {
			Event::ChannelReady { channel_id, .. } => {
				server_ready.insert(channel_id);
			},
			_ => unreachable!(),
		}
	}
	assert!(server_ready.contains(&artifacts1.channel_id));
	assert!(server_ready.contains(&artifacts2.channel_id));

	let scid1 = client.short_channel_id(artifacts1.channel_id).expect("scid assigned to channel 1");
	let scid2 = client.short_channel_id(artifacts2.channel_id).expect("scid assigned to channel 2");
	assert_ne!(scid1, scid2, "channels confirmed at the same height but different index_in_block must get distinct SCIDs");
}

/// Lifetime stability of the synthesized SCID across a restart, for BOTH
/// the funder and the acceptor side (exercising both directions of
/// `ChannelManagerReadArgs` deserialization). Opens + confirms a channel,
/// makes a payment so there's real state worth preserving, restarts first
/// the server then the client from persisted `ChannelManager` +
/// `ChannelMonitor` bytes (same seed, a freshly bumped starting time -- see
/// `Node::restart_from_persisted`), re-feeds the *exact* same funding
/// confirmation at the *exact* same position to each as it comes back up,
/// reconnects, and asserts the SCID comes back byte-identical on both sides
/// and a fresh payment in EACH direction still completes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_reload_refeed_same_position_keeps_scid() {
	let (mut client, mut server, mut chain) = common::setup_two_nodes().await;

	let artifacts =
		common::open_and_confirm_channel(&mut client, &mut server, &mut chain, 1_000_000, 0, 0x21)
			.await;
	let funding_height = chain.height();

	// Real state worth preserving across the reload (advances the
	// commitment number, moves the balance, etc.).
	common::send_and_claim_payment(&mut client, &mut server, 20_000_000).await;

	let old_server_scid =
		server.short_channel_id(artifacts.channel_id).expect("scid assigned before reload");
	let old_client_scid =
		client.short_channel_id(artifacts.channel_id).expect("scid assigned before reload");
	assert_eq!(old_client_scid, old_server_scid, "sanity: both sides agreed before reload too");

	// Restart the server (the acceptor side) first. The returned node is
	// dormant: re-feed the exact same funding confirmation at the exact
	// same position before starting its pump, then reconnect -- in that
	// order, per `Node::restart_from_persisted`'s contract.
	server = server.restart_from_persisted(&client).await;
	chain.refeed_to(&server, funding_height, &[(1, &artifacts.bridge_tx)]);
	server.start_pump();
	common::reconnect(&mut client, &mut server).await;

	common::wait_until(
		|| {
			server
				.channel_manager
				.list_usable_channels()
				.iter()
				.any(|c| c.channel_id == artifacts.channel_id)
		},
		Duration::from_secs(10),
	)
	.await;
	common::wait_until(
		|| {
			client
				.channel_manager
				.list_usable_channels()
				.iter()
				.any(|c| c.channel_id == artifacts.channel_id)
		},
		Duration::from_secs(10),
	)
	.await;

	assert_eq!(
		server.short_channel_id(artifacts.channel_id),
		Some(old_server_scid),
		"server's SCID must be lifetime-stable across its own reload + identical-position refeed"
	);
	assert_eq!(
		client.short_channel_id(artifacts.channel_id),
		Some(old_client_scid),
		"client should still see the same SCID after only the server restarted"
	);

	// A fresh payment in each direction after the server's restart.
	common::send_and_claim_payment(&mut client, &mut server, 5_000_000).await;
	common::send_and_claim_payment(&mut server, &mut client, 3_000_000).await;

	// Now restart the CLIENT (the funder / outbound side) too, exercising
	// the other `ChannelManagerReadArgs` deserialization path.
	client = client.restart_from_persisted(&server).await;
	chain.refeed_to(&client, funding_height, &[(1, &artifacts.bridge_tx)]);
	client.start_pump();
	common::reconnect(&mut client, &mut server).await;

	common::wait_until(
		|| {
			client
				.channel_manager
				.list_usable_channels()
				.iter()
				.any(|c| c.channel_id == artifacts.channel_id)
		},
		Duration::from_secs(10),
	)
	.await;
	common::wait_until(
		|| {
			server
				.channel_manager
				.list_usable_channels()
				.iter()
				.any(|c| c.channel_id == artifacts.channel_id)
		},
		Duration::from_secs(10),
	)
	.await;

	assert_eq!(
		client.short_channel_id(artifacts.channel_id),
		Some(old_client_scid),
		"client's SCID must be lifetime-stable across its own reload + identical-position refeed"
	);
	assert_eq!(
		server.short_channel_id(artifacts.channel_id),
		Some(old_server_scid),
		"server should still see the same SCID after the client also restarted"
	);

	// A fresh payment in each direction after BOTH sides have restarted.
	common::send_and_claim_payment(&mut client, &mut server, 4_000_000).await;
	common::send_and_claim_payment(&mut server, &mut client, 2_000_000).await;
}

/// Peers need NOT agree on the synthesized SCID position. Feeds the
/// identical funding transaction at `index_in_block = 1` on the client and
/// `index_in_block = 7` on the server: both reach `ChannelReady`, end up
/// with DIFFERENT (each locally valid) SCIDs, and a payment still completes
/// normally -- the position is pure local bookkeeping fiction (there is no
/// real chain to disagree about).
///
/// Also pins the alias mechanics this relies on: neither side ever
/// configured announcement, both expose an `inbound_scid_alias`
/// unconditionally (independent of the disagreement above, since aliases
/// are chosen locally at open time before any confirmation), and a payment
/// built by hand (route-hint style) around the COUNTERPARTY-PROVIDED alias
/// -- rather than the real, here disagreed-upon, SCID -- still gets
/// delivered, proving the alias is what actually routes a direct payment.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_peers_disagree_on_scid_position() {
	let (mut client, mut server, mut chain) = common::setup_two_nodes().await;

	let artifacts =
		common::open_channel_up_to_pending(&mut client, &mut server, 1_000_000, 0, 0x22).await;

	chain.mine_block_asymmetric(
		&client,
		&[(1, &artifacts.bridge_tx)],
		&server,
		&[(7, &artifacts.bridge_tx)],
	);

	let client_ready =
		common::expect_event!(client.events, Duration::from_secs(10), Event::ChannelReady { .. });
	match &client_ready {
		Event::ChannelReady { channel_id, .. } => assert_eq!(*channel_id, artifacts.channel_id),
		_ => unreachable!(),
	}
	let server_ready =
		common::expect_event!(server.events, Duration::from_secs(10), Event::ChannelReady { .. });
	match &server_ready {
		Event::ChannelReady { channel_id, .. } => assert_eq!(*channel_id, artifacts.channel_id),
		_ => unreachable!(),
	}

	assert_eq!(client.channel_manager.list_usable_channels().len(), 1);
	assert_eq!(server.channel_manager.list_usable_channels().len(), 1);

	let client_scid = client.short_channel_id(artifacts.channel_id).expect("client scid");
	let server_scid = server.short_channel_id(artifacts.channel_id).expect("server scid");
	assert_ne!(
		client_scid, server_scid,
		"peers fed different index_in_block for the identical funding tx must end up with \
		 different SCIDs -- there is no real chain to agree on, and that's fine"
	);

	// A payment still completes normally despite the disagreement.
	common::send_and_claim_payment(&mut client, &mut server, 1_000_000).await;

	// Neither side is announced, and both expose an inbound alias
	// regardless of the position disagreement above -- aliases are chosen
	// locally at open time, before any confirmation exists at all.
	let client_channel = client
		.channel_manager
		.list_channels()
		.into_iter()
		.find(|c| c.channel_id == artifacts.channel_id)
		.expect("client channel");
	let server_channel = server
		.channel_manager
		.list_channels()
		.into_iter()
		.find(|c| c.channel_id == artifacts.channel_id)
		.expect("server channel");
	assert!(!client_channel.is_announced, "this channel was never configured to be announced");
	assert!(!server_channel.is_announced, "this channel was never configured to be announced");
	assert!(client_channel.inbound_scid_alias.is_some(), "client should expose an inbound_scid_alias");
	assert!(server_channel.inbound_scid_alias.is_some(), "server should expose an inbound_scid_alias");

	// The NEGOTIATED channel type's own `option_scid_alias` bit (distinct
	// from the always-on per-`ChannelDetails` alias fields above) reflects
	// what the production `UserConfig` ships: `negotiate_scid_privacy` is
	// set (a virtual funding has no canonical chain position, so no wire
	// reference may ride the real SCID), so the negotiated type claims it --
	// and the assertions around this one show the aliases carrying every
	// reference while each side's real SCID stays local fiction.
	let client_channel_type =
		client_channel.channel_type.as_ref().expect("channel_type present once ready");
	assert!(
		client_channel_type.supports_scid_privacy(),
		"the production config negotiates the option_scid_alias channel type"
	);

	// The value client uses to route OUTBOUND through this channel is,
	// mechanically, the very number server calls its "inbound" alias: it
	// was server's counterparty (client) who generated it and handed it to
	// server (via `channel_ready`) to advertise; client's own bookkeeping
	// just calls the same number "outbound" because that's the direction
	// client uses it in.
	let client_outbound_alias =
		client_channel.outbound_scid_alias.expect("client should expose an outbound_scid_alias");
	assert_eq!(
		Some(client_outbound_alias),
		server_channel.inbound_scid_alias,
		"client's outbound alias for this channel should equal the alias server was told to advertise for it"
	);
	assert_ne!(
		client_outbound_alias, client_scid,
		"the alias used to route must differ from client's own real (synthesized) SCID"
	);
	assert_ne!(
		client_outbound_alias, server_scid,
		"the alias used to route must differ from server's own real (synthesized) SCID"
	);

	// Pay once more, building the Route BY HAND with the final hop's
	// short_channel_id set to that alias (route-hint style) instead of
	// letting automatic pathfinding choose whatever it likes -- proving the
	// alias, not the real (and here, disagreed-upon) SCID, is what actually
	// gets a direct payment delivered.
	let amount_msat = 2_000_000;
	let (payment_hash, payment_secret) = server
		.channel_manager
		.create_inbound_payment(Some(amount_msat), 3600, None)
		.expect("create_inbound_payment");
	let route = Route {
		paths: vec![Path {
			hops: vec![RouteHop {
				pubkey: server.node_id,
				node_features: NodeFeatures::empty(),
				short_channel_id: client_outbound_alias,
				channel_features: ChannelFeatures::empty(),
				fee_msat: amount_msat,
				cltv_expiry_delta: 144,
				maybe_announced_channel: false,
			}],
			blinded_tail: None,
		}],
		route_params: None,
	};
	client
		.channel_manager
		.send_payment_with_route(
			route,
			payment_hash,
			RecipientOnionFields::secret_only(payment_secret),
			PaymentId(payment_hash.0),
		)
		.expect("send_payment_with_route via the counterparty-provided alias");

	let claimable =
		common::expect_event!(server.events, Duration::from_secs(10), Event::PaymentClaimable { .. });
	let preimage = match &claimable {
		Event::PaymentClaimable { purpose, .. } => {
			purpose.preimage().expect("preimage known for a create_inbound_payment invoice")
		},
		_ => unreachable!(),
	};
	server.channel_manager.claim_funds(preimage);
	common::expect_event!(server.events, Duration::from_secs(10), Event::PaymentClaimed { .. });
	common::expect_event!(client.events, Duration::from_secs(10), Event::PaymentSent { .. });
}

/// Pins the hazard that justifies having a real position allocator at all:
/// two channels to the same peer, both fed their funding confirmation at
/// the identical `(height, index_in_block)` -- hence the identical
/// synthesized `real_scid` -- on the SAME node. LDK's `short_to_chan_info`
/// bookkeeping asserts this can never happen for two distinct channels to
/// the same peer ("SCIDs should never collide"). That assert fires
/// synchronously inside `transactions_confirmed`/`best_block_updated` (via
/// `do_chain_event` -> `send_channel_ready!` -> `insert_short_channel_id!`),
/// i.e. on our own test thread as part of the direct `mine_block` call, so
/// it's directly catchable with `catch_unwind` -- no background-task
/// contortions needed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_same_position_collision_is_fatal() {
	let (mut client, mut server, mut chain) = common::setup_two_nodes().await;

	let artifacts1 =
		common::open_channel_up_to_pending(&mut client, &mut server, 1_000_000, 0, 0x23).await;
	let artifacts2 =
		common::open_channel_up_to_pending(&mut client, &mut server, 1_000_000, 0, 0x24).await;

	// Fully quiesce the client BEFORE provoking the panic: stop+await its
	// pump, disconnect its peer, and await its own socket task, so nothing
	// left running -- including `lightning-net-tokio`'s own internal
	// event-processing task -- can race the provoking call on the
	// ChannelManager lock the panic is about to poison.
	client.quiesce().await;

	// Both funding txs at index_in_block = 1 in the same block: identical
	// (height, index_in_block, txo_idx=0) for two DIFFERENT channels to the
	// same peer, on the same node. `client` is processed first inside
	// `mine_block`, so the panic fires there, synchronously, before
	// `server` is ever touched.
	let result = common::catch_panic_quietly(AssertUnwindSafe(|| {
		chain.mine_block(&client, &server, &[(1, &artifacts1.bridge_tx), (1, &artifacts2.bridge_tx)]);
	}));

	match result {
		Ok(()) => panic!(
			"expected LDK's duplicate-SCID assert to fire when two channels to the same peer \
			 are confirmed at the identical (height, index_in_block), but mine_block returned \
			 normally"
		),
		Err(payload) => {
			let message = payload
				.downcast_ref::<&str>()
				.map(|s| s.to_string())
				.or_else(|| payload.downcast_ref::<String>().cloned())
				.unwrap_or_else(|| "<non-string panic payload>".to_string());
			assert!(
				message.contains("SCIDs should never collide"),
				"panic fired, but with an unexpected message: {}",
				message
			);
		},
	}
}

/// The funder-side anti-malleability guard `build_bridge_tx`'s own doc
/// comment works around: LDK panics if the funder ever confirms a funding
/// transaction any of whose inputs carry an empty witness. Drives a fresh
/// channel to `ChannelPending` via manual funding using a bridge tx whose
/// input witness is deliberately left EMPTY, then feeds it confirmed on the
/// FUNDER (`client`, which is always the funder in this harness) and
/// catches the resulting panic exactly like the SCID-collision test.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_funder_panics_on_empty_witness_funding_confirmation() {
	let (mut client, mut server, mut chain) = common::setup_two_nodes().await;

	let temp_channel_id = client
		.channel_manager
		.create_channel(server.node_id, 1_000_000, 0, 0, None, None)
		.expect("create_channel");
	let open_request = common::expect_event!(
		server.events,
		Duration::from_secs(10),
		Event::OpenChannelRequest { .. }
	);
	let server_temp_id = match &open_request {
		Event::OpenChannelRequest { temporary_channel_id, .. } => *temporary_channel_id,
		_ => unreachable!(),
	};
	server
		.channel_manager
		.accept_inbound_channel(&server_temp_id, &client.node_id, 0, None)
		.expect("accept_inbound_channel");

	let funding_ready = common::expect_event!(
		client.events,
		Duration::from_secs(10),
		Event::FundingGenerationReady { .. }
	);
	let output_script = match &funding_ready {
		Event::FundingGenerationReady { output_script, .. } => output_script.clone(),
		_ => unreachable!(),
	};

	// Same shape as `common::build_bridge_tx`, but with the dummy input's
	// witness left EMPTY.
	let bridge_tx = common::build_bridge_tx_with_empty_witness(1_000_000, output_script, 0x25);
	let funding_outpoint =
		lightning::chain::transaction::OutPoint { txid: bridge_tx.compute_txid(), index: 0 };
	client
		.channel_manager
		.unsafe_manual_funding_transaction_generated(temp_channel_id, server.node_id, funding_outpoint)
		.expect("unsafe_manual_funding_transaction_generated");
	common::expect_event!(
		client.events,
		Duration::from_secs(10),
		Event::FundingTxBroadcastSafe { .. }
	);
	common::expect_event!(client.events, Duration::from_secs(10), Event::ChannelPending { .. });
	common::expect_event!(server.events, Duration::from_secs(10), Event::ChannelPending { .. });

	// Fully quiesce the funder BEFORE provoking the panic (see the same
	// note in `test_same_position_collision_is_fatal`).
	client.quiesce().await;

	let result = common::catch_panic_quietly(AssertUnwindSafe(|| {
		chain.mine_block(&client, &server, &[(1, &bridge_tx)]);
	}));

	match result {
		Ok(_) => panic!(
			"expected the funder-side anti-malleability guard to panic on an empty-witness \
			 funding confirmation, but mine_block returned normally"
		),
		Err(payload) => {
			let message = payload
				.downcast_ref::<&str>()
				.map(|s| s.to_string())
				.or_else(|| payload.downcast_ref::<String>().cloned())
				.unwrap_or_else(|| "<non-string panic payload>".to_string());
			assert!(
				message.contains("funding_transaction_generated with bogus transaction"),
				"panic fired, but with an unexpected message: {}",
				message
			);
		},
	}
}

/// The "upgrade" shape: a funding confirmation discovered at an OLDER,
/// already-mined height, well after the real chain tip has advanced past
/// it, fed via `transactions_confirmed` alone (no matching
/// `best_block_updated`, since the node's tracked best block is already
/// ahead and must stay there). Confirmation depth is computed against the
/// already-known best block, so `minimum_depth = 1` is satisfied purely by
/// `depth = tip - height + 1` and the channel reaches `ChannelReady` from
/// this single call; `current_best_block()` must never regress to the
/// historical height, and a payment completes normally afterward.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_virtual_confirmation_at_historical_height() {
	let (mut client, mut server, mut chain) = common::setup_two_nodes().await;

	let artifacts =
		common::open_channel_up_to_pending(&mut client, &mut server, 1_000_000, 0, 0x26).await;

	// A position that will remain undiscovered while the real tip moves
	// well past it.
	let (_, historical_height) = chain.mine_block(&client, &server, &[]);
	chain.mine_empty(&client, &server, 20);
	let advanced_tip_height = chain.height();
	assert_eq!(client.channel_manager.current_best_block().height, advanced_tip_height);
	assert_eq!(server.channel_manager.current_best_block().height, advanced_tip_height);

	// Discover the funding confirmation at that now-historical height --
	// transactions_confirmed only, deliberately no best_block_updated.
	chain.feed_historical(&client, historical_height, &[(1, &artifacts.bridge_tx)]);
	chain.feed_historical(&server, historical_height, &[(1, &artifacts.bridge_tx)]);

	common::expect_event!(client.events, Duration::from_secs(10), Event::ChannelReady { .. });
	common::expect_event!(server.events, Duration::from_secs(10), Event::ChannelReady { .. });

	// current_best_block must never have regressed to the historical
	// height: feed_historical never touches it.
	assert_eq!(
		client.channel_manager.current_best_block().height,
		advanced_tip_height,
		"current_best_block must never regress from feeding a historical confirmation"
	);
	assert_eq!(server.channel_manager.current_best_block().height, advanced_tip_height);
	assert_eq!(client.channel_manager.current_best_block().block_hash, chain.tip_hash());
	assert_eq!(server.channel_manager.current_best_block().block_hash, chain.tip_hash());

	assert_eq!(client.channel_manager.list_usable_channels().len(), 1);
	assert_eq!(server.channel_manager.list_usable_channels().len(), 1);

	common::send_and_claim_payment(&mut client, &mut server, 1_000_000).await;
}

/// The production event driver (`bark_channels::driver::run`, composing
/// `lightning-background-processor`'s async processor) can be a node's whole
/// background life. With the server's hand-rolled pump stopped, the driver
/// alone carries an open to readiness on both sides, moves payments in both
/// directions (pinning that the processor drives pending HTLC forwards and
/// peer events itself), persists the singleton manager blob through the
/// async `KVStore`, and returns `Ok` promptly when the shutdown token
/// cancels.
#[tokio::test(flavor = "multi_thread")]
async fn test_background_processor_drives_node() {
	let (mut client, mut server, mut chain) = common::setup_two_nodes().await;

	// The server switches from the harness pump to the production driver.
	server.stop_pump().await;
	let store = Arc::new(MemoryKVStore::new());
	let shutdown = CancellationToken::new();
	let driver = tokio::spawn(bark_channels::driver::run(
		store.clone() as bark_channels::driver::ManagerStore,
		server.driver_event_forwarder(),
		server.channel_manager.clone(),
		server.chain_monitor.clone(),
		server.peer_manager.clone(),
		server.logger.clone() as bark_channels::node::NodeLogger,
		shutdown.clone(),
	));

	// Open to readiness on both sides, entirely driver-driven on the server.
	let artifacts =
		common::open_and_confirm_channel(&mut client, &mut server, &mut chain, 1_000_000, 0, 0x61)
			.await;
	let funding_height = chain.height();

	// Payments in both directions (within the default 10% in-flight cap):
	// the second leg has the driver-driven node SENDING, the first has it
	// claiming.
	common::send_and_claim_payment(&mut client, &mut server, 50_000_000).await;
	common::send_and_claim_payment(&mut server, &mut client, 20_000_000).await;

	// The driver persisted the manager blob through the async KVStore.
	common::wait_until(
		|| {
			store
				.get(
					CHANNEL_MANAGER_PERSISTENCE_PRIMARY_NAMESPACE,
					CHANNEL_MANAGER_PERSISTENCE_SECONDARY_NAMESPACE,
					CHANNEL_MANAGER_PERSISTENCE_KEY,
				)
				.is_some()
		},
		Duration::from_secs(10),
	)
	.await;
	assert!(store.num_writes() > 0);

	// Quiesce the transport BEFORE pinning shutdown: the exit-path manager
	// snapshot happens at cancellation, so peer traffic still trickling in
	// during the gated window below (e.g. a lagging final revoke_and_ack)
	// would advance the monitors past the blob the reload uses -- the
	// quiesce-before-snapshot contract, exercised for real.
	server.quiesce().await;

	// Manager persistence is genuinely asynchronous and the driver's exit
	// path AWAITS one final manager write: hold the store's write gate,
	// cancel, and the driver must stay alive until that write completes --
	// "the loop exited" never implies "the manager is durable" until the
	// store says so.
	let gate = store.hold_writes().await;
	shutdown.cancel();
	tokio::time::sleep(Duration::from_millis(300)).await;
	assert!(
		!driver.is_finished(),
		"driver must not report done while its final manager write is still in flight"
	);
	drop(gate);

	// With the gate released, the driver's life ends cleanly.
	let result = tokio::time::timeout(Duration::from_secs(10), driver)
		.await
		.expect("driver should exit promptly once the shutdown token cancels")
		.expect("driver task should not panic");
	result.expect("driver should exit Ok on shutdown");

	// The blob the driver wrote is a valid reload source: restart the
	// server from it (monitors from its own persister), re-feed the same
	// funding confirmation at the same position, reconnect, and a fresh
	// payment still completes -- the restart lifecycle composed with the
	// driver's persistence.
	let blob = store
		.get(
			CHANNEL_MANAGER_PERSISTENCE_PRIMARY_NAMESPACE,
			CHANNEL_MANAGER_PERSISTENCE_SECONDARY_NAMESPACE,
			CHANNEL_MANAGER_PERSISTENCE_KEY,
		)
		.expect("manager blob present after shutdown");
	let mut server = server.restart_from_manager_bytes(&client, blob).await;
	chain.refeed_to(&server, funding_height, &[(1, &artifacts.bridge_tx)]);
	server.start_pump();
	common::reconnect(&mut client, &mut server).await;
	common::send_and_claim_payment(&mut client, &mut server, 10_000_000).await;
}

/// `node::reload` is fail-fast and total: corrupt persisted bytes must
/// panic -- continuing with a fresh manager would silently drop the
/// justice monitors -- and an honest reload re-registers EVERY persisted
/// monitor with the fresh chain monitor before returning, dormant.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_reload_fail_fast_and_watches_every_monitor() {
	let (mut client, mut server, mut chain) = common::setup_two_nodes().await;

	// Two channels with real state, so the reload has two monitors to
	// restore and non-trivial bytes to corrupt.
	let chan_a =
		common::open_and_confirm_channel(&mut client, &mut server, &mut chain, 1_000_000, 0, 0x71)
			.await;
	let chan_b =
		common::open_and_confirm_channel(&mut client, &mut server, &mut chain, 800_000, 0, 0x72)
			.await;
	common::send_and_claim_payment(&mut client, &mut server, 30_000_000).await;

	// Fully quiesce BOTH transports before snapshotting: stopping the
	// pumps alone is not quiescence -- the lightning-net-tokio socket
	// tasks keep processing inbound peer traffic on their own (e.g. a
	// lagging final revoke_and_ack), which could advance state past the
	// snapshot.
	server.quiesce().await;
	common::wait_until(
		|| client.peer_manager.list_peers().is_empty(),
		Duration::from_secs(10),
	)
	.await;
	client.quiesce().await;
	let manager_bytes = bark_channels::node::serialize_channel_manager(&server.channel_manager);
	let monitor_bytes: Vec<Vec<u8>> =
		server.persister.all_serialized().into_iter().map(|(_, bytes)| bytes).collect();
	assert_eq!(monitor_bytes.len(), 2, "one persisted monitor per channel");

	let reload_with = |manager: Vec<u8>, monitors: Vec<Vec<u8>>| {
		let sequencer = Arc::new(std::sync::atomic::AtomicU64::new(0));
		bark_channels::node::reload(
			bark_channels::node::Seams {
				broadcaster: Arc::new(common::CaptureBroadcaster::new(sequencer)),
				fee_estimator: Arc::new(common::TestFeeEstimator),
				logger: Arc::new(common::TestLogger::new("reload")),
				persist: Arc::new(common::InMemoryPersist::new()),
			},
			Arc::new(lightning::sign::KeysManager::new(&[0x02; 32], 2, 0, false)),
			common::base_user_config(1),
			bitcoin::Network::Regtest,
			&manager,
			monitors,
			common::CURRENT_TIMESTAMP,
			&[0x02; 32],
		)
	};

	// Corrupt manager bytes: reload must panic, not limp on.
	let mut corrupt_manager = manager_bytes.clone();
	corrupt_manager.truncate(corrupt_manager.len() / 2);
	let monitors = monitor_bytes.clone();
	let result = common::catch_panic_quietly(AssertUnwindSafe(|| {
		reload_with(corrupt_manager, monitors)
	}));
	assert!(result.is_err(), "corrupt ChannelManager bytes must panic the reload");

	// One corrupt monitor among good ones: same fail-fast.
	let mut corrupt_monitors = monitor_bytes.clone();
	let half = corrupt_monitors[0].len() / 2;
	corrupt_monitors[0].truncate(half);
	let manager = manager_bytes.clone();
	let result = common::catch_panic_quietly(AssertUnwindSafe(|| {
		reload_with(manager, corrupt_monitors)
	}));
	assert!(result.is_err(), "a corrupt ChannelMonitor must panic the reload");

	// The honest reload restores BOTH channels, watches BOTH monitors, and
	// broadcasts nothing (dormant).
	let handles = reload_with(manager_bytes, monitor_bytes);
	assert_eq!(handles.chain_monitor.list_monitors().len(), 2);
	let ids: HashSet<_> = handles
		.channel_manager
		.list_channels()
		.into_iter()
		.map(|c| c.channel_id)
		.collect();
	assert!(ids.contains(&chan_a.channel_id) && ids.contains(&chan_b.channel_id));
}
