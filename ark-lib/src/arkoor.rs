

use std::borrow::{Borrow, Cow};

use bitcoin::hex::DisplayHex;
use bitcoin::{Amount, OutPoint, ScriptBuf, Sequence, Transaction, TxIn, TxOut, Txid, Weight, Witness};
use bitcoin::hashes::Hash;
use bitcoin::secp256k1::{schnorr, Keypair, PublicKey};
use bitcoin::sighash::{self, SighashCache, TapSighash, TapSighashType};

use bitcoin_ext::{fee, P2TR_DUST, TAPROOT_KEYSPEND_WEIGHT};
use lightning_invoice::Bolt11Invoice;

use crate::{musig, ProtocolEncoding, Vtxo, VtxoPolicy, VtxoRequest};
use crate::util::{self, SECP};
use crate::vtxo::{GenesisItem, GenesisTransition};


#[derive(Debug, Clone, PartialEq, Eq, Hash, thiserror::Error)]
pub enum ArkoorError {
	#[error("output amount of {input} exceeds input amount of {output}")]
	Unbalanced {
		input: Amount,
		output: Amount,
	},
	#[error("arkoor output amounts cannot be below the p2tr dust threshold")]
	Dust,
}

pub fn arkoor_sighash(input_vtxo: &Vtxo, arkoor_tx: &Transaction) -> TapSighash {
	let prev = input_vtxo.txout();
	let mut shc = SighashCache::new(arkoor_tx);

	shc.taproot_key_spend_signature_hash(
		0, &sighash::Prevouts::All(&[prev]), TapSighashType::Default,
	).expect("sighash error")
}

pub fn unsigned_arkoor_tx(input: &Vtxo, outputs: &[TxOut]) -> Transaction {
	Transaction {
		version: bitcoin::transaction::Version(3),
		lock_time: bitcoin::absolute::LockTime::ZERO,
		input: vec![TxIn {
			previous_output: input.point(),
			script_sig: ScriptBuf::new(),
			sequence: Sequence::ZERO,
			witness: Witness::new(),
		}],
		output: outputs.into_iter().cloned().chain([fee::fee_anchor()]).collect(),
	}
}

/// Inner utility method to construct the arkoor vtxos.
fn build_arkoor_vtxos<T: Borrow<VtxoRequest>>(
	input: &Vtxo,
	outputs: &[T],
	txouts: &[TxOut],
	arkoor_txid: Txid,
	arkoor_signature: Option<schnorr::Signature>,
) -> Vec<Vtxo> {
	outputs.iter().enumerate().map(|(idx, output)| {
		let genesis_transition = GenesisTransition::Arkoor {
			policy: input.policy.clone(),
			signature: arkoor_signature,
		};
		Vtxo {
			amount: output.borrow().amount,
			expiry_height: input.expiry_height,
			asp_pubkey: input.asp_pubkey,
			exit_delta: input.exit_delta,
			anchor_point: input.anchor_point,
			genesis: input.genesis.iter().cloned().chain([GenesisItem {
				transition: genesis_transition.clone(),
				output_idx: idx as u8,
				// filter out our index from the txouts
				other_outputs: txouts.iter().enumerate()
					.filter(|(i, _)| *i != idx)
					.map(|(_, o)| o).cloned().collect(),
			}]).collect(),
			policy: output.borrow().policy.clone(),
			point: OutPoint::new(arkoor_txid, idx as u32),
		}
	}).collect()
}

/// Build oor tx and signs it
///
/// ## Panic
///
/// Will panic if inputs and signatures don't have the same length,
/// or if some input witnesses are not empty
pub fn signed_arkoor_tx(
	input: &Vtxo,
	signature: schnorr::Signature,
	outputs: &[TxOut],
) -> Transaction {
	let mut tx = unsigned_arkoor_tx(input, outputs);
	util::fill_taproot_sigs(&mut tx, &[signature]);
	tx
}

/// The cosignature details received from the Ark server.
#[derive(Debug)]
pub struct ArkoorCosignResponse {
	pub pub_nonce: musig::MusigPubNonce,
	pub partial_signature: musig::MusigPartialSignature,
}

/// This types helps both the client and server with building arkoor txs in
/// a synchronized way. It's purely a functional type, initialized with
/// the parameters that will make up the arkoor: the input vtxo to be spent
/// and the desired outputs.
///
/// The flow works as follows:
/// - user uses the constructor to check the request for validity
/// - server uses the contructor to check the request for validity
/// - server uses [ArkoorBuilder::server_cosign] to construct a
///   [ArkoorCosignResponse] to send back to the user
/// - user passes the response into [ArkoorBuilder::build_vtxos] to construct
///   the signed resulting VTXOs
pub struct ArkoorBuilder<'a, T: Clone> {
	pub input: &'a Vtxo,
	pub outputs: Cow<'a, [T]>,
}

impl<'a, T: Borrow<VtxoRequest> + Clone> ArkoorBuilder<'a, T> {
	/// Construct a generic arkoor builder for the given input and outputs.
	pub fn new(
		input: &'a Vtxo,
		outputs: impl Into<Cow<'a, [T]>>,
	) -> Result<Self, ArkoorError> {
		let outputs = outputs.into();
		if outputs.iter().any(|o| o.borrow().amount < P2TR_DUST) {
			return Err(ArkoorError::Dust);
		}
		let output_amount = outputs.as_ref().iter().map(|o| o.borrow().amount).sum::<Amount>();
		if output_amount > input.amount() {
			return Err(ArkoorError::Unbalanced {
				input: input.amount(),
				output: output_amount,
			});
		}
		Ok(Self {
			input,
			outputs,
		})
	}

	/// Construct the transaction outputs of the resulting arkoor tx.
	pub fn txouts(&self) -> Vec<TxOut> {
		self.outputs.iter().map(|out| {
			out.borrow().policy.txout(
				out.borrow().amount,
				self.input.asp_pubkey(),
				self.input.exit_delta(),
			)
		}).collect()
	}

	pub fn unsigned_transaction(&self) -> Transaction {
		unsigned_arkoor_tx(&self.input, &self.txouts())
	}

	pub fn sighash(&self) -> TapSighash {
		arkoor_sighash(&self.input, &self.unsigned_transaction())
	}

	pub fn total_weight(&self) -> Weight {
		let spend_weight = Weight::from_wu(TAPROOT_KEYSPEND_WEIGHT as u64);
		self.unsigned_transaction().weight() + spend_weight
	}

	/// Used by the Ark server to cosign the arkoor request.
	pub fn server_cosign(
		&self,
		keypair: &Keypair,
		user_nonce: musig::MusigPubNonce,
	) -> ArkoorCosignResponse {
		let (pub_nonce, partial_signature) = musig::deterministic_partial_sign(
			keypair,
			[self.input.user_pubkey()],
			&[&user_nonce],
			self.sighash().to_byte_array(),
			Some(self.input.output_taproot().tap_tweak().to_byte_array()),
		);
		ArkoorCosignResponse { pub_nonce, partial_signature }
	}

	/// Construct the vtxos of the outputs of this OOR tx.
	///
	/// These vtxos are not valid vtxos because they lack the signature.
	pub fn unsigned_output_vtxos(&self) -> Vec<Vtxo> {
		let txouts = self.txouts();
		let tx = unsigned_arkoor_tx(&self.input, &txouts);
		build_arkoor_vtxos(&self.input, self.outputs.as_ref(), &txouts, tx.compute_txid(), None)
	}

	/// Finish the arkoor process.
	///
	/// Returns the resulting vtxos and the signed arkoor tx.
	pub fn build_vtxos(
		&self,
		user_sec_nonce: musig::MusigSecNonce,
		user_pub_nonce: musig::MusigPubNonce,
		user_keypair: &Keypair,
		cosign_resp: &ArkoorCosignResponse,
	) -> Vec<Vtxo> {
		let txouts = self.txouts();
		let tx = unsigned_arkoor_tx(&self.input, &txouts);
		let sighash = arkoor_sighash(&self.input, &tx);

		assert_eq!(user_keypair.public_key(), self.input.user_pubkey());
		let agg_nonce = musig::nonce_agg(&[&user_pub_nonce, &cosign_resp.pub_nonce]);
		let (_part_sig, final_sig) = musig::partial_sign(
			[self.input.user_pubkey(), self.input.asp_pubkey()],
			agg_nonce,
			user_keypair,
			user_sec_nonce,
			sighash.to_byte_array(),
			Some(self.input.output_taproot().tap_tweak().to_byte_array()),
			Some(&[&cosign_resp.partial_signature]),
		);
		let final_sig = final_sig.expect("we provided the other sig");
		debug_assert!(
			SECP.verify_schnorr(
				&final_sig,
				&sighash.into(),
				&self.input.output_taproot().output_key().to_x_only_public_key(),
			).is_ok(),
			"invalid arkoor tx signature produced: input={}, outputs={:?}",
			self.input.serialize().as_hex(), &txouts,
		);

		build_arkoor_vtxos(
			&self.input,
			self.outputs.as_ref(),
			&txouts,
			tx.compute_txid(),
			Some(final_sig),
		)
	}
}

impl<'a> ArkoorBuilder<'a, VtxoRequest> {
	/// Construct a new builder for a lightning payment.
	pub fn new_lightning(
		invoice: &Bolt11Invoice,
		input: &'a Vtxo,
		user_pubkey: PublicKey,
		payment_amount: Amount,
		htlc_expiry: u32,
	) -> Result<Self, ArkoorError> {
		let (htlc_amount, change_amount) = {
			let required = payment_amount;
			let change = input.amount().checked_sub(required).ok_or_else(|| {
				ArkoorError::Unbalanced {
					input: input.amount(),
					output: required,
				}
			})?;
			if change > P2TR_DUST {
				(required, Some(change))
			} else {
				(required + change, None)
			}
		};

		let htlc_output = VtxoRequest {
			amount: htlc_amount,
			policy: VtxoPolicy::ServerHtlcSend {
				user_pubkey: user_pubkey,
				payment_hash: *invoice.payment_hash(),
				htlc_expiry: htlc_expiry,
			},
		};

		let change_output = change_amount.map(|change| {
			VtxoRequest {
				amount: change,
				policy: VtxoPolicy::Pubkey { user_pubkey },
			}
		});

		Ok(ArkoorBuilder::new(
			&input,
			[htlc_output].into_iter().chain(change_output).collect::<Vec<_>>(),
		)?)
	}

	/// Construct a builder to start a lightning payment recovation.
	pub fn new_lightning_revocation(
		htlc_vtxo: &Vtxo,
	) -> Result<ArkoorBuilder<'_, VtxoRequest>, ArkoorError> {
		let refund = VtxoRequest {
			amount: htlc_vtxo.amount(),
			policy: VtxoPolicy::Pubkey { user_pubkey: htlc_vtxo.user_pubkey() },
		};
		ArkoorBuilder::new(htlc_vtxo, vec![refund])
	}
}
