#!/usr/bin/env bash
# Thin host wrapper for AMUD Store helper-style installs.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export AMUD_STORE_CATALOG="${AMUD_STORE_CATALOG:-$ROOT/store-catalog}"
# The built-in default is /var/lib/amud/store, which needs root. From a checkout,
# keep rendered projects inside the repository's ignored data directory.
export AMUD_STORE_DIR="${AMUD_STORE_DIR:-$ROOT/data/store}"
if [[ -x "$ROOT/target/release/amud-cli" ]]; then
  exec "$ROOT/target/release/amud-cli" store "$@"
fi
if [[ -x "$ROOT/target/debug/amud-cli" ]]; then
  exec "$ROOT/target/debug/amud-cli" store "$@"
fi
exec amud-cli store "$@"
