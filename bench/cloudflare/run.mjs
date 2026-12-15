// Pigment's Cloudflare CPU bench: Seedwall nebula violet 1920x1080, Turbo, PNG `encode: "speed"`,
// in the deployed Worker `pigment-cpu-test`, timed by Cloudflare's own cpuTime (see README.md).
//
//   node bench/cloudflare/run.mjs [--requests 40] [--gap 250] [--deploy] [--no-build] [--only a,b] [--no-save]
//
// 1. --deploy: deploy.mjs first (builds the WASM, deploys, saves the URL).
// 2. Starts `wrangler tail pigment-cpu-test --format json`.
// 3. Sends --requests GETs per endpoint, one at a time, --gap ms apart, each with a unique `?id=`
//    and on its own connection.
// 4. Stops the tail once every request's event has arrived (or after a timeout).
// 5. Keeps only the events whose `id` this run sent, so outside requests are ignored.
// 6. Prints per endpoint: cpuTime n, min, median, p90, max; wallTime median; outcomes; per render
//    cpu for the K-render probes; and how many isolates served the requests.
// 7. Appends one JSON line (git SHA, date, the table) to bench/cloudflare/results.jsonl.
// URL: PIGMENT_CF_URL, else bench/cloudflare/.local.json (written by deploy.mjs; git-ignored).
import { execFileSync, spawn } from "node:child_process";
import { appendFileSync, closeSync, existsSync, mkdtempSync, openSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { deploy, LOCAL } from "./deploy.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = resolve(HERE, "../..");
const WRANGLER = join(REPO, "bench/node_modules/.bin/wrangler");
const RESULTS = join(HERE, "results.jsonl");

const argv = process.argv.slice(2);
const opt = (name, dflt) => { const i = argv.indexOf(name); return i >= 0 ? argv[i + 1] : dflt; };
const REQUESTS = Number(opt("--requests", 40));
const GAP_MS = Number(opt("--gap", 250));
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
const q = (xs, p) => { const s = [...xs].sort((a, b) => a - b); return s[Math.min(s.length - 1, Math.floor(p * (s.length - 1) + 0.5))]; };
const r1 = (x) => (x === undefined ? undefined : Math.round(x * 10) / 10);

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
  let url = process.env.PIGMENT_CF_URL;
  if (argv.includes("--deploy")) url = deploy({ noBuild: argv.includes("--no-build") });
  url ??= existsSync(LOCAL) ? JSON.parse(readFileSync(LOCAL, "utf8")).url : undefined;
  if (!url) throw new Error("no Worker URL: run with --deploy, or set PIGMENT_CF_URL");

  const tag = Math.random().toString(36).slice(2, 8);
  const sent = new Map(); // id -> { ep, clientMs, status, bytes }
  const events = new Map(); // id -> tail event
  const tail = startTail((ev) => {
    const u = ev?.event?.request?.url;
    if (!u) return;
    const id = new URL(u).searchParams.get("id");
    if (id && sent.has(id)) events.set(id, ev);
  });
  // Ctrl-C, a closed terminal or a kill: stop the tail and remove its temp file, then exit.
  for (const sig of ["SIGINT", "SIGTERM", "SIGHUP"]) {
    process.once(sig, () => { console.error(`${sig}: stopping the tail`); tail.stop().finally(() => process.exit(130)); });
  }
  try {
    await tail.ready;
    console.error(`run ${tag}: ${REQUESTS} requests x ${ENDPOINTS.length} endpoints, ${GAP_MS} ms apart`);
    for (const ep of ENDPOINTS) {
      for (let i = 0; i < REQUESTS; i++) {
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
      }
      process.stderr.write(`  ${ep.name}: sent\n`);
    }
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
    for (const id of ids.filter((x) => !events.has(x))) {
      const s = sent.get(id);
      const k = s.error ? "no event (fetch failed)" : s.status === 200 ? "no event" : `no event (HTTP ${s.status})`;
      outcomes[k] = (outcomes[k] ?? 0) + 1;
    }
    const logs = evs.map((e) => { try { return JSON.parse(e.logs?.[0]?.message?.[0] ?? "null"); } catch { return null; } });
    const isolates = new Set(logs.filter(Boolean).map((l) => l.iso)).size;
    const inst = logs.filter((l) => l?.inst).length;
    const warmCpu = evs.filter((_, i) => logs[i] && !logs[i].inst && !logs[i].built).map((e) => e.cpuTime);
    // A request stopped for exceeding the CPU limit (exceededCpu) did not finish its work: the
    // per-render figures use finished (ok) requests only.
    const okCpu = evs.filter((e) => e.outcome === "ok").map((e) => e.cpuTime);
    const row = {
      path: ep.path, k: ep.k, n: cpu.length,
      min: cpu.length ? Math.min(...cpu) : undefined, median: cpu.length ? q(cpu, 0.5) : undefined, p90: cpu.length ? q(cpu, 0.9) : undefined,
      max: cpu.length ? Math.max(...cpu) : undefined, exceptions, wallMedian: wall.length ? q(wall, 0.5) : undefined, outcomes, isolates, instantiated: inst,
      okN: okCpu.length, okMedian: okCpu.length ? q(okCpu, 0.5) : undefined, okP90: okCpu.length ? q(okCpu, 0.9) : undefined,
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
  console.log(`${"endpoint".padEnd(20)}${pad("n", 4)}${pad("min", 6)}${pad("med", 6)}${pad("p90", 6)}${pad("max", 6)}${pad("ok med", 7)}${pad("/K", 6)}${pad("wall med", 9)}${pad("isol", 6)}${pad("inst", 6)}  outcomes`);
  for (const [name, r] of Object.entries(rows)) {
    console.log(`${name.padEnd(20)}${pad(r.n, 4)}${pad(r.min, 6)}${pad(r.median, 6)}${pad(r.p90, 6)}${pad(r.max, 6)}${pad(r.okMedian, 7)}${pad(r.perRenderMedian, 6)}${pad(r.wallMedian, 9)}${pad(r.isolates, 6)}${pad(r.instantiated, 6)}  ${Object.entries(r.outcomes).map(([k, v]) => `${k} ${v}`).join(", ")}`);
  }
  for (const [name, r] of Object.entries(rows)) if (r.firstRender?.length) console.log(`${name}: isolate's first render ${r.firstRender.join(", ")} ms; later requests median ${r.laterMedian ?? "-"} ms`);
  for (const [name, r] of Object.entries(rows)) for (const [m, c] of Object.entries(r.exceptions)) console.log(`exception x${c} in ${name}: ${m}`);
  console.log("n, min, med, p90, max: every request with an event, killed (exceededCpu) ones included; percentiles are nearest rank.");
  console.log("ok med: median cpu of the requests that finished (outcome ok). /K: ok med / renders per request. isol: distinct isolates. inst: requests that instantiated the WASM.");

  const allIsolates = new Set([...events.values()].map((e) => { try { return JSON.parse(e.logs?.[0]?.message?.[0]).iso; } catch { return undefined; } }).filter(Boolean)).size;
  const line = {
    date: new Date().toISOString(), sha: git("rev-parse", "HEAD"), dirty: Boolean(git("status", "--porcelain", "--untracked-files=no", "--", ".", ":(exclude)bench/cloudflare/results.jsonl")),
    wrangler: execFileSync(WRANGLER, ["--version"], { encoding: "utf8" }).trim().split("\n").pop(),
    requests: REQUESTS, gapMs: GAP_MS, run: tag, isolates: allIsolates, endpoints: rows,
  };
  console.log(`isolates seen across the run: ${allIsolates}`);
  if (!argv.includes("--no-save")) {
    appendFileSync(RESULTS, `${JSON.stringify(line)}\n`);
    console.error(`appended to ${RESULTS}`);
  }
}

main().catch((e) => { console.error(String(e.message ?? e)); process.exit(1); });
