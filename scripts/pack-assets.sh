#!/usr/bin/env bash
# Build optional logo and theme packs. The default UI still ships the full set;
# these archives are the downloadable copies of the same files.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="${1:-$ROOT/dist-assets}"
mkdir -p "$OUT"
tar -czf "$OUT/amud-logos.tar.gz" -C "$ROOT/ui/static" logos
tar -czf "$OUT/amud-themes.tar.gz" -C "$ROOT/ui/static" themes
echo "wrote $OUT/amud-logos.tar.gz and $OUT/amud-themes.tar.gz"
