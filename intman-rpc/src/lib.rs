pub extern crate tonic;

mod intman; // generated
mod convert;

pub mod intman_protos {
	pub use crate::intman::*;
}
pub use crate::intman::integration_service_client::IntegrationServiceClient;

#[cfg(feature = "intman-server")]
pub mod intman_server {
	pub use crate::intman::integration_service_server::{IntegrationService, IntegrationServiceServer};
}

