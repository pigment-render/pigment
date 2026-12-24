#!/bin/sh
# Fails unless the built WASMs (default, nebula and svg) exist and each one's gzip -9 size is within
# its limit: 256000 bytes for the default and nebula builds, 360000 for the svg build. The svg
# limit was 320000 until stage 2 milestone 5 (Latin text): the text shaper (pigment-font) and the
# text layout add about 20 KB gzip, and the renderer cannot shrink without slowing every render
# (compiled for size it ran about 1.5x slower), so the owner raised it to 340000,
# then to 345000 for the faster film grain and general patterns (about 2 KB each), then to
# 360000 for the tile paint (patterns drawn once and repeated). Fonts are not in any build: the caller passes them in (`registerFont`).
# Build it first with scripts/build-wasm.sh.
# Also fails if any crate has a runtime dependency outside the workspace (scripts/check-deps.sh).
# CI measures with GNU gzip. macOS's own gzip makes the svg build about 1200 bytes smaller, so there
# this uses `ggzip` (Homebrew's gzip) or the command in GZIP_CMD (reads stdin, writes stdout, -9), and
# says so when it finds neither.
set -e
cd "$(dirname "$0")/.."
sh scripts/check-deps.sh
# rustc 1.99 to 1.102 (LLVM 23) crash at random when LLVM constant-folds `llvm.wasm.dot` over a
# poison lane, so the crates must not call `i32x4_dot_i16x8` (docs/rustc-wasm-crash.md).
if grep -rnE --include='*.rs' 'i32x4_dot_i16x8[[:space:]]*\(' crates >&2; then
  echo "FAIL: i32x4_dot_i16x8 in crates/ (crashes rustc's wasm build; see docs/rustc-wasm-crash.md)" >&2
  exit 1
fi
# Every build: the default one, the nebula variant (`@pigment/render/nebula`) and the svg variant
# (`@pigment/render/svg`), each against the limit.
if [ -z "$GZIP_CMD" ]; then
  GZIP_CMD="gzip -9c"
  if ! gzip --version 2>&1 | grep -q 'Free Software Foundation'; then
    if command -v ggzip >/dev/null; then
      GZIP_CMD="ggzip -9c"
    else
      echo "note: not GNU gzip, so CI's sizes will be up to about 1500 bytes larger" >&2
    fi
  fi
fi
for ENTRY in packages/render/wasm/web/pigment_wasm_bg.wasm:256000 packages/render/wasm/nebula/web/pigment_wasm_bg.wasm:256000 packages/render/wasm/svg/web/pigment_wasm_bg.wasm:360000; do
  WASM=${ENTRY%:*}
  LIMIT=${ENTRY##*:}
  if [ ! -f "$WASM" ]; then
    echo "FAIL: $WASM not found (run scripts/build-wasm.sh)" >&2
    exit 1
  fi
  RAW=$(wc -c < "$WASM" | tr -d ' ')
  GZ=$($GZIP_CMD < "$WASM" | wc -c | tr -d ' ')
  echo "$WASM: raw $RAW bytes, gzip -9 $GZ bytes (limit $LIMIT)"
  if [ "$GZ" -gt "$LIMIT" ]; then
    echo "FAIL: $WASM gzip size over limit" >&2
    exit 1
  fi
done
echo "PASS"
