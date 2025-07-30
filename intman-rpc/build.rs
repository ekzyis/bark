fn main() {
	let protos = &["./rpc-protos/intman.proto"];

	tonic_build::configure()
		.build_server(cfg!(feature = "intman-server"))
		.build_client(true)
		.out_dir("./src/")
		.protoc_arg("--experimental_allow_proto3_optional")
		.compile_protos(protos, &[] as &[&str])
		.expect("failed to compile intman protos");

	println!("cargo:rerun-if-changed=src/intman.rs");
	println!("cargo:rerun-if-changed=rpc-protos/intman.proto");
}
