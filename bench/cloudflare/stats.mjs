// Statistics for the Cloudflare bench. Pure functions, no I/O: tested by stats.test.mjs.

/** Nearest rank over the sorted values: the value at index round(p x (n - 1)). Empty input gives undefined. */
export function percentile(xs, p) {
  if (!xs.length) return undefined;
  const s = [...xs].sort((a, b) => a - b);
  return s[Math.min(s.length - 1, Math.max(0, Math.floor(p * (s.length - 1) + 0.5)))];
}

/** Mean after dropping floor(n x trim) values from each end (always keeps at least one). */
export function trimmedMean(xs, trim = 0.1) {
  if (!xs.length) return undefined;
  const s = [...xs].sort((a, b) => a - b);
  const k = Math.min(Math.floor(s.length * trim), Math.floor((s.length - 1) / 2));
  const kept = s.slice(k, s.length - k);
  return kept.reduce((a, b) => a + b, 0) / kept.length;
}

const r2 = (x) => (x === undefined ? undefined : Math.round(x * 100) / 100);

/** n, min, p25, median, p90, max and the 10% trimmed mean. */
export function summarize(xs) {
  if (!xs.length) return { n: 0 };
  return {
    n: xs.length, min: Math.min(...xs), p25: percentile(xs, 0.25), median: percentile(xs, 0.5),
    p90: percentile(xs, 0.9), max: Math.max(...xs), trimmed: r2(trimmedMean(xs, 0.1)),
  };
}

export const DIFF_FIELDS = ["min", "p25", "median", "trimmed", "p90", "okMedian", "firstMedian", "laterReqMedian", "laterMedian"];

/** Per endpoint (matched by name) and field: { a, b, delta, pct } from row set a to row set b. */
export function diffRows(a, b, fields = DIFF_FIELDS) {
  const out = [];
  for (const name of Object.keys(a)) {
    if (!(name in b)) continue;
    const row = { name };
    for (const f of fields) {
      const x = a[name][f], y = b[name][f];
      if (typeof x !== "number" || typeof y !== "number") { row[f] = undefined; continue; }
      row[f] = { a: x, b: y, delta: r2(y - x), pct: x === 0 ? undefined : r2(((y - x) / x) * 100) };
    }
    out.push(row);
  }
  return out;
}

/** Merges the JSON objects in a tail event's log lines into one (later lines win); null if none parse. */
export function mergeLogs(logs) {
  let out = null;
  for (const l of logs ?? []) {
    try {
      const o = JSON.parse(l?.message?.[0] ?? "null");
      if (o && typeof o === "object") out = { ...out, ...o };
    } catch { /* not ours */ }
  }
  return out;
}

/** Requests with no tail event that got an HTTP answer other than 200: probably stopped (exceededCpu). */
export function countSuspectKilled(sent) {
  return sent.filter((s) => !s.hasEvent && !s.error && s.status !== undefined && s.status !== 200).length;
}

/** Warnings when a run is compared with a base run made with different settings. */
export function compareWarnings(base, cur) {
  const w = [];
  const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
  if (base.requests !== undefined && base.requests !== cur.requests) w.push(`--requests differs: base ${base.requests}, this run ${cur.requests}`);
  if (base.gapMs !== undefined && base.gapMs !== cur.gapMs) w.push(`--gap differs: base ${base.gapMs}, this run ${cur.gapMs}`);
  const names = (o) => Object.keys(o ?? {}).sort();
  if (base.endpoints && !same(names(base.endpoints), names(cur.endpoints))) w.push(`endpoints differ (--only?): base ${names(base.endpoints).join(", ")}; this run ${names(cur.endpoints).join(", ")}`);
  if (base.interleaved !== undefined && base.interleaved !== cur.interleaved) w.push(`interleaving differs: base ${base.interleaved}, this run ${cur.interleaved}`);
  return w;
}
