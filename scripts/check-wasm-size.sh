#!/bin/sh
# Fails unless both built WASMs (default and nebula) exist and each one's gzip -9 size is at most
# 256000 bytes.
# Build it first with scripts/build-wasm.sh.
# Also fails if any crate has a runtime dependency outside the workspace (scripts/check-deps.sh).
set -e
cd "$(dirname "$0")/.."
sh scripts/check-deps.sh
# rustc 1.99 to 1.102 (LLVM 23) crash at random when LLVM constant-folds `llvm.wasm.dot` over a
# poison lane, so the crates must not call `i32x4_dot_i16x8` (docs/rustc-wasm-crash.md).
if grep -rnE --include='*.rs' 'i32x4_dot_i16x8[[:space:]]*\(' crates >&2; then
  echo "FAIL: i32x4_dot_i16x8 in crates/ (crashes rustc's wasm build; see docs/rustc-wasm-crash.md)" >&2
  exit 1
fi
LIMIT=256000
# Both builds: the default one and the nebula variant (`@pigment/render/nebula`), each against
# the limit.
for WASM in packages/render/wasm/web/pigment_wasm_bg.wasm packages/render/wasm/nebula/web/pigment_wasm_bg.wasm; do
  if [ ! -f "$WASM" ]; then
    echo "FAIL: $WASM not found (run scripts/build-wasm.sh)" >&2
    exit 1
  fi
  RAW=$(wc -c < "$WASM" | tr -d ' ')
  GZ=$(gzip -9c "$WASM" | wc -c | tr -d ' ')
  echo "$WASM: raw $RAW bytes, gzip -9 $GZ bytes (limit $LIMIT)"
  if [ "$GZ" -gt "$LIMIT" ]; then
    echo "FAIL: $WASM gzip size over limit" >&2
    exit 1
  fi
done
echo "PASS"
