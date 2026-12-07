#!/bin/sh
# Fails unless the built WASM exists and its gzip -9 size is at most 256000 bytes.
# Build it first with scripts/build-wasm.sh.
set -e
cd "$(dirname "$0")/.."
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
