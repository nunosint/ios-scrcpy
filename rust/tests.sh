#!/bin/sh
# Essais automatiques de scx, sans iPhone, sans USB ni accès au réseau : toute la caisse Rust, puis l'interface
# (ui/*.js) sous Node. Arguments passés à cargo test (ex. : rust/tests.sh -p scx-ferme).
# SCX_SANS_APP=1 : sans l'app Tauri (Linux sans WebKitGTK).
set -eu
cd "$(dirname "$0")"
if [ -n "${SCX_SANS_APP:-}" ]; then
  cargo test --workspace --exclude scx-app "$@"
else
  cargo test --workspace "$@"
fi
node --test 'essais/ui/*.test.mjs'
