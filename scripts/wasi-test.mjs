// Runs a Rust test binary built for wasm32-wasip1 under Node's WASI, so the crate's
// `cfg(all(target_arch = "wasm32", target_feature = "simd128"))` kernels run in their tests
// (native tests take the portable paths). For example:
//
//   rustup target add wasm32-wasip1
//   RUSTFLAGS="-C target-feature=+simd128" CARGO_TARGET_DIR=target/wasip1 \
//     cargo test --release -p pigment-render --lib --target wasm32-wasip1 --no-run
//   node scripts/wasi-test.mjs target/wasip1/wasm32-wasip1/release/deps/pigment_render-*.wasm \
//     simd::fixed --nocapture
//
// Arguments after the .wasm go to the test harness (a filter, --nocapture, ...). Exits with the
// harness's status.
import { readFileSync } from "node:fs";
import { WASI } from "node:wasi";

const [file, ...args] = process.argv.slice(2);
if (!file) {
  console.error("usage: node scripts/wasi-test.mjs <test.wasm> [harness args]");
  process.exit(2);
}
const wasi = new WASI({ version: "preview1", args: [file, "--test-threads=1", ...args], env: {}, returnOnExit: true });
const module = new WebAssembly.Module(readFileSync(file));
const instance = new WebAssembly.Instance(module, wasi.getImportObject());
process.exitCode = wasi.start(instance);
