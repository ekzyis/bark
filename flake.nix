{
  description = "ark";

  inputs = {
    nixpkgs.url = "nixpkgs/nixos-25.05";
    nixpkgs-master.url = "github:NixOS/nixpkgs/master";
    flake-utils.url = "github:numtide/flake-utils";
    crane = {
      url = "github:ipetkov/crane";
      inputs = {
        flake-utils.follows = "flake-utils";
        nixpkgs.follows = "nixpkgs";
      };
    };
    fenix = {
      url = "github:nix-community/fenix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    rust-manifest = {
    	url = "https://static.rust-lang.org/dist/channel-rust-1.88.0.toml";
      flake = false;
    };
  };

  outputs = { self, nixpkgs, nixpkgs-master, flake-utils, crane, fenix, rust-manifest }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        bitcoinVersion = "29.1";
        lightningVersion = "25.02.2";
        postgresVersion = "16.9";
        esploraElectrsRevision = "9a4175d68ff8a098a05676e774c46aba0c9e558d";
        mempoolElectrsRevision = "v3.2.0";

        lib = nixpkgs.lib;
        isDarwin = pkgs.stdenv.hostPlatform.isDarwin;
        pkgs = import nixpkgs {
          inherit system;
          config = { allowUnfree = true; };
        };

        masterPkgs = import nixpkgs-master {
          inherit system;
        };

				fenixPkgs = fenix.packages.${system};

        contribDir = pkgs.runCommand "contrib-dir" {} ''
          mkdir -p $out/contrib/docker
          cp ${./contrib/docker/bark_start.sh} $out/contrib/docker/bark_start.sh
          cp ${./contrib/docker/captaind_start.sh} $out/contrib/docker/captaind_start.sh
          cp ${./contrib/docker/captaind.toml} $out/contrib/docker/captaind.toml
          chmod +x $out/contrib/docker/bark_start.sh
          chmod +x $out/contrib/docker/captaind_start.sh
        '';

        toolchain = with fenixPkgs;
          combine [
          	(fromManifestFile rust-manifest).rustc
						(fromManifestFile rust-manifest).cargo
						(fromManifestFile rust-manifest).rust-src
						(fromManifestFile rust-manifest).rust-docs
						(fromManifestFile rust-manifest).rust-analyzer
						(fromManifestFile rust-manifest).llvm-tools
						(fromManifestFile rust-manifest).rust-std
						(targets.x86_64-pc-windows-gnu.fromManifestFile rust-manifest).rust-std
						(targets.x86_64-apple-darwin.fromManifestFile rust-manifest).rust-std
						(targets.aarch64-apple-darwin.fromManifestFile rust-manifest).rust-std
						(targets.x86_64-unknown-linux-gnu.fromManifestFile rust-manifest).rust-std
						(targets.aarch64-unknown-linux-gnu.fromManifestFile rust-manifest).rust-std
						(targets.armv7-unknown-linux-gnueabihf.fromManifestFile rust-manifest).rust-std
          ];

				rustDocs = (fenixPkgs.fromManifestFile rust-manifest).rust-docs;
        postgresql = pkgs.postgresql_16;

        craneLib = (crane.mkLib pkgs).overrideToolchain toolchain;
        commonBuildSettings = {
          src = lib.fileset.toSource {
            root = ./.;
            fileset = lib.fileset.gitTracked ./.;
          };
          strictDeps = true;
          doCheck = false;
        };

        x86_64-unknown-linux-gnu-server = craneLib.buildPackage {
          inherit (commonBuildSettings) src strictDeps doCheck;

          CARGO_BUILD_TARGET = "x86_64-unknown-linux-gnu";
          pname = "bark-server";
          cargoExtraArgs = "--manifest-path server/Cargo.toml";

          depsBuildBuild = with pkgs; [
            pkgsCross.gnu64.stdenv.cc
          ];

          buildInputs = [
            pkgs.openssl
          ];
          nativeBuildInputs = [ pkgs.protobuf pkgs.git ];
          installPhaseCommand = ''
            mkdir -p $out/x86_64-unknown-linux-gnu
            cp target/x86_64-unknown-linux-gnu/release/captaind $out/x86_64-unknown-linux-gnu
          '';
        };

        docker-x86_64-unknown-linux-gnu-server = pkgs.dockerTools.buildLayeredImage {
          name = "bark-server";
          tag = "x86_64-latest";
          contents = [
            x86_64-unknown-linux-gnu-server
            pkgs.openssl
            postgresql
            pkgs.bash
            contribDir
          ];
          config = {
            Cmd = [ "${pkgs.bash}/bin/bash" "captaind_start.sh" ];
            WorkingDir = "/contrib/docker/";
            Env = [
              "LD_LIBRARY_PATH=/lib:/lib64"
            ];
            ExposedPorts = { "3535/tcp" = {}; };
            Architecture = "amd64";
          };
        };

        x86_64-unknown-linux-gnu = craneLib.buildPackage {
          inherit (commonBuildSettings) src strictDeps doCheck;

          CARGO_BUILD_TARGET = "x86_64-unknown-linux-gnu";
          pname = "bark-wallet";
          cargoExtraArgs = "--manifest-path bark/Cargo.toml";

          depsBuildBuild = with pkgs; [
            pkgsCross.gnu64.stdenv.cc
          ];

          buildInputs = [
            pkgs.openssl
            pkgs.sqlite
          ];
          nativeBuildInputs = [ pkgs.protobuf pkgs.git ];
          installPhaseCommand = ''
            mkdir -p $out/x86_64-unknown-linux-gnu
            cp target/x86_64-unknown-linux-gnu/release/bark $out/x86_64-unknown-linux-gnu
          '';
        };

        docker-x86_64-unknown-linux-gnu = pkgs.dockerTools.buildLayeredImage {
          name = "bark-wallet";
          tag = "x86_64-latest";
          contents = [
            x86_64-unknown-linux-gnu
            pkgs.openssl
            pkgs.sqlite
            pkgs.bash
            contribDir
          ];
          config = {
            Cmd = [ "${pkgs.bash}/bin/bash" "bark_start.sh" ];
            WorkingDir = "/contrib/docker/";
            Env = [
              "LD_LIBRARY_PATH=/lib:/lib64"
            ];
            Architecture = "amd64";
          };
        };

        aarch64-unknown-linux-gnu = craneLib.buildPackage {
          inherit (commonBuildSettings) src strictDeps doCheck;

          CARGO_BUILD_TARGET = "aarch64-unknown-linux-gnu";
          pname = "bark-wallet";
          cargoExtraArgs = "--manifest-path bark/Cargo.toml";

          depsBuildBuild = with pkgs; [
            pkgsCross.aarch64-multiplatform.stdenv.cc
          ];

          buildInputs = [
            pkgs.openssl
            pkgs.sqlite
          ];
          nativeBuildInputs = [ pkgs.protobuf pkgs.git ];
          TARGET_CC = "${pkgs.pkgsCross.aarch64-multiplatform.stdenv.cc}/bin/${pkgs.pkgsCross.aarch64-multiplatform.stdenv.cc.targetPrefix}cc";
          CARGO_BUILD_RUSTFLAGS = "-C linker=${pkgs.pkgsCross.aarch64-multiplatform.stdenv.cc}/bin/${pkgs.pkgsCross.aarch64-multiplatform.stdenv.cc.targetPrefix}cc";
          installPhaseCommand = ''
            mkdir -p $out/aarch64-unknown-linux-gnu
            cp target/aarch64-unknown-linux-gnu/release/bark $out/aarch64-unknown-linux-gnu
          '';
        };

        docker-aarch64-unknown-linux-gnu = pkgs.dockerTools.buildLayeredImage {
          name = "bark-wallet";
          tag = "aarch64-latest";
          contents = [
            aarch64-unknown-linux-gnu
            pkgs.openssl
            pkgs.sqlite
            pkgs.bash
            contribDir
          ];
          config = {
            Cmd = [ "${pkgs.bash}/bin/bash" "bark_start.sh" ];
            WorkingDir = "/contrib/docker/";
            Env = [
              "LD_LIBRARY_PATH=/lib:/lib64"
            ];
            Architecture = "arm64";
          };
        };

        armv7-unknown-linux-gnueabihf = craneLib.buildPackage {
          inherit (commonBuildSettings) src strictDeps doCheck;

          CARGO_BUILD_TARGET = "armv7-unknown-linux-gnueabihf";
          pname = "bark-wallet";
          cargoExtraArgs = "--manifest-path bark/Cargo.toml";

          depsBuildBuild = with pkgs; [
            pkgsCross.armv7l-hf-multiplatform.stdenv.cc
          ];

          buildInputs = [
            pkgs.openssl
            pkgs.sqlite
          ];
          nativeBuildInputs = [ pkgs.protobuf pkgs.git ];
          TARGET_CC = "${pkgs.pkgsCross.armv7l-hf-multiplatform.stdenv.cc}/bin/${pkgs.pkgsCross.armv7l-hf-multiplatform.stdenv.cc.targetPrefix}cc";
          CARGO_BUILD_RUSTFLAGS = "-C linker=${pkgs.pkgsCross.armv7l-hf-multiplatform.stdenv.cc}/bin/${pkgs.pkgsCross.armv7l-hf-multiplatform.stdenv.cc.targetPrefix}cc";
          installPhaseCommand = ''
            mkdir -p $out/armv7-unknown-linux-gnueabihf
            cp target/armv7-unknown-linux-gnueabihf/release/bark $out/armv7-unknown-linux-gnueabihf
          '';
        };

        docker-armv7-unknown-linux-gnueabihf = pkgs.dockerTools.buildLayeredImage {
          name = "bark-wallet";
          tag = "armv7-latest";
          contents = [
            armv7-unknown-linux-gnueabihf
            pkgs.openssl
            pkgs.sqlite
            pkgs.bash
            contribDir
          ];
          config = {
            Cmd = [ "${pkgs.bash}/bin/bash" "bark_start.sh" ];
            WorkingDir = "/contrib/docker/";
            Env = [
              "LD_LIBRARY_PATH=/lib:/lib64"
            ];
            Architecture = "arm64";
          };
        };

        x86_64-pc-windows-gnu = craneLib.buildPackage {
          inherit (commonBuildSettings) src strictDeps doCheck;

          CARGO_BUILD_TARGET = "x86_64-pc-windows-gnu";
          CARGO_BUILD_RUSTFLAGS = "-C link-arg=-Wl,--no-insert-timestamp";
          TARGET_CC = "${pkgs.pkgsCross.mingwW64.stdenv.cc}/bin/${pkgs.pkgsCross.mingwW64.stdenv.cc.targetPrefix}cc";

          pname = "bark-wallet";
          cargoExtraArgs = "--manifest-path bark/Cargo.toml";
          depsBuildBuild = with pkgs; [
            pkgsCross.mingwW64.stdenv.cc
            pkgsCross.mingwW64.windows.pthreads
          ];

          nativeBuildInputs = [ pkgs.protobuf pkgs.git ];
          installPhaseCommand = ''
            mkdir -p $out/x86_64-pc-windows-gnu
            cp target/x86_64-pc-windows-gnu/release/bark.exe $out/x86_64-pc-windows-gnu
          '';
        };

#        x86_64-apple-darwin = craneLib.buildPackage {
#          inherit (commonBuildSettings) src strictDeps doCheck;
#
#          CARGO_BUILD_TARGET = "x86_64-apple-darwin";
#          buildPhaseCargoCommand = "cargo zigbuild --release --message-format json-render-diagnostics --manifest-path bark/Cargo.toml";
#          doNotPostBuildInstallCargoBinaries = true;
#
#          depsBuildBuild = [
#            pkgs.zig
#            pkgs.cargo-zigbuild
#            pkgs.darwin.xcode_16_3
#          ];
#
#          preBuild = ''
#            export SDKROOT=${pkgs.darwin.xcode_16_3}/Contents/Developer/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk
#            export XDG_CACHE_HOME=$TMPDIR/xdg_cache
#            mkdir -p $XDG_CACHE_HOME
#            export CARGO_ZIGBUILD_CACHE_DIR=$TMPDIR/cargo-zigbuild-cache
#            mkdir -p $CARGO_ZIGBUILD_CACHE_DIR
#            export CC="zig cc -target x86_64-macos"
#            export CXX="zig c++ -target x86_64-macos"
#            export RUSTFLAGS="-C link-arg=-Wl,-headerpad_max_install_names -C link-arg=-F${pkgs.darwin.xcode_16_3}/Contents/Developer/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk/System/Library/Frameworks"
#          '';
#
#          nativeBuildInputs = [ pkgs.protobuf pkgs.git ];
#          installPhaseCommand = ''
#            mkdir -p $out/x86_64-apple-darwin
#            cp target/x86_64-apple-darwin/release/bark $out/x86_64-apple-darwin
#          '';
#        };
#
#        aarch64-apple-darwin = craneLib.buildPackage {
#          inherit (commonBuildSettings) src strictDeps doCheck;
#
#          CARGO_BUILD_TARGET = "aarch64-apple-darwin";
#          buildPhaseCargoCommand = "cargo zigbuild --release --message-format json-render-diagnostics --manifest-path bark/Cargo.toml";
#          doNotPostBuildInstallCargoBinaries = true;
#
#          depsBuildBuild = [
#            pkgs.zig
#            pkgs.cargo-zigbuild
#            pkgs.darwin.xcode_16_3
#          ];
#
#          preBuild = ''
#            export SDKROOT=${pkgs.darwin.xcode_16_3}/Contents/Developer/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk
#            export XDG_CACHE_HOME=$TMPDIR/xdg_cache
#            mkdir -p $XDG_CACHE_HOME
#            export CARGO_ZIGBUILD_CACHE_DIR=$TMPDIR/cargo-zigbuild-cache
#            mkdir -p $CARGO_ZIGBUILD_CACHE_DIR
#            export CC="zig cc -target aarch64-macos"
#            export CXX="zig c++ -target aarch64-macos"
#            export RUSTFLAGS="-C link-arg=-Wl,-headerpad_max_install_names -C link-arg=-F${pkgs.darwin.xcode_16_3}/Contents/Developer/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk/System/Library/Frameworks"
#          '';
#
#          nativeBuildInputs = [ pkgs.protobuf pkgs.git ];
#          installPhaseCommand = ''
#            mkdir -p $out/aarch64-apple-darwin
#            cp target/aarch64-apple-darwin/release/bark $out/aarch64-apple-darwin
#          '';
#        };

        bitcoin = masterPkgs.bitcoind.overrideAttrs (old: {
          version = bitcoinVersion;
          src = pkgs.fetchurl {
            urls = [ "https://bitcoincore.org/bin/bitcoin-core-${bitcoinVersion}/bitcoin-${bitcoinVersion}.tar.gz" ];
            sha256 = "sha256-Bn9iSuJzsNhaFVT/18CYkjNRpkcgTmcDTfbMHfrPoGs=";
          };
          doCheck = false;
        });

        hal = pkgs.rustPlatform.buildRustPackage rec {
          pname = "hal";
          version = "0.10.0";
          src = pkgs.fetchCrate {
            inherit pname version;
            sha256 = "sha256-oRmSDQJJu8v7OzsOrFYTyBJcR7wPJtS6hxkta1qEVl0=";
          };
          cargoHash = "sha256-GIcjlICjvu9VKbHlnqQMOqcSeiGLMAN+iF6zaK46Nok=";
        };

        esploraElectrs = pkgs.rustPlatform.buildRustPackage rec {
          pname = "esplora-electrs";
          version = "99.99.99";
          src = pkgs.fetchFromGitHub {
            owner = "stevenroose";
            repo = "electrs";
            rev = esploraElectrsRevision;
            hash = "sha256-3/0dl+HhUQdCX66ALj+gMndhQAx3AoPJMCqQyq/PK+g=";
          };

          nativeBuildInputs = [ pkgs.rustPlatform.bindgenHook ];
          buildInputs = [
            pkgs.llvmPackages.clang
          ];
          doCheck = false;
          cargoLock.lockFile = "${src}/Cargo.lock";
          cargoLock.outputHashes = {
            "electrum-client-0.8.0" = "sha256-HDRdGS7CwWsPXkA1HdurwrVu4lhEx0Ay8vHi08urjZ0=";
            "electrumd-0.1.0" = "sha256-QsoMD2uVDEITuYmYItfP6BJCq7ApoRztOCs7kdeRL9Y=";
            "jsonrpc-0.12.0" = "sha256-lSNkkQttb8LnJej4Vfe7MrjiNPOuJ5A6w5iLstl9O1k=";
          };
        };

        mempoolElectrs = pkgs.rustPlatform.buildRustPackage rec {
          pname = "mempool-electrs";
          version = "99.99.99";
          src = pkgs.fetchFromGitHub {
            owner = "mempool";
            repo = "electrs";
            rev = mempoolElectrsRevision;
            hash = "sha256-3/0dl+HhUQdCX66ALj+gMndhQAx3AoPJMCqQyq/PK+g=";
          };

          nativeBuildInputs = [ pkgs.rustPlatform.bindgenHook ];
          buildInputs = [
            pkgs.llvmPackages.clang
          ];
          doCheck = false;
          cargoLock.lockFile = "${src}/Cargo.lock";
          cargoLock.outputHashes = {
            "electrum-client-0.8.0" = "sha256-HDRdGS7CwWsPXkA1HdurwrVu4lhEx0Ay8vHi08urjZ0=";
            "electrumd-0.1.0" = "sha256-QsoMD2uVDEITuYmYItfP6BJCq7ApoRztOCs7kdeRL9Y=";
            "jsonrpc-0.12.0" = "sha256-lSNkkQttb8LnJej4Vfe7MrjiNPOuJ5A6w5iLstl9O1k=";
          };
        };

        clightning = (if isDarwin then null else pkgs.clightning.overrideAttrs (old: {
          version = lightningVersion;
          src = pkgs.fetchurl {
            url = "https://github.com/ElementsProject/lightning/releases/download/v${lightningVersion}/clightning-v${lightningVersion}.zip";
            hash = "sha256-2wp9o1paWJWfxIvm9BDnsKX3GDUXKaPkpB89cwb6Oj8=";
          };
          makeFlags = [ "VERSION=v${lightningVersion}" ];
          preInstall = ''
            mkdir -p $out/libexec/c-lightning/plugins/
            touch $out/libexec/c-lightning/plugins/clnrest
          '';
        }));

        cln-grpc = pkgs.rustPlatform.buildRustPackage rec {
          pname = "cln-grpc";
          version = "99.99.99";
          src = pkgs.fetchFromGitHub {
            owner = "ElementsProject";
            repo = "lightning";
            rev = "v${lightningVersion}";
            hash = "sha256-SiPYB463l9279+zawsxmql1Ui/dTdah5KgJgmrWsR2A=";
          };
          buildAndTestSubdir = "plugins/grpc-plugin";
          nativeBuildInputs = [ toolchain pkgs.protobuf ];
          buildInputs = (if isDarwin then [ pkgs.darwin.apple_sdk.frameworks.Security ] else []);
          cargoDeps = pkgs.rustPlatform.importCargoLock {
            lockFile = "${src}/Cargo.lock";
          };
          cargoHash = "sha256-UOhoqVs7nxZ98v2lJrAOc/qT8bcSPHekloUObI7wuJc=";
          postUnpack = ''
            rm ${src.name}/configure
          '';
          doCheck = false;
        };

        hold-invoice = pkgs.rustPlatform.buildRustPackage rec {
          pname = "hold-invoice";
          version = "99.99.99";
          src = pkgs.fetchFromGitHub {
            owner = "BoltzExchange";
            repo = "hold";
            rev = "v0.2.2";
            hash = "sha256-vksvnLV9pcMxJcoylF+r2ezQmauiGGt+/MSNMfS3Gxc=";
          };
          nativeBuildInputs = [ toolchain pkgs.protobuf ];
          buildInputs = [
            pkgs.sqlite
            postgresql
          ] ++ (if isDarwin then [
            pkgs.darwin.apple_sdk.frameworks.Security
          ] else []);
          cargoDeps = pkgs.rustPlatform.importCargoLock {
            lockFile = "${src}/Cargo.lock";
          };
          doCheck = false;
        };

        cln-plugins = pkgs.linkFarm "plugins" {
          "cln-grpc" = "${cln-grpc}/bin/cln-grpc";
          "hold" = "${hold-invoice}/bin/hold";
        };

        slogJq = name: filter: pkgs.writeShellApplication {
          inherit name;
          text = ''
            arg=""
            if [ $# -gt 0 ]; then
              arg=$1
            fi
            if [ -t 1 ]; then
              jq -c --arg arg "$arg" '${filter}' | slf
            else
              jq -c --arg arg "$arg" '${filter}'
            fi
          '';
        };

        slogCommands = [
          (slogJq "slmod"  ''select((.module | split("::") | index($arg)) != null)'')
          (slogJq "sls"    ''select(.kv != null)'')
          (slogJq "slwarn" ''select(.level == "WARN" or .level == "ERROR")'')
          (slogJq "slinfo" ''select(.level == "INFO" or .level == "WARN" or .level == "ERROR")'')
          (slogJq "sldebug" ''select(.level == "DEBUG" or .level == "INFO" or .level == "WARN" or .level == "ERROR")'')
          (pkgs.writeShellApplication {
            name = "slf";
            text = '' exec jq -r '
              def time_ms3(ts):
                (ts | capture("T(?<h>\\d{2}):(?<m>\\d{2}):(?<s>\\d{2})(?:\\.(?<ms>\\d{3})\\d*)?"))
                  | "\(.h):\(.m):\(.s).\(.ms // "000")";
              def rpad($n; $s):
                ($s // "") as $s0 | ($s0|length) as $L |
                  $s0 + (if $L < $n then (reduce range(0; $n - $L) as $_ (""; . + " ")) else "" end);
              "\(time_ms3(.timestamp)) \(rpad(5; .level)) \(rpad(16; .module))  \(
                if .kv != null
                  then "\(.kv.slog_id) - \(.message): \(.kv.slog_data)"
                  else "\(.message)"
                end
              )"
            ';
  '';
          })
        ];

        commonRuntimeInputs = slogCommands ++ [
          pkgs.coreutils
          pkgs.which
          pkgs.git
          pkgs.gnugrep
          pkgs.jq
          pkgs.python3
          bitcoin
          clightning
          esploraElectrs
          mempoolElectrs
          postgresql
          pkgs.glibcLocales
        ] ++ (if isDarwin then [
          pkgs.darwin.apple_sdk.frameworks.Security
          pkgs.darwin.apple_sdk.frameworks.SystemConfiguration
          pkgs.docker
        ] else []);

        commonRuntimeEnvVars = {
          BITCOIND_EXEC = "${bitcoin}/bin/bitcoind";
          ESPLORA_ELECTRS_EXEC = "${esploraElectrs}/bin/electrs";
          MEMPOOL_ELECTRS_EXEC = "${mempoolElectrs}/bin/electrs";
          LIGHTNINGD_EXEC = if isDarwin then null else "${clightning}/bin/lightningd";
          LIGHTNINGD_DOCKER_IMAGE = if isDarwin then "docker.io/secondark/cln-hold:v${lightningVersion}" else null;
          LIGHTNINGD_PLUGIN_DIR = if isDarwin then "/plugins" else "${cln-plugins}";
          POSTGRES_BINS = "${postgresql}/bin";
        };

        minimalShell = pkgs.mkShell ({
          buildInputs = commonRuntimeInputs ++ [
            pkgs.sqlite
            hal
          ];
        } // commonRuntimeEnvVars);

        devShell = pkgs.mkShell ({
          buildInputs = commonRuntimeInputs ++ [
            pkgs.llvmPackages_16.clang
            pkgs.llvmPackages_16.bintools
            pkgs.llvmPackages_16.llvm
            pkgs.rustPlatform.bindgenHook
            pkgs.pkg-config
            pkgs.protobuf
            pkgs.sqlite
            pkgs.just
            toolchain
            hal
          ] ++ (if isDarwin then [] else [
            pkgs.cargo-llvm-cov
          ]);

          LIBCLANG_PATH = "${pkgs.llvmPackages.clang-unwrapped.lib}/lib/";
          RUSTDOCS_STDLIB = "${rustDocs}/share/doc/rust/html/std/index.html";
        } // commonRuntimeEnvVars);

        releaseShell = pkgs.mkShell {
          buildInputs = [
            pkgs.zip
            pkgs.unzip
            pkgs.gnutar
            pkgs.dpkg
            pkgs.rcodesign
          ];
        };
      in
      {
        packages = {
          x86_64-unknown-linux-gnu-server = x86_64-unknown-linux-gnu-server;
          docker-x86_64-unknown-linux-gnu-server = docker-x86_64-unknown-linux-gnu-server;
          x86_64-unknown-linux-gnu = x86_64-unknown-linux-gnu;
          docker-x86_64-unknown-linux-gnu = docker-x86_64-unknown-linux-gnu;
          aarch64-unknown-linux-gnu = aarch64-unknown-linux-gnu;
          docker-aarch64-unknown-linux-gnu = docker-aarch64-unknown-linux-gnu;
          armv7-unknown-linux-gnueabihf = armv7-unknown-linux-gnueabihf;
          docker-armv7-unknown-linux-gnueabihf = docker-armv7-unknown-linux-gnueabihf;
          x86_64-pc-windows-gnu = x86_64-pc-windows-gnu;
#          x86_64-apple-darwin = x86_64-apple-darwin;
#          aarch64-apple-darwin = aarch64-apple-darwin;
          release = pkgs.buildEnv {
            name = "release";
            paths = [
              x86_64-unknown-linux-gnu-server
              x86_64-unknown-linux-gnu
              aarch64-unknown-linux-gnu
              armv7-unknown-linux-gnueabihf
              x86_64-pc-windows-gnu
#              x86_64-apple-darwin
#              aarch64-apple-darwin
            ];
          };
        };

        devShells = {
          minimal = minimalShell;
          release = releaseShell;
          default = devShell;
        };
      }
    );
}