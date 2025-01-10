use opentelemetry::{propagation::Extractor};

pub const TRACER_TONIC: &str = "tonic_server";
pub const TRACER_RUN_ROUND_COORDINATOR: &str = "round_coordinator";

pub const TRACE_RUN_ROUND: &str = "round";
pub const TRACE_RUN_ROUND_EMPTY: &str = "round_empty";
pub const TRACE_RUN_ROUND_POPULATED: &str = "round_populated";
pub const TRACE_RUN_ROUND_COLLECTING_VTXO_SIGNATURES: &str = "collecting_VTXO_signatures";
pub const TRACE_RUN_ROUND_COLLECTING_FORFEIT_SIGNATURES: &str = "collecting_forfeit_signatures";
pub const TRACE_RUN_ROUND_FINALIZING: &str = "round_final_stage";
pub const TRACE_RUN_ROUND_PERSIST: &str = "round_persist";

pub const TRACE_ATTRIBUTE_ROUND_ID: &str = "round_id";
pub const TRACE_ATTRIBUTE_BLOCKHEIGHT: &str = "blockheight";


pub const METER_MAIN: &str = "main";
pub const METER_COUNTER_MAIN_SPAWN: &str = "main_spawn_counter";


pub struct MetadataMap<'a>(pub &'a tonic::metadata::MetadataMap);

impl<'a> Extractor for MetadataMap<'a> {
    /// Get a value for a key from the MetadataMap.  If the value can't be converted to &str, returns None
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(|metadata| metadata.to_str().ok())
    }

    /// Collect all the keys from the MetadataMap.
    fn keys(&self) -> Vec<&str> {
        self.0
            .keys()
            .map(|key| match key {
                tonic::metadata::KeyRef::Ascii(v) => v.as_str(),
                tonic::metadata::KeyRef::Binary(v) => v.as_str(),
            })
            .collect::<Vec<_>>()
    }
}
