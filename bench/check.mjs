// The benchmark's pass rule. Every engine needs fidelity numbers; Pigment must meet the full bar.
// Turbo rows (pigment-wasm-turbo, opt in) are reported only: never gated here.
export const BAR = { psnr: 45, within2: 0.95, within4: 0.995, maxErr: 16 };

export const meetsBar = (f) => !!f && f.psnr >= BAR.psnr && f.within2 >= BAR.within2 && f.within4 >= BAR.within4 && f.maxErr <= BAR.maxErr;

/** A Turbo row: reported, not gated. */
export const isTurbo = (row) => row.engine === "pigment-wasm-turbo";

const isNum = (v) => typeof v === "number" && !Number.isNaN(v);
export const hasFidelity = (f) => !!f && [f.psnr, f.within2, f.within4, f.maxErr].every(isNum);

/** Problems found in a results object; an empty list means the check passes. */
export function problems(results) {
  const out = [];
  if (!results || !Array.isArray(results.rows) || results.rows.length === 0) return ["no results: run `node bench/run.mjs` first"];
  const sizes = ["1080p", "4K"];
  const engines = ["resvg-js", "resvg-wasm", "pigment-wasm-fast", "pigment-wasm-exact"];
  for (const scene of results.scenes ?? []) for (const size of sizes) for (const engine of engines) {
    if (!results.rows.some((r) => r.scene === scene.id && r.size === size && r.engine === engine)) out.push(`${scene.id} ${size} ${engine}: row missing`);
  }
  if (!(results.scenes ?? []).length) out.push("no scenes recorded");
  for (const row of results.rows.filter((r) => !r.engine.startsWith("pigment-native") && !isTurbo(r))) {
    const id = `${row.scene} ${row.size} ${row.engine}`;
    if (!hasFidelity(row.fidelity)) out.push(`${id}: no fidelity numbers`);
    else if (row.engine.startsWith("pigment-wasm") && !meetsBar(row.fidelity)) out.push(`${id}: misses the fidelity bar`);
  }
  return out;
}

// `node bench/check.mjs` validates bench/out/results.json without running anything.
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
if (process.argv[1] === fileURLToPath(import.meta.url)) {
  let results;
  try { results = JSON.parse(readFileSync(new URL("./out/results.json", import.meta.url), "utf8")); } catch { /* none */ }
  const p = problems(results);
  console.log(p.length ? p.join("\n") : "check passed");
  process.exit(p.length ? 1 : 0);
}
