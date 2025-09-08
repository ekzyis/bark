
use std::convert::TryFrom;
use std::time::Duration;

use bitcoin::hashes::sha256;
use bitcoin::secp256k1::{schnorr, PublicKey};
use bitcoin::{self, Amount, FeeRate, OutPoint, Transaction};

use ark::{musig, ProtocolEncoding, Vtxo, VtxoId, VtxoPolicy, VtxoRequest};
use ark::arkoor::{ArkoorBuilder, ArkoorCosignResponse};
use ark::board::BoardCosignResponse;
use ark::rounds::{RoundId, VtxoOwnershipChallenge};
use ark::tree::signed::VtxoTreeSpec;

use crate::protos::bark_server as bark_server_protos;


#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("rpc conversion error: {msg}")]
pub struct ConvertError {
	pub msg: &'static str,
}

impl From<&'static str> for ConvertError {
	fn from(msg: &'static str) -> ConvertError {
		ConvertError { msg }
	}
}

impl From<ConvertError> for tonic::Status {
	fn from(e: ConvertError) -> Self {
		tonic::Status::invalid_argument(e.msg)
	}
}

/// Trait to convert some types from byte slices.
pub trait TryFromBytes: Sized {
	fn from_bytes<T: AsRef<[u8]>>(b: T) -> Result<Self, ConvertError>;
}

macro_rules! impl_try_from_byte_array {
	($ty:path, $exp:expr) => {
		impl TryFromBytes for $ty {
			fn from_bytes<T: AsRef<[u8]>>(b: T) -> Result<Self, ConvertError> {
				Ok(TryFrom::try_from(b.as_ref()).ok()
					.and_then(|b| <$ty>::from_byte_array(b).ok())
					.ok_or(concat!("invalid ", $exp))?)
			}
		}
	};
}
impl_try_from_byte_array!(musig::PublicNonce, "public musig nonce");
impl_try_from_byte_array!(musig::PartialSignature, "partial musig signature");
impl_try_from_byte_array!(musig::AggregatedNonce, "aggregated musig nonce");

macro_rules! impl_try_from_byte_slice {
	($ty:path, $exp:expr) => {
		impl TryFromBytes for $ty {
			fn from_bytes<T: AsRef<[u8]>>(b: T) -> Result<Self, ConvertError> {
				#[allow(unused)] // used for the impls of hash types
				use bitcoin::hashes::Hash;

				Ok(<$ty>::from_slice(b.as_ref()).map_err(|_| concat!("invalid ", $exp))?)
			}
		}
	};
}
impl_try_from_byte_slice!(sha256::Hash, "SHA-256 hash");
impl_try_from_byte_slice!(PublicKey, "public key");
impl_try_from_byte_slice!(schnorr::Signature, "Schnorr signature");
impl_try_from_byte_slice!(VtxoId, "VTXO ID");
impl_try_from_byte_slice!(RoundId, "VTXO ID");

macro_rules! impl_try_from_bytes_protocol {
	($ty:path, $exp:expr) => {
		impl TryFromBytes for $ty {
			fn from_bytes<T: AsRef<[u8]>>(b: T) -> Result<Self, ConvertError> {
				Ok(ProtocolEncoding::deserialize(b.as_ref())
					.map_err(|_| concat!("invalid ", $exp))?)
			}
		}
	};
}
impl_try_from_bytes_protocol!(OutPoint, "outpoint");
impl_try_from_bytes_protocol!(Vtxo, "VTXO");
impl_try_from_bytes_protocol!(VtxoPolicy, "VTXO policy");

macro_rules! impl_try_from_bytes_bitcoin {
	($ty:path, $exp:expr) => {
		impl TryFromBytes for $ty {
			fn from_bytes<T: AsRef<[u8]>>(b: T) -> Result<Self, ConvertError> {
				Ok(bitcoin::consensus::encode::deserialize(b.as_ref())
					.map_err(|_| concat!("invalid ", $exp))?)
			}
		}
	};
}
impl_try_from_bytes_bitcoin!(Transaction, "bitcoin transaction");


impl From<ark::ArkInfo> for bark_server_protos::ArkInfo {
	fn from(v: ark::ArkInfo) -> Self {
		bark_server_protos::ArkInfo {
			network: v.network.to_string(),
			server_pubkey: v.server_pubkey.serialize().to_vec(),
			round_interval_secs: v.round_interval.as_secs() as u32,
			nb_round_nonces: v.nb_round_nonces as u32,
			vtxo_exit_delta: v.vtxo_exit_delta as u32,
			vtxo_expiry_delta: v.vtxo_expiry_delta as u32,
			htlc_expiry_delta: v.htlc_expiry_delta as u32,
			max_vtxo_amount: v.max_vtxo_amount.map(|v| v.to_sat()),
			max_arkoor_depth: v.max_arkoor_depth as u32,
		}
	}
}

impl TryFrom<bark_server_protos::ArkInfo> for ark::ArkInfo {
	type Error = ConvertError;
	fn try_from(v: bark_server_protos::ArkInfo) -> Result<Self, Self::Error> {
		Ok(ark::ArkInfo {
			network: v.network.parse().map_err(|_| "invalid network")?,
			server_pubkey: PublicKey::from_slice(&v.server_pubkey)
				.map_err(|_| "invalid server pubkey")?,
			round_interval: Duration::from_secs(v.round_interval_secs as u64),
			nb_round_nonces: v.nb_round_nonces as usize,
			vtxo_exit_delta: v.vtxo_exit_delta.try_into()
				.map_err(|_| "invalid vtxo exit delta")?,
			vtxo_expiry_delta: v.vtxo_expiry_delta.try_into()
				.map_err(|_| "invalid vtxo expiry delta")?,
			htlc_expiry_delta: v.htlc_expiry_delta.try_into()
				.map_err(|_| "invalid htlc expiry delta")?,
			max_vtxo_amount: v.max_vtxo_amount.map(|v| Amount::from_sat(v)),
			max_arkoor_depth: v.max_arkoor_depth as u16,
		})
	}
}

impl From<ark::lightning::PaymentStatus> for bark_server_protos::PaymentStatus {
	fn from(value: ark::lightning::PaymentStatus) -> Self {
		match value {
			ark::lightning::PaymentStatus::Complete => bark_server_protos::PaymentStatus::Complete,
			ark::lightning::PaymentStatus::Pending => bark_server_protos::PaymentStatus::Pending,
			ark::lightning::PaymentStatus::Failed => bark_server_protos::PaymentStatus::Failed,
		}
	}
}

impl<'a> From<&'a ark::rounds::RoundEvent> for bark_server_protos::RoundEvent {
	fn from(e: &'a ark::rounds::RoundEvent) -> Self {
		bark_server_protos::RoundEvent {
			event: Some(match e {
				ark::rounds::RoundEvent::Start(ark::rounds::RoundInfo {
					round_seq, offboard_feerate,
				}) => {
					bark_server_protos::round_event::Event::Start(bark_server_protos::RoundStart {
						round_seq: (*round_seq).into(),
						offboard_feerate_sat_vkb: offboard_feerate.to_sat_per_kwu() * 4,
					})
				},
				ark::rounds::RoundEvent::Attempt(ark::rounds::RoundAttempt {
					round_seq, attempt_seq, challenge,
				}) => {
					bark_server_protos::round_event::Event::Attempt(bark_server_protos::RoundAttempt {
						round_seq: (*round_seq).into(),
						attempt_seq: *attempt_seq as u64,
						vtxo_ownership_challenge: challenge.inner().to_vec(),
					})
				},
				ark::rounds::RoundEvent::VtxoProposal {
					round_seq, vtxos_spec, unsigned_round_tx, cosign_agg_nonces
				} => {
					bark_server_protos::round_event::Event::VtxoProposal(bark_server_protos::VtxoProposal {
						round_seq: (*round_seq).into(),
						vtxos_spec: vtxos_spec.serialize(),
						unsigned_round_tx: bitcoin::consensus::serialize(&unsigned_round_tx),
						vtxos_agg_nonces: cosign_agg_nonces.into_iter()
							.map(|n| n.serialize().to_vec())
							.collect(),
					})
				},
				ark::rounds::RoundEvent::RoundProposal {
					round_seq, cosign_sigs, forfeit_nonces, connector_pubkey,
				} => {
					bark_server_protos::round_event::Event::RoundProposal(bark_server_protos::RoundProposal {
						round_seq: (*round_seq).into(),
						vtxo_cosign_signatures: cosign_sigs.into_iter()
							.map(|s| s.serialize().to_vec()).collect(),
						forfeit_nonces: forfeit_nonces.into_iter().map(|(id, nonces)| {
							bark_server_protos::ForfeitNonces {
								input_vtxo_id: id.to_bytes().to_vec(),
								pub_nonces: nonces.into_iter()
									.map(|n| n.serialize().to_vec())
									.collect(),
							}
						}).collect(),
						connector_pubkey: connector_pubkey.serialize().to_vec(),
					})
				},
				ark::rounds::RoundEvent::Finished { round_seq, signed_round_tx } => {
					bark_server_protos::round_event::Event::Finished(bark_server_protos::RoundFinished {
						round_seq: (*round_seq).into(),
						signed_round_tx: bitcoin::consensus::serialize(&signed_round_tx),
					})
				},
			})
		}
	}
}

impl TryFrom<bark_server_protos::RoundEvent> for ark::rounds::RoundEvent {
	type Error = ConvertError;

	fn try_from(m: bark_server_protos::RoundEvent) -> Result<ark::rounds::RoundEvent, Self::Error> {
		Ok(match m.event.unwrap() {
			bark_server_protos::round_event::Event::Start(m) => {
				let offboard_feerate = FeeRate::from_sat_per_kwu(m.offboard_feerate_sat_vkb / 4);
				ark::rounds::RoundEvent::Start(ark::rounds::RoundInfo {
					round_seq: m.round_seq.into(),
					offboard_feerate,
				})
			},
			bark_server_protos::round_event::Event::Attempt(m) => {
				ark::rounds::RoundEvent::Attempt(ark::rounds::RoundAttempt {
					round_seq: m.round_seq.into(),
					attempt_seq: m.attempt_seq as usize,
					challenge: VtxoOwnershipChallenge::new(
						m.vtxo_ownership_challenge.try_into().map_err(|_| "invalid challenge")?
					),
				})
			},
			bark_server_protos::round_event::Event::VtxoProposal(m) => {
				ark::rounds::RoundEvent::VtxoProposal {
					round_seq: m.round_seq.into(),
					unsigned_round_tx: bitcoin::consensus::deserialize(&m.unsigned_round_tx)
						.map_err(|_| "invalid unsigned_round_tx")?,
					vtxos_spec: VtxoTreeSpec::deserialize(&m.vtxos_spec)
						.map_err(|_| "invalid vtxos_spec")?,
					cosign_agg_nonces: m.vtxos_agg_nonces.into_iter().map(|n| {
						musig::AggregatedNonce::from_bytes(&n)
					}).collect::<Result<_, _>>()?,
				}
			},
			bark_server_protos::round_event::Event::RoundProposal(m) => {
				ark::rounds::RoundEvent::RoundProposal {
					round_seq: m.round_seq.into(),
					cosign_sigs: m.vtxo_cosign_signatures.into_iter().map(|s| {
						schnorr::Signature::from_slice(&s)
							.map_err(|_| "invalid vtxo_cosign_signatures")
					}).collect::<Result<_, _>>()?,
					forfeit_nonces: m.forfeit_nonces.into_iter().map(|f| {
						let vtxo_id = VtxoId::from_slice(&f.input_vtxo_id)
							.map_err(|_| "invalid input_vtxo_id")?;
						let nonces = f.pub_nonces.into_iter().map(|n| {
							musig::PublicNonce::from_bytes(&n)
						}).collect::<Result<_, _>>()?;
						Ok((vtxo_id, nonces))
					}).collect::<Result<_, ConvertError>>()?,
					connector_pubkey: PublicKey::from_slice(&m.connector_pubkey)
						.map_err(|_| "invalid connector pubkey")?,
				}
			},
			bark_server_protos::round_event::Event::Finished(m) => {
				ark::rounds::RoundEvent::Finished {
					round_seq: m.round_seq.into(),
					signed_round_tx: bitcoin::consensus::deserialize(&m.signed_round_tx)
						.map_err(|_| "invalid signed_round_tx")?,
				}
			},
		})
	}
}

impl From<crate::WalletStatus> for bark_server_protos::WalletStatus {
	fn from(s: crate::WalletStatus) -> Self {
		bark_server_protos::WalletStatus {
			address: s.address.assume_checked().to_string(),
			total_balance: s.total_balance.to_sat(),
			trusted_pending_balance: s.trusted_pending_balance.to_sat(),
			untrusted_pending_balance: s.untrusted_pending_balance.to_sat(),
			confirmed_balance: s.confirmed_balance.to_sat(),
			confirmed_utxos: s.confirmed_utxos.iter().map(|u| u.to_string()).collect(),
			unconfirmed_utxos: s.unconfirmed_utxos.iter().map(|u| u.to_string()).collect(),
		}
	}
}

impl TryFrom<bark_server_protos::WalletStatus> for crate::WalletStatus {
	type Error = ConvertError;
	fn try_from(s: bark_server_protos::WalletStatus) -> Result<Self, Self::Error> {
		Ok(crate::WalletStatus {
			address: s.address.parse().map_err(|_| "invalid address")?,
			total_balance: Amount::from_sat(s.total_balance),
			trusted_pending_balance: Amount::from_sat(s.trusted_pending_balance),
			untrusted_pending_balance: Amount::from_sat(s.untrusted_pending_balance),
			confirmed_balance: Amount::from_sat(s.confirmed_balance),
			confirmed_utxos: s.confirmed_utxos.iter().map(|u| {
				u.parse().map_err(|_| "invalid outpoint")
			}).collect::<Result<_, _>>()?,
			unconfirmed_utxos: s.unconfirmed_utxos.iter().map(|u| {
				u.parse().map_err(|_| "invalid outpoint")
			}).collect::<Result<_, _>>()?,
		})
	}
}


impl<'a> From<&'a VtxoRequest> for bark_server_protos::VtxoRequest {
	fn from(v: &'a VtxoRequest) -> Self {
		bark_server_protos::VtxoRequest {
			amount: v.amount.to_sat(),
			policy: v.policy.serialize(),
		}
	}
}

impl TryFrom<bark_server_protos::VtxoRequest> for VtxoRequest {
	type Error = ConvertError;
	fn try_from(v: bark_server_protos::VtxoRequest) -> Result<Self, Self::Error> {
		Ok(Self {
			amount: Amount::from_sat(v.amount),
			policy: VtxoPolicy::deserialize(&v.policy).map_err(|_| "invalid policy")?,
		})
	}
}

impl From<ArkoorCosignResponse> for bark_server_protos::ArkoorCosignResponse {
	fn from(v: ArkoorCosignResponse) -> Self {
		Self {
			pub_nonce: v.pub_nonce.serialize().to_vec(),
			partial_sig: v.partial_signature.serialize().to_vec(),
		}
	}
}

impl TryFrom<bark_server_protos::ArkoorCosignResponse> for ArkoorCosignResponse {
	type Error = ConvertError;
	fn try_from(v: bark_server_protos::ArkoorCosignResponse) -> Result<Self, Self::Error> {
		Ok(Self {
			pub_nonce: musig::PublicNonce::from_bytes(&v.pub_nonce)?,
			partial_signature: musig::PartialSignature::from_bytes(&v.partial_sig)?,
		})
	}
}

impl From<Vec<ArkoorCosignResponse>> for bark_server_protos::ArkoorPackageCosignResponse {
	fn from(v: Vec<ArkoorCosignResponse>) -> Self {
		Self {
			sigs: v.into_iter().map(|i| i.into()).collect(),
		}
	}
}

impl<'a> From<&'a ArkoorBuilder<'_, VtxoRequest>> for bark_server_protos::ArkoorCosignRequest {
	fn from(v: &'a ArkoorBuilder<'_, VtxoRequest>) -> Self {
		Self {
			input_id: v.input.id().to_bytes().to_vec(),
			outputs: v.outputs.iter().map(|o| o.into()).collect(),
			pub_nonce: v.user_nonce.serialize().to_vec(),
		}
	}
}

impl TryInto<Vec<ArkoorCosignResponse>> for bark_server_protos::ArkoorPackageCosignResponse {
	type Error = ConvertError;
	fn try_into(self) -> Result<Vec<ArkoorCosignResponse>, Self::Error> {
		Ok(self.sigs.into_iter().map(|i| i.try_into()).collect::<Result<_, _>>()?)
	}
}

impl TryFrom<bark_server_protos::LightningPaymentDetails> for ArkoorCosignResponse {
	type Error = ConvertError;
	fn try_from(v: bark_server_protos::LightningPaymentDetails) -> Result<Self, Self::Error> {
		Ok(Self {
			pub_nonce: musig::PublicNonce::from_bytes(&v.pub_nonce)?,
			partial_signature: musig::PartialSignature::from_bytes(&v.partial_sig)?,
		})
	}
}

impl From<BoardCosignResponse> for bark_server_protos::BoardCosignResponse {
	fn from(v: BoardCosignResponse) -> Self {
		Self {
			pub_nonce: v.pub_nonce.serialize().to_vec(),
			partial_sig: v.partial_signature.serialize().to_vec(),
		}
	}
}

impl TryFrom<bark_server_protos::BoardCosignResponse> for BoardCosignResponse {
	type Error = ConvertError;
	fn try_from(v: bark_server_protos::BoardCosignResponse) -> Result<Self, Self::Error> {
		Ok(Self {
			pub_nonce: musig::PublicNonce::from_bytes(&v.pub_nonce)?,
			partial_signature: musig::PartialSignature::from_bytes(&v.partial_sig)?,
		})
	}
}


use crate::protos::intman as intman_protos;

impl From<ark::integration::TokenType> for intman_protos::TokenType {
	fn from(value: ark::integration::TokenType) -> Self {
		match value {
			ark::integration::TokenType::SingleUseBoard => intman_protos::TokenType::SingleUseBoard,
		}
	}
}

impl From<intman_protos::TokenType> for ark::integration::TokenType {
	fn from(value: intman_protos::TokenType) -> Self {
		match value {
			intman_protos::TokenType::SingleUseBoard => ark::integration::TokenType::SingleUseBoard,
		}
	}
}

impl From<intman_protos::TokenStatus> for ark::integration::TokenStatus {
	fn from(value: intman_protos::TokenStatus) -> Self {
		match value {
			intman_protos::TokenStatus::Unused => ark::integration::TokenStatus::Unused,
			intman_protos::TokenStatus::Used => ark::integration::TokenStatus::Used,
			intman_protos::TokenStatus::Abused => ark::integration::TokenStatus::Abused,
			intman_protos::TokenStatus::Disabled => ark::integration::TokenStatus::Disabled,
			// Setting to `Unused` since this status is an alias for `Unused` + expired.
			intman_protos::TokenStatus::Expired => ark::integration::TokenStatus::Unused,
		}
	}
}

impl From<ark::integration::TokenStatus> for intman_protos::TokenStatus {
	fn from(value: ark::integration::TokenStatus) -> Self {
		match value {
			ark::integration::TokenStatus::Unused => intman_protos::TokenStatus::Unused,
			ark::integration::TokenStatus::Used => intman_protos::TokenStatus::Used,
			ark::integration::TokenStatus::Abused => intman_protos::TokenStatus::Abused,
			ark::integration::TokenStatus::Disabled => intman_protos::TokenStatus::Disabled,
		}
	}
}
