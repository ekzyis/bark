fn main() {
	std::fs::create_dir_all("./src/protos").expect("Failed to create ./src/protos");


	let protos = &["./protos/bark_server.proto"];

	tonic_build::configure()
		.build_server(cfg!(feature = "server"))
		.build_client(true)
		.out_dir("./src/protos/")
		.protoc_arg("--experimental_allow_proto3_optional")
		.compile_protos(protos, &[] as &[&str])
		.expect("failed to compile bark server protos");

	println!("cargo:rerun-if-changed=src/protos/bark_server.rs");
	println!("cargo:rerun-if-changed=protos/bark_server.proto");

	let protos = &["./protos/intman.proto"];

	tonic_build::configure()
		.build_server(cfg!(feature = "intman-server"))
		.build_client(true)
		.out_dir("./src/protos")
		.protoc_arg("--experimental_allow_proto3_optional")
		.compile_protos(protos, &[] as &[&str])
		.expect("failed to compile intman protos");

	println!("cargo:rerun-if-changed=src/protos/intman.rs");
	println!("cargo:rerun-if-changed=protos/intman.proto");
}
