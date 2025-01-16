
use std::str::FromStr;
use std::sync::Arc;
use std::time::Instant;

use ark::lightning::SignedBolt11Payment;
use ark::{musig, OffboardRequest, Vtxo, VtxoId, VtxoRequest};
use aspd_rpc as rpc;
use bitcoin::{Amount, ScriptBuf, Txid};
use bitcoin::hashes::Hash;
use bitcoin::secp256k1::PublicKey;
use lightning_invoice::Bolt11Invoice;
use opentelemetry::{global, KeyValue};
use opentelemetry::global::BoxedSpan;
use opentelemetry::trace::{Span, SpanKind, Tracer, TracerProvider};
use opentelemetry_semantic_conventions as semconv;
use opentelemetry_semantic_conventions::trace::RPC_GRPC_STATUS_CODE;
use stream_until::{StreamExt as StreamExtUntil, StreamUntilItem};
use tokio_stream::{Stream, StreamExt};
use tokio_stream::wrappers::BroadcastStream;
use tonic::{Code, Request, Response, Status};
use tonic::service::Interceptor;

use crate::{telemetry, App};
use crate::round::RoundInput;
use crate::lightning::pay_bolt11;

macro_rules! badarg {
	($($arg:tt)*) => {{
		tonic::Status::invalid_argument(format!($($arg)*))
	}};
}

macro_rules! internal {
	($($arg:tt)*) => {{
		tonic::Status::internal(format!($($arg)*))
	}};
}

macro_rules! not_found {
	($($arg:tt)*) => {{
		tonic::Status::not_found(format!($($arg)*))
	}};
}

const RPC_SYSTEM_GRPC: &'static str = "grpc";
const RPC_SERVICE_ARK: &'static str = "ArkService";
const RPC_SERVICE_ADMIN: &'static str = "AdminService";

/// Just a trait to easily convert some kind of errors to tonic things.
trait ToStatus<T> {
	fn to_status(self) -> Result<T, Status>;
}

impl<T> ToStatus<T> for anyhow::Result<T> {
	fn to_status(self) -> Result<T, Status> {
		self.map_err(|e| tonic::Status::internal(format!("internal error: {}", e)))
	}
}

#[derive(Clone, Debug)]
pub struct RpcMethodDetails {
	rpc_system: String,
	rpc_service: String,
	rpc_method: String,
}

impl RpcMethodDetails {
	pub fn format_path(&self) -> String {
		format!("{}://{}/{}", self.rpc_system, self.rpc_service, self.rpc_method)
	}
}
impl App {
	fn init_rpc_tracing<T>(
		req: &Request<T>,
		rpc_method_details: RpcMethodDetails,
		attributes: Vec<KeyValue>) -> BoxedSpan {
		let method_path = rpc_method_details.format_path();

		let meter = global::meter_provider().meter(telemetry::METER_RPC);

		let in_progress_counter = meter.i64_up_down_counter(telemetry::METER_COUNTER_UD_GRPC_IN_PROCESS).build();

		in_progress_counter.add(1, &[
			KeyValue::new(telemetry::ATTRIBUTE_METHOD, method_path.clone()),
		]);

		let parent_cx =
			global::get_text_map_propagator(|prop| prop.extract(&telemetry::MetadataMap(req.metadata())));

		let tracer = global::tracer_provider().tracer(telemetry::TRACER_RPC);

		let mut span = tracer
			.span_builder(method_path.to_string())
			.with_kind(SpanKind::Server)
			.start_with_context(&tracer, &parent_cx);
		span.set_attribute(KeyValue::new(semconv::trace::RPC_SYSTEM, rpc_method_details.rpc_system));
		span.set_attribute(KeyValue::new(semconv::trace::RPC_SERVICE, rpc_method_details.rpc_service));
		span.set_attribute(KeyValue::new(semconv::trace::RPC_METHOD, rpc_method_details.rpc_method));

		span.add_event(format!("Processing {} request", method_path), attributes);

		span
	}
}

#[tonic::async_trait]
impl rpc::server::ArkService for App {
	async fn get_ark_info(
		&self,
		req: Request<rpc::Empty>,
	) -> Result<Response<rpc::ArkInfo>, Status> {
		let rpc_method_details = RpcMethodDetails {
			rpc_system: RPC_SYSTEM_GRPC.to_string(),
			rpc_service: RPC_SERVICE_ARK.to_string(),
			rpc_method: "get_ark_info".to_string(),
		};

		let mut span = Self::init_rpc_tracing(&req, rpc_method_details.clone(), vec![]);

		let ret = rpc::ArkInfo {
			network: self.config.network.to_string(),
			pubkey: self.asp_key.public_key().serialize().to_vec(),
			nb_round_nonces: self.config.nb_round_nonces as u32,
			vtxo_exit_delta: self.config.vtxo_exit_delta as u32,
			vtxo_expiry_delta: self.config.vtxo_expiry_delta as u32,
		};

		span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Ok as i64));
		
		let response = Ok(Response::new(ret));
		
		process_telemetry(&req, rpc_method_details, &response);
		
		response
	}

	async fn get_fresh_rounds(
		&self,
		req: Request<rpc::FreshRoundsRequest>,
	) -> Result<Response<rpc::FreshRounds>, Status> {
		let rpc_method_details = RpcMethodDetails {
			rpc_system: RPC_SYSTEM_GRPC.to_string(),
			rpc_service: RPC_SERVICE_ARK.to_string(),
			rpc_method: "get_fresh_rounds".to_string(),
		};

		let mut span =
			Self::init_rpc_tracing(&req, rpc_method_details.clone(),
								   vec![KeyValue::new("start_height", format!("{:?}", req.get_ref().start_height))]);

		let ids = self.db.get_fresh_round_ids(req.get_ref().start_height)
			.map_err(|e| {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Internal as i64));
				
				internal!("db error: {}", e)
		})?;
		
		let response = rpc::FreshRounds {
			txids: ids.into_iter().map(|t| t.to_byte_array().to_vec()).collect(),
		};

		span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Ok as i64));

		let response = Ok(Response::new(response));

		process_telemetry(&req, rpc_method_details, &response);

		response
	}

	async fn get_round(
		&self,
		req: Request<rpc::RoundId>,
	) -> Result<Response<rpc::RoundInfo>, Status> {
		let rpc_method_details = RpcMethodDetails{
			rpc_system: RPC_SYSTEM_GRPC.to_string(),
			rpc_service: RPC_SERVICE_ARK.to_string(),
			rpc_method: "get_round".to_string(),
		};

		let mut span =
			Self::init_rpc_tracing(&req, rpc_method_details.clone(),
								   vec![KeyValue::new("txid", format!("{:?}", req.get_ref().txid))]);
		
		let txid = Txid::from_slice(req.get_ref().txid.as_slice())
			.map_err(|e| {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));
				
				badarg!("invalid txid: {}", e)
			})?;


		let ret = self.db.get_round(txid)
			.map_err(|e| {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Internal as i64));
				
				internal!("db error: {}", e)
			})?
			.ok_or_else(|| {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::NotFound as i64));
				
				not_found!("round with txid {} not found", txid)
			})?;

		let response = rpc::RoundInfo {
			round_tx: bitcoin::consensus::serialize(&ret.tx),
			signed_vtxos: ret.signed_tree.encode(),
		};

		span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Ok as i64));

		let response = Ok(Response::new(response));

		process_telemetry(&req, rpc_method_details, &response);

		response
	}

	// onboard

	async fn request_onboard_cosign(
		&self,
		req: Request<rpc::OnboardCosignRequest>,
	) -> Result<Response<rpc::OnboardCosignResponse>, Status> {
		let rpc_method_details = RpcMethodDetails {
			rpc_system: RPC_SYSTEM_GRPC.to_string(),
			rpc_service: RPC_SERVICE_ARK.to_string(),
			rpc_method: "request_onboard_cosign".to_string(),
		};

		let mut span =
			Self::init_rpc_tracing(&req, rpc_method_details.clone(),
								   vec![KeyValue::new("user_part", format!("{:?}", req.get_ref().user_part))]);

		let user_part = ciborium::from_reader::<ark::onboard::UserPart, _>(&req.get_ref().user_part[..])
			.map_err(|e| {
					span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

					badarg!("invalid user part: {}", e)
				})?;

		if user_part.spec.asp_pubkey != self.asp_key.public_key() {
			span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

			return Err(badarg!("ASP public key is incorrect!"));
		}

		if let Some(max) = self.config.max_onboard_value {
			if user_part.spec.amount > max {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

				return Err(badarg!("onboard amount exceeds limit of {}", max));
			}
		}

		let asp_part = self.cosign_onboard(user_part);
		let response = rpc::OnboardCosignResponse {
			asp_part: {
				let mut buf = Vec::new();
				ciborium::into_writer(&asp_part, &mut buf).unwrap();

				buf
			},
		};

		span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Ok as i64));

		let response = Ok(Response::new(response));

		process_telemetry(&req, rpc_method_details, &response);

		response
	}

	// oor
	async fn request_oor_cosign(
		&self,
		req: Request<rpc::OorCosignRequest>,
	) -> Result<Response<rpc::OorCosignResponse>, Status> {
		let rpc_method_details = RpcMethodDetails{
			rpc_system: RPC_SYSTEM_GRPC.to_string(),
			rpc_service: RPC_SERVICE_ARK.to_string(),
			rpc_method: "request_oor_cosign".to_string(),
		};

		let mut span =
			Self::init_rpc_tracing(&req, rpc_method_details.clone(),
								   vec![
									   KeyValue::new("payment", format!("{:?}", req.get_ref().payment)),
									   KeyValue::new("pub_nonces", format!("{:?}", req.get_ref().pub_nonces)),
								   ]);

		let payment = ark::oor::OorPayment::decode(&req.get_ref().payment)
			.map_err(|e| {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

				badarg!("invalid oor payment request: {}", e)
			})?;

		let user_nonces = req.get_ref().pub_nonces.iter().map(|b| {
			musig::MusigPubNonce::from_slice(b)
				.map_err(|e| {
					span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

					badarg!("invalid public nonce: {}", e)
				})
		}).collect::<Result<Vec<_>, Status>>()?;

		if payment.inputs.len() != user_nonces.len() {
			span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

			return Err(badarg!("wrong number of user nonces"));
		}

		let (nonces, sigs) = self.cosign_oor(&payment, &user_nonces).to_status()?;
		let response = rpc::OorCosignResponse {
			pub_nonces: nonces.into_iter().map(|n| n.serialize().to_vec()).collect(),
			partial_sigs: sigs.into_iter().map(|s| s.serialize().to_vec()).collect(),
		};

		span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Ok as i64));

		let response = Ok(Response::new(response));

		process_telemetry(&req, rpc_method_details, &response);

		response
	}

	async fn post_oor_mailbox(
		&self,
		req: Request<rpc::OorVtxo>,
	) -> Result<Response<rpc::Empty>, Status> {
		let rpc_method_details = RpcMethodDetails{
			rpc_system: RPC_SYSTEM_GRPC.to_string(),
			rpc_service: RPC_SERVICE_ARK.to_string(),
			rpc_method: "post_oor_mailbox".to_string(),
		};

		let mut span =
			Self::init_rpc_tracing(&req, rpc_method_details.clone(),
								   vec![
									   KeyValue::new("pubkey", format!("{:?}", req.get_ref().pubkey)),
									   KeyValue::new("vtxo", format!("{:?}", req.get_ref().vtxo)),
								   ]);

		let pubkey = PublicKey::from_slice(&req.get_ref().pubkey)
			.map_err(|e| {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

				badarg!("invalid pubkey: {}", e)
			})?;

		let vtxo = Vtxo::decode(&req.get_ref().vtxo)
			.map_err(|e| {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

				badarg!("invalid vtxo: {}", e)
			})?;

		self.db.store_oor(pubkey, vtxo).to_status()?;

		let response = rpc::Empty {};

		span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Ok as i64));

		let response = Ok(Response::new(response));

		process_telemetry(&req, rpc_method_details, &response);

		response
	}

	async fn empty_oor_mailbox(
		&self,
		req: Request<rpc::OorVtxosRequest>,
	) -> Result<Response<rpc::OorVtxosResponse>, Status> {
		let rpc_method_details = RpcMethodDetails{
			rpc_system: RPC_SYSTEM_GRPC.to_string(),
			rpc_service: RPC_SERVICE_ARK.to_string(),
			rpc_method: "empty_oor_mailbox".to_string(),
		};

		let mut span =
			Self::init_rpc_tracing(&req, rpc_method_details.clone(),
								   vec![KeyValue::new("pubkey", format!("{:?}", req.get_ref().pubkey))]);

		let pubkey = PublicKey::from_slice(&req.get_ref().pubkey)
			.map_err(|e| {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

				badarg!("invalid pubkey: {}", e)
			})?;

		let vtxos = self.db.pull_oors(pubkey).to_status()?;

		let response = rpc::OorVtxosResponse {
			vtxos: vtxos.into_iter().map(|v| v.encode()).collect(),
		};

		span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Ok as i64));

		let response = Ok(Response::new(response));

		process_telemetry(&req, rpc_method_details, &response);

		response
	}

	// lightning

	async fn start_bolt11_payment(
		&self,
		req: Request<rpc::Bolt11PaymentRequest>,
	) -> Result<Response<rpc::Bolt11PaymentDetails>, Status> {
		let rpc_method_details = RpcMethodDetails{
			rpc_system: RPC_SYSTEM_GRPC.to_string(),
			rpc_service: RPC_SERVICE_ARK.to_string(),
			rpc_method: "start_bolt11_payment".to_string(),
		};

		let mut span =
			Self::init_rpc_tracing(&req, rpc_method_details.clone(),
								   vec![
									   KeyValue::new("invoice", format!("{:?}", req.get_ref().invoice)),
									   KeyValue::new("amount_sats", format!("{:?}", req.get_ref().amount_sats)),
								   ]);

		let invoice = Bolt11Invoice::from_str(&req.get_ref().invoice)
			.map_err(|e| {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

				badarg!("invalid invoice: {}", e)
			})?;
		invoice.check_signature().map_err(|_| {
			span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

			badarg!("invalid invoice signature")
		})?;

		let inv_amount = invoice.amount_milli_satoshis()
			.map(|v| Amount::from_sat(v.div_ceil(1000)));

		if let (Some(_), Some(inv)) = (req.get_ref().amount_sats, inv_amount) {
			span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

			return Err(badarg!("Invoice has amount of {} encoded. Please omit amount field", inv));
		}

		let amount = req.get_ref().amount_sats.map(|v| Amount::from_sat(v)).or(inv_amount)
			.ok_or({
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

				badarg!("amount field required for invoice without amount")
			})?;

		let input_vtxos = req.get_ref().input_vtxos.iter().map(|v| Vtxo::decode(v))
			.collect::<Result<Vec<_>, _>>()
			.map_err(|e| {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

				badarg!("invalid vtxo: {}", e)
			})?;
		let user_pubkey = PublicKey::from_slice(&req.get_ref().user_pubkey)
			.map_err(|e| {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

				badarg!("invalid user pubkey: {}", e)
			})?;
		let user_nonces = req.get_ref().user_nonces.iter().map(|b| {
			musig::MusigPubNonce::from_slice(&b)
				.map_err(|e| {
					span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

					badarg!("invalid public nonce: {}", e)
				})
		}).collect::<Result<Vec<_>, Status>>()?;

		let (details, asp_nonces, part_sigs) = self.start_bolt11(
			invoice, amount, input_vtxos, user_pubkey, &user_nonces,
		).map_err(|e| {
			span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Internal as i64));

			internal!("error making payment: {}", e)
		})?;

		let response = rpc::Bolt11PaymentDetails {
			details: details.encode(),
			pub_nonces: asp_nonces.into_iter().map(|n| n.serialize().to_vec()).collect(),
			partial_sigs: part_sigs.into_iter().map(|s| s.serialize().to_vec()).collect(),
		};

		span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Ok as i64));

		let response = Ok(Response::new(response));

		process_telemetry(&req, rpc_method_details, &response);

		response
	}

	type FinishBolt11PaymentStream = Box<
		dyn Stream<Item = Result<rpc::Bolt11PaymentUpdate, Status>> + Unpin + Send + 'static
	>;

	async fn finish_bolt11_payment(
		&self,
		req: Request<rpc::SignedBolt11PaymentDetails>,
	) -> Result<Response<Self::FinishBolt11PaymentStream>, Status> {
		let rpc_method_details = RpcMethodDetails{
			rpc_system: RPC_SYSTEM_GRPC.to_string(),
			rpc_service: RPC_SERVICE_ARK.to_string(),
			rpc_method: "finish_bolt11_payment".to_string(),
		};

		let mut span =
			Self::init_rpc_tracing(&req, rpc_method_details.clone(),
								   vec![
									   KeyValue::new("signed_payment", format!("{:?}", req.get_ref().signed_payment)),
								   ]);

		let signed = SignedBolt11Payment::decode(&req.get_ref().signed_payment)
			.map_err(|e| {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

				badarg!("invalid payment encoding: {}", e)
			})?;
		if let Err(e) = signed.validate_signatures(&crate::SECP) {
			span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

			return Err(badarg!("bad signatures on payment: {}", e));
		}

		let invoice = signed.payment.invoice.clone();

		// Connecting to the grpc-client
		let cln_config = self.config.cln_config.as_ref().ok_or({
			span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::NotFound as i64));

			not_found!("This asp does not support lightning")
		})?;
		let cln_client = cln_config.grpc_client().await.map_err(|_| {
			span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Internal as i64));

			internal!("Failed to connect to lightning")
		})?;
		let sendpay_rx = self.sendpay_updates.as_ref().unwrap().sendpay_rx.resubscribe();

		// Spawn a task that performs the payment
		let rx2 = sendpay_rx.resubscribe();
		let pay_jh = tokio::task::spawn(pay_bolt11(cln_client, signed, rx2));

		let payment_hash = invoice.payment_hash().clone();
		let update_stream = self.get_payment_update_stream(payment_hash.clone());

		let result = update_stream.until(pay_jh).map(move |item| {
			let item = match item {
				StreamUntilItem::Stream(v) => v,
				StreamUntilItem::Future(payment) => {
					match payment {
						Ok(Ok(preimage)) => {
							rpc::Bolt11PaymentUpdate {
								progress_message: "Payment completed".to_string(),
								status: rpc::PaymentStatus::Complete.into(),
								payment_hash: payment_hash.as_byte_array().to_vec(),
								payment_preimage: Some(preimage)
							}
						},
						Ok(Err(err)) => {
							rpc::Bolt11PaymentUpdate {
								progress_message: format!("Payment failed: {}", err),
								status: rpc::PaymentStatus::Failed as i32,
								payment_hash: payment_hash.as_byte_array().to_vec(),
								payment_preimage: None
							}
						},
						Err(err) => {
							rpc::Bolt11PaymentUpdate {
								progress_message: format!("Error during payment. Payment state unknown {:?}", err),
								status: rpc::PaymentStatus::Failed as i32,
								payment_hash: payment_hash.as_byte_array().to_vec(),
								payment_preimage: None
							}
						}
					}
				}
			};
			Ok(item)
		});

		span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Ok as i64));

		// creating dummy because the return type is a stream
		let response = Ok(Response::new(rpc::Empty{}));

		process_telemetry(&req, rpc_method_details, &response);

		Ok(Response::new(Box::new(result)))
	}

	// round

	type SubscribeRoundsStream = Box<
		dyn Stream<Item = Result<rpc::RoundEvent, Status>> + Unpin + Send + 'static
	>;

	async fn subscribe_rounds(
		&self,
		req: Request<rpc::Empty>,
	) -> Result<Response<Self::SubscribeRoundsStream>, Status> {
		let rpc_method_details = RpcMethodDetails{
			rpc_system: RPC_SYSTEM_GRPC.to_string(),
			rpc_service: RPC_SERVICE_ARK.to_string(),
			rpc_method: "subscribe_rounds".to_string(),
		};

		let mut span = Self::init_rpc_tracing(&req, rpc_method_details.clone(), vec![]);

		let chan = self.try_rounds().to_status()?.round_event_tx.subscribe();
		let stream = BroadcastStream::new(chan);

		span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Ok as i64));

		// creating dummy because the return type is a stream
		let response = Ok(Response::new(rpc::Empty{}));

		process_telemetry(&req, rpc_method_details, &response);

		Ok(Response::new(Box::new(stream.map(|e| {
			let e = e.map_err(|e| {
				internal!("broken stream: {}", e)
			})?;

			Ok(e.into())
		}))))
	}

	async fn submit_payment(
		&self,
		req: Request<rpc::SubmitPaymentRequest>,
	) -> Result<Response<rpc::Empty>, Status> {
		let rpc_method_details = RpcMethodDetails{
			rpc_system: RPC_SYSTEM_GRPC.to_string(),
			rpc_service: RPC_SERVICE_ARK.to_string(),
			rpc_method: "submit_payment".to_string(),
		};

		let mut span =
			Self::init_rpc_tracing(&req, rpc_method_details.clone(),
								   vec![
									   KeyValue::new("input_vtxos_count", format!("{:?}", req.get_ref().input_vtxos.len())),
									   KeyValue::new("vtxo_requests_count", format!("{:?}", req.get_ref().vtxo_requests.len())),
									   KeyValue::new("offboard_requests_count", format!("{:?}", req.get_ref().offboard_requests.len())),
								   ]);

		let inputs =  req.get_ref().input_vtxos.iter().map(|vtxo| {
			Ok(Vtxo::decode(vtxo).map_err(|e| {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

				badarg!("invalid vtxo: {}", e)
			})?)
		}).collect::<Result<_, Status>>()?;

		let mut vtxo_requests = Vec::with_capacity(req.get_ref().vtxo_requests.len());
		let mut cosign_pub_nonces = Vec::with_capacity(req.get_ref().vtxo_requests.len());
		for r in req.get_ref().vtxo_requests.clone() {
			let amount = Amount::from_sat(r.amount);
			let pubkey= PublicKey::from_slice(&r.vtxo_public_key)
				.map_err(|e| {
					span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

					badarg!("malformed pubkey: {}", e)
				})?;
			let cosign_pk = PublicKey::from_slice(&r.cosign_pubkey)
				.map_err(|e| {
					span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

					badarg!("malformed cosign pubkey: {}", e)
				})?;
			vtxo_requests.push(VtxoRequest { amount, pubkey, cosign_pk });

			// Make sure users provided right number of nonces.
			if r.public_nonces.len() != self.config.nb_round_nonces {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

				return Err(badarg!(
					"need exactly {} public nonces", self.config.nb_round_nonces,
				));
			}
			let public_nonces = r.public_nonces.into_iter()
				.take(self.config.nb_round_nonces)
				.map(|n| {
					musig::MusigPubNonce::from_slice(&n)
						.map_err(|e| {
							span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

							badarg!("invalid public nonce: {}", e)
						})
				}).collect::<Result<_, tonic::Status>>()?;
			cosign_pub_nonces.push(public_nonces);
		}

		let offboards = req.get_ref().offboard_requests.iter().map(|r| {
			let amount = Amount::from_sat(r.amount);
			let script_pubkey = ScriptBuf::from_bytes(r.clone().offboard_spk);
			let ret = OffboardRequest { script_pubkey, amount };
			ret.validate().map_err(|e| {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

				badarg!("invalid offboard request: {}", e)
			})?;
			Ok(ret)
		}).collect::<Result<_, Status>>()?;

		let inp = RoundInput::RegisterPayment {
			inputs, vtxo_requests, cosign_pub_nonces, offboards,
		};
		self.try_rounds().to_status()?.round_input_tx.send(inp).expect("input channel closed");

		span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Ok as i64));

		let response = Ok(Response::new(rpc::Empty{}));

		process_telemetry(&req, rpc_method_details, &response);

		response
	}

	async fn provide_vtxo_signatures(
		&self,
		req: Request<rpc::VtxoSignaturesRequest>,
	) -> Result<Response<rpc::Empty>, Status> {
		let rpc_method_details = RpcMethodDetails{
			rpc_system: RPC_SYSTEM_GRPC.to_string(),
			rpc_service: RPC_SERVICE_ARK.to_string(),
			rpc_method: "provide_vtxo_signatures".to_string(),
		};

		let mut span =
			Self::init_rpc_tracing(&req, rpc_method_details.clone(),
								   vec![
									   KeyValue::new("pubkey", format!("{:?}", req.get_ref().pubkey)),
									   KeyValue::new("signatures_count", format!("{:?}", req.get_ref().signatures.len())),
								   ]);

		let inp = RoundInput::VtxoSignatures {
			pubkey: PublicKey::from_slice(&req.get_ref().pubkey)
				.map_err(|e| {
					span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

					badarg!("invalid pubkey: {}", e)
				})?,
			signatures: req.get_ref().signatures.iter().map(|s| {
				musig::MusigPartialSignature::from_slice(s)
					.map_err(|e| {
						span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

						badarg!("invalid signature: {}", e)
					})
			}).collect::<Result<_, Status>>()?,
		};
		self.try_rounds().to_status()?.round_input_tx.send(inp).expect("input channel closed");

		span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Ok as i64));

		let response = Ok(Response::new(rpc::Empty{}));

		process_telemetry(&req, rpc_method_details, &response);

		response
	}

	async fn provide_forfeit_signatures(
		&self,
		req: Request<rpc::ForfeitSignaturesRequest>,
	) -> Result<Response<rpc::Empty>, Status> {
		let rpc_method_details = RpcMethodDetails{
			rpc_system: RPC_SYSTEM_GRPC.to_string(),
			rpc_service: RPC_SERVICE_ARK.to_string(),
			rpc_method: "provide_forfeit_signatures".to_string(),
		};

		let mut span =
			Self::init_rpc_tracing(&req, rpc_method_details.clone(),
								   vec![
									   KeyValue::new("signatures_count", format!("{:?}", req.get_ref().signatures.len())),
								   ]);

		let inp = RoundInput::ForfeitSignatures {
			signatures: req.get_ref().signatures.iter().map(|ff| {
				let id = VtxoId::from_slice(&ff.input_vtxo_id)
					.map_err(|e| {
						span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

						badarg!("invalid vtxo id: {}", e)
					})?;
				let nonces = ff.pub_nonces.iter().map(|n| {
					musig::MusigPubNonce::from_slice(n)
						.map_err(|e| {
							span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

							badarg!("invalid forfeit nonce: {}", e)
						})
				}).collect::<Result<_, tonic::Status>>()?;
				let signatures = ff.signatures.iter().map(|s| {
					musig::MusigPartialSignature::from_slice(s)
						.map_err(|e| {
							span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::InvalidArgument as i64));

							badarg!("invalid forfeit sig: {}", e)
						})
				}).collect::<Result<_, Status>>()?;
				Ok((id, nonces, signatures))
			}).collect::<Result<_, Status>>()?
		};
		self.try_rounds().to_status()?.round_input_tx.send(inp).expect("input channel closed");

		span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Ok as i64));

		let response = Ok(Response::new(rpc::Empty{}));

		process_telemetry(&req, rpc_method_details, &response);

		response
	}
}
#[tonic::async_trait]
impl rpc::server::AdminService for App {
	async fn wallet_status(
		&self,
		req: Request<rpc::Empty>,
	) -> Result<Response<rpc::WalletStatusResponse>, Status> {
		let rpc_method_details = RpcMethodDetails{
			rpc_system: RPC_SYSTEM_GRPC.to_string(),
			rpc_service: RPC_SERVICE_ADMIN.to_string(),
			rpc_method: "wallet_status".to_string(),
		};

		let mut span = Self::init_rpc_tracing(&req, rpc_method_details.clone(), vec![]);

		let response = rpc::WalletStatusResponse {
			// NB the order matters here, we want to sync first
			balance: self.sync_onchain_wallet().await.to_status()?.to_sat(),
			address: self.new_onchain_address().await.to_status()?.to_string(),
		};

		span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Ok as i64));

		let response = Ok(Response::new(response));

		process_telemetry(&req, rpc_method_details, &response);

		response
	}

	async fn trigger_round(
		&self,
		req: Request<rpc::Empty>,
	) -> Result<Response<rpc::Empty>, Status> {
		let rpc_method_details = RpcMethodDetails{
			rpc_system: RPC_SYSTEM_GRPC.to_string(),
			rpc_service: RPC_SERVICE_ADMIN.to_string(),
			rpc_method: "trigger_round".to_string(),
		};

		let mut span = Self::init_rpc_tracing(&req, rpc_method_details.clone(), vec![]);

		match self.try_rounds().to_status()?.round_trigger_tx.try_send(()) {
			Err(tokio::sync::mpsc::error::TrySendError::Closed(())) => {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Internal as i64));

				panic!("round scheduler closed");
			},
			Err(e) => {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Internal as i64));

				warn!("Failed to send round trigger: {:?}", e);
			}
			Ok(_) => {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Ok as i64));

				trace!("round scheduler not closed");
			}
		}


		let response = Ok(Response::new(rpc::Empty{}));

		process_telemetry(&req, rpc_method_details, &response);

		response
	}

	async fn trigger_sweep(
		&self,
		req: Request<rpc::Empty>,
	) -> Result<Response<rpc::Empty>, Status> {
		let rpc_method_details = RpcMethodDetails{
			rpc_system: RPC_SYSTEM_GRPC.to_string(),
			rpc_service: RPC_SERVICE_ADMIN.to_string(),
			rpc_method: "trigger_sweep".to_string(),
		};

		let mut span = Self::init_rpc_tracing(&req, rpc_method_details.clone(), vec![]);

		match self.trigger_round_sweep_tx.as_ref().unwrap().try_send(()) {
			Err(tokio::sync::mpsc::error::TrySendError::Closed(())) => {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Internal as i64));

				panic!("sweep trigger channel closed");
			},
			Err(e) => {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Internal as i64));

				warn!("Failed to send sweep trigger: {:?}", e);
			},
			Ok(_) => {
				span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Ok as i64));

				trace!("round sweep not closed");
			}
		}

		let response = Ok(Response::new(rpc::Empty{}));

		process_telemetry(&req, rpc_method_details, &response);

		response
	}

	async fn stop(
		&self,
		_req: Request<rpc::Empty>,
	) -> Result<Response<rpc::Empty>, Status> {
		info!("Shutting down because of RPC stop command...");
		
		let _ = self.shutdown_channel.send(());

		for i in (1..=60).rev() {
			info!("Forced exit in {} seconds...", i);
			tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
		}
		
		std::process::exit(0);
	}
}

#[derive(Clone)]
struct TelemetryInterceptor;

impl Interceptor for TelemetryInterceptor {
	fn call(&mut self, mut req: Request<()>) -> Result<Request<()>, Status> {
		let start_time = Instant::now();
		
		req.extensions_mut().insert(start_time);

		Ok(req)
	}
}

fn process_telemetry<T,V>(
	req: &Request<V>,
	rpc_method_details: RpcMethodDetails,
	res: &Result<Response<T>, Status>) {
	let method_path = rpc_method_details.format_path();
	
	if let Some(start_time) = req.extensions().get::<Instant>() {
		let duration = start_time.elapsed();
		
		let meter = global::meter_provider().meter(telemetry::METER_RPC);

		let latency_histogram = meter.u64_histogram(telemetry::METER_HISTOGRAM_GRPC_LATENCY).build();
		
		let request_counter = meter.u64_counter(telemetry::METER_COUNTER_GRPC_REQUEST).build();

		let in_progress_counter = meter.i64_up_down_counter(telemetry::METER_COUNTER_UD_GRPC_IN_PROCESS).build();
		
		latency_histogram.record(duration.as_millis() as u64, &[
			KeyValue::new(telemetry::ATTRIBUTE_METHOD, method_path.clone()),
		]);

		request_counter.add(1, &[
			KeyValue::new(telemetry::ATTRIBUTE_METHOD, method_path.clone()),
		]);

		in_progress_counter.add(-1, &[
			KeyValue::new(telemetry::ATTRIBUTE_METHOD, method_path.clone()),
		]);

		match res {
			Err(status) => {
				let error_counter = meter.u64_counter(telemetry::METER_COUNTER_GRPC_ERROR).build();

				error_counter.add(1, &[
					KeyValue::new(telemetry::ATTRIBUTE_METHOD, method_path.clone()),
					KeyValue::new(telemetry::ATTRIBUTE_STATUS_CODE, status.code().to_string()),
				]);

				trace!("Completed gRPC call: {} in {:?}, status: {}", method_path, duration, status.code())
			},
			Ok(_) => trace!("Completed gRPC call: {} in {:?}, status: OK", method_path, duration),
		}
	} else {
		trace!("gRPC call {} completed, but timing data was missing.", method_path);
	}
}

/// Run the public gRPC endpoint.
pub async fn run_public_rpc_server(app: Arc<App>) -> anyhow::Result<()> {
	let addr = app.config.public_rpc_address;

	info!("Starting public gRPC service on address {}", addr);
	
	let ark_server = rpc::server::ArkServiceServer::from_arc(app.clone());

	// Combine the Ctrl+C signal and the Notify mechanism into one shutdown future
	let shutdown_signal = {
		let app = app.clone();
		let mut shutdown_rcv = app.shutdown_channel.subscribe();
		async move {
			tokio::select! {
				_ = shutdown_rcv.recv() => {
					info!("Shutdown triggered via gRPC method. Stopping gRPC server...");
				}
			}
		}
	};
	
	tonic::transport::Server::builder()
		.layer(tonic::service::interceptor(TelemetryInterceptor))
		.add_service(ark_server)
		.serve_with_shutdown(addr, shutdown_signal)
		.await
		.map_err(|e| {
			error!("Failed to start gRPC server on {}: {}", addr, e);
			
			e
		})?;
	
	info!("Terminated public gRPC service on address {}", addr);
	
	Ok(())
}

/// Run the public gRPC endpoint.
pub async fn run_admin_rpc_server(app: Arc<App>) -> anyhow::Result<()> {
	let addr = app.config.admin_rpc_address.expect("shouldn't call this method otherwise");
	
	info!("Starting admin gRPC service on address {}", addr);
	
	let admin_server = rpc::server::AdminServiceServer::from_arc(app.clone());

	// Combine the Ctrl+C signal and the Notify mechanism into one shutdown future
	let shutdown_signal = {
		let app = app.clone();
		let mut shutdown_rcv = app.shutdown_channel.subscribe();
		async move {
			tokio::select! {
			    _ = shutdown_rcv.recv() => {
	                info!("Shutdown triggered via gRPC method. Stopping admin gRPC server...");
	            }
	        }
		}
	};


	tonic::transport::Server::builder()
		.layer(tonic::service::interceptor(TelemetryInterceptor))
		.add_service(admin_server)
		.serve_with_shutdown(addr, shutdown_signal)
		.await
		.map_err(|e| {
			error!("Failed to start admin gRPC server on {}: {}", addr, e);

			e
		})?;
	
	info!("Terminated admin gRPC service on address {}", addr);
	
	Ok(())
}
