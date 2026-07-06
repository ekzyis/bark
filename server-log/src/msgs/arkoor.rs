
use ark::VtxoId;


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArkoorInputAlreadyInFlux {
	pub vtxo_id: VtxoId,
}
impl_slog_arkoor!(ArkoorInputAlreadyInFlux, TRACE,
	"user attempted to arkoor spend vtxo already in flux");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArkoorCosign {
	pub input_vtxo_ids: Vec<VtxoId>,
	pub output_vtxo_ids: Vec<VtxoId>,
}
impl_slog_arkoor!(ArkoorCosign, TRACE, "server cosigned arkoor for inputs");
