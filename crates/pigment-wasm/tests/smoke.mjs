// Run after scripts/build-wasm.sh: node crates/pigment-wasm/tests/smoke.mjs
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { flattenExternals } from "../../../packages/render/wasm/externals.mjs";

const here = (p) => fileURLToPath(new URL(p, import.meta.url));
const wasm = createRequire(import.meta.url)(here("../../../packages/render/wasm/node/pigment_wasm.js"));
const cmds = new Uint8Array(readFileSync(here("../../../fixtures/smoke.bin")));
const { rgba: er, meta: em } = flattenExternals([]);
const magic = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

const fast = wasm.renderFlat(cmds, false, er, em);
const exact = wasm.renderFlat(cmds, true, er, em);
assert.equal(fast.length, 64 * 48 * 4);
assert.equal(exact.length, 64 * 48 * 4);

for (const [mode, alpha] of [["small", true], ["speed", false]]) {
  for (const exactQ of [false, true]) {
    const png = wasm.renderPngFlat(cmds, exactQ, er, em, mode, alpha);
    assert.deepEqual([...png.slice(0, 8)], magic);
    const dv = new DataView(png.buffer, png.byteOffset);
    assert.equal(dv.getUint32(16), 64);
    assert.equal(dv.getUint32(20), 48);
  }
}
const png2 = wasm.encodePng(exact, 64, 48, true, "small");
assert.deepEqual([...png2.slice(0, 8)], magic);

assert.throws(() => wasm.renderFlat(new Uint8Array([1, 2, 3]), false, er, em), Error);
assert.throws(() => wasm.encodePng(exact, 10, 10, true, "small"), /width \* height/);
assert.throws(() => wasm.encodePng(exact, 64, 48, true, "bogus"), /small/);
console.log("smoke ok");
