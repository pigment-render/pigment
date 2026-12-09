#!/bin/sh
# Fails if any workspace crate has a runtime dependency outside the workspace: Pigment's crates
# use std and alloc only. Every crates.io crate (tiny-skia and resvg as test oracles, png as a
# test decoder) must be a dev-dependency. Checks normal and build dependencies on every target
# (wasm32 included), as `cargo tree -e normal,build --target all` lists them.
set -e
cd "$(dirname "$0")/.."
TREE=$(cargo tree --workspace -e normal,build --target all --prefix none --format '{p}')
# A workspace crate prints its path: "name vX.Y.Z (/abs/path)". Anything else came from a
# registry or git.
ROOT=$(pwd)
EXTERNAL=$(printf '%s\n' "$TREE" | grep -v '^$' | grep -vF "($ROOT/" || true)
if [ -n "$EXTERNAL" ]; then
  echo "FAIL: runtime dependencies outside the workspace (make them dev-dependencies or port them):" >&2
  printf '%s\n' "$EXTERNAL" | sort -u >&2
  exit 1
fi
echo "deps: no runtime dependencies outside the workspace"
