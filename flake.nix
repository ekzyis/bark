{
	description = "ark";

	inputs = {
		nixpkgs.url = "nixpkgs/nixos-25.05";
		nixpkgs-master.url = "github:NixOS/nixpkgs/master";
		flake-utils.url = "github:numtide/flake-utils";
		fenix = {
			url = "github:nix-community/fenix";
			inputs.nixpkgs.follows = "nixpkgs";
		};
		crane.url = "github:ipetkov/crane";
	};

	outputs = { self, nixpkgs, nixpkgs-master, flake-utils, crane, fenix }:
		flake-utils.lib.eachDefaultSystem (system:
			let
				rustVersion = "1.90.0";
				bitcoinVersion = "29.1";
				lightningVersion = "25.02.2";
				postgresVersion = "16.9";
				esploraElectrsRevision = "9a4175d68ff8a098a05676e774c46aba0c9e558d";
				mempoolElectrsRevision = "v3.2.0";

				pkgs = import nixpkgs {
					inherit system;
					config = { allowUnfree = true; };
				};
				lib = pkgs.lib;

				isDarwin = pkgs.stdenv.hostPlatform.isDarwin;

				masterPkgs = import nixpkgs-master {
					inherit system;
				};

				rustToolchain = fenix.packages.${system}.fromToolchainName {
					name = rustVersion;
					sha256 = "sha256-SJwZ8g0zF2WrKDVmHrVG3pD2RGoQeo24MEXnNx5FyuI=";
				};
				rustBuildToolchain = fenix.packages.${system}.combine [
					rustToolchain.rustc
					rustToolchain.cargo
					rustToolchain.rust-src
					rustToolchain.llvm-tools
					rustToolchain.rust-std
				];

				rev = if self ? rev then self.rev
					else if self ? dirtyRev then self.dirtyRev
					else "dirty";

				release = import ./nix/release.nix {
					inherit pkgs lib rev crane rustToolchain;
				};

				dockerImages = import ./nix/docker-images.nix {
					inherit pkgs lib;
				};
			in
			{
				packages = {
					bark-x86_64-unknown-linux-gnu = release.bark-x86_64-unknown-linux-gnu;
					bark = release.bark-x86_64-unknown-linux-gnu;

					server-x86_64-unknown-linux-gnu = release.server-x86_64-unknown-linux-gnu;
					server = release.server-x86_64-unknown-linux-gnu;

					# docker images
					docker-server-x86_64-unknown-linux-gnu-server = dockerImages.server-x86_64-unknown-linux-gnu-server;
					docker-bark-x86_64-unknown-linux-gnu = dockerImages.bark-x86_64-unknown-linux-gnu;
					docker-bark-aarch64-unknown-linux-gnu = dockerImages.bark-aarch64-unknown-linux-gnu;
					docker-bark-armv7-unknown-linux-gnueabihf = dockerImages.bark-armv7-unknown-linux-gnueabihf;
				};

				devShells.default = import ./nix/dev-shell.nix {
					inherit pkgs masterPkgs lib rustToolchain rustBuildToolchain;
				};
			}
		);
}
