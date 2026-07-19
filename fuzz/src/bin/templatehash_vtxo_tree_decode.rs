use honggfuzz::fuzz;

use ark::encode::{ProtocolDecodingError, ProtocolEncoding};
use ark::tree::templatehash::VtxoTreeSpec;

fn main() {
	loop {
		fuzz!(|data| {
			do_test(data);
		});
	}
}

fn do_test(data: &[u8]) {
	let result: Result<VtxoTreeSpec, ProtocolDecodingError> =
		VtxoTreeSpec::deserialize(&mut data.as_ref());

	if let Ok(tree) = result {
		let serialized = tree.serialize();

		let tree2: VtxoTreeSpec =
			VtxoTreeSpec::deserialize(&mut serialized.as_slice())
				.expect("re-serialization should succeed");

		let serialized2 = tree2.serialize();
		assert_eq!(
			serialized, serialized2,
			"serialization should be deterministic"
		);
	}
}
