#!/usr/bin/env bash

set -euo pipefail

log_info() { echo "[INFO] $1"; }
log_error() { echo "[ERROR] $1" >&2; exit 1; }

log_info "Checking for unused dependencies..."

if ! cargo +nightly udeps --workspace; then
    log_error "Unused dependencies found"
fi

log_info "No unused dependencies found"
