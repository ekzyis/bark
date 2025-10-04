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
			in
			{
				packages = {
					# all bark packages
					bark-x86_64-unknown-linux-gnu = release.bark-x86_64-unknown-linux-gnu;

					# all server packages
					server-x86_64-unknown-linux-gnu = release.server-x86_64-unknown-linux-gnu;

					# combined per target (might scrap this later)
					x86_64-unknown-linux-gnu = pkgs.symlinkJoin {
						name = "all-x86_64-unknown-linux-gnu";
						paths = [
							release.bark-x86_64-unknown-linux-gnu
							release.server-x86_64-unknown-linux-gnu
						];
					};

					# shorthands
					server = release.server-x86_64-unknown-linux-gnu;
					bark = release.bark-x86_64-unknown-linux-gnu;
				};

				devShells.default = import ./nix/dev-shell.nix {
					inherit pkgs masterPkgs lib rustToolchain rustBuildToolchain;
				};
			}
		);
}
