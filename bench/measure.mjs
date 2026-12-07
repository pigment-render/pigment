// Timing and fidelity helpers shared by bench/run.mjs and bench/perf.mjs.

export const median = (xs) => [...xs].sort((a, b) => a - b)[Math.floor(xs.length / 2)];

/** Median ms of `fn` over `runs` after `warmups`; `dispose` frees the previous result. Returns the last result too. */
export function time(fn, { warmups, runs }, dispose = () => {}) {
  let last;
  for (let i = 0; i < warmups; i++) { dispose(last); last = fn(); }
  const t = [];
  for (let i = 0; i < runs; i++) { dispose(last); const s = performance.now(); last = fn(); t.push(performance.now() - s); }
  return { ms: median(t), last };
}

/** The stage 1 fidelity bar, as in packages/render/test/helpers.ts: per channel, over the whole image. */
export function fidelity(got, want) {
  if (got.length !== want.length) throw new Error(`sizes differ: ${got.length} vs ${want.length}`);
  let sq = 0, n2 = 0, n4 = 0, maxErr = 0;
  const pixels = got.length / 4;
  for (let i = 0; i < got.length; i += 4) {
    let worst = 0;
    for (let c = 0; c < 4; c++) { const d = Math.abs(got[i + c] - want[i + c]); sq += d * d; if (d > worst) worst = d; }
    if (worst <= 2) n2++;
    if (worst <= 4) n4++;
    if (worst > maxErr) maxErr = worst;
  }
  const mse = sq / (pixels * 4);
  return { psnr: mse === 0 ? 1000 : 10 * Math.log10((255 * 255) / mse), within2: n2 / pixels, within4: n4 / pixels, maxErr, pixels };
}
