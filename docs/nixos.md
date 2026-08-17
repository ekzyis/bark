# Run barkd on NixOS

The Bark flake provides a `barkd` package and a NixOS service module. Add the
flake to your NixOS configuration:

```nix
{
	inputs.bark.url = "gitlab:ark-bitcoin/bark";

	outputs = { nixpkgs, bark, ... }: {
		nixosConfigurations.bitcoin-server = nixpkgs.lib.nixosSystem {
			system = "x86_64-linux";
			modules = [
				bark.nixosModules.barkd
				{
					services.barkd.enable = true;
				}
			];
		};
	};
}
```

The service listens on `127.0.0.1:3000`. It stores the wallet data in
`/var/lib/barkd`. Run this command to read the generated bearer token:

```console
# sudo -u barkd barkd --datadir /var/lib/barkd secret show
```

## Set the bearer token

Set `services.barkd.authTokenFile` to use an existing bearer token. The file
must contain the encoded token that `barkd secret show` prints:

```nix
services.barkd = {
	enable = true;
	authTokenFile = "/run/secrets/barkd-auth-token";
};
```

Use a runtime secret manager such as `sops-nix` or `agenix` to create the file.
Do not add the token to the Nix store. The service copies the token to
`/var/lib/barkd/auth_token` with mode `0600` before it starts.

## Use a local bitcoin node

The `barkd` service runs as the `barkd` user. Add the bitcoin service group if
you configure a wallet to use an RPC cookie:

```nix
services.barkd = {
	enable = true;
	supplementaryGroups = [ "bitcoin" ];
};
```

The exact group name depends on your bitcoin node module. The group must have
read access to the RPC cookie.

## Expose the REST API

`barkd` serves plaintext HTTP. Keep the default loopback address unless a
reverse proxy provides TLS and access control. Configure the proxy to connect
to `127.0.0.1:3000`.

Set `services.barkd.bindAddress` and `services.barkd.openFirewall` only when you
intend to expose the port directly. Authentication remains enabled by default.

## Run the package without the module

Use the package directly for tests or temporary use:

```console
$ nix run gitlab:ark-bitcoin/bark#barkd -- --help
```
