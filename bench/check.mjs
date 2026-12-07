// The benchmark's pass rule. Every engine needs fidelity numbers; Pigment must meet the full bar.
export const BAR = { psnr: 45, within2: 0.95, within4: 0.995, maxErr: 16 };

export const meetsBar = (f) => f.psnr >= BAR.psnr && f.within2 >= BAR.within2 && f.within4 >= BAR.within4 && f.maxErr <= BAR.maxErr;

const isNum = (v) => typeof v === "number" && !Number.isNaN(v);
export const hasFidelity = (f) => !!f && [f.psnr, f.within2, f.within4, f.maxErr].every(isNum);

/** Problems found in a results object; an empty list means the check passes. */
export function problems(results) {
  const out = [];
  if (!results || !Array.isArray(results.rows) || results.rows.length === 0) return ["no results: run `node bench/run.mjs` first"];
  for (const row of results.rows) {
    const id = `${row.scene} ${row.size} ${row.engine}`;
    if (!hasFidelity(row.fidelity)) out.push(`${id}: no fidelity numbers`);
    else if (row.engine.startsWith("pigment-wasm") && !meetsBar(row.fidelity)) out.push(`${id}: misses the fidelity bar`);
  }
  return out;
}
