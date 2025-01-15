
use std::str::FromStr;
use std::sync::Arc;
use std::time::Instant;
use ark::lightning::SignedBolt11Payment;
use aspd_rpc as rpc;
use bitcoin::{Amount, ScriptBuf, Txid};
use bitcoin::hashes::Hash;
use bitcoin::secp256k1::PublicKey;
use lightning_invoice::Bolt11Invoice;
use opentelemetry::{global, KeyValue};
use opentelemetry::global::BoxedSpan;
use opentelemetry::trace::{Span, SpanKind, Tracer, TracerProvider};
use tokio_stream::{Stream, StreamExt};
use tokio_stream::wrappers::BroadcastStream;
use stream_until::{StreamExt as StreamExtUntil, StreamUntilItem};
use opentelemetry_semantic_conventions as semconv;
use opentelemetry_semantic_conventions::trace::RPC_GRPC_STATUS_CODE;
use tonic::{Code, Request, Response, Status};
use tonic::service::Interceptor;
use ark::{musig, OffboardRequest, Vtxo, VtxoId, VtxoRequest};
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

/// Just a trait to easily convert some kind of errors to tonic things.
trait ToStatus<T> {
	fn to_status(self) -> Result<T, Status>;
}

impl<T> ToStatus<T> for anyhow::Result<T> {
	fn to_status(self) -> Result<T, Status> {
		self.map_err(|e| tonic::Status::internal(format!("internal error: {}", e)))
	}
}

#[tonic::async_trait]
impl rpc::server::ArkService for App {
	async fn get_ark_info(
		&self,
		req: Request<rpc::Empty>,
	) -> Result<Response<rpc::ArkInfo>, Status> {
		let rpc_method = "get_ark_info";

		let mut span =
			Self::init_rpc_tracing(&req,
								   RPC_SYSTEM_GRPC.to_string(), RPC_SERVICE_ARK.to_string(), rpc_method.to_string(),
								   vec![]);

		let ret = rpc::ArkInfo {
			network: self.config.network.to_string(),
			pubkey: self.asp_key.public_key().serialize().to_vec(),
			nb_round_nonces: self.config.nb_round_nonces as u32,
			vtxo_exit_delta: self.config.vtxo_exit_delta as u32,
			vtxo_expiry_delta: self.config.vtxo_expiry_delta as u32,
		};

		span.set_attribute(KeyValue::new(RPC_GRPC_STATUS_CODE, Code::Ok as i64));
		
		let response = Ok(Response::new(ret));
		
		process_telemetry(&req, &response);
		
		response
	}

	async fn get_fresh_rounds(
		&self,
		req: Request<rpc::FreshRoundsRequest>,
	) -> Result<Response<rpc::FreshRounds>, Status> {
		let rpc_method = "get_fresh_rounds";

		let mut span =
			Self::init_rpc_tracing(&req,
								   RPC_SYSTEM_GRPC.to_string(), RPC_SERVICE_ARK.to_string(), rpc_method.to_string(),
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
		
		process_telemetry(&req, &response);
		
		response
	}

	async fn get_round(
		&self,
		req: Request<rpc::RoundId>,
	) -> Result<Response<rpc::RoundInfo>, Status> {
		let rpc_method = "get_round";
		
		let mut span =
			Self::init_rpc_tracing(&req,
								   RPC_SYSTEM_GRPC.to_string(), RPC_SERVICE_ARK.to_string(), rpc_method.to_string(),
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

		process_telemetry(&req, &response);

		response
	}

	// onboard

	async fn request_onboard_cosign(
		&self,
		req: Request<rpc::OnboardCosignRequest>,
	) -> Result<Response<rpc::OnboardCosignResponse>, Status> {
		let rpc_method = "request_onboard_cosign";

		let mut span =
			Self::init_rpc_tracing(&req,
								   RPC_SYSTEM_GRPC.to_string(), RPC_SERVICE_ARK.to_string(), rpc_method.to_string(),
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

		process_telemetry(&req, &response);

		response
	}

	// oor
	async fn request_oor_cosign(
		&self,
		req: Request<rpc::OorCosignRequest>,
	) -> Result<Response<rpc::OorCosignResponse>, Status> {
		let rpc_method = "request_oor_cosign";
		
		let mut span = 
			Self::init_rpc_tracing(&req, 
								   RPC_SYSTEM_GRPC.to_string(), RPC_SERVICE_ARK.to_string(), rpc_method.to_string(),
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

		process_telemetry(&req, &response);

		response
	}

	async fn post_oor_mailbox(
		&self,
		req: tonic::Request<rpc::OorVtxo>,
	) -> Result<tonic::Response<rpc::Empty>, tonic::Status> {
		let req = req.into_inner();
		let pubkey = PublicKey::from_slice(&req.pubkey)
			.map_err(|e| badarg!("invalid pubkey: {}", e))?;
		let vtxo = Vtxo::decode(&req.vtxo)
			.map_err(|e| badarg!("invalid vtxo: {}", e))?;
		self.db.store_oor(pubkey, vtxo).to_status()?;
		Ok(tonic::Response::new(rpc::Empty {}))
	}

	async fn empty_oor_mailbox(
		&self,
		req: tonic::Request<rpc::OorVtxosRequest>,
	) -> Result<tonic::Response<rpc::OorVtxosResponse>, tonic::Status> {
		let req = req.into_inner();
		let pubkey = PublicKey::from_slice(&req.pubkey)
			.map_err(|e| badarg!("invalid pubkey: {}", e))?;
		let vtxos = self.db.pull_oors(pubkey).to_status()?;
		Ok(tonic::Response::new(rpc::OorVtxosResponse {
			vtxos: vtxos.into_iter().map(|v| v.encode()).collect(),
		}))
	}

	// lightning

	async fn start_bolt11_payment(
		&self,
		req: tonic::Request<rpc::Bolt11PaymentRequest>,
	) -> Result<tonic::Response<rpc::Bolt11PaymentDetails>, tonic::Status> {
		let req = req.into_inner();
		let invoice = Bolt11Invoice::from_str(&req.invoice)
			.map_err(|e| badarg!("invalid invoice: {}", e))?;
		invoice.check_signature().map_err(|_| badarg!("invalid invoice signature"))?;

		let inv_amount = invoice.amount_milli_satoshis()
			.map(|v| Amount::from_sat(v.div_ceil(1000)));
		if let (Some(_), Some(inv)) = (req.amount_sats, inv_amount) {
			return Err(badarg!("Invoice has amount of {} encoded. Please omit amount field", inv));
		}
		let amount = req.amount_sats.map(|v| Amount::from_sat(v)).or(inv_amount)
			.ok_or(badarg!("amount field required for invoice without amount"))?;

		let input_vtxos = req.input_vtxos.into_iter().map(|v| Vtxo::decode(&v))
			.collect::<Result<Vec<_>, _>>()
			.map_err(|e| badarg!("invalid vtxo: {}", e))?;
		let user_pubkey = PublicKey::from_slice(&req.user_pubkey)
			.map_err(|e| badarg!("invalid user pubkey: {}", e))?;
		let user_nonces = req.user_nonces.into_iter().map(|b| {
			musig::MusigPubNonce::from_slice(&b)
				.map_err(|e| badarg!("invalid public nonce: {}", e))
		}).collect::<Result<Vec<_>, tonic::Status>>()?;

		let (details, asp_nonces, part_sigs) = self.start_bolt11(
			invoice, amount, input_vtxos, user_pubkey, &user_nonces,
		).map_err(|e| internal!("error making payment: {}", e))?;

		Ok(tonic::Response::new(rpc::Bolt11PaymentDetails {
			details: details.encode(),
			pub_nonces: asp_nonces.into_iter().map(|n| n.serialize().to_vec()).collect(),
			partial_sigs: part_sigs.into_iter().map(|s| s.serialize().to_vec()).collect(),
		}))
	}

	type FinishBolt11PaymentStream = Box<
		dyn Stream<Item = Result<rpc::Bolt11PaymentUpdate, tonic::Status>> + Unpin + Send + 'static
	>;

	async fn finish_bolt11_payment(
		&self,
		req: tonic::Request<rpc::SignedBolt11PaymentDetails>,
	) -> Result<tonic::Response<Self::FinishBolt11PaymentStream>, tonic::Status> {
		let req = req.into_inner();
		let signed = SignedBolt11Payment::decode(&req.signed_payment)
			.map_err(|e| badarg!("invalid payment encoding: {}", e))?;
		if let Err(e) = signed.validate_signatures(&crate::SECP) {
			return Err(badarg!("bad signatures on payment: {}", e));
		}

		let invoice = signed.payment.invoice.clone();

		// Connecting to the grpc-client
		let cln_config = self.config.cln_config.as_ref().ok_or(not_found!("This asp does not support lightning"))?;
		let cln_client = cln_config.grpc_client().await.map_err(|_| internal!("Failed to connect to lightning"))?;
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

		Ok(tonic::Response::new(Box::new(result)))
	}

	// round

	type SubscribeRoundsStream = Box<
		dyn Stream<Item = Result<rpc::RoundEvent, tonic::Status>> + Unpin + Send + 'static
	>;

	async fn subscribe_rounds(
		&self,
		_req: tonic::Request<rpc::Empty>,
	) -> Result<tonic::Response<Self::SubscribeRoundsStream>, tonic::Status> {
		let chan = self.try_rounds().to_status()?.round_event_tx.subscribe();
		let stream = BroadcastStream::new(chan);

		Ok(tonic::Response::new(Box::new(stream.map(|e| {
			let e = e.map_err(|e| internal!("broken stream: {}", e))?;
			Ok(e.into())
		}))))
	}

	async fn submit_payment(
		&self,
		req: tonic::Request<rpc::SubmitPaymentRequest>,
	) -> Result<tonic::Response<rpc::Empty>, tonic::Status> {
		let req = req.into_inner();

		let inputs =  req.input_vtxos.into_iter().map(|vtxo| {
			Ok(Vtxo::decode(&vtxo).map_err(|e| badarg!("invalid vtxo: {}", e))?)
		}).collect::<Result<_, tonic::Status>>()?;

		let mut vtxo_requests = Vec::with_capacity(req.vtxo_requests.len());
		let mut cosign_pub_nonces = Vec::with_capacity(req.vtxo_requests.len());
		for r in req.vtxo_requests {
			let amount = Amount::from_sat(r.amount);
			let pubkey= PublicKey::from_slice(&r.vtxo_public_key)
				.map_err(|e| badarg!("malformed pubkey: {}", e))?;
			let cosign_pk = PublicKey::from_slice(&r.cosign_pubkey)
				.map_err(|e| badarg!("malformed cosign pubkey: {}", e))?;
			vtxo_requests.push(VtxoRequest { amount, pubkey, cosign_pk });

			// Make sure users provided right number of nonces.
			if r.public_nonces.len() != self.config.nb_round_nonces {
				return Err(badarg!(
					"need exactly {} public nonces", self.config.nb_round_nonces,
				));
			}
			let public_nonces = r.public_nonces.into_iter()
				.take(self.config.nb_round_nonces)
				.map(|n| {
					musig::MusigPubNonce::from_slice(&n)
						.map_err(|e| badarg!("invalid public nonce: {}", e))
				}).collect::<Result<_, tonic::Status>>()?;
			cosign_pub_nonces.push(public_nonces);
		}

		let offboards = req.offboard_requests.into_iter().map(|r| {
			let amount = Amount::from_sat(r.amount);
			let script_pubkey = ScriptBuf::from_bytes(r.offboard_spk);
			let ret = OffboardRequest { script_pubkey, amount };
			ret.validate().map_err(|e| badarg!("invalid offboard request: {}", e))?;
			Ok(ret)
		}).collect::<Result<_, tonic::Status>>()?;

		let inp = RoundInput::RegisterPayment {
			inputs, vtxo_requests, cosign_pub_nonces, offboards,
		};
		self.try_rounds().to_status()?.round_input_tx.send(inp).expect("input channel closed");
		Ok(tonic::Response::new(rpc::Empty {}))
	}

	async fn provide_vtxo_signatures(
		&self,
		req: tonic::Request<rpc::VtxoSignaturesRequest>,
	) -> Result<tonic::Response<rpc::Empty>, tonic::Status> {
		let req = req.into_inner();

		let inp = RoundInput::VtxoSignatures {
			pubkey: PublicKey::from_slice(&req.pubkey)
				.map_err(|e| badarg!("invalid pubkey: {}", e))?,
			signatures: req.signatures.into_iter().map(|s| {
				musig::MusigPartialSignature::from_slice(&s)
					.map_err(|e| badarg!("invalid signature: {}", e))
			}).collect::<Result<_, tonic::Status>>()?,
		};
		self.try_rounds().to_status()?.round_input_tx.send(inp).expect("input channel closed");
		Ok(tonic::Response::new(rpc::Empty {}))
	}

	async fn provide_forfeit_signatures(
		&self,
		req: tonic::Request<rpc::ForfeitSignaturesRequest>,
	) -> Result<tonic::Response<rpc::Empty>, tonic::Status> {
		let inp = RoundInput::ForfeitSignatures {
			signatures: req.into_inner().signatures.into_iter().map(|ff| {
				let id = VtxoId::from_slice(&ff.input_vtxo_id)
					.map_err(|e| badarg!("invalid vtxo id: {}", e))?;
				let nonces = ff.pub_nonces.into_iter().map(|n| {
					musig::MusigPubNonce::from_slice(&n)
						.map_err(|e| badarg!("invalid forfeit nonce: {}", e))
				}).collect::<Result<_, tonic::Status>>()?;
				let signatures = ff.signatures.into_iter().map(|s| {
					musig::MusigPartialSignature::from_slice(&s)
						.map_err(|e| badarg!("invalid forfeit sig: {}", e))
				}).collect::<Result<_, tonic::Status>>()?;
				Ok((id, nonces, signatures))
			}).collect::<Result<_, tonic::Status>>()?
		};
		self.try_rounds().to_status()?.round_input_tx.send(inp).expect("input channel closed");
		Ok(tonic::Response::new(rpc::Empty {}))
	}
}

impl App {
	fn init_rpc_tracing<T>(
		req: &Request<T>, 
		rpc_system: String,
		rpc_service: String,
		rpc_method: String,
		attributes: Vec<KeyValue>) -> BoxedSpan {
		let parent_cx =
			global::get_text_map_propagator(|prop| prop.extract(&telemetry::MetadataMap(req.metadata())));

		let tracer = global::tracer_provider().tracer(telemetry::TRACER_RPC);
		
		let method_path = format!("{}://{}/{}", RPC_SYSTEM_GRPC, RPC_SERVICE_ARK, rpc_method);

		let mut span = tracer
			.span_builder(method_path.to_string())
			.with_kind(SpanKind::Server)
			.start_with_context(&tracer, &parent_cx);
		span.set_attribute(KeyValue::new(semconv::trace::RPC_SYSTEM, rpc_system));
		span.set_attribute(KeyValue::new(semconv::trace::RPC_SERVICE, rpc_service));
		span.set_attribute(KeyValue::new(semconv::trace::RPC_METHOD, rpc_method.to_string()));

		span.add_event(format!("Processing {} request", method_path), attributes);

		span
	}
}

#[tonic::async_trait]
impl rpc::server::AdminService for App {
	async fn wallet_status(
		&self,
		_req: tonic::Request<rpc::Empty>,
	) -> Result<tonic::Response<rpc::WalletStatusResponse>, tonic::Status> {
		Ok(tonic::Response::new(rpc::WalletStatusResponse {
			// NB the order matters here, we want to sync first
			balance: self.sync_onchain_wallet().await.to_status()?.to_sat(),
			address: self.new_onchain_address().await.to_status()?.to_string(),
		}))
	}

	async fn trigger_round(
		&self,
		_req: tonic::Request<rpc::Empty>,
	) -> Result<tonic::Response<rpc::Empty>, tonic::Status> {
		match self.try_rounds().to_status()?.round_trigger_tx.try_send(()) {
			Err(tokio::sync::mpsc::error::TrySendError::Closed(())) => {
				panic!("round scheduler closed");
			},
			_ => Ok(tonic::Response::new(rpc::Empty {})),
		}
	}

	async fn trigger_sweep(
		&self,
		_req: tonic::Request<rpc::Empty>,
	) -> Result<tonic::Response<rpc::Empty>, tonic::Status> {
		match self.trigger_round_sweep_tx.as_ref().unwrap().try_send(()) {
			Err(tokio::sync::mpsc::error::TrySendError::Closed(())) => {
				panic!("sweep trigger channel closed");
			},
			_ => Ok(tonic::Response::new(rpc::Empty {})),
		}
	}

	async fn stop(
		&self,
		_req: Request<rpc::Empty>,
	) -> Result<Response<rpc::Empty>, Status> {
		info!("Shutting down because of RPC stop command...");
		
		self.shutdown_notify.notify_waiters();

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
		// Get gRPC method name from the extensions
		let method = req.metadata().get("grpc-method")
			.and_then(|v| v.to_str().ok())
			.unwrap_or("unknown method")
			.to_string();
		
		let start_time = Instant::now();

		// Store timing data in the request's extensions.
		req.extensions_mut().insert(start_time);
		req.extensions_mut().insert(method.clone());

		trace!("Starting gRPC call: {}", method);

		let meter = global::meter_provider().meter(telemetry::METER_RPC);
		
		let in_progress_counter = meter.i64_up_down_counter(telemetry::METER_COUNTER_UD_GRPC_IN_PROCESS).build();

		in_progress_counter.add(1, &[
			KeyValue::new(telemetry::ATTRIBUTE_METHOD, method.clone()),
		]);

		Ok(req)
	}
}

fn process_telemetry<T,V>(req: &Request<V>, res: &Result<Response<T>, Status>) {
	if let Some(start_time) = req.extensions().get::<Instant>() {
		let duration = start_time.elapsed();
		
		let meter = global::meter_provider().meter(telemetry::METER_RPC);

		let latency_histogram = meter.u64_histogram(telemetry::METER_HISTOGRAM_GRPC_LATENCY).build();
		
		let request_counter = meter.u64_counter(telemetry::METER_COUNTER_GRPC_REQUEST).build();

		let in_progress_counter = meter.i64_up_down_counter(telemetry::METER_COUNTER_UD_GRPC_IN_PROCESS).build();
		
		if let Some(method) = req.extensions().get::<String>() {
			let method_value = method.clone();
			
			latency_histogram.record(duration.as_millis() as u64, &[
				KeyValue::new(telemetry::ATTRIBUTE_METHOD, method_value.clone()),
			]);
			
			request_counter.add(1, &[
				KeyValue::new(telemetry::ATTRIBUTE_METHOD, method_value.clone()),
			]);

			in_progress_counter.add(-1, &[
				KeyValue::new(telemetry::ATTRIBUTE_METHOD, method_value.clone()),
			]);
			
			match res {
				Ok(_) => trace!(
					"Completed gRPC call: {} in {:?}, status: OK",
					method, duration
				),
				Err(status) => {
					let error_counter = meter.u64_counter(telemetry::METER_COUNTER_GRPC_ERROR).build();
					
					error_counter.add(1, &[
						KeyValue::new(telemetry::ATTRIBUTE_METHOD, method_value.clone()),
						KeyValue::new(telemetry::ATTRIBUTE_STATUS_CODE, status.code().to_string()),
					]);
					
					trace!(
	                	"Completed gRPC call: {} in {:?}, status: {}",
						method, duration, status.code()
					)
				},
			}
		} else {
			trace!(
	            "Completed gRPC call in {:?}, but method data was missing.",
	            duration
	        );
		}
	} else {
		trace!("gRPC call completed, but timing data was missing.");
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
		async move {
			tokio::select! {
	            _ = tokio::signal::ctrl_c() => {
	                info!("Ctrl+C signal received. Stopping gRPC server...");
	            }
	            _ = app.shutdown_notify.notified() => {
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
	
	info!("Started public gRPC service on address {}", addr);
	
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
		async move {
			tokio::select! {
	            _ = tokio::signal::ctrl_c() => {
	                info!("Ctrl+C signal received. Stopping admin gRPC server...");
	            }
	            _ = app.shutdown_notify.notified() => {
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
	
	info!("Started admin gRPC service on address {}", addr);
	
	Ok(())
}
