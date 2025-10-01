{ pkgs, lib }:
let

	contribDir = pkgs.runCommand "contrib-dir" {} ''
		mkdir -p $out/contrib/docker
		cp ${../contrib/docker/bark_start.sh} $out/contrib/docker/bark_start.sh
		cp ${../contrib/docker/captaind_start.sh} $out/contrib/docker/captaind_start.sh
		cp ${../contrib/docker/captaind.toml} $out/contrib/docker/captaind.toml
		chmod +x $out/contrib/docker/bark_start.sh
		chmod +x $out/contrib/docker/captaind_start.sh
	'';

	mkDockerImage = { name, tag, contents, startScript ? null, architecture }:
		pkgs.dockerTools.buildLayeredImage {
			inherit name tag;
			contents = contents ++ [ pkgs.bash pkgs.openssl contribDir ];
			config = {
				Cmd = if startScript != null then [
					"${pkgs.bash}/bin/bash" startScript
				] else [
					"${pkgs.bash}/bin/bash" "bark_start.sh"
				];
				WorkingDir = "/contrib/docker/";
				Env = [ "LD_LIBRARY_PATH=/lib:/lib64" ];
				ExposedPorts = lib.optionalAttrs (name == "bark-server") { "3535/tcp" = {}; };
				Architecture = architecture;
			};
		};

	# You can keep only the helper here and define concrete images in flake.nix,
	# or also export convenience constructors:
	mkWalletImage = { targetDrv, sqlite ? pkgs.sqlite, arch }:
		mkDockerImage {
			name = "bark-wallet";
			tag = "${arch}-latest";
			contents = [ targetDrv sqlite ];
			architecture = if arch == "x86_64" then "amd64" else "arm64";
		};

	mkServerImage = { serverDrv, postgresql, arch }:
		mkDockerImage {
			name = "bark-server";
			tag = "${arch}-latest";
			contents = [ serverDrv postgresql ];
			startScript = "captaind_start.sh";
			architecture = if arch == "x86_64" then "amd64" else "arm64";
		};
in {
	# Docker images
	server-x86_64-unknown-linux-gnu = mkDockerImage {
		name = "bark-server";
		tag = "x86_64-latest";
		contents = [ x86_64-unknown-linux-gnu-server postgresql ];
		startScript = "captaind_start.sh";
		architecture = "amd64";
	};

	bark-x86_64-unknown-linux-gnu = mkDockerImage {
		name = "bark-wallet";
		tag = "x86_64-latest";
		contents = [ x86_64-unknown-linux-gnu pkgs.sqlite ];
		architecture = "amd64";
	};

	bark-aarch64-unknown-linux-gnu = mkDockerImage {
		name = "bark-wallet";
		tag = "aarch64-latest";
		contents = [ aarch64-unknown-linux-gnu pkgs.sqlite ];
		architecture = "arm64";
	};

	bark-armv7-unknown-linux-gnueabihf = mkDockerImage {
		name = "bark-wallet";
		tag = "armv7-latest";
		contents = [ armv7-unknown-linux-gnueabihf pkgs.sqlite ];
		architecture = "arm64";
	};
}
