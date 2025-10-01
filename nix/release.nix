{ pkgs, lib, rev, crane, rustToolchain }:
let

	craneLib = (crane.mkLib pkgs).overrideToolchain rustToolchain.toolchain;

	baseArgs = {
		src = ../.;

		nativeBuildInputs = [
			pkgs.protobuf
			pkgs.llvmPackages.clang
			pkgs.llvmPackages.lld
		];

		buildInputs = [];

		# it seems that the linker= argument should work but it doesn't
		#RUSTFLAGS = "-C linker=${pkgs.clang}/bin/clang -C link-arg=-fuse-ld=lld";
		RUSTFLAGS = "-C link-arg=-fuse-ld=lld";
		CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER = "${pkgs.clang}/bin/clang";

		PROTOC = "${pkgs.protobuf}/bin/protoc";
	};

	#TODO(stevenroose) try to split this up for bark and server
	cargoArtifacts = craneLib.buildDepsOnly (baseArgs // {
		src = ../.;
		cargoVendorDir = craneLib.vendorCargoDeps { cargoLock = ../Cargo.lock; };
		version = "0.0.0";
		pname = "bark-deps";
	});

	commonArgs = baseArgs // {
		src = ../.;
		cargoLock = ../Cargo.lock;
		strictDeps = true;

		nativeBuildInputs = baseArgs.nativeBuildInputs ++ [];

		buildInputs = baseArgs.buildInputs ++ [];

		LIBCLANG_PATH = "${pkgs.llvmPackages.clang-unwrapped.lib}/lib/";

		GIT_HASH = "${rev}";
	};

	barkManifest = craneLib.crateNameFromCargoToml { cargoToml = ../bark/Cargo.toml; };
	barkArgs = commonArgs // rec {
		inherit cargoArtifacts;
		inherit (barkManifest) pname version;
		name = pname;
		cargoExtraArgs = "--package ${pname} --locked";
		nativeBuildInputs = commonArgs.nativeBuildInputs ++ [ ];
		buildInputs = commonArgs.buildInputs ++ [ ];
	};

	serverManifest = craneLib.crateNameFromCargoToml { cargoToml = ../server/Cargo.toml; };
	serverArgs = commonArgs // rec {
		inherit cargoArtifacts;
		inherit (serverManifest) pname version;
		name = pname;
		cargoExtraArgs = "--package ${pname} --locked";
		nativeBuildInputs = commonArgs.nativeBuildInputs ++ [ ];
		buildInputs = commonArgs.buildInputs ++ [ ];
	};

	# mkDarwinPackage = { target, arch }:
	#		mkWalletPackage {
	#			target = target;
	#			# depsBuildBuild = [ pkgs.zig pkgs.cargo-zigbuild pkgs.darwin.xcode_16_3 ];
	#			extraAttrs = {
	#				buildPhaseCargoCommand = "cargo zigbuild --release --message-format json-render-diagnostics --manifest-path bark/Cargo.toml";
	#				doNotPostBuildInstallCargoBinaries = true;
	#				preBuild = ''
	#					export SDKROOT=${pkgs.darwin.xcode_16_3}/Contents/Developer/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk
	#					export XDG_CACHE_HOME=$TMPDIR/xdg_cache
	#					mkdir -p $XDG_CACHE_HOME
	#					export CARGO_ZIGBUILD_CACHE_DIR=$TMPDIR/cargo-zigbuild-cache
	#					mkdir -p $CARGO_ZIGBUILD_CACHE_DIR
	#					export CC="zig cc -target ${arch}-macos"
	#					export CXX="zig c++ -target ${arch}-macos"
	#					export RUSTFLAGS="-C link-arg=-Wl,-headerpad_max_install_names -C link-arg=-F${pkgs.darwin.xcode_16_3}/Contents/Developer/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk/System/Library/Frameworks"
	#				'';
	#			};
	#		};
in {

	bark-x86_64-unknown-linux-gnu = craneLib.buildPackage (barkArgs // rec {
		CARGO_BUILD_TARGET = "x86_64-unknown-linux-gnu";
	});

	server-x86_64-unknown-linux-gnu = craneLib.buildPackage (serverArgs // rec {
		CARGO_BUILD_TARGET = "x86_64-unknown-linux-gnu";
	});

	# bark-aarch64-unknown-linux-gnu = mkWalletPackage {
	#		target = "aarch64-unknown-linux-gnu";
	#		depsBuildBuild = [ pkgs.pkgsCross.aarch64-multiplatform.stdenv.cc ];
	#		extraAttrs = {
	#			TARGET_CC = "${pkgs.pkgsCross.aarch64-multiplatform.stdenv.cc}/bin/${pkgs.pkgsCross.aarch64-multiplatform.stdenv.cc.targetPrefix}cc";
	#			CARGO_BUILD_RUSTFLAGS = "-C linker=${pkgs.pkgsCross.aarch64-multiplatform.stdenv.cc}/bin/${pkgs.pkgsCross.aarch64-multiplatform.stdenv.cc.targetPrefix}cc";
	#		};
	# };
	#
	# bark-armv7-unknown-linux-gnueabihf = mkWalletPackage {
	#		target = "armv7-unknown-linux-gnueabihf";
	#		depsBuildBuild = [ pkgs.pkgsCross.armv7l-hf-multiplatform.stdenv.cc ];
	#		extraAttrs = {
	#			TARGET_CC = "${pkgs.pkgsCross.armv7l-hf-multiplatform.stdenv.cc}/bin/${pkgs.pkgsCross.armv7l-hf-multiplatform.stdenv.cc.targetPrefix}cc";
	#			CARGO_BUILD_RUSTFLAGS = "-C linker=${pkgs.pkgsCross.armv7l-hf-multiplatform.stdenv.cc}/bin/${pkgs.pkgsCross.armv7l-hf-multiplatform.stdenv.cc.targetPrefix}cc";
	#		};
	# };
	#
	# bark-x86_64-pc-windows-gnu = mkWalletPackage {
	#		target = "x86_64-pc-windows-gnu";
	#		depsBuildBuild = [ pkgs.pkgsCross.mingwW64.stdenv.cc pkgs.pkgsCross.mingwW64.windows.pthreads ];
	#		extraAttrs = {
	#			CARGO_BUILD_RUSTFLAGS = "-C link-arg=-Wl,--no-insert-timestamp";
	#			TARGET_CC = "${pkgs.pkgsCross.mingwW64.stdenv.cc}/bin/${pkgs.pkgsCross.mingwW64.stdenv.cc.targetPrefix}cc";
	#		};
	# };
	#
	# bark-x86_64-apple-darwin = mkDarwinPackage {
	#		target = "x86_64-apple-darwin";
	#		arch = "x86_64";
	# };
	#
	# bark-aarch64-apple-darwin = mkDarwinPackage {
	#		target = "aarch64-apple-darwin";
	#		arch = "aarch64";
	# };

}
