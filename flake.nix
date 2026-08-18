{
	description = "ark";

	nixConfig = {
		extra-substituters = [ "https://bark.cachix.org" ];
		extra-trusted-public-keys = [ "bark.cachix.org-1:Iaihe4ABbOQz1CHBoYUZS/sHVAcISasJZ+lL3I4gRB0=" ];
	};

	inputs = {
		nixpkgs.url = "nixpkgs/nixos-25.11";
		# nixpkgs-master.url = "github:NixOS/nixpkgs/master";
		flake-utils.url = "github:numtide/flake-utils";
		fenix = {
			url = "github:nix-community/fenix";
			inputs.nixpkgs.follows = "nixpkgs";
		};
	};

	outputs = { self, nixpkgs, flake-utils, fenix }:
		(flake-utils.lib.eachDefaultSystem (system:
			let
				rustVersion = "1.90.0";

				pkgs = import nixpkgs {
					inherit system;
					config = { allowUnfree = true; };
				};
				lib = pkgs.lib;

				isDarwin = pkgs.stdenv.hostPlatform.isDarwin;

				rustToolchain = fenix.packages.${system}.fromToolchainName {
					name = rustVersion;
					sha256 = "sha256-SJwZ8g0zF2WrKDVmHrVG3pD2RGoQeo24MEXnNx5FyuI=";
				};

				rustTargetWasm = (fenix.packages.${system}.targets.wasm32-unknown-unknown.fromToolchainName {
					name = rustVersion;
					sha256 = "sha256-SJwZ8g0zF2WrKDVmHrVG3pD2RGoQeo24MEXnNx5FyuI=";
				}).rust-std;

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

				slog-tools = pkgs.symlinkJoin {
					name = "bark-slog-tools";
					paths = [
						(slogJq "slmod" ''select((.target | split("::") | index($arg)) != null)'')
						(slogJq "sls" ''select(.slog_id != null)'')
						(slogJq "slwarn" ''select(.level == "WARN" or .level == "ERROR")'')
						(slogJq "slinfo" ''select(.level == "INFO" or .level == "WARN" or .level == "ERROR")'')
						(slogJq "sldebug" ''select(.level == "DEBUG" or .level == "INFO" or .level == "WARN" or .level == "ERROR")'')
						(pkgs.writeShellApplication {
							name = "slf"; # pretty format
							text = '' exec jq -r '
								# Extract HH:MM:SS.mmm from RFC3339-like timestamps with nanos
								def time_ms3(ts):
									(ts | capture("T(?<h>\\d{2}):(?<m>\\d{2}):(?<s>\\d{2})(?:\\.(?<ms>\\d{3})\\d*)?"))
									| "\(.h):\(.m):\(.s).\(.ms // "000")";
								# Right-pad string s to width n with spaces (no truncate)
								def rpad($n; $s):
									($s // "") as $s0 | ($s0|length) as $L |
									$s0 + (if $L < $n then (reduce range(0; $n - $L) as $_ (""; . + " ")) else "" end);
								"[\(time_ms3(.timestamp)) \(rpad(5; .level)) \(rpad(17; "\(.target)]"))  \(
									if .slog_id != null
									then "\(.slog_id) - \(.message): \(.slog_data)"
									else "\(.message)"
									end
								)"
							';
							'';
						})
					];
				};

				barkd = pkgs.callPackage ./nix/barkd-package.nix {
					inherit rustToolchain;
					gitHash = self.rev or self.dirtyRev or "unknown";
				};

				barkdModuleTest = nixpkgs.lib.nixosSystem {
					inherit system;
					modules = [
						self.nixosModules.barkd
						{
							services.barkd.instances.main = {
								allowedOrigins = [ "https://wallet.example.com" ];
								authTokenFile = "/run/secrets/barkd-auth-token";
								extraArgs = [ "--verbose" ];
								openFirewall = true;
								supplementaryGroups = [ "bitcoin" ];
							};
							services.barkd.instances.signet = {
								disableAuthentication = true;
								port = 3001;
							};
							system.stateVersion = "25.11";
						}
					];
				};

				barkdModuleCheck = let
					mainService = barkdModuleTest.config.systemd.services.barkd-main.serviceConfig;
					signetService = barkdModuleTest.config.systemd.services.barkd-signet.serviceConfig;
					rejectsExtraArgs = extraArgs: lib.any (assertion:
						!assertion.assertion
						&& assertion.message == "services.barkd.instances.main.extraArgs cannot override arguments managed by the module"
					) (barkdModuleTest.extendModules {
						modules = [{
							services.barkd.instances.main.extraArgs = lib.mkForce extraArgs;
						}];
					}).config.assertions;
					rejectsRemoteNoAuth = lib.any (assertion:
						!assertion.assertion
						&& assertion.message == "services.barkd.instances.signet.disableAuthentication requires a loopback bind address"
					) (barkdModuleTest.extendModules {
						modules = [{
							services.barkd.instances.signet.bindAddress = lib.mkForce "0.0.0.0";
						}];
					}).config.assertions;
				in
					assert mainService.User == "barkd-main";
					assert mainService.StateDirectory == "barkd-main";
					assert mainService.LoadCredential == [ "auth_token:/run/secrets/barkd-auth-token" ];
					assert mainService.ExecStartPre == [
						"${pkgs.coreutils}/bin/install --mode=0600 %d/auth_token /var/lib/barkd-main/auth_token"
					];
					assert signetService.User == "barkd-signet";
					assert signetService.StateDirectory == "barkd-signet";
					assert signetService.SupplementaryGroups == [ ];
					assert builtins.elem 3000 barkdModuleTest.config.networking.firewall.allowedTCPPorts;
					assert !(builtins.elem 3001 barkdModuleTest.config.networking.firewall.allowedTCPPorts);
					assert lib.hasInfix "--datadir /var/lib/barkd-main" mainService.ExecStart;
					assert lib.hasInfix "--allowed-origins https://wallet.example.com" mainService.ExecStart;
					assert lib.hasInfix "--verbose" mainService.ExecStart;
					assert lib.hasInfix "--datadir /var/lib/barkd-signet" signetService.ExecStart;
					assert lib.hasInfix "--port 3001" signetService.ExecStart;
					assert lib.hasInfix "--no-auth" signetService.ExecStart;
					assert rejectsRemoteNoAuth;
					assert lib.all rejectsExtraArgs [
						[ "--allowed-origins=https://malicious.example.com" ]
						[ "--dangerously-allow-remote-no-auth" ]
						[ "--datadir" "/tmp/barkd" ]
						[ "--host=0.0.0.0" ]
						[ "--no-auth" ]
						[ "--port" "4000" ]
					];
					pkgs.runCommand "barkd-module-check" { } "touch $out";
			in
			{
				packages = {
					inherit barkd;
					default = barkd;
					"slog-tools" = slog-tools;
				};

				apps = {
					barkd = flake-utils.lib.mkApp { drv = barkd; };
					default = flake-utils.lib.mkApp { drv = barkd; };
				};

				checks = {
					inherit barkd;
				} // lib.optionalAttrs (!isDarwin) {
					barkd-module = barkdModuleCheck;
				};

				# NB each of our shell files exposes a `env` and a `shell` which respectively
				# contain only the env variables and the actual shell.
				# This enables one shell inheriting the env vars from another shell.
				devShells = let
					buildShell = import ./nix/build-shell.nix {
						inherit pkgs lib rustToolchain;
					};

					devShell = import ./nix/dev-shell.nix {
						inherit system pkgs lib fenix buildShell slog-tools rustTargetWasm;
					};

					ciShell = import ./nix/ci-shell.nix {
						inherit pkgs devShell;
					};

					libMsrvShell =
						let
							rustVersion = "1.74.0";
							rustToolchain = fenix.packages.${system}.fromToolchainName {
								name = rustVersion;
								sha256 = "sha256-U2yfueFohJHjif7anmJB5vZbpP7G6bICH4ZsjtufRoU=";
							};
						in import ./nix/build-shell.nix {
							inherit pkgs lib rustToolchain;
						};
				in {
					# The default shell is used for development and contains all
					# tools that we use for running unit and integration tests.
					default = devShell.shell;

					# Exposes a minimal shell to build our project.
					build = buildShell.shell;

					# Extends `default` with CI-only env (currently just
					# RUSTC_WRAPPER=sccache) so cargo actually picks up the
					# wrapper when invoked from CI jobs. Kept separate so local
					# devs entering `nix develop .#default` aren't implicitly
					# opted into sccache.
					ci = ciShell.shell;

					# In this shell we expose the Rust version required to build for the
					# ark-lib MSRV.
					msrv-lib = libMsrvShell.shell;
				};
			}
		)) // {
			nixosModules = {
				barkd = import ./nix/barkd-service.nix { inherit self; };
				default = self.nixosModules.barkd;
			};

			overlays.default = final: _prev: {
				barkd = self.packages.${final.stdenv.hostPlatform.system}.barkd;
			};
		};
}
