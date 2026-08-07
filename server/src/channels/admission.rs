//! Open-by-upgrade admission: the server half of the two-sided open-time
//! checks.
//!
//! Reached from the arkoor cosign endpoint when a package part carries the
//! channel fields (a channel id and the user's bridge nonce). Every check
//! runs before the transfer cosign marks the input spent, and an admission
//! refusal leaves no Ark state mutation — the LDK pending channel from the
//! accepted open exists regardless and is reaped by the open state
//! machine, never by admission. Once the checks pass, nothing after the
//! spent-marking is client-rejectable: a spent-marked input with a lost
//! response is recovered by the arkoor retry rule, not stranded.

use anyhow::Context;
use bitcoin::hashes::hex::DisplayHex;
use bitcoin::secp256k1::PublicKey;
use bitcoin::{Amount, ScriptBuf, TxOut};

use ark::arkoor::{BridgeCosignResponse, ChannelAuthorization};
use ark::arkoor::package::{ArkoorPackageCosignRequest, ArkoorPackageCosignResponse};
use ark::{Vtxo, VtxoId, VtxoPolicy};
use ark::vtxo::Full;

use crate::arkoor::ArkoorCosignRequestValidationParams;
use crate::database::channels::ChannelStateRow;
use crate::error::ContextExt;
use crate::Server;

/// Splitting a channel closed cooperatively needs a checkpointed downgrade
/// cosignable for the channel's whole life, and no refresh exists to buy
/// depth back — so an open must leave that headroom below the pinned
/// bound.
pub(crate) const SPLIT_HEADROOM: u16 = 2;

impl Server {
	pub(crate) async fn cosign_oor_upgrade(
		&self,
		request: ArkoorPackageCosignRequest<VtxoId>,
		part_idx: usize,
	) -> anyhow::Result<ArkoorPackageCosignResponse> {
		let subsystem = self.channels()
			.badarg("this server does not accept channels")?
			.clone();

		let bridge_request = request.requests.get(part_idx)
			.badarg("channel part index out of range")?
			.bridge.clone()
			.badarg("channel part carries no bridge fields")?;
		let channel_id_hex = bridge_request.channel_id.as_hex().to_string();

		// An upgrade is a self-spend of `pubkey` VTXOs; every other input
		// policy is refused exactly as on the generic endpoint.
		let input_vtxo_ids = request.inputs().cloned().collect::<Vec<VtxoId>>();
		let input_vtxo_states =
			self.db.read(async |t| t.get_user_vtxos_by_id(&input_vtxo_ids).await).await?;
		for v in &input_vtxo_states {
			if !matches!(v.vtxo.policy(), VtxoPolicy::Pubkey(..)) {
				return badarg!(
					"upgrade inputs must be pubkey VTXOs; input {} is not", v.vtxo_id,
				);
			}
		}
		let request = request
			.set_vtxos(input_vtxo_states.iter().map(|v| v.vtxo.clone()))?;

		// Destination discipline: exactly one channel-funding destination
		// in the package, on the part that carries the channel fields (the
		// builder refuses isolated/split channel destinations
		// structurally; this is the request-level count for a clean
		// error).
		let part = request.requests.get(part_idx).badarg("channel part index out of range")?;
		let on_part = part.outputs.iter()
			.filter(|o| matches!(o.policy, VtxoPolicy::ChannelFunding(..)))
			.count();
		let total: usize = request.requests.iter()
			.map(|r| r.outputs.iter()
				.filter(|o| matches!(o.policy, VtxoPolicy::ChannelFunding(..)))
				.count())
			.sum();
		if on_part != 1 || total != 1 {
			return badarg!(
				"an upgrade package must carry exactly one channel-funding destination, on \
				 the part carrying the channel fields (found {} on the part, {} total)",
				on_part, total,
			);
		}

		// The self-spend binding: the destination's user key is the input's
		// user key — the requester is at once the arkoor sender and the
		// channel user.
		let dest = part.outputs.iter()
			.find(|o| matches!(o.policy, VtxoPolicy::ChannelFunding(..)))
			.expect("counted above");
		let dest_user_pubkey = dest.policy.user_pubkey();
		if dest_user_pubkey != part.input.policy().user_pubkey() {
			return badarg!(
				"the channel-funding destination's user key must equal the input's user key \
				 (an upgrade is a self-spend)",
			);
		}
		let channel_input_id = part.input.id();
		let input_exit_delta = part.input.exit_delta();

		// The checkpoint carve-out: a single-part package whose destination
		// set is exactly the one channel-funding output degenerates the
		// checkpoint to a pass-through hop, so `use_checkpoint = false` is
		// accepted there; every other shape follows ordinary checkpoint
		// policy.
		let pass_through = request.requests.len() == 1
			&& part.outputs.len() == 1
			&& part.isolated_outputs.is_empty();
		let use_checkpoints = if pass_through { part.use_checkpoint } else { true };

		// The channel must be one this server is currently opening.
		let row = self.db.read(async |t| t.get_channel_state(&channel_id_hex).await).await?
			.badarg("channel_id names no channel this server is opening")?;

		let validation = ArkoorCosignRequestValidationParams {
			use_checkpoints,
			max_outputs_per_input: self.config.max_arkoor_fanout,
			disallow_unnecessary_dust: true,
			max_input_exit_depth: Some(self.config.max_vtxo_exit_depth),
		};
		let builder = self
			.validate_cosign_request(validation, request, ChannelAuthorization::UpgradeOutput)
			.badarg("invalid cosign request")?;

		// Every admission value below is decoded from the RECONSTRUCTED
		// output — never from request metadata.
		let channel_vtxo = builder.build_unsigned_vtxos()
			.find(|v| matches!(v.policy(), VtxoPolicy::ChannelFunding(..)))
			.expect("the package carries exactly one channel-funding destination");
		let backing_vtxo_id = channel_vtxo.id().to_string();
		// The key the bridge signs against comes from the reconstruction,
		// like every other admitted value (the request-level self-spend
		// check above is a screen, not the authority).
		let channel_user_pubkey = channel_vtxo.policy().user_pubkey();

		// A fast state screen for a clean early error; the AUTHORITATIVE
		// state decision repeats under the row lock in the commit
		// transaction below.
		match row.open_state.as_str() {
			"awaiting_upgrade" => {},
			"cosigned" if row.backing_vtxo.as_deref() == Some(backing_vtxo_id.as_str()) => {},
			state => {
				return badarg!(
					"refusing to upgrade into channel {}: channel is {} (not awaiting its \
					 upgrade)",
					channel_id_hex, state,
				);
			},
		}

		// Capture the subsystem's scan epoch BEFORE any chain-dependent
		// screen (the runway read, the exited-input check, the viability
		// walk). The commit below re-checks it unchanged under
		// `chain_lock`: since the watch row does not exist yet, a scan
		// (block or reorg) between here and the insert would be judged by
		// nothing, so if the epoch moved the whole cosign aborts
		// transiently and the client retries.
		let epoch_at_screen = subsystem.scan_epoch();
		self.admit_channel_vtxo(&subsystem, &row, &channel_vtxo, input_exit_delta)?;

		// Reconstruct the canonical bridge and bind it to LDK's assigned
		// funding outpoint. The redeem script was recorded from the
		// funding event; its parse also validates the canonical BOLT-3
		// 2-of-2 shape.
		let redeem_hex = row.funding_redeem_script.as_deref()
			.badarg("channel establishment incomplete: no funding script recorded")?;
		let redeem = ScriptBuf::from_hex(redeem_hex).context("stored funding script")?;
		let (funding_pk_1, funding_pk_2) = parse_funding_redeemscript(&redeem)
			.badarg("recorded funding script is not the canonical 2-of-2")?;
		let bridge = ark::channel::bridge_tx(
			channel_vtxo.point(),
			channel_vtxo.amount(),
			funding_pk_1,
			funding_pk_2,
			input_exit_delta,
		);
		let bridge_txid = bridge.compute_txid().to_string();
		if row.funding_txid.as_deref() != Some(bridge_txid.as_str()) || row.funding_vout != Some(0)
		{
			return badarg!(
				"refusing to upgrade into channel {}: the assigned funding outpoint {}:{} != \
				 the reconstructed bridge's {}:0",
				channel_id_hex,
				row.funding_txid.as_deref().unwrap_or("<none>"),
				row.funding_vout.map(|v| v.to_string()).unwrap_or_else(|| "<none>".into()),
				bridge_txid,
			);
		}
		// The bridge's out0 IS the canonical funding output by
		// construction; assert the value equality explicitly all the same.
		assert_eq!(bridge.output[0].value, channel_vtxo.amount());

		// Admission passed. Everything that persists — the spent-marking,
		// the cosigned transition and the watch duty — commits in ONE
		// transaction, with the channel row locked and the input rows
		// re-read fresh under it: a refusal there rolls the whole exchange
		// back untouched, and past its commit nothing is
		// client-rejectable.
		let vtxo_guard = self.vtxos_in_flux.try_lock(builder.input_ids()).map_err(|e| {
			slog!(ArkoorInputAlreadyInFlux, vtxo: e.id);
			badarg_err!("some VTXO is already locked by another process: {}", e.id)
		})?;
		self.check_vtxos_not_exited(builder.input_ids()).await?;
		// The input's exit chain must still be constructible on-chain: an
		// already-swept ancestor makes the whole open stillborn (the
		// authoritative re-check runs at registration, under the lock).
		let channel_input = input_vtxo_states.iter()
			.find(|v| v.vtxo_id == channel_input_id)
			.expect("the channel part's input was fetched with the rest");
		if let Some(outpoint) = crate::channels::registration::exit_chain_foreclosed(
			&self.bitcoind, &channel_input.vtxo,
		).await? {
			return badarg!(
				"refusing to upgrade: the input's exit chain is foreclosed on-chain \
				 (ancestor output {} is spent)",
				outpoint,
			);
		}

		let chain_tip = self.chain_tip().height;
		let spend_map: std::collections::HashMap<VtxoId, bitcoin::Txid> =
			builder.spend_info().collect();
		let response_txid = spend_map.get(&channel_input_id)
			.expect("the channel part's input is spent by the package")
			.to_string();
		let update = crate::database::tree::VtxoTreeUpdate::new()
			.upsert_unsigned_tx(builder.virtual_transactions())
			.insert_oor_spent_vtxos(builder.build_unsigned_internal_vtxos())
			.insert_unregistered_vtxos(
				builder.build_unsigned_vtxos().map(ark::ServerVtxo::from),
			)
			.mark_vtxos_oor_spent(builder.input_spend_info());
		{
			let channel_id_hex = channel_id_hex.clone();
			let backing_vtxo_id = backing_vtxo_id.clone();
			let input_vtxo_ids = input_vtxo_ids.clone();
			let spend_map = spend_map.clone();
			let input_id_hex = channel_input_id.to_string();
			let pinned_delta = input_exit_delta as i32;
			let pinned_max = self.config.max_vtxo_exit_depth as i32;
			// Serialize the watch-row insert against block delivery: under
			// `chain_lock` no scan can be running, and the marker re-check
			// proves none ran since the screens above.
			let _chain = subsystem.lock_chain().await;
			if subsystem.scan_epoch() != epoch_at_screen {
				return crate::error::retryable_conflict!(
					"the chain view changed during admission; retry",
				);
			}
			self.db.write(async move |t| {
				let Some(row) = t.get_channel_state_locked(&channel_id_hex).await? else {
					// A concurrent close or reap won the row lock and the
					// row is gone: the same client-shaped refusal as any
					// other authoritative state decision.
					return badarg!(
						"channel_id names no channel this server is opening (closed during \
						 admission)",
					);
				};
				let fresh = match row.open_state.as_str() {
					"awaiting_upgrade" => true,
					"cosigned"
						if row.backing_vtxo.as_deref() == Some(backing_vtxo_id.as_str()) =>
					{
						false
					},
					state => {
						return badarg!(
							"refusing to upgrade into channel {}: channel is {} (not \
							 awaiting its upgrade)",
							channel_id_hex, state,
						);
					},
				};
				// A fresh, LOCKED view of the inputs under this same
				// transaction: a ban or spend that landed during admission
				// refuses here, before anything is marked, and none can
				// land between this read and the commit.
				let states = t.get_user_vtxos_by_id_locked(&input_vtxo_ids).await?;
				for v in &states {
					let spending_txid = spend_map.get(&v.vtxo_id)
						.context("missing spend info for input vtxo")?;
					v.check_spendable_for_oor(chain_tip, *spending_txid)?;
				}
				t.execute_vtxo_tree_update(update).await?;
				if fresh {
					let transitioned = t.transition_channel_cosigned(
						&channel_id_hex,
						pinned_delta,
						pinned_max,
						&backing_vtxo_id,
						&input_id_hex,
						&[response_txid],
					).await?;
					anyhow::ensure!(transitioned, "row state changed under its own lock");
				}
				Ok(())
			}).await?;
		}
		drop(vtxo_guard);
		// The bridge must stay invisible to the node until registration
		// feeds it. This is the ONE insertion point: the txid here is the
		// server's own reconstruction — authenticated, unlike the
		// peer-declared funding txid at `ChannelPending` — and it goes on
		// the filter before the partial that could complete the bridge
		// leaves the building.
		subsystem.withhold_funding_confirmations(bridge.compute_txid());
		// Only now it's safe to sign.
		let builder = builder.server_cosign(self.server_key.leak_ref())
			.context("failed to sign arkoor")?;

		// The bridge partial: a fresh nonce every session — a byte-identical
		// duplicate request is re-signed fresh, never replayed from a
		// nonce store.
		let channel_vtxo_txout = TxOut {
			value: channel_vtxo.amount(),
			script_pubkey: channel_vtxo.output_script_pubkey(),
		};
		let sighash = ark::channel::bridge_sighash(&bridge, channel_vtxo_txout);
		let (server_pub_nonce, server_partial_sig) = ark::channel::server_cosign_bridge(
			self.server_key.leak_ref(),
			channel_user_pubkey,
			&bridge_request.pub_nonce,
			channel_vtxo.output_taproot().tap_tweak(),
			sighash,
		);

		slog!(ArkoorCosign, input_ids: input_vtxo_ids,
			output_ids: builder.build_unsigned_vtxos().map(|v| v.id()).collect(),
			amount: input_vtxo_states.iter().map(|v| v.vtxo.amount()).sum(),
		);
		tracing::info!(
			"channels: cosigned upgrade into channel {} backed by {}",
			channel_id_hex, backing_vtxo_id,
		);

		let mut response = builder.cosign_response();
		response.responses[part_idx].bridge = Some(BridgeCosignResponse {
			pub_nonce: server_pub_nonce,
			partial_sig: server_partial_sig,
		});
		Ok(response)
	}

	/// The reconstructed-output admission checks: negotiated-amount
	/// equality, the pinned timing parameters, depth with the split
	/// headroom, and the runway against the exit-possibility floor.
	fn admit_channel_vtxo(
		&self,
		subsystem: &crate::channels::ChannelsSubsystem,
		row: &ChannelStateRow,
		channel_vtxo: &Vtxo<Full>,
		input_exit_delta: u16,
	) -> anyhow::Result<()> {
		// The negotiated-amount equality: the bridge txid commits the
		// value, but every commitment is signed over the NEGOTIATED
		// amount — a mismatch yields commitments unusable against the real
		// output.
		if channel_vtxo.amount() != Amount::from_sat(row.funding_satoshis as u64) {
			return badarg!(
				"refusing to upgrade into channel {}: channel-funding destination ({}) != the \
				 negotiated funding amount ({} sat)",
				row.channel_id, channel_vtxo.amount(), row.funding_satoshis,
			);
		}

		// The pinned exit delta is the input's decoded delta, inherited by
		// the new scope; the destination the client built must carry it.
		if channel_vtxo.exit_delta() != input_exit_delta {
			return badarg!(
				"refusing to upgrade into channel {}: the destination's exit_delta ({}) != \
				 the input's ({})",
				row.channel_id, channel_vtxo.exit_delta(), input_exit_delta,
			);
		}

		// Depth, with the split headroom below the pinned bound: no
		// refresh exists for a channel VTXO, so the worst-case
		// checkpointed downgrade split must stay cosignable for the
		// channel's whole life.
		let pinned_max_depth = self.config.max_vtxo_exit_depth;
		let depth_budget = pinned_max_depth.checked_sub(SPLIT_HEADROOM)
			.badarg("max_vtxo_exit_depth leaves no room for the downgrade split")?;
		if channel_vtxo.exit_depth() > depth_budget {
			return badarg!(
				"refusing to upgrade into channel {}: resulting exit depth {} exceeds the \
				 pinned bound {} less the split headroom {}; refresh the input first",
				row.channel_id, channel_vtxo.exit_depth(), pinned_max_depth, SPLIT_HEADROOM,
			);
		}

		// Runway against the exit-possibility floor: the exit chain's
		// serial climb plus the bridge's relative delay plus the claim
		// slack must fit inside the scope's remaining lifetime, or the
		// channel could not be unrolled before its expiry at all.
		let floor = (pinned_max_depth as u32)
			.checked_add(input_exit_delta as u32)
			.and_then(|f| f.checked_add(subsystem.config().cltv_claim_slack as u32))
			.badarg("unrepresentable timing profile")?;
		u16::try_from(floor).ok()
			.badarg("timing floor does not fit the BOLT cltv_expiry_delta width")?;
		let tip_height = self.chain_tip().height;
		let runway = channel_vtxo.expiry_height().saturating_sub(tip_height);
		if runway <= floor {
			return badarg!(
				"refusing to upgrade into channel {}: remaining runway ({} blocks to expiry \
				 {}) does not exceed the exit-possibility floor ({})",
				row.channel_id, runway, channel_vtxo.expiry_height(), floor,
			);
		}

		Ok(())
	}
}

/// Parses the two pubkeys out of a canonical BOLT-3 2-of-2 funding
/// redeemscript, verifying the shape by rebuilding it.
pub(crate) fn parse_funding_redeemscript(script: &ScriptBuf) -> Option<(PublicKey, PublicKey)> {
	let bytes = script.as_bytes();
	// OP_2 (0x52) PUSH33 pk1 PUSH33 pk2 OP_2 OP_CHECKMULTISIG (0xae)
	if bytes.len() != 71 {
		return None;
	}
	let pk1 = PublicKey::from_slice(&bytes[2..35]).ok()?;
	let pk2 = PublicKey::from_slice(&bytes[36..69]).ok()?;
	let rebuilt = lightning::ln::chan_utils::make_funding_redeemscript(&pk1, &pk2);
	(rebuilt.as_bytes() == bytes).then_some((pk1, pk2))
}
