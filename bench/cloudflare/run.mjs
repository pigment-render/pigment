// Pigment's Cloudflare CPU bench: Seedwall nebula violet 1920x1080, Turbo, PNG `encode: "speed"`,
// in the deployed Worker `pigment-cpu-test`, timed by Cloudflare's own cpuTime (see README.md).
//
//   node bench/cloudflare/run.mjs [--requests 40] [--gap 250] [--deploy] [--no-build] [--only a,b] [--no-save]
//                                 [--sequential] [--label NAME] [--compare LABEL]
//   node bench/cloudflare/run.mjs --diff LABEL_A LABEL_B     (no requests: diff two saved runs)
//
// 1. --deploy: deploy.mjs first (builds the WASM, deploys, saves the URL).
// 2. Starts `wrangler tail pigment-cpu-test --format json`.
// 3. Sends --requests (1 to 200) GETs per endpoint, one at a time, --gap ms apart, each with a unique
//    `?id=` and on its own connection. The endpoints are interleaved (round 1 of every endpoint, then
//    round 2, ...) so drift in the machine hits them all equally; --sequential does one endpoint at a time.
// 4. Stops the tail once every request's event has arrived (or after a timeout).
// 5. Keeps only the events whose `id` this run sent, so outside requests are ignored.
// 6. Prints per endpoint: cpuTime n, min, p25, median, trimmed mean (10% off each end), p90, max;
//    the count of exceededCpu kills; wallTime median; outcomes; per render cpu for the K-render
//    probes; cpuTime of the isolate's first request against later ones; and how many isolates served.
// 7. Appends one JSON line (git SHA, date, optional label, the table) to bench/cloudflare/results.jsonl.
// 8. --compare LABEL: also prints a diff against the latest saved run labelled LABEL (use --label to
//    name this run so a later run can compare against it).
// URL: PIGMENT_CF_URL, else bench/cloudflare/.local.json (written by deploy.mjs; git-ignored).
import { execFileSync, spawn } from "node:child_process";
import { appendFileSync, closeSync, existsSync, mkdtempSync, openSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { deploy, LOCAL } from "./deploy.mjs";
import { compareWarnings, countSuspectKilled, diffRows, mergeLogs, percentile as q, summarize } from "./stats.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = resolve(HERE, "../..");
const WRANGLER = join(REPO, "bench/node_modules/.bin/wrangler");
const RESULTS = join(HERE, "results.jsonl");

const argv = process.argv.slice(2);
const opt = (name, dflt) => {
  const i = argv.indexOf(name);
  if (i < 0) return dflt;
  const v = argv[i + 1];
  if (v === undefined || v.startsWith("--")) { console.error(`${name} needs a value`); process.exit(2); }
  return v;
};
const MAX_REQUESTS = 200;
const REQUESTS = Number(opt("--requests", 40));
if (!Number.isInteger(REQUESTS) || REQUESTS < 1 || REQUESTS > MAX_REQUESTS) { console.error(`--requests must be a whole number from 1 to ${MAX_REQUESTS}`); process.exit(2); }
const GAP_MS = Number(opt("--gap", 250));
if (!Number.isFinite(GAP_MS) || GAP_MS < 0) { console.error("--gap must be a number of ms, 0 or more"); process.exit(2); }
const LABEL = opt("--label", undefined);
const COMPARE = opt("--compare", undefined);
const SEQUENTIAL = argv.includes("--sequential");
const ONLY = opt("--only", undefined)?.split(",");

// name, path, renders (or builds) per request: cpu/K is the per-render cost.
// Order matters on the Free plan: once a Worker overruns 10 ms consistently, Cloudflare starts
// stopping its requests (exceededCpu), so the real request goes before the heavy K-render probes.
const ALL = [
  { name: "noop", path: "/noop", k: 0 },
  { name: "init", path: "/init", k: 0 },
  { name: "tiny", path: "/tiny?discard=1", k: 1 },
  { name: "calib sha", path: "/calib?kind=sha", k: 0 },
  { name: "calib js", path: "/calib?kind=js", k: 0 },
  { name: "build", path: "/build", k: 1 },
  { name: "full discard", path: "/?discard=1", k: 1 },
  { name: "full (PNG body)", path: "/", k: 1 },
  { name: "rgba (render only)", path: "/rgba?discard=1", k: 1 },
  { name: "prebuilt n=1", path: "/prebuilt?discard=1", k: 1 },
  { name: "prebuilt n=3", path: "/prebuilt?discard=1&n=3", k: 3 },
  { name: "prebuilt n=10", path: "/prebuilt?discard=1&n=10", k: 10 },
  { name: "build n=10", path: "/build?n=10", k: 10 },
];
const ENDPOINTS = ONLY ? ALL.filter((e) => ONLY.includes(e.name)) : ALL;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const r1 = (x) => (x === undefined ? undefined : Math.round(x * 10) / 10);

/** Saved runs, oldest first (unreadable lines are skipped). */
function savedRuns() {
  if (!existsSync(RESULTS)) return [];
  return readFileSync(RESULTS, "utf8").split("\n").filter(Boolean).flatMap((l) => { try { return [JSON.parse(l)]; } catch { return []; } });
}
const latestWithLabel = (label) => savedRuns().filter((r) => r.label === label).pop();

function printDiff(baseLabel, baseRun, curLabel, rowsB) {
  const d = diffRows(baseRun.endpoints, rowsB);
  const f = (c) => (c ? `${c.a}->${c.b} (${c.delta >= 0 ? "+" : ""}${c.delta}${c.pct === undefined ? "" : `, ${c.pct >= 0 ? "+" : ""}${c.pct}%`})` : "-");
  console.log(`\ndiff: ${baseLabel} (${baseRun.date?.slice(0, 16)}, ${baseRun.requests} req) -> ${curLabel}, cpu ms`);
  for (const r of d) {
    console.log(`${r.name.padEnd(20)} med ${f(r.median)}  trimmed ${f(r.trimmed)}  min ${f(r.min)}  p25 ${f(r.p25)}  p90 ${f(r.p90)}`);
    if (r.firstMedian || r.laterReqMedian) console.log(`${"".padEnd(20)} first-in-isolate med ${f(r.firstMedian)}  later requests med ${f(r.laterReqMedian)}`);
  }
  if (!d.length) console.log("(no endpoints in common)");
}

function git(...a) {
  try { return execFileSync("git", a, { cwd: REPO, encoding: "utf8" }).trim(); } catch { return undefined; }
}

/** Splits wrangler's pretty-printed JSON stream into objects (tracks braces outside strings). */
function jsonStream(onObject) {
  let buf = "", depth = 0, inStr = false, esc = false, start = -1, pos = 0;
  return (chunk) => {
    buf += chunk;
    for (; pos < buf.length; pos++) {
      const c = buf[pos];
      if (inStr) { if (esc) esc = false; else if (c === "\\") esc = true; else if (c === "\"") inStr = false; continue; }
      if (c === "\"" && depth > 0) inStr = true;
      else if (c === "{") { if (depth++ === 0) start = pos; }
      else if (c === "}" && depth > 0 && --depth === 0) {
        try { onObject(JSON.parse(buf.slice(start, pos + 1))); } catch { /* not an event */ }
        buf = buf.slice(pos + 1); pos = -1; start = -1;
      }
    }
    if (depth === 0) { buf = ""; pos = 0; }
  };
}

// The tail writes to a temp file, not a pipe (piped, wrangler stopped emitting events mid-run);
// poll() parses what has arrived so far.
function startTail(onEvent) {
  if (!existsSync(WRANGLER)) throw new Error("wrangler is missing: run npm install in bench/");
  const dir = mkdtempSync(join(tmpdir(), "pigment-cf-tail-"));
  const file = join(dir, "tail.jsonl");
  const fd = openSync(file, "w");
  const child = spawn(WRANGLER, ["tail", "pigment-cpu-test", "--format", "json"], {
    cwd: HERE, env: { ...process.env, WRANGLER_HIDE_BANNER: "true", WRANGLER_SEND_METRICS: "false" }, stdio: ["ignore", fd, fd],
  });
  closeSync(fd);
  const parse = jsonStream(onEvent);
  let read = 0;
  const poll = () => {
    const buf = readFileSync(file);
    if (buf.length > read) { parse(buf.subarray(read).toString("utf8")); read = buf.length; }
  };
  let exited = false, spawnError;
  child.on("exit", () => { exited = true; });
  child.on("error", (e) => { exited = true; spawnError = e; });
  // The temp file holds raw tail events (client IPs, headers): remove it and the tail on any exit.
  let cleaned = false;
  const cleanup = () => {
    if (cleaned) return;
    cleaned = true;
    if (!exited) { try { child.kill("SIGKILL"); } catch { /* gone */ } }
    if (!process.env.TAIL_KEEP) rmSync(dir, { recursive: true, force: true });
    else console.error(`tail output kept in ${file}`);
  };
  process.on("exit", cleanup);
  const ready = (async () => {
    // wrangler prints nothing in JSON mode once connected: give the websocket time to open.
    for (let t = 0; t < 10; t++) { await sleep(1000); if (spawnError) throw new Error(`wrangler tail could not start: ${spawnError.message}`); if (exited) throw new Error(`wrangler tail exited: ${readFileSync(file, "utf8").replace(/https:\/\/[^\s]+\.workers\.dev/g, "<url>").slice(0, 2000)}`); }
  })();
  const stop = async () => {
    child.kill("SIGINT");
    for (let t = 0; t < 20 && !exited; t++) await sleep(100);
    if (!exited) child.kill("SIGKILL");
    if (!cleaned) poll();
    cleanup();
  };
  return { ready, poll, stop };
}

async function main() {
  const diffAt = argv.indexOf("--diff");
  if (diffAt >= 0) {
    const [la, lb] = [argv[diffAt + 1], argv[diffAt + 2]];
    const a = la && latestWithLabel(la), b = lb && latestWithLabel(lb);
    if (!a || !b) throw new Error(`--diff needs two labels that exist in results.jsonl (${!a ? la : lb} not found)`);
    return printDiff(la, a, lb, b.endpoints);
  }
  // Fail before sending anything if the run to compare against is missing.
  const baseRun = COMPARE ? latestWithLabel(COMPARE) : undefined;
  if (COMPARE && !baseRun) throw new Error(`--compare ${COMPARE}: no run with that label in results.jsonl (save one with --label ${COMPARE})`);
  let url = process.env.PIGMENT_CF_URL;
  if (argv.includes("--deploy")) url = deploy({ noBuild: argv.includes("--no-build") });
  url ??= existsSync(LOCAL) ? JSON.parse(readFileSync(LOCAL, "utf8")).url : undefined;
  if (!url) throw new Error("no Worker URL: run with --deploy, or set PIGMENT_CF_URL");

  const tag = Math.random().toString(36).slice(2, 8);
  const sent = new Map(); // id -> { ep, clientMs, status, bytes }
  const events = new Map(); // id -> tail event
  // Ctrl-C, a closed terminal or a kill: stop the tail and remove its temp file, then exit. Registered
  // before the tail starts, and repeated signals are ignored so a second Ctrl-C cannot cut cleanup short.
  let stopping = false, tail;
  for (const sig of ["SIGINT", "SIGTERM", "SIGHUP"]) {
    process.on(sig, () => {
      if (stopping) return;
      stopping = true;
      console.error(`${sig}: stopping the tail`);
      (tail ? tail.stop() : Promise.resolve()).finally(() => process.exit(130));
    });
  }
  tail = startTail((ev) => {
    const u = ev?.event?.request?.url;
    if (!u) return;
    const id = new URL(u).searchParams.get("id");
    if (id && sent.has(id)) events.set(id, ev);
  });
  try {
    await tail.ready;
    console.error(`run ${tag}: ${REQUESTS} requests x ${ENDPOINTS.length} endpoints, ${GAP_MS} ms apart, ${SEQUENTIAL ? "one endpoint at a time" : "interleaved"}`);
    const order = SEQUENTIAL
      ? ENDPOINTS.flatMap((ep) => Array.from({ length: REQUESTS }, (_, i) => [ep, i]))
      : Array.from({ length: REQUESTS }, (_, i) => ENDPOINTS.map((ep) => [ep, i])).flat();
    let count = 0;
    for (const [ep, i] of order) {
      const id = `${tag}-${ALL.indexOf(ep)}-${i}`;
      const sep = ep.path.includes("?") ? "&" : "?";
      sent.set(id, { ep });
      const t0 = performance.now();
      try {
        // A new connection per request: on one kept-alive connection the tail stopped reporting
        // most events after about ten requests. Real visitors arrive on their own connections too.
        const r = await fetch(`${url}${ep.path}${sep}id=${id}`, { headers: { connection: "close" } });
        const body = await r.arrayBuffer();
        Object.assign(sent.get(id), { clientMs: performance.now() - t0, status: r.status, bytes: body.byteLength });
      } catch (e) {
        Object.assign(sent.get(id), { error: String(e) });
      }
      await sleep(GAP_MS);
      if (++count % 50 === 0) process.stderr.write(`  ${count}/${order.length} sent\n`);
    }
    process.stderr.write(`  ${order.length}/${order.length} sent\n`);
    // Events arrive a few seconds late; wait for those still expected (requests that reached the
    // Worker), at most 60 s.
    const expected = [...sent].filter(([, s]) => !s.error).map(([id]) => id);
    for (let t = 0; t < 60 && expected.some((id) => !events.has(id)); t++) { await sleep(1000); tail.poll(); }
  } finally {
    await tail.stop();
  }

  const rows = {};
  for (const ep of ENDPOINTS) {
    const ids = [...sent].filter(([, s]) => s.ep === ep).map(([id]) => id);
    const evs = ids.map((id) => events.get(id)).filter(Boolean);
    const cpu = evs.map((e) => e.cpuTime), wall = evs.map((e) => e.wallTime);
    const outcomes = {}, exceptions = {};
    for (const e of evs) {
      outcomes[e.outcome] = (outcomes[e.outcome] ?? 0) + 1;
      for (const x of e.exceptions ?? []) { const m = `${x.name}: ${x.message}`.slice(0, 120); exceptions[m] = (exceptions[m] ?? 0) + 1; }
    }
    const suspectKilled = countSuspectKilled(ids.map((id) => ({ ...sent.get(id), hasEvent: events.has(id) })));
    for (const id of ids.filter((x) => !events.has(x))) {
      const s = sent.get(id);
      const k = s.error ? "no event (fetch failed)" : s.status === 200 ? "no event" : `no event (HTTP ${s.status})`;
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
      ...summarize(cpu), killed: outcomes.exceededCpu ?? 0, suspectKilled, exceptions, wallMedian: wall.length ? q(wall, 0.5) : undefined, outcomes, isolates, instantiated: inst,
      okN: okCpu.length, okMedian: okCpu.length ? q(okCpu, 0.5) : undefined, okP90: okCpu.length ? q(okCpu, 0.9) : undefined,
      firstReqN: firstReq.length, firstMedian: percentile(firstReq, 0.5), laterReqN: laterReq.length, laterReqMedian: percentile(laterReq, 0.5),
      warmMedian: warmCpu.length ? q(warmCpu, 0.5) : undefined,
      clientMedian: r1(q(ids.map((id) => sent.get(id).clientMs).filter((x) => x !== undefined), 0.5)),
    };
    // The isolate's first 1920x1080 render (r = 0) against later ones: the cold-code cost.
    const firstCpu = evs.filter((e, i) => logs[i]?.r === 0 && e.outcome === "ok").map((e) => e.cpuTime);
    const laterCpu = evs.filter((e, i) => logs[i]?.r > 0 && e.outcome === "ok").map((e) => e.cpuTime);
    if (ep.k >= 1 && !ep.path.startsWith("/build") && !ep.path.startsWith("/tiny")) {
      row.firstRender = firstCpu;
      row.laterMedian = laterCpu.length ? q(laterCpu, 0.5) : undefined;
    }
    if (ep.k > 1 && okCpu.length) { row.perRenderMedian = r1(row.okMedian / ep.k); row.perRenderMin = r1(Math.min(...okCpu) / ep.k); }
    rows[ep.name] = row;
  }

  const pad = (s, n) => String(s ?? "-").padStart(n);
  console.log(`\ncpuTime and wallTime in ms (Cloudflare's tail); ${REQUESTS} requests per endpoint; run ${tag}`);
  console.log(`${"endpoint".padEnd(20)}${pad("n", 4)}${pad("min", 6)}${pad("p25", 6)}${pad("med", 6)}${pad("trim", 7)}${pad("p90", 6)}${pad("max", 6)}${pad("kill", 5)}${pad("kill?", 6)}${pad("ok med", 7)}${pad("/K", 6)}${pad("wall med", 9)}${pad("isol", 6)}${pad("inst", 6)}  outcomes`);
  for (const [name, r] of Object.entries(rows)) {
    console.log(`${name.padEnd(20)}${pad(r.n, 4)}${pad(r.min, 6)}${pad(r.p25, 6)}${pad(r.median, 6)}${pad(r.trimmed, 7)}${pad(r.p90, 6)}${pad(r.max, 6)}${pad(r.killed, 5)}${pad(r.suspectKilled, 6)}${pad(r.okMedian, 7)}${pad(r.perRenderMedian, 6)}${pad(r.wallMedian, 9)}${pad(r.isolates, 6)}${pad(r.instantiated, 6)}  ${Object.entries(r.outcomes).map(([k, v]) => `${k} ${v}`).join(", ")}`);
  }
  for (const [name, r] of Object.entries(rows)) if (r.firstReqN) console.log(`${name}: first request in an isolate (${r.firstReqN}) median ${r.firstMedian} ms; later requests (${r.laterReqN}) median ${r.laterReqMedian ?? "-"} ms`);
  for (const [name, r] of Object.entries(rows)) if (r.firstRender?.length) console.log(`${name}: isolate's first render ${r.firstRender.join(", ")} ms; later requests median ${r.laterMedian ?? "-"} ms`);
  for (const [name, r] of Object.entries(rows)) for (const [m, c] of Object.entries(r.exceptions)) console.log(`exception x${c} in ${name}: ${m}`);
  console.log("n, min, p25, med, trim, p90, max: every request with an event, killed (exceededCpu) ones included; percentiles are nearest rank; trim is the mean without the lowest and highest 10%. kill: requests whose event says exceededCpu. kill?: requests with no event and a non-200 answer (probably stopped too; their cpuTime is not in the statistics).");
  console.log("ok med: median cpu of the requests that finished (outcome ok). /K: ok med / renders per request. isol: distinct isolates. inst: requests that instantiated the WASM.");

  const allIsolates = new Set([...events.values()].map((e) => { try { return mergeLogs(e.logs)?.iso; } catch { return undefined; } }).filter(Boolean)).size;
  const line = {
    date: new Date().toISOString(), sha: git("rev-parse", "HEAD"), dirty: Boolean(git("status", "--porcelain", "--untracked-files=no", "--", ".", ":(exclude)bench/cloudflare/results.jsonl")),
    wrangler: execFileSync(WRANGLER, ["--version"], { encoding: "utf8" }).trim().split("\n").pop(),
    requests: REQUESTS, gapMs: GAP_MS, run: tag, ...(LABEL ? { label: LABEL } : {}), interleaved: !SEQUENTIAL, isolates: allIsolates, endpoints: rows,
  };
  console.log(`isolates seen across the run: ${allIsolates}`);
  if (baseRun) {
    for (const w of compareWarnings(baseRun, line)) console.log(`warning: ${w}`);
    printDiff(COMPARE, baseRun, LABEL ?? tag, rows);
  }
  if (!argv.includes("--no-save")) {
    appendFileSync(RESULTS, `${JSON.stringify(line)}\n`);
    console.error(`appended to ${RESULTS}`);
  }
}

main().catch((e) => { console.error(String(e.message ?? e)); process.exit(1); });
