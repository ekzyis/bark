
use ark::VtxoId;


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VtxosAddedToFlux {
	pub vtxo_ids: Vec<VtxoId>,
}
impl_slog_flux!(VtxosAddedToFlux, TRACE, "vtxos added to flux");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VtxosRemovedFromFlux {
	pub vtxo_ids: Vec<VtxoId>,
}
impl_slog_flux!(VtxosRemovedFromFlux, TRACE, "vtxos removed from flux");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VtxoFluxConflict {
	pub vtxo_id: VtxoId,
}
impl_slog_flux!(VtxoFluxConflict, DEBUG, "vtxo already in flux, refusing lock");
