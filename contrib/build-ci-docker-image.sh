#!/usr/bin/env sh

set -ex

nix build .#dockerImage
docker load < result
rm result


