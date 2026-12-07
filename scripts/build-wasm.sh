#!/bin/sh
# Builds pigment-wasm (SIMD on) for browsers and Node into packages/render/wasm/{web,node}/.
# The outputs are generated and gitignored. Needs wasm-bindgen-cli 0.2.130 (matches Cargo.lock).
set -e
export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"
cd "$(dirname "$0")/.."
RUSTFLAGS="-C target-feature=+simd128" cargo build -p pigment-wasm --profile wasm-release --target wasm32-unknown-unknown
IN=target/wasm32-unknown-unknown/wasm-release/pigment_wasm.wasm
OUT=packages/render/wasm
rm -rf "$OUT/web" "$OUT/node"
wasm-bindgen --target web --out-dir "$OUT/web" "$IN"
wasm-bindgen --target nodejs --out-dir "$OUT/node" "$IN"
echo '{ "type": "commonjs" }' > "$OUT/node/package.json"
if command -v wasm-opt >/dev/null 2>&1; then
  for d in web node; do
    wasm-opt -O3 --enable-simd --enable-bulk-memory --enable-nontrapping-float-to-int \
      "$OUT/$d/pigment_wasm_bg.wasm" -o "$OUT/$d/pigment_wasm_bg.wasm"
  done
else
  echo "wasm-opt not found: skipping (install binaryen for a smaller build)"
fi
ls -l "$OUT/web/pigment_wasm_bg.wasm"
