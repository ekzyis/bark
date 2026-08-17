{
	lib,
	fetchurl,
	makeRustPlatform,
	openssl,
	pkg-config,
	protobuf,
	rustToolchain,
	sqlite,
	gitHash ? "unknown",
}:
let
	rustPlatform = makeRustPlatform {
		cargo = rustToolchain.cargo;
		rustc = rustToolchain.rustc;
	};

	manifest = builtins.fromTOML (builtins.readFile ../bark-cli/Cargo.toml);
	sourceFiles = lib.fileset.fileFilter (file:
		builtins.elem file.name [ "Cargo.lock" "Cargo.toml" ]
		|| builtins.any (suffix: lib.hasSuffix suffix file.name) [
			".json"
			".proto"
			".rs"
			".sql"
		]
	) ../.;

	swaggerUi = fetchurl {
		url = "https://github.com/swagger-api/swagger-ui/archive/refs/tags/v5.17.14.zip";
		hash = "sha256-SBJE0IEgl7Efuu73n3HZQrFxYX+cn5UU5jrL4T5xzNw=";
	};
in
rustPlatform.buildRustPackage {
	pname = "barkd";
	version = manifest.package.version;

	src = lib.fileset.toSource {
		root = ../.;
		fileset = sourceFiles;
	};

	cargoLock.lockFile = ../Cargo.lock;
	cargoBuildFlags = [
		"-p"
		"bark-cli"
		"--bin"
		"barkd"
	];

	nativeBuildInputs = [
		pkg-config
		protobuf
	];

	buildInputs = [
		openssl
		sqlite
	];

	BARK_VERSION = manifest.package.version;
	GIT_HASH = gitHash;
	SWAGGER_UI_DOWNLOAD_URL = "file://${swaggerUi}";

	doCheck = false;

	meta = {
		description = "Daemon and REST API for the Bark wallet";
		homepage = "https://gitlab.com/ark-bitcoin/bark";
		license = lib.licenses.mit;
		mainProgram = "barkd";
	};
}
