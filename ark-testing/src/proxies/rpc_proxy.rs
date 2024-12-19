use std::sync::Arc;

use aspd_rpc as rpc;
use tokio_stream::Stream;

use super::AspdRpcProxySpec;

type FinishBolt11PaymentStream = Box<
	dyn Stream<Item = Result<rpc::Bolt11PaymentUpdate, tonic::Status>> + Unpin + Send + 'static
>;

type SubscribeRoundsStream = Box<
	dyn Stream<Item = Result<rpc::RoundEvent, tonic::Status>> + Unpin + Send + 'static
>;

#[tonic::async_trait]
pub trait InterceptRpcRequests: Send + Sync + Clone + 'static {
	fn new() -> Self;

	async fn get_ark_info(&self, spec: &Arc<AspdRpcProxySpec>)
	-> Result<rpc::ArkInfo, tonic::Status> {
		let response = spec.upstream_public.clone().get_ark_info(tonic::Request::new(rpc::Empty {})).await?;
		Ok(response.into_inner())
	}

	async fn get_fresh_rounds(&self, spec: &Arc<AspdRpcProxySpec>, req: rpc::FreshRoundsRequest)
	-> Result<rpc::FreshRounds, tonic::Status> {
		let response = spec.upstream_public.clone().get_fresh_rounds(req).await?;
		Ok(response.into_inner())
	}

	async fn get_round(&self, spec: &Arc<AspdRpcProxySpec>, req: rpc::RoundId)
	-> Result<rpc::RoundInfo, tonic::Status> {
		let response = spec.upstream_public.clone().get_round(req).await?;
		Ok(response.into_inner())
	}

	// onboard

	async fn request_onboard_cosign(&self, spec: &Arc<AspdRpcProxySpec>, req: rpc::OnboardCosignRequest)
	-> Result<rpc::OnboardCosignResponse, tonic::Status> {
		let response = spec.upstream_public.clone().request_onboard_cosign(req).await?;
		Ok(response.into_inner())
	}

	// oor

	async fn request_oor_cosign(&self, spec: &Arc<AspdRpcProxySpec>, req: rpc::OorCosignRequest)
	-> Result<rpc::OorCosignResponse, tonic::Status> {
		let response = spec.upstream_public.clone().request_oor_cosign(req).await?;
		Ok(response.into_inner())
	}

	async fn post_oor_mailbox(&self, spec: &Arc<AspdRpcProxySpec>, req: rpc::OorVtxo)
	-> Result<rpc::Empty, tonic::Status> {
		let response = spec.upstream_public.clone().post_oor_mailbox(req).await?;
		Ok(response.into_inner())
	}

	async fn empty_oor_mailbox(&self, spec: &Arc<AspdRpcProxySpec>, req: rpc::OorVtxosRequest)
	-> Result<rpc::OorVtxosResponse, tonic::Status> {
		let response = spec.upstream_public.clone().empty_oor_mailbox(req).await?;
		Ok(response.into_inner())
	}

	// lightning

	async fn start_bolt11_payment(&self, spec: &Arc<AspdRpcProxySpec>, req: rpc::Bolt11PaymentRequest)
	-> Result<rpc::Bolt11PaymentDetails, tonic::Status> {
		let response = spec.upstream_public.clone().start_bolt11_payment(req).await?;
		Ok(response.into_inner())
	}

	async fn finish_bolt11_payment(&self, spec: &Arc<AspdRpcProxySpec>, req: rpc::SignedBolt11PaymentDetails)
	-> Result<FinishBolt11PaymentStream, tonic::Status> {
		let response = spec.upstream_public.clone().finish_bolt11_payment(req).await?.into_inner();
		Ok(Box::new(response))
	}

	// round

	async fn subscribe_rounds(&self, spec: &Arc<AspdRpcProxySpec>, req: rpc::Empty)
	-> Result<SubscribeRoundsStream, tonic::Status> {
		let response = spec.upstream_public.clone().subscribe_rounds(req).await?.into_inner();
		Ok(Box::new(response))
	}

	async fn submit_payment(&self, spec: &Arc<AspdRpcProxySpec>, req: rpc::SubmitPaymentRequest)
	-> Result<rpc::Empty, tonic::Status> {
		let response = spec.upstream_public.clone().submit_payment(req).await?;
		Ok(response.into_inner())
	}

	async fn provide_vtxo_signatures(&self, spec: &Arc<AspdRpcProxySpec>, req: rpc::VtxoSignaturesRequest)
	-> Result<rpc::Empty, tonic::Status> {
		let response = spec.upstream_public.clone().provide_vtxo_signatures(req).await?;
		Ok(response.into_inner())
	}

	async fn provide_forfeit_signatures(&self, spec: &Arc<AspdRpcProxySpec>, req: rpc::ForfeitSignaturesRequest)
	-> Result<rpc::Empty, tonic::Status> {
		let response = spec.upstream_public.clone().provide_forfeit_signatures(req).await?;
		Ok(response.into_inner())
	}

	async fn wallet_status(&self, spec: &Arc<AspdRpcProxySpec>, req: rpc::Empty)
	-> Result<rpc::WalletStatusResponse, tonic::Status> {
		let response = spec.upstream_admin.clone().unwrap().wallet_status(req).await?;
		Ok(response.into_inner())
	}

	async fn trigger_round(&self, spec: &Arc<AspdRpcProxySpec>, req: rpc::Empty)
	-> Result<rpc::Empty, tonic::Status> {
		let response = spec.upstream_admin.clone().unwrap().trigger_round(req).await?;
		Ok(response.into_inner())
	}

	async fn trigger_sweep(&self, spec: &Arc<AspdRpcProxySpec>, req: rpc::Empty)
	-> Result<rpc::Empty, tonic::Status> {
		let response = spec.upstream_admin.clone().unwrap().trigger_sweep(req).await?;
		Ok(response.into_inner())
	}

	async fn stop(&self, spec: &Arc<AspdRpcProxySpec>, req: rpc::Empty)
	-> Result<rpc::Empty, tonic::Status> {
		let response = spec.upstream_admin.clone().unwrap().stop(req).await?;
		Ok(response.into_inner())
	}
}

#[derive(Clone)]
pub struct WrappedRpcProxy<T> {
	spec: Arc<AspdRpcProxySpec>,
	proxy: T
}

impl<T> WrappedRpcProxy<T> where T: InterceptRpcRequests {
	pub fn new(spec: Arc<AspdRpcProxySpec>, proxy: T) -> Self {
		Self { spec, proxy }
	}

	pub fn spec(&self) -> Arc<AspdRpcProxySpec> { self.spec.clone() }

	pub fn into_public(&self) -> rpc::ark_service_server::ArkServiceServer<impl rpc::ark_service_server::ArkService> {
		rpc::ark_service_server::ArkServiceServer::new(self.clone())
	}

	pub fn into_admin(&self) -> rpc::admin_service_server::AdminServiceServer<impl rpc::admin_service_server::AdminService> {
		rpc::admin_service_server::AdminServiceServer::new(self.clone())
	}
}

#[tonic::async_trait]
impl<T> rpc::ark_service_server::ArkService for WrappedRpcProxy<T> where T: InterceptRpcRequests {
	async fn get_ark_info(&self, _req: tonic::Request<rpc::Empty>)
	-> Result<tonic::Response<rpc::ArkInfo>, tonic::Status> {
		let response = self.proxy.get_ark_info(&self.spec).await?;
		Ok(tonic::Response::new(response))
	}

	async fn get_fresh_rounds(&self, req: tonic::Request<rpc::FreshRoundsRequest>)
	-> Result<tonic::Response<rpc::FreshRounds>, tonic::Status> {
		let response = self.proxy.get_fresh_rounds(&self.spec, req.into_inner()).await?;
		Ok(tonic::Response::new(response))
	}

	async fn get_round(&self, req: tonic::Request<rpc::RoundId>)
	-> Result<tonic::Response<rpc::RoundInfo>, tonic::Status> {
		let response = self.proxy.get_round(&self.spec, req.into_inner()).await?;
		Ok(tonic::Response::new(response))
	}

	// onboard

	async fn request_onboard_cosign(&self, req: tonic::Request<rpc::OnboardCosignRequest>)
	-> Result<tonic::Response<rpc::OnboardCosignResponse>, tonic::Status> {
		let response = self.proxy.request_onboard_cosign(&self.spec, req.into_inner()).await?;
		Ok(tonic::Response::new(response))
	}

	// oor

	async fn request_oor_cosign(&self, req: tonic::Request<rpc::OorCosignRequest>)
	-> Result<tonic::Response<rpc::OorCosignResponse>, tonic::Status> {
		let response = self.proxy.request_oor_cosign(&self.spec, req.into_inner()).await?;
		Ok(tonic::Response::new(response))
	}

	async fn post_oor_mailbox(&self, req: tonic::Request<rpc::OorVtxo>)
	-> Result<tonic::Response<rpc::Empty>, tonic::Status> {
		let response = self.proxy.post_oor_mailbox(&self.spec, req.into_inner()).await?;
		Ok(tonic::Response::new(response))
	}

	async fn empty_oor_mailbox(&self, req: tonic::Request<rpc::OorVtxosRequest>)
	-> Result<tonic::Response<rpc::OorVtxosResponse>, tonic::Status> {
		let response = self.proxy.empty_oor_mailbox(&self.spec, req.into_inner()).await?;
		Ok(tonic::Response::new(response))
	}

	// lightning

	async fn start_bolt11_payment(&self, req: tonic::Request<rpc::Bolt11PaymentRequest>)
	-> Result<tonic::Response<rpc::Bolt11PaymentDetails>, tonic::Status> {
		let response = self.proxy.start_bolt11_payment(&self.spec, req.into_inner()).await?;
		Ok(tonic::Response::new(response))
	}

	type FinishBolt11PaymentStream = Box<
		dyn Stream<Item = Result<rpc::Bolt11PaymentUpdate, tonic::Status>> + Unpin + Send + 'static
	>;

	async fn finish_bolt11_payment(&self, req: tonic::Request<rpc::SignedBolt11PaymentDetails>)
	-> Result<tonic::Response<Self::FinishBolt11PaymentStream>, tonic::Status> {
		let response = self.proxy.finish_bolt11_payment(&self.spec, req.into_inner()).await?;
		Ok(tonic::Response::new(response))
	}

	// round

	type SubscribeRoundsStream = Box<
		dyn Stream<Item = Result<rpc::RoundEvent, tonic::Status>> + Unpin + Send + 'static
	>;

	async fn subscribe_rounds(&self, req: tonic::Request<rpc::Empty>)
	-> Result<tonic::Response<Self::SubscribeRoundsStream>, tonic::Status> {
		let response = self.proxy.subscribe_rounds(&self.spec, req.into_inner()).await?;
		Ok(tonic::Response::new(response))
	}

	async fn submit_payment(&self, req: tonic::Request<rpc::SubmitPaymentRequest>)
	-> Result<tonic::Response<rpc::Empty>, tonic::Status> {
		let response = self.proxy.submit_payment(&self.spec, req.into_inner()).await?;
		Ok(tonic::Response::new(response))
	}

	async fn provide_vtxo_signatures(&self, req: tonic::Request<rpc::VtxoSignaturesRequest>)
	-> Result<tonic::Response<rpc::Empty>, tonic::Status> {
		let response = self.proxy.provide_vtxo_signatures(&self.spec, req.into_inner()).await?;
		Ok(tonic::Response::new(response))
	}

	async fn provide_forfeit_signatures(&self, req: tonic::Request<rpc::ForfeitSignaturesRequest>)
	-> Result<tonic::Response<rpc::Empty>, tonic::Status> {
		let response = self.proxy.provide_forfeit_signatures(&self.spec, req.into_inner()).await?;
		Ok(tonic::Response::new(response))
	}
}

#[tonic::async_trait]
impl<T> rpc::admin_service_server::AdminService for WrappedRpcProxy<T> where T: InterceptRpcRequests {
	async fn wallet_status(&self, req: tonic::Request<rpc::Empty>)
	-> Result<tonic::Response<rpc::WalletStatusResponse>, tonic::Status> {
		let response = self.proxy.wallet_status(&self.spec, req.into_inner()).await?;
		Ok(tonic::Response::new(response))
	}

	async fn trigger_round(&self, req: tonic::Request<rpc::Empty>)
	-> Result<tonic::Response<rpc::Empty>, tonic::Status> {
		let response = self.proxy.trigger_round(&self.spec, req.into_inner()).await?;
		Ok(tonic::Response::new(response))
	}

	async fn trigger_sweep(&self, req: tonic::Request<rpc::Empty>)
	-> Result<tonic::Response<rpc::Empty>, tonic::Status> {
		let response = self.proxy.trigger_sweep(&self.spec, req.into_inner()).await?;
		Ok(tonic::Response::new(response))
	}

	async fn stop(&self, req: tonic::Request<rpc::Empty>)
	-> Result<tonic::Response<rpc::Empty>, tonic::Status> {
		let response = self.proxy.stop(&self.spec, req.into_inner()).await?;
		Ok(tonic::Response::new(response))
	}
}
