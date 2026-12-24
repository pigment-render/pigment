#!/bin/sh
# Builds pigment-wasm (SIMD on) for browsers and Node into packages/render/wasm/{web,node}/: one
# .wasm (`pigment_wasm_bg.wasm`, optimised by wasm-opt straight from cargo's output) and Pigment's
# own JS glue (`pigment_wasm.js`, joined from crates/pigment-wasm/js/: glue.js plus web.js or
# node.js). No wasm-bindgen. The outputs are generated and gitignored.
# It also builds the nebula variant (feature `nebula`: the same renderer plus Seedwall's nebula
# generator, `pg_nebula`) into packages/render/wasm/nebula/{web,node}/, in its own target folder,
# for `@pigment/render/nebula`; the default build has none of the nebula code.
# And the svg variant (feature `svg`: the renderer plus pigment-svg, `pg_svg`) into
# packages/render/wasm/svg/{web,node}/, for `@pigment/render/svg` (SVG text in, PNG out).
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
JS=crates/pigment-wasm/js
# opt IN OUT: wasm-opt (if installed) from cargo's output, else a plain copy.
opt() {
  if command -v wasm-opt >/dev/null 2>&1; then
    wasm-opt -O3 --enable-simd --enable-bulk-memory --enable-nontrapping-float-to-int "$1" -o "$2"
  else
    echo "wasm-opt not found: skipping (install binaryen for a smaller build)"
    cp "$1" "$2"
  fi
}
# node DIR: the CommonJS glue (and its package.json) next to DIR/pigment_wasm_bg.wasm.
node_glue() {
  cat "$JS/glue.js" "$JS/node.js" > "$1/pigment_wasm.js"
  echo '{ "type": "commonjs" }' > "$1/package.json"
}
if [ "$1" = "--profile" ]; then
  RUSTFLAGS="-C target-feature=+simd128" CARGO_TARGET_DIR=target/profile build -p pigment-wasm \
    --features profile --profile wasm-release --target wasm32-unknown-unknown
  OUT=packages/render/wasm/profile
  rm -rf "$OUT"
  mkdir -p "$OUT"
  # The same optimisation as the production build, so the stage times compare.
  opt target/profile/wasm32-unknown-unknown/wasm-release/pigment_wasm.wasm "$OUT/pigment_wasm_bg.wasm"
  node_glue "$OUT"
  ls -l "$OUT/pigment_wasm_bg.wasm"
  exit 0
fi
RUSTFLAGS="-C target-feature=+simd128" build -p pigment-wasm --profile wasm-release --target wasm32-unknown-unknown
IN=target/wasm32-unknown-unknown/wasm-release/pigment_wasm.wasm
OUT=packages/render/wasm
rm -rf "$OUT/web" "$OUT/node"
mkdir -p "$OUT/web" "$OUT/node"
opt "$IN" "$OUT/web/pigment_wasm_bg.wasm"
cp "$OUT/web/pigment_wasm_bg.wasm" "$OUT/node/pigment_wasm_bg.wasm"
cat "$JS/glue.js" "$JS/web.js" > "$OUT/web/pigment_wasm.js"
node_glue "$OUT/node"
ls -l "$OUT/web/pigment_wasm_bg.wasm"
# The nebula variant.
RUSTFLAGS="-C target-feature=+simd128" CARGO_TARGET_DIR=target/nebula build -p pigment-wasm \
  --features nebula --profile wasm-release --target wasm32-unknown-unknown
NOUT="$OUT/nebula"
rm -rf "$NOUT"
mkdir -p "$NOUT/web" "$NOUT/node"
opt target/nebula/wasm32-unknown-unknown/wasm-release/pigment_wasm.wasm "$NOUT/web/pigment_wasm_bg.wasm"
cp "$NOUT/web/pigment_wasm_bg.wasm" "$NOUT/node/pigment_wasm_bg.wasm"
cat "$JS/glue.js" "$JS/web.js" > "$NOUT/web/pigment_wasm.js"
node_glue "$NOUT/node"
ls -l "$NOUT/web/pigment_wasm_bg.wasm"
# The svg variant.
RUSTFLAGS="-C target-feature=+simd128" CARGO_TARGET_DIR=target/svg build -p pigment-wasm \
  --features svg --profile wasm-release --target wasm32-unknown-unknown
SOUT="$OUT/svg"
rm -rf "$SOUT"
mkdir -p "$SOUT/web" "$SOUT/node"
opt target/svg/wasm32-unknown-unknown/wasm-release/pigment_wasm.wasm "$SOUT/web/pigment_wasm_bg.wasm"
cp "$SOUT/web/pigment_wasm_bg.wasm" "$SOUT/node/pigment_wasm_bg.wasm"
cat "$JS/glue.js" "$JS/web.js" > "$SOUT/web/pigment_wasm.js"
node_glue "$SOUT/node"
ls -l "$SOUT/web/pigment_wasm_bg.wasm"
