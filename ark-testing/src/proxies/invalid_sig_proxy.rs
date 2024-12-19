use std::{future::Future, pin::Pin, sync::Arc};

use ark::{oor::{oor_sighashes, unsigned_oor_transaction}, util, Vtxo};
use aspd_rpc as rpc;
use bitcoin::key::Keypair;

use super::{
	rpc_proxy::InterceptRpcRequests,
	AspdRpcProxySpec,
};

#[derive(Clone)]
pub struct InvalidSigProxy;

#[tonic::async_trait]
impl InterceptRpcRequests for InvalidSigProxy {
	fn new() -> InvalidSigProxy { InvalidSigProxy {} }

	async fn empty_oor_mailbox(&self, spec: &Arc<AspdRpcProxySpec>, req: rpc::OorVtxosRequest)
	-> Result<rpc::OorVtxosResponse, tonic::Status>  {
		let response = spec.upstream_public.clone().empty_oor_mailbox(req).await?;

		let keypair = Keypair::new(&util::SECP, &mut rand::thread_rng());
		let (inputs, output_specs, point) = match
			Vtxo::decode(&response.into_inner().vtxos[0]).unwrap() {
				Vtxo::Oor { inputs, signatures: _, output_specs, point }
					=> (inputs, output_specs, point),
				_ => panic!("expect oor vtxo")
			};

		let mut fake_sigs = Vec::with_capacity(inputs.len());

		let sighashes = oor_sighashes(&inputs, &unsigned_oor_transaction(&inputs, &output_specs));
		for sighash in sighashes.into_iter() {
			let sig = util::SECP.sign_schnorr(&sighash.into(), &keypair);
			fake_sigs.push(sig);
		}

		let vtxo = Vtxo::Oor { inputs, signatures: fake_sigs, output_specs, point };

		Ok(rpc::OorVtxosResponse {
			vtxos: vec![vtxo.encode()]
		})
	}
}
