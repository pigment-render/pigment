#!/bin/sh
# Fails if any workspace crate has a runtime dependency from a registry or git: Pigment's crates
# use std and alloc only. Every crates.io crate (tiny-skia and resvg as test oracles, png as a
# test decoder) must be a dev-dependency. Checks normal and build dependencies, on every target
# (wasm32 included) and with every optional feature on, as
# `cargo tree -e normal,build --target all --all-features` lists them.
set -e
cd "$(dirname "$0")/.."
TREE=$(cargo tree --workspace -e normal,build --target all --all-features --prefix none --format '{p}')
# The source decides: a workspace or path crate prints its path, "name vX.Y.Z (/abs/path)"; a
# registry crate prints no source, a git crate its URL. Markers cargo appends, " (*)" for a crate
# already shown and " (proc-macro)", are dropped first.
EXTERNAL=$(printf '%s\n' "$TREE" | sed -e 's/ (\*)$//' -e 's/ (proc-macro)$//' |
  grep -v '^$' | grep -vE ' \(/[^)]*\)$' || true)
if [ -n "$EXTERNAL" ]; then
  echo "FAIL: runtime dependencies from a registry or git (make them dev-dependencies or port them):" >&2
  printf '%s\n' "$EXTERNAL" | sort -u >&2
  exit 1
fi
echo "deps: no runtime dependencies outside the workspace"
