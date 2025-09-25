FROM docker.io/ubuntu:25.04

RUN apt-get update && apt-get install -y --no-install-recommends \
	ca-certificates \
	wget \
	curl \
	git \
	ripgrep \
	xz-utils \
	jq \
	sudo \
	podman \
	&& rm -rf /var/lib/apt/lists/*

ENV RUST_BACKTRACE=1 \
	DEBIAN_FRONTEND=noninteractive \
	PATH=/home/nixuser/.cargo/bin:/home/nixuser/.nix-profile/bin:/home/nixuser/.nix-profile/sbin:/home/nixuser/.nix-profile/lib:/nix/var/nix/profiles/default/bin:$PATH \
	NIX_PATH=/nix/var/nix/profiles/per-user/nixuser/channels \
	NIX_PROFILES="/nix/var/nix/profiles/default /nixuser/.nix-profile"

RUN mkdir -p /nix && \
	groupadd -r nixbld -g 30000 && \
	for i in $(seq 1 32); do \
		useradd -r -u $((30000 + i)) -g nixbld -G nixbld -M -N nixbld$i; \
	done

RUN useradd -m -s /bin/bash -g nixbld -G nixbld nixuser
RUN echo "nixuser ALL=(ALL) NOPASSWD:ALL" >> /etc/sudoers.d/nixuser && chmod 0440 /etc/sudoers.d/nixuser
USER nixuser
WORKDIR /home/nixuser

RUN sudo chown -R nixuser:nixbld /nix

RUN mkdir -p ~/.config/containers && \
	echo '{"default":[{"type":"insecureAcceptAnything"}],"transports":{"docker":{"":[{"type":"insecureAcceptAnything"}]},"docker-archive":{"":[{"type":"insecureAcceptAnything"}]}}}' > ~/.config/containers/policy.json

RUN curl -L https://nixos.org/nix/install | bash -s -- --daemon && \
	sudo chown -R nixuser:nixbld /nix && \
	. /etc/profile.d/nix.sh && \
	nix-env --version

RUN mkdir -p ~/.config/nix && \
	echo "experimental-features = nix-command flakes" >> ~/.config/nix/nix.conf

RUN mkdir -p /nix/var/nix/profiles/per-user/nixuser/channels

COPY Xcode_16.3.xip /tmp/
RUN echo "xcode prep work"  && \
	. /etc/profile.d/nix.sh && \
	cd /tmp && \
	nix-shell -p xar pbzx cpio rcodesign --command "\
		xar -xf Xcode_16.3.xip && \
		pbzx -n Content | cpio -i && \
		rcodesign verify Xcode.app/Contents/MacOS/Xcode" && \
	nix-store --add-fixed --recursive sha256 Xcode.app && \
	sudo rm Xcode_16.3.xip Content Metadata && \
	sudo rm -rf Xcode.app

RUN echo "clone bark" && \
	git clone -b ci-nix-releases https://codeberg.org/ark-bitcoin/bark.git

RUN echo "build nix devShell" && \
	. /etc/profile.d/nix.sh && \
	cd ~/bark && \
	nix develop .#default --command bash -c "echo Flake devShell ready"

RUN echo "build bark" && \
	. /etc/profile.d/nix.sh && \
	cd ~/bark && \
	nix develop .#default --command bash -c "\
		cargo build --workspace && \
		cargo install --locked --path bark && \
		cargo install --locked --path server && \
		cargo run --example dump-sqlite-schema && \
		cargo run --example dump-default-config && \
		cargo run --example dump-server-postgres-schema"

RUN echo "releasing bark+server" && \
	. /etc/profile.d/nix.sh && \
	cd ~/bark && \
	nix build .#x86_64-unknown-linux-gnu-server && \
	nix build .#x86_64-unknown-linux-gnu && \
	nix build .#aarch64-unknown-linux-gnu && \
	nix build .#armv7-unknown-linux-gnueabihf && \
	nix build .#x86_64-pc-windows-gnu && \
	nix build .#x86_64-apple-darwin && \
	nix build .#aarch64-apple-darwin

RUN echo "building bark docker images" && \
	. /etc/profile.d/nix.sh && \
	cd ~/bark && \
	nix build .#docker-x86_64-unknown-linux-gnu && \
	nix build .#docker-aarch64-unknown-linux-gnu && \
	nix build .#docker-armv7-unknown-linux-gnueabihf && \
	nix build .#docker-x86_64-unknown-linux-gnu-server

RUN echo "Done"
