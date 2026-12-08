#!/bin/sh
# Builds pigment-wasm (SIMD on) for browsers and Node into packages/render/wasm/{web,node}/.
# The outputs are generated and gitignored. Needs wasm-bindgen-cli 0.2.130 (matches Cargo.lock).
# `--profile` instead builds the Node build with the `profile` feature (per-stage times, for
# bench/perf.mjs) into packages/render/wasm/profile/, in its own target folder.
set -e
export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"
cd "$(dirname "$0")/.."
# rustc (1.99 to 1.102, LLVM 23) can crash with SIGSEGV in ConstantFoldCall when LLVM folds
# `llvm.wasm.dot` (`i32x4_dot_i16x8`) over a poison lane; see docs/rustc-wasm-crash.md. With no
# dot product left in the crate it does not happen. A build that succeeds is deterministic (the
# WASM byte pins check it), so as a safety net retry only that crash, up to 5 times.
build() {
  n=1
  while :; do
    if log=$(cargo build "$@" 2>&1); then printf '%s\n' "$log" | tail -1; return 0; fi
    if printf '%s' "$log" | grep -q "SIGSEGV" && [ "$n" -lt 5 ]; then
      echo "rustc crashed (SIGSEGV), retrying ($n)"; n=$((n + 1)); continue
    fi
    printf '%s\n' "$log"; return 1
  done
}
if [ "$1" = "--profile" ]; then
  RUSTFLAGS="-C target-feature=+simd128" CARGO_TARGET_DIR=target/profile build -p pigment-wasm \
    --features profile --profile wasm-release --target wasm32-unknown-unknown
  OUT=packages/render/wasm/profile
  rm -rf "$OUT"
  wasm-bindgen --target nodejs --out-dir "$OUT" target/profile/wasm32-unknown-unknown/wasm-release/pigment_wasm.wasm
  echo '{ "type": "commonjs" }' > "$OUT/package.json"
  # The same optimisation as the production build, so the stage times compare.
  if command -v wasm-opt >/dev/null 2>&1; then
    wasm-opt -O3 --enable-simd --enable-bulk-memory --enable-nontrapping-float-to-int \
      "$OUT/pigment_wasm_bg.wasm" -o "$OUT/pigment_wasm_bg.wasm"
  else
    echo "wasm-opt not found: skipping (install binaryen for a smaller build)"
  fi
  ls -l "$OUT/pigment_wasm_bg.wasm"
  exit 0
fi
RUSTFLAGS="-C target-feature=+simd128" build -p pigment-wasm --profile wasm-release --target wasm32-unknown-unknown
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
