use std::net::SocketAddr;

use bitcoin::secp256k1::PublicKey;


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelsSubsystemStarted {
	pub node_id: PublicKey,
	pub listen_address: SocketAddr,
}
impl_slog!(ChannelsSubsystemStarted, INFO, "Channels subsystem started");
