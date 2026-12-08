#!/bin/sh
# Fails unless the built WASM exists and its gzip -9 size is at most 256000 bytes.
# Build it first with scripts/build-wasm.sh.
# Also fails if Cargo.lock resolves crc32fast from crates.io instead of the stand-in in
# crates/pigment-wasm/crc32fast (a `cargo update` past its version would make the
# `[patch.crates-io]` unused and bring back crc32fast's 16 KiB table, about 15.8 KB of gzip).
set -e
cd "$(dirname "$0")/.."
if awk '/^\[\[package\]\]/{n=""} /^name = /{n=$3} /^source = /{if (n=="\"crc32fast\"") bad=1} END{exit !bad}' Cargo.lock; then
  echo "FAIL: Cargo.lock takes crc32fast from crates.io, not the stand-in (see [patch.crates-io] in Cargo.toml)" >&2
  exit 1
fi
# rustc 1.99 to 1.102 (LLVM 23) crash at random when LLVM constant-folds `llvm.wasm.dot` over a
# poison lane, so the crates must not call `i32x4_dot_i16x8` (docs/rustc-wasm-crash.md).
if grep -rnE --include='*.rs' 'i32x4_dot_i16x8[[:space:]]*\(' crates >&2; then
  echo "FAIL: i32x4_dot_i16x8 in crates/ (crashes rustc's wasm build; see docs/rustc-wasm-crash.md)" >&2
  exit 1
fi
LIMIT=256000
WASM=packages/render/wasm/web/pigment_wasm_bg.wasm
if [ ! -f "$WASM" ]; then
  echo "FAIL: $WASM not found (run scripts/build-wasm.sh)" >&2
  exit 1
fi
RAW=$(wc -c < "$WASM" | tr -d ' ')
GZ=$(gzip -9c "$WASM" | wc -c | tr -d ' ')
echo "raw: $RAW bytes, gzip -9: $GZ bytes (limit $LIMIT)"
if [ "$GZ" -gt "$LIMIT" ]; then
  echo "FAIL: gzip size over limit" >&2
  exit 1
fi
echo "PASS"
