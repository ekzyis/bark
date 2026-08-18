{ self }:
{
	config,
	lib,
	pkgs,
	...
}:
let
	cfg = config.services.barkd;
	managedArguments = [
		"--allowed-origins"
		"--dangerously-allow-remote-no-auth"
		"--datadir"
		"--host"
		"--no-auth"
		"--port"
	];

	instanceModule = { ... }: {
		options = {
			package = lib.mkOption {
				type = lib.types.package;
				default = self.packages.${pkgs.stdenv.hostPlatform.system}.barkd;
				defaultText = lib.literalExpression "inputs.bark.packages.\${pkgs.system}.barkd";
				description = "The barkd package to use.";
			};

			bindAddress = lib.mkOption {
				type = lib.types.str;
				default = "127.0.0.1";
				description = "The IP address on which barkd listens.";
			};

			port = lib.mkOption {
				type = lib.types.port;
				default = 3000;
				description = "The TCP port on which barkd listens.";
			};

			allowedOrigins = lib.mkOption {
				type = lib.types.listOf lib.types.str;
				default = [ ];
				example = [ "https://wallet.example.com" ];
				description = "The origins that can make cross-origin HTTP requests.";
			};

			disableAuthentication = lib.mkOption {
				type = lib.types.bool;
				default = false;
				description = ''
					Disable bearer-token authentication. This option is only valid with a
					loopback bind address. Do not disable authentication in production.
				'';
			};

			authTokenFile = lib.mkOption {
				type = lib.types.nullOr lib.types.path;
				default = null;
				example = "/run/secrets/barkd-auth-token";
				description = ''
					A file that contains the encoded bearer token for barkd. Use a runtime
					secret file. Do not use a path that adds the token to the Nix store.
				'';
			};

			openFirewall = lib.mkOption {
				type = lib.types.bool;
				default = false;
				description = "Open the barkd port in the firewall.";
			};

			supplementaryGroups = lib.mkOption {
				type = lib.types.listOf lib.types.str;
				default = [ ];
				example = [ "bitcoin" ];
				description = ''
					The supplementary groups for the barkd service. Add the bitcoin service
					group if barkd must read its RPC cookie.
				'';
			};

			extraArgs = lib.mkOption {
				type = lib.types.listOf lib.types.str;
				default = [ ];
				example = [ "--verbose" ];
				description = ''
					Additional command-line arguments for barkd. Arguments managed by this
					module, including authentication and network options, are not permitted.
				'';
			};
		};
	};

	instanceConfig = name: instanceCfg: let
		serviceName = "barkd-${name}";
		datadir = "/var/lib/${serviceName}";
		hasManagedExtraArgument = lib.any (argument:
			lib.any (managedArgument:
				argument == managedArgument
				|| lib.hasPrefix "${managedArgument}=" argument
			) managedArguments
		) instanceCfg.extraArgs;
		arguments = [
			"--datadir"
			datadir
			"--host"
			instanceCfg.bindAddress
			"--port"
			(toString instanceCfg.port)
		] ++ lib.optionals (instanceCfg.allowedOrigins != [ ]) [
			"--allowed-origins"
			(lib.concatStringsSep "," instanceCfg.allowedOrigins)
		] ++ lib.optionals instanceCfg.disableAuthentication [
			"--no-auth"
		] ++ instanceCfg.extraArgs;
	in {
		inherit arguments datadir hasManagedExtraArgument serviceName;
		cfg = instanceCfg;
	};

	instances = lib.mapAttrs instanceConfig cfg.instances;
in
{
	options.services.barkd.instances = lib.mkOption {
		type = lib.types.attrsOf (lib.types.submodule instanceModule);
		default = { };
		description = "Named Bark wallet daemon instances.";
	};

	config = lib.mkIf (cfg.instances != { }) {
		assertions = lib.concatLists (lib.mapAttrsToList (name: instance: [
			{
				assertion = !instance.cfg.disableAuthentication
					|| builtins.elem instance.cfg.bindAddress [ "127.0.0.1" "::1" ];
				message = "services.barkd.instances.${name}.disableAuthentication requires a loopback bind address";
			}
			{
				assertion = !instance.hasManagedExtraArgument;
				message = "services.barkd.instances.${name}.extraArgs cannot override arguments managed by the module";
			}
		]) instances);

		users.groups = lib.mapAttrs' (_name: instance:
			lib.nameValuePair instance.serviceName { }
		) instances;
		users.users = lib.mapAttrs' (_name: instance:
			lib.nameValuePair instance.serviceName {
				isSystemUser = true;
				group = instance.serviceName;
				home = instance.datadir;
			}
		) instances;
		environment.systemPackages = lib.mapAttrsToList (_name: instance:
			instance.cfg.package
		) instances;

		networking.firewall.allowedTCPPorts = lib.mapAttrsToList (_name: instance:
			instance.cfg.port
		) (lib.filterAttrs (_name: instance: instance.cfg.openFirewall) instances);

		systemd.services = lib.mapAttrs' (_name: instance:
			lib.nameValuePair instance.serviceName {
				description = "Bark wallet daemon";
				after = [ "network-online.target" ];
				wants = [ "network-online.target" ];
				wantedBy = [ "multi-user.target" ];

				serviceConfig = {
					ExecStart = "${lib.getExe instance.cfg.package} ${lib.escapeShellArgs instance.arguments}";
					ExecStartPre = lib.mkIf (instance.cfg.authTokenFile != null) [
						"${pkgs.coreutils}/bin/install --mode=0600 %d/auth_token ${instance.datadir}/auth_token"
					];
					User = instance.serviceName;
					Group = instance.serviceName;
					LoadCredential = lib.mkIf (instance.cfg.authTokenFile != null) [
						"auth_token:${toString instance.cfg.authTokenFile}"
					];
					SupplementaryGroups = instance.cfg.supplementaryGroups;
					StateDirectory = instance.serviceName;
					StateDirectoryMode = "0700";
					UMask = "0077";
					Restart = "on-failure";
					RestartSec = "5s";

					AmbientCapabilities = [ ];
					CapabilityBoundingSet = [ ];
					LockPersonality = true;
					NoNewPrivileges = true;
					PrivateDevices = true;
					PrivateTmp = true;
					ProtectClock = true;
					ProtectControlGroups = true;
					ProtectHome = true;
					ProtectHostname = true;
					ProtectKernelLogs = true;
					ProtectKernelModules = true;
					ProtectKernelTunables = true;
					ProtectSystem = "strict";
					RestrictAddressFamilies = [ "AF_INET" "AF_INET6" "AF_UNIX" ];
					RestrictNamespaces = true;
					RestrictRealtime = true;
					RestrictSUIDSGID = true;
				};
			}
		) instances;
	};
}
