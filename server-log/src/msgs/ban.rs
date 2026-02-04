
use ark::VtxoId;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VtxoIsBanned {
	pub vtxo: VtxoId,
}
impl_slog!(VtxoIsBanned, TRACE, "user attempted to use a banned vtxo");
