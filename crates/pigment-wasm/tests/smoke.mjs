// Run after scripts/build-wasm.sh: node crates/pigment-wasm/tests/smoke.mjs
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { bindApi } from "../../../packages/render/wasm/api.mjs";

const here = (p) => fileURLToPath(new URL(p, import.meta.url));
const api = bindApi(createRequire(import.meta.url)(here("../../../packages/render/wasm/node/pigment_wasm.js")));
const wasm = api;
const cmds = new Uint8Array(readFileSync(here("../../../fixtures/smoke.bin")));
const magic = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

const fast = wasm.render(cmds, false, []);
const exact = wasm.render(cmds, true, []);
assert.equal(fast.length, 64 * 48 * 4);
assert.equal(exact.length, 64 * 48 * 4);
// Quality by name; booleans stay accepted (true = "exact"). The smoke scene has no noise layers,
// so Turbo draws Fast's pixels.
assert.deepEqual(wasm.render(cmds, "fast", []), fast);
assert.deepEqual(wasm.render(cmds, "exact", []), exact);
assert.deepEqual(wasm.render(cmds, "turbo", []), fast);
assert.deepEqual(wasm.renderPng(cmds, "turbo", [], "speed", false), wasm.renderPng(cmds, false, [], "speed", false));
assert.throws(() => wasm.render(cmds, "bogus", []), /quality must be/);

for (const [mode, alpha] of [["small", true], ["speed", false]]) {
  for (const exactQ of [false, true]) {
    const png = wasm.renderPng(cmds, exactQ, [], mode, alpha);
    assert.deepEqual([...png.slice(0, 8)], magic);
    const dv = new DataView(png.buffer, png.byteOffset);
    assert.equal(dv.getUint32(16), 64);
    assert.equal(dv.getUint32(20), 48);
  }
}
const png2 = wasm.encodePng(exact, 64, 48, true, "small");
assert.deepEqual([...png2.slice(0, 8)], magic);

assert.throws(() => wasm.render(new Uint8Array([1, 2, 3]), false, []), Error);
assert.throws(() => wasm.encodePng(exact, 10, 10, true, "small"), /width \* height/);
assert.throws(() => wasm.encodePng(exact, 64, 48, true, "bogus"), /small/);
const px = (n) => new Uint8Array(n);
assert.throws(() => wasm.encodePng(px(0), 0, 0, true, "small"), /1 to 8192/);
assert.throws(() => wasm.encodePng(px(0), 0, 5, true, "speed"), /1 to 8192/);
assert.throws(() => wasm.encodePng(px(0), 5, 0, false, "small"), /1 to 8192/);
assert.throws(() => wasm.encodePng(px(8193 * 4), 8193, 1, true, "speed"), /1 to 8192/);
assert.throws(() => wasm.encodePng(px(4), 1, 8193, true, "small"), /1 to 8192/);
// A bad external is rejected by the wrapper; extra bytes are rejected by Rust.
const ext = { rgba: px(16), x: 0, y: 0, w: 2, h: 2 };
assert.throws(() => wasm.render(cmds, false, [{ ...ext, w: 3 }]), /w \* h \* 4/);
assert.throws(() => wasm.render(cmds, false, [{ ...ext, x: -1 }]), /non-negative/);
assert.throws(() => wasm.render(cmds, false, [{ ...ext, y: 1.5 }]), /non-negative/);
console.log("smoke ok");
