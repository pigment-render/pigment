// `node bench/test/check.test.mjs`: the pass rule must not crash on native rows without fidelity.
import assert from "node:assert/strict";
import { problems, meetsBar } from "../check.mjs";
const good = { psnr: 50, within2: 0.99, within4: 1, maxErr: 3 };
const row = (engine, fidelity, extra = {}) => ({ scene: "s", size: "1080p", engine, fidelity, ...extra });
const rows = (n) => ["1080p", "4K"].flatMap((size) => ["resvg-js", "resvg-wasm", "pigment-wasm-fast", "pigment-wasm-exact"].map((e) => ({ ...row(e, good), size })))
  .concat(n);
const results = (n) => ({ scenes: [{ id: "s" }], rows: rows(n) });
assert.equal(meetsBar(null), false);
assert.deepEqual(problems(results([row("pigment-native-exact", null)])), []);
assert.equal(problems({ ...results([]), rows: rows([]).map((r) => (r.engine === "pigment-wasm-fast" && r.size === "4K" ? { ...r, fidelity: { ...good, maxErr: 23 } } : r)) }).length, 1);
assert.equal(problems({ scenes: [{ id: "s" }], rows: rows([]).slice(1) }).length, 1);
// Turbo rows are reported, not gated: a Turbo row below the bar, or none at all, is no problem.
assert.deepEqual(problems(results([row("pigment-wasm-turbo", { ...good, maxErr: 23 })])), []);
assert.deepEqual(problems(results([row("pigment-wasm-turbo", null)])), []);
console.log("check tests passed");

// --native-only: no results file fails clearly, and a failed native run leaves the file untouched.
import { spawnSync } from "node:child_process";
import { mkdtempSync, writeFileSync, readFileSync, existsSync, renameSync } from "node:fs";
import { fileURLToPath } from "node:url";
const runPath = fileURLToPath(new URL("../run.mjs", import.meta.url));
const outPath = fileURLToPath(new URL("../out/results.json", import.meta.url));
const keep = existsSync(outPath) ? readFileSync(outPath) : undefined;
try {
  if (keep) renameSync(outPath, outPath + ".bak");
  const none = spawnSync(process.execPath, [runPath, "--native-only"], { encoding: "utf8" });
  assert.equal(none.status, 1);
  assert.match(none.stderr, /needs an existing/);
  writeFileSync(outPath, '{"rows":[{"engine":"pigment-native-fast"}]}');
  const failed = spawnSync(process.execPath, [runPath, "--native-only"], { encoding: "utf8", env: { ...process.env, NO_NATIVE: "1" } });
  assert.equal(failed.status, 1); assert.match(failed.stderr, /left untouched/);
  assert.equal(readFileSync(outPath, "utf8"), '{"rows":[{"engine":"pigment-native-fast"}]}');
} finally {
  if (keep) writeFileSync(outPath, keep);
  if (existsSync(outPath + ".bak")) renameSync(outPath + ".bak", outPath);
}
console.log("native-only tests passed");
