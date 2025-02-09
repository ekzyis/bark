

use std::error::Error as StdError;

use anyhow::{bail, Context};
use ark::util::WitnessExt;
use bdk_wallet::WalletPersister;
use bitcoin::sighash::{self, SighashCache};
use bitcoin::taproot::TaprootSpendInfo;
use bitcoin::{Amount, ScriptBuf, Sequence, TapSighash, Transaction, TxIn, TxOut, Witness};
use bitcoin::hashes::{sha256, Hash};
use bitcoin::secp256k1::{Keypair, PublicKey};

use ark::{fee, PaymentRequest, Vtxo};
use ark::musig;
use aspd_rpc as rpc;

use crate::Wallet;
use crate::persist::BarkPersister;



/// This vtxo type is not a common vtxo, but a special kind that we keep
/// separate outside the [Vtxo] enum.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Htlc {
	pub inputs: Vec<Vtxo>,
	pub preimage_pk: PublicKey,
	pub timelock_pk: PublicKey,
	pub amount: Amount,
	pub asp_pubkey: PublicKey,
	pub expiry_height: u32,
	pub exit_delta: u16,
	pub change_pubkey: PublicKey,
	pub signed_htlc: Transaction,
}

impl<P> Wallet<P> where
	P: BarkPersister,
	<P as WalletPersister>::Error: 'static + std::fmt::Debug + std::fmt::Display + Send + Sync + StdError
{
	pub async fn start_htlc(
		&mut self,
		amount: Amount,
		counterparty: PublicKey,
		preimage_hash: sha256::Hash,
	) -> anyhow::Result<Htlc> {
		let mut asp = self.require_asp()?;

		let pubkey = self.oor_pubkey();
		let asp_pubkey = asp.info.asp_pubkey;

		// We do some kind of naive fee estimation: we try create a tx,
		// if we don't have enough fee, we add the fee we were short to
		// the desired input amount and try again.
		let inputs = self.db.get_expiring_vtxos(amount)?;

		let change = {
			let sum = inputs.iter().map(|v| v.amount()).sum::<Amount>();
			if sum < amount {
				bail!("Balance too low: {}", sum);
			} else {
				PaymentRequest {
					pubkey: pubkey,
					amount: sum - amount,
				}
			}
		};
		// it's a bit fragile, but if there is a second output, it's our change
		info!("Added change VTXO of {}", change.amount);

		let (sec_nonces, pub_nonces, keypairs) = {
			let mut secs = Vec::with_capacity(inputs.len());
			let mut pubs = Vec::with_capacity(inputs.len());
			let mut keypairs = Vec::with_capacity(inputs.len());

			for input in inputs.iter() {
				let keypair_idx = self.db.get_vtxo_key_index(&input)?;
				let keypair = self.vtxo_seed.derive_keypair(keypair_idx);

				let (s, p) = musig::nonce_pair(&keypair);
				secs.push(s);
				pubs.push(p);
				keypairs.push(keypair);
			}
			(secs, pubs, keypairs)
		};

		let req = rpc::StartHtlcRequest {
			preimage_hash: preimage_hash.as_byte_array().to_vec(),
			preimage_pubkey: pubkey.serialize().to_vec(),
			timeout_pubkey: counterparty.serialize().to_vec(),
			pub_nonces: pub_nonces.iter().map(|n| n.serialize().to_vec()).collect(),
		};
		let resp = asp.client.start_htlc(req).await.context("start req failed")?.into_inner();
		let len = inputs.len();
		if resp.pub_nonces.len() != len || resp.partial_sigs.len() != len {
			bail!("invalid length of asp response");
		}

		let asp_pub_nonces = resp.pub_nonces.into_iter()
			.map(|b| musig::MusigPubNonce::from_slice(&b))
			.collect::<Result<Vec<_>, _>>()
			.context("invalid asp pub nonces")?;
		let asp_part_sigs = resp.partial_sigs.into_iter()
			.map(|b| musig::MusigPartialSignature::from_slice(&b))
			.collect::<Result<Vec<_>, _>>()
			.context("invalid asp part sigs")?;

		trace!("OOR prevouts: {:?}", inputs.iter().map(|i| i.txout()).collect::<Vec<_>>());
		let signed_htlc = sign_finalize_htlc(
			&inputs,
			amount,
			preimage_hash,
			counterparty,
			pubkey,
			asp.info.vtxo_exit_delta,
			sec_nonces,
			&pub_nonces,
			&keypairs,
			asp_pubkey,
			&asp_pub_nonces,
			&asp_part_sigs,
		);
		trace!("OOR tx: {}", bitcoin::consensus::encode::serialize_hex(&signed_htlc));

		let ret = Htlc {
			expiry_height: inputs.iter().map(|i| i.spec().expiry_height).min().unwrap(),
			inputs: inputs,
			preimage_pk: counterparty,
			timelock_pk: pubkey,
			amount,
			asp_pubkey,
			exit_delta: asp.info.vtxo_exit_delta,
			change_pubkey: pubkey,
			signed_htlc,
		};
		Ok(ret)
	}
}

fn htlc_taproot(
	asp_pubkey: PublicKey,
	preimage_hash: sha256::Hash,
	preimage_pubkey: PublicKey,
	timelock_pubkey: PublicKey,
	htlc_expiry_delta: u16,
	htlc_timeout_height: u32,
) -> TaprootSpendInfo {
	let preimage_branch = ark::util::hash_and_sign(
		preimage_hash,
		preimage_pubkey.x_only_public_key().0,
	);
	let timeout_branch = ark::util::delay_timelock_sign(
		htlc_expiry_delta,
		htlc_timeout_height,
		timelock_pubkey.x_only_public_key().0,
	);

	let combined_pk = musig::combine_keys([asp_pubkey, preimage_pubkey, timelock_pubkey]);
	bitcoin::taproot::TaprootBuilder::new()
		.add_leaf(1, preimage_branch).unwrap()
		.add_leaf(1, timeout_branch).unwrap()
		.finalize(&ark::util::SECP, combined_pk).unwrap()
}

fn htlc_spk(
	asp_pubkey: PublicKey,
	preimage_hash: sha256::Hash,
	preimage_pubkey: PublicKey,
	timelock_pubkey: PublicKey,
	htlc_expiry_delta: u16,
	htlc_timeout_height: u32,
) -> ScriptBuf {
	let taproot = htlc_taproot(
		asp_pubkey,
		preimage_hash,
		preimage_pubkey,
		timelock_pubkey,
		htlc_expiry_delta,
		htlc_timeout_height,
	);
	ScriptBuf::new_p2tr_tweaked(taproot.output_key())
}

fn htlc_sighashes(inputs: &[Vtxo], htlc_tx: &Transaction) -> Vec<TapSighash> {
	let prevs = inputs.iter().map(|i| i.txout()).collect::<Vec<_>>();
	let mut shc = SighashCache::new(htlc_tx);

	(0..inputs.len()).map(|idx| {
		shc.taproot_key_spend_signature_hash(
			idx, &sighash::Prevouts::All(&prevs), bitcoin::TapSighashType::Default,
		).expect("sighash error")
	}).collect()
}

fn sign_finalize_htlc(
	inputs: &[Vtxo],
	amount: Amount,
	preimage_hash: sha256::Hash,
	preimage_pubkey: PublicKey,
	timelock_pubkey: PublicKey,
	htlc_expiry_delta: u16,
	our_sec_nonces: Vec<musig::MusigSecNonce>,
	our_pub_nonces: &[musig::MusigPubNonce],
	our_keypairs: &[Keypair],
	asp_pubkey: PublicKey,
	asp_nonces: &[musig::MusigPubNonce],
	asp_part_sigs: &[musig::MusigPartialSignature],
) -> Transaction {
	assert_eq!(inputs.len(), our_sec_nonces.len());
	assert_eq!(inputs.len(), our_pub_nonces.len());
	assert_eq!(inputs.len(), our_keypairs.len());
	assert_eq!(inputs.len(), asp_nonces.len());
	assert_eq!(inputs.len(), asp_part_sigs.len());

	let expiry_height = inputs.iter().map(|i| i.spec().expiry_height).min().unwrap();
	let htlc_spk = htlc_spk(
		asp_pubkey,
		preimage_hash,
		preimage_pubkey,
		timelock_pubkey,
		htlc_expiry_delta,
		expiry_height,
	);
	let htlc_output = TxOut {
		script_pubkey: htlc_spk,
		value: amount,
	};
	let mut htlc_tx = Transaction {
		version: bitcoin::transaction::Version(3),
		lock_time: bitcoin::absolute::LockTime::ZERO,
		input: inputs.into_iter().map(|input| {
			TxIn {
				previous_output: input.point(),
				script_sig: ScriptBuf::new(),
				sequence: Sequence::ZERO,
				witness: Witness::new(),
			}
		}).collect(),
		output: vec![
			htlc_output,
			fee::dust_anchor(),
		],
	};
	let sighashes = htlc_sighashes(inputs, &htlc_tx);

	let mut witnesses = Vec::with_capacity(inputs.len());
	for (idx, (input, sec_nonce)) in inputs.iter().zip(our_sec_nonces.into_iter()).enumerate() {
		let keypair = &our_keypairs[idx];
		assert_eq!(keypair.public_key(), input.spec().user_pubkey);
		let agg_nonce = musig::nonce_agg(&[&our_pub_nonces[idx], &asp_nonces[idx]]);
		let (_part_sig, final_sig) = musig::partial_sign(
			[input.spec().user_pubkey, input.spec().asp_pubkey],
			agg_nonce,
			keypair,
			sec_nonce,
			sighashes[idx].to_byte_array(),
			Some(input.spec().exit_taptweak().to_byte_array()),
			Some(&[&asp_part_sigs[idx]]),
		);
		let final_sig = final_sig.expect("we provided the other sig");
		debug_assert!(ark::util::SECP.verify_schnorr(
			&final_sig,
			&sighashes[idx].into(),
			&input.spec().exit_taproot().output_key().to_inner(),
		).is_ok(), "invalid oor tx signature produced");
		witnesses.push(Witness::p2tr_keyspend_all(&final_sig));
	}

	// Fill the witnesses
	for (input, wit) in htlc_tx.input.iter_mut().zip(witnesses.iter()) {
		assert!(input.witness.is_empty());
		input.witness = wit.clone();
	}

	htlc_tx
}
