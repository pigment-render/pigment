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

const r1 = (x) => (x === undefined ? undefined : Math.round(x * 10) / 10);

/**
 * One endpoint's summary row. `items`: one per request sent, { ev (tail event or undefined),
 * clientMs, status, error }. Every statistic is undefined when there are no samples for it.
 */
export function buildRow(ep, items) {
  const evs = items.map((i) => i.ev).filter(Boolean);
  const cpu = evs.map((e) => e.cpuTime), wall = evs.map((e) => e.wallTime);
  const outcomes = {}, exceptions = {};
  for (const e of evs) {
    outcomes[e.outcome] = (outcomes[e.outcome] ?? 0) + 1;
    for (const x of e.exceptions ?? []) { const m = `${x.name}: ${x.message}`.slice(0, 120); exceptions[m] = (exceptions[m] ?? 0) + 1; }
  }
  const suspectKilled = countSuspectKilled(items.map((i) => ({ ...i, hasEvent: Boolean(i.ev) })));
  for (const i of items.filter((x) => !x.ev)) {
    const k = i.error ? "no event (fetch failed)" : i.status === 200 ? "no event" : `no event (HTTP ${i.status})`;
    outcomes[k] = (outcomes[k] ?? 0) + 1;
  }
  // The Worker logs several lines per request (entry first, so killed requests have it): merge them.
  const logs = evs.map((e) => mergeLogs(e.logs));
  const isolates = new Set(logs.filter(Boolean).map((l) => l.iso)).size;
  const inst = logs.filter((l) => l?.inst).length;
  const warmCpu = evs.filter((_, i) => logs[i] && !logs[i].inst && !logs[i].built).map((e) => e.cpuTime);
  // A request stopped for exceeding the CPU limit (exceededCpu) did not finish its work: the
  // per-render figures use finished (ok) requests only.
  const okCpu = evs.filter((e) => e.outcome === "ok").map((e) => e.cpuTime);
  // First request in its isolate (seq 1: cold code, WASM instantiation) against later ones.
  const firstReq = evs.filter((_, i) => logs[i]?.first === true).map((e) => e.cpuTime);
  const laterReq = evs.filter((_, i) => logs[i]?.first === false).map((e) => e.cpuTime);
  const row = {
    path: ep.path, k: ep.k,
    ...summarize(cpu), killed: outcomes.exceededCpu ?? 0, suspectKilled, exceptions, wallMedian: percentile(wall, 0.5), outcomes, isolates, instantiated: inst,
    okN: okCpu.length, okMedian: percentile(okCpu, 0.5), okP90: percentile(okCpu, 0.9),
    firstReqN: firstReq.length, firstMedian: percentile(firstReq, 0.5), laterReqN: laterReq.length, laterReqMedian: percentile(laterReq, 0.5),
    warmMedian: percentile(warmCpu, 0.5),
    clientMedian: r1(percentile(items.map((i) => i.clientMs).filter((x) => x !== undefined), 0.5)),
  };
  // The isolate's first 1920x1080 render (r = 0) against later ones: the cold-code cost.
  const firstCpu = evs.filter((e, i) => logs[i]?.r === 0 && e.outcome === "ok").map((e) => e.cpuTime);
  const laterCpu = evs.filter((e, i) => logs[i]?.r > 0 && e.outcome === "ok").map((e) => e.cpuTime);
  if (ep.k >= 1 && !ep.path.startsWith("/build") && !ep.path.startsWith("/tiny")) {
    row.firstRender = firstCpu;
    row.laterMedian = percentile(laterCpu, 0.5);
  }
  if (ep.k > 1 && okCpu.length) { row.perRenderMedian = r1(row.okMedian / ep.k); row.perRenderMin = r1(Math.min(...okCpu) / ep.k); }
  return row;
}

// ---- Strips (Task 11 round 23 X2) ----

/** A strip child's request id (`<parent id>.c<k>`, as worker.ts's /strips makes it): its parent and index. */
export function childId(id) {
  const m = /^(.+)\.c(\d+)$/.exec(id ?? "");
  return m ? { parent: m[1], k: Number(m[2]) } : undefined;
}

/**
 * The strips endpoint's figures. `items`: one per request sent, { ev (the parent's tail event or
 * undefined), children (the tail events of its child invocations) }; `n` is the strips asked for.
 * The Free plan's 10 ms applies per invocation, if Cloudflare counts each child on its own: that is
 * what these figures show (`over10`, `childKilled`).
 */
export function buildStripRow(items, n) {
  const parents = items.map((i) => i.ev).filter(Boolean);
  const kids = items.flatMap((i) => i.children ?? []);
  const maxChild = items.filter((i) => i.children?.length).map((i) => Math.max(...i.children.map((e) => e.cpuTime)));
  // Children the parent saw fail (`failed: [{ k, status, error }]` in its log): their tail events may
  // be missing too, so the parent's word is the count.
  let failedChildren = 0;
  const failReasons = {};
  for (const i of items) {
    for (const f of (i.ev && mergeLogs(i.ev.logs)?.failed) ?? []) {
      failedChildren++;
      const key = `${f.status} ${String(f.error).slice(0, 80)}`;
      failReasons[key] = (failReasons[key] ?? 0) + 1;
    }
  }
  // Pump errors after the 200 went out (a child body not the length its header says): the client got a
  // cut-off body. The parent logs `streamError` from its waitUntil.
  let streamErrors = 0;
  const streamErrorReasons = {};
  for (const i of items) {
    const e = i.ev && mergeLogs(i.ev.logs)?.streamError;
    if (!e) continue;
    streamErrors++;
    const key = String(e).slice(0, 80);
    streamErrorReasons[key] = (streamErrorReasons[key] ?? 0) + 1;
  }
  let same = 0;
  for (const i of items) {
    const p = i.ev && mergeLogs(i.ev.logs)?.iso;
    for (const c of i.children ?? []) if (p && mergeLogs(c.logs)?.iso === p) same++;
  }
  return {
    parent: summarize(parents.map((e) => e.cpuTime)),
    child: summarize(kids.map((e) => e.cpuTime)),
    maxChild,
    maxChildMedian: percentile(maxChild, 0.5),
    childKilled: kids.filter((e) => e.outcome === "exceededCpu").length,
    parentKilled: parents.filter((e) => e.outcome === "exceededCpu").length,
    over10: kids.filter((e) => e.cpuTime > 10).length,
    missingChildren: items.reduce((a, i) => a + Math.max(0, n - (i.children?.length ?? 0)), 0),
    childSameIsolate: same,
    childIsolates: new Set(kids.map((e) => mergeLogs(e.logs)?.iso).filter(Boolean)).size,
    parentWallMedian: percentile(parents.map((e) => e.wallTime), 0.5),
    failedChildren,
    failReasons,
    streamErrors,
    streamErrorReasons,
  };
}

/**
 * Requests answered with something other than 200, or not at all, grouped by status, the start of the
 * body and the `x-pigment-build` header, with the rounds they were sent in (an old version answering
 * early in a run, during a rollout, shows as its build in the first rounds). `items`: { status, round,
 * note (body start), build, error }.
 */
export function httpErrors(items) {
  const groups = new Map();
  for (const i of items) {
    let key;
    if (i.error) key = `fetch failed: ${String(i.error).slice(0, 80)}`;
    else if (i.status !== undefined && i.status !== 200) key = `${i.status} ${JSON.stringify(i.note ?? "")} build ${i.build ?? "-"}`;
    else continue;
    const g = groups.get(key) ?? { key, count: 0, rounds: [] };
    g.count++;
    g.rounds.push(i.round);
    groups.set(key, g);
  }
  return [...groups.values()];
}
