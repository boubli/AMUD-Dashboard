#!/usr/bin/env bash
# Thin host wrapper for AMUD Store helper-style installs.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export AMUD_STORE_CATALOG="${AMUD_STORE_CATALOG:-$ROOT/store-catalog}"
if [[ -x "$ROOT/target/release/amud-cli" ]]; then
  exec "$ROOT/target/release/amud-cli" store "$@"
fi
if [[ -x "$ROOT/target/debug/amud-cli" ]]; then
  exec "$ROOT/target/debug/amud-cli" store "$@"
fi
exec amud-cli store "$@"
