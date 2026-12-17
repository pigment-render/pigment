// Pigment's Cloudflare CPU bench Worker (`pigment-cpu-test`): Seedwall's nebula violet 1920x1080,
// drawn through @pigment/render (this repo's packages/render source, bundled by wrangler) and
// rendered with the WASM web build, Turbo, PNG `encode: "speed"`. See README.md.
//
// Every path takes `?id=` (ignored here; bench/cloudflare/run.mjs matches tail events by it).
//
//   /noop               trivial reply (the request baseline)
//   /init               loadPigment only (WASM instantiation on a fresh isolate, else nothing)
//   /tiny?n=K           renderPng of a 64x64 scene K times (a cheap WASM call: instantiation and
//                       call overhead, almost no pixels)
//   /build?n=K          scene building only (JS), K times; returns the command-buffer length
//   /rgba?n=K           render only (no encode) of the cached command buffer, K times
//   /prebuilt?n=K       renderPng of the cached command buffer, K times (render + encode)
//   /                   build + renderPng, returns the PNG (the real request)
//   /warm               trivial reply with the isolate's state: first request or not, and whether the
//                       package's optional `prepare()` ran at global scope (see below)
//   /calib?kind=sha     SHA-256 of 16 MiB in native code (BoringSSL): CPU speed with no JIT involved
//   /calib?kind=js      a 5M-step xorshift loop in JS (optimised on-stack within the request)
//   /strips?n=6         the picture in n horizontal strips (2 to 16, else 400): the parent calls the
//                       `Strip` entrypoint n times at once through `ctx.exports` (loopback service
//                       bindings, each call its own invocation), each child builds the scene and
//                       renders and encodes its rows as a strip, and the parent streams the PNG
//                       stitched from them without re-encoding (always the body: no `discard`).
//                       `child=rust` (round 24): each child calls renderNebulaStrip (the nebula
//                       build: the scene built in Rust, one WASM call, no JS scene building).
//                       `child=cached` or `noop` measure the transfer or the fan-out alone. Each
//                       child's request carries `?id=<parent id>.c<k>`, so run.mjs matches the
//                       children's tail events (their own cpuTime) to the parent; failed children
//                       are logged by the parent as `failed: [{ k, status, error }]`. Each child
//                       checks its own body against its strip header's length before it answers
//                       (500 otherwise); the parent checks the total (FixedLengthStream) and each
//                       child's Content-Length when one arrives.
//
// Every response carries `x-pigment-build` and every invocation logs `build`: the deploy's id
// (deploy.mjs), so a run can tell an old version answering during a rollout.
//
// `discard=1` returns the PNG (or RGBA) length instead of the body, keeping the 6.2 MB response
// out of the request. The command buffer is built once per isolate and cached; the request that
// builds it logs `built: true`.
//
// Each request logs JSON lines (visible in `wrangler tail`; run.mjs merges them): at entry the
// isolate's random id, this request's sequence number in that isolate and whether it is the
// isolate's first; then whether the WASM was instantiated by it and how many 1920x1080 renders the
// isolate had done before it (`r`); at the end `built` if it built the command buffer.
// Timers are frozen inside a Worker, so all timing comes from the tail's cpuTime/wallTime.
import wasmModule from "../../packages/render/wasm/web/pigment_wasm_bg.wasm";
// The nebula build (round 23 X1): the renderer plus Seedwall's nebula built in Rust, for `child=rust`.
import nebulaModule from "../../packages/render/wasm/nebula/web/pigment_wasm_bg.wasm";
import * as internal from "../../packages/render/src/internal.ts";
import { PigmentCanvas, loadPigment, type PigmentApi } from "../../packages/render/src/internal.ts";
import { loadNebula, prepareNebula, renderNebulaStripWith } from "../../packages/render/src/nebula.ts";
// `seedwall-nebula` and `seedwall-rng` are aliased at deploy time to the Seedwall checkout (deploy.mjs, SEEDWALL_DIR).
import { nebula } from "seedwall-nebula";
import { createRng } from "seedwall-rng";
import { WorkerEntrypoint } from "cloudflare:workers";
import { splitRows } from "../../packages/render/src/strips.ts";

const W = 1920, H = 1080;
type Params = Record<string, string | number | boolean>;
const gen = nebula as unknown as {
  params: Record<string, { default: string | number | boolean }>;
  presets: { id: string; params: Params }[];
  draw: (p: Params, s: { w: number; h: number }, rng: () => number, c: unknown) => void;
};

function params(id: string): Params {
  const p: Params = Object.fromEntries(Object.entries(gen.params).map(([k, d]) => [k, d.default]));
  const preset = gen.presets.find((x) => x.id === id);
  if (!preset) throw new Error(`preset ${id} missing`);
  return { ...p, ...preset.params };
}

// As bench/scenes/nebula.ts: params rebuilt per draw, rng seeded from p.seed.
function build(): Uint8Array {
  const c = new PigmentCanvas(W, H);
  const p = params("violet");
  gen.draw(p, { w: c.width, h: c.height }, createRng(p.seed as number), c);
  return c.finish().cmds;
}

function buildTiny(): Uint8Array {
  const c = new PigmentCanvas(64, 64);
  c.fill({ kind: "rect", x: 0, y: 0, w: 64, h: 64 }, { kind: "solid", color: "#3a1d5c" });
  c.fill({ kind: "ellipse", cx: 32, cy: 32, rx: 20, ry: 20 }, { kind: "solid", color: "#ffffff", opacity: 0.5 });
  return c.finish().cmds;
}

// Calibration work with a fixed size, also timed on the Mac (README.md): its cpuTime ratio is the
// machine's speed alone, with no WASM tiering in it.
const SHA_BYTES = 16 << 20;
let shaInput: Uint8Array | undefined;
async function calib(kind: string): Promise<string> {
  if (kind === "sha") {
    shaInput ??= new Uint8Array(SHA_BYTES).fill(7);
    const d = new Uint8Array(await crypto.subtle.digest("SHA-256", shaInput));
    return String(d[0]);
  }
  let x = 2463534242 | 0;
  for (let i = 0; i < 5_000_000; i++) { x ^= x << 13; x ^= x >>> 17; x ^= x << 5; }
  return String(x);
}

// Optional `prepare()` export (the package may add one to warm itself up): feature-detected, so this
// Worker also builds against a package without it. It runs once, at global scope, when the isolate
// loads, and is handed the WASM module. Its outcome is reported by /warm and logged as `prep`.
type Prepare = (opts: { module: WebAssembly.Module }) => unknown;
const prepareFn = (internal as unknown as { prepare?: Prepare }).prepare;
let prepState: "absent" | "ok" | string = "absent";
if (typeof prepareFn === "function") {
  try { prepareFn({ module: wasmModule }); prepState = "ok"; } catch (e) { prepState = `error: ${String(e).slice(0, 80)}`; }
}

// The nebula build, loaded and warmed at global scope too (round 24): instantiated from its Module
// and one strip of the violet 1080p rendered (Rust scene build, render, encode), so a `child=rust`
// child's first request in an isolate pays neither the instantiation nor the first-call compile.
// Logged as `nprep` and reported by /warm.
let nebulaPrep = "absent";
let nebulaReady = false;
try {
  prepareNebula({ module: nebulaModule, preset: "violet", width: 1920, height: 1080, quality: "turbo", encode: "speed" });
  nebulaPrep = "ok";
  nebulaReady = true;
} catch (e) {
  nebulaPrep = `error: ${String(e).slice(0, 80)}`;
}

// Per-isolate state. Random values are not allowed in global scope, so the id is made lazily.
let iso: string | undefined;
let seq = 0;
let wasmReady = false;
let cached: Uint8Array | undefined;
let tiny: Uint8Array | undefined;
let renders = 0; // 1920x1080 renders this isolate has done before this request

// ---- Strips (Task 11 round 23 X2) ----

/** The most strips one request may ask for: each is an invocation, and a request may make 32. */
const MAX_STRIPS = 16;

/** A deploy's id (deploy.mjs passes `--define BUILD:...`); "dev" under `wrangler dev`. Logged by every
 * invocation and sent as `x-pigment-build`, so a run can tell which version answered. */
declare const BUILD: string | undefined;
const build_id: string = typeof BUILD === "string" ? BUILD : "dev";

/** `ctx` with `ctx.exports` (compatibility date 2025-11-17 or later turns it on): the loopback bindings. */
type Loopback = {
  exports?: { Strip?: { fetch: (r: Request) => Promise<Response> } };
  waitUntil?: (p: Promise<unknown>) => void;
};

/** The strip header a child sends in `x-pigment-strip` (hex), its body being the strip's blocks. */
const STRIP_HEADER_NAME = "x-pigment-strip";
const hex = (b: Uint8Array) => Array.from(b, (v) => v.toString(16).padStart(2, "0")).join("");
function unhex(s: string | null): Uint8Array | undefined {
  if (!s || s.length !== 80 || !/^[0-9a-f]+$/.test(s)) return undefined;
  return Uint8Array.from({ length: 40 }, (_, i) => parseInt(s.slice(2 * i, 2 * i + 2), 16));
}

/** What `child=` may be: the JS scene build, the Rust scene build (nebula build), a cached strip, nothing. */
const CHILD_KINDS = ["render", "rust", "cached", "noop"];

/** The length of a strip's blocks, from its 40-byte header. */
const bodyLength = (head: Uint8Array) => new DataView(head.buffer, head.byteOffset, 40).getUint32(36, true);

/** `?n`: a whole number from 2 to MAX_STRIPS, else undefined (the request gets 400). */
function stripCount(v: string | null): number | undefined {
  if (v === null) return 6;
  if (!/^[0-9]{1,3}$/.test(v)) return undefined;
  const n = Number(v);
  return n >= 2 && n <= MAX_STRIPS ? n : undefined;
}

/**
 * The parent: n children at once, then the PNG streamed from their parts. The parent never holds the
 * strips' blocks: each child sends its 40-byte strip header in `x-pigment-strip` and only its blocks as
 * the body; the parent stitches the PNG's head and tail from the headers (WASM, 40 bytes each) and pipes
 * head, each child's body and tail into a FixedLengthStream (native pipes: no JS per chunk, no 6 MB copy
 * or Blob). `?child=` picks what the children do, to place the parent's cost on Cloudflare: `render` (the
 * JS scene build, then renderPngStrip), `rust` (renderNebulaStrip: the nebula build, the real request
 * from round 24), `cached` (a strip rendered once per isolate: transfer and stitch only), `noop` (empty
 * strips' worth of nothing: the fan-out alone, answered as text).
 *
 * Lengths: each child checks its body against its own header's length before it answers (it holds the
 * whole strip; 500 otherwise): that catches an encoder bug, a strip whose header and blocks disagree. A
 * body damaged in transit (cut short or overlong between child and parent) is caught by the total: the
 * FixedLengthStream errors the stream and the client gets a cut-off body, never a whole PNG. The parent
 * also compares each child's Content-Length with its header when one arrives (502). Round 23's per-body JS check in the parent (a TransformStream
 * counting every chunk) is gone: it cost 60 to 90 ms of parent CPU on Cloudflare.
 */
async function strips(url: URL, ctx: Loopback, log: Record<string, unknown>): Promise<Response> {
  const n = stripCount(url.searchParams.get("n"));
  const child = url.searchParams.get("child") ?? "render";
  if (n === undefined) return new Response(`n must be a whole number from 2 to ${MAX_STRIPS}`, { status: 400 });
  if (!CHILD_KINDS.includes(child)) return new Response(`child must be ${CHILD_KINDS.join(", ")}`, { status: 400 });
  const id = url.searchParams.get("id") ?? "";
  const binding = ctx.exports?.Strip;
  if (!binding) return new Response("ctx.exports is off (compatibility_date before 2025-11-17?)", { status: 500 });
  const rows = splitRows(H, n);
  log.role = "parent";
  log.n = rows.length;
  log.child = child;
  // Loaded before the fan-out: children that run in this isolate find the WASM ready. `rust` uses the
  // nebula build (prepared at global scope) for the stitch too, so its isolates need only that build.
  const api: PigmentApi = child === "rust" ? await loadNebula({ module: nebulaModule }) : await loadPigment({ module: wasmModule });
  if (child === "rust") nebulaReady = true;
  else wasmReady = true;
  // The host is not looked up: a service binding delivers the request to the entrypoint.
  const settled = await Promise.allSettled(rows.map(([y0, y1], k) =>
    binding.fetch(new Request(`https://strip.invalid/strip?id=${encodeURIComponent(id)}.c${k}&pid=${encodeURIComponent(id)}&k=${k}&y0=${y0}&y1=${y1}&child=${child}`))));
  const failed: { k: number; status: number; error: string }[] = [];
  const heads: Uint8Array[] = [];
  const bodies: ReadableStream<Uint8Array>[] = [];
  for (const [k, s] of settled.entries()) {
    if (s.status === "rejected") { failed.push({ k, status: 0, error: String(s.reason).slice(0, 160) }); continue; }
    const r = s.value;
    if (!r.ok) { failed.push({ k, status: r.status, error: (await r.text()).slice(0, 160) }); continue; }
    if (child === "noop") { await r.body?.cancel(); continue; }
    const head = unhex(r.headers.get(STRIP_HEADER_NAME));
    if (!head || !r.body) { failed.push({ k, status: r.status, error: "no strip header or body" }); await r.body?.cancel(); continue; }
    // A body whose length is known and is not what its header says would corrupt the IDAT (two
    // such errors can cancel out in the total): refused before the 200.
    const len = bodyLength(head);
    // (Through a service binding the child's Content-Length did not arrive in local workerd; the
    // child's own check of its body against its header covers that case.)
    const cl = r.headers.get("content-length");
    if (cl !== null && Number(cl) !== len) {
      failed.push({ k, status: r.status, error: `body length ${cl}, header says ${len}` });
      await r.body.cancel();
      continue;
    }
    heads.push(head);
    bodies.push(r.body);
  }
  const fail = (status: number, msg: string) => {
    log.failed = failed;
    for (const b of bodies) b.cancel().catch(() => {});
    return new Response(msg, { status });
  };
  if (failed.length) return fail(502, `children failed: ${JSON.stringify(failed)}`);
  if (child === "noop") return new Response(`${rows.length} children`);
  let head: Uint8Array, tail: Uint8Array;
  try {
    ({ head, tail } = api.stitchHeads(heads));
  } catch (e) {
    failed.push({ k: -1, status: 0, error: `stitch: ${String(e).slice(0, 160)}` });
    return fail(502, "the strips do not stitch");
  }
  const blocks = heads.reduce((a, h) => a + bodyLength(h), 0);
  const length = head.length + blocks + tail.length;
  log.png = length;
  const { readable, writable } = new FixedLengthStream(length);
  const pump = (async () => {
    let w = writable.getWriter();
    await w.write(head);
    w.releaseLock();
    // Native pipes, body after body: no JS per chunk. Each child checked its body against its header
    // before answering; the FixedLengthStream checks the total.
    for (const b of bodies) await b.pipeTo(writable, { preventClose: true });
    w = writable.getWriter();
    await w.write(tail);
    await w.close();
  })().catch((e) => {
    // A total that is not the PNG's length (a child body cut short in transit) ends the stream with
    // an error, after the 200 went out: logged as `streamError`, which run.mjs counts (`streamErrors`).
    console.log(JSON.stringify({ role: "parent", streamError: String(e).slice(0, 160) }));
    writable.abort(e).catch(() => {});
    for (const b of bodies) b.cancel().catch(() => {});
  });
  ctx.waitUntil?.(pump);
  return new Response(readable, { headers: { "content-type": "image/png" } });
}

/** Strips rendered once per isolate, for `child=cached`, by rows. */
const cachedStrips = new Map<string, Uint8Array>();

/**
 * A child: renders rows y0..y1 of the scene as a strip, with the scene built in JS (`render`, as a fresh
 * request does) or in Rust (`rust`: renderNebulaStrip, one call into the nebula build). It checks its
 * body against its header's length before it answers (500 otherwise), so the parent need not.
 */
export class Strip extends WorkerEntrypoint {
  async fetch(req: Request): Promise<Response> {
    const url = new URL(req.url);
    iso ??= crypto.randomUUID().slice(0, 8);
    seq++;
    const q = url.searchParams;
    const y0 = Number(q.get("y0")), y1 = Number(q.get("y1")), child = q.get("child") ?? "render";
    const rust = child === "rust";
    console.log(JSON.stringify({ iso, seq, first: seq === 1, build: build_id, role: "child", pid: q.get("pid"), k: Number(q.get("k")), y0, y1, child, inst: rust ? !nebulaReady : !wasmReady, nprep: nebulaPrep }));
    if (!Number.isInteger(y0) || !Number.isInteger(y1) || !(y0 >= 0 && y0 < y1 && y1 <= H)) return new Response("bad rows", { status: 400 });
    if (!CHILD_KINDS.includes(child)) return new Response("bad child", { status: 400 });
    if (child === "noop") return new Response(null, { status: 200 });
    let strip: Uint8Array | undefined;
    if (rust) {
      const api = await loadNebula({ module: nebulaModule });
      nebulaReady = true;
      strip = await renderNebulaStripWith(api, { preset: "violet", width: W, height: H, quality: "turbo", encode: "speed", rows: [y0, y1] });
    } else {
      const api = await loadPigment({ module: wasmModule });
      wasmReady = true;
      const key = `${y0}-${y1}`;
      strip = child === "cached" ? cachedStrips.get(key) : undefined;
      if (!strip) {
        strip = api.renderPngStrip(build(), "turbo", [], "speed", false, y0, y1);
        if (child === "cached") { cachedStrips.set(key, strip); console.log(JSON.stringify({ built: true })); }
      }
    }
    // The child holds the whole strip: its body must be the length its header says, or the parent's
    // PNG would be corrupt. This catches encoder bugs (header and blocks disagree), checked once here
    // (two numbers) instead of per chunk in the parent; damage in transit is caught by the parent's
    // total length check (FixedLengthStream).
    if (strip.length < 40 || bodyLength(strip.subarray(0, 40)) !== strip.length - 40) {
      console.log(JSON.stringify({ role: "child", error: `strip ${strip.length} bytes, header says ${strip.length >= 40 ? bodyLength(strip.subarray(0, 40)) + 40 : "none"}` }));
      return new Response("strip body length differs from its header", { status: 500 });
    }
    return new Response(strip.subarray(40), {
      headers: { "content-type": "application/octet-stream", [STRIP_HEADER_NAME]: hex(strip.subarray(0, 40)) },
    });
  }
}

export default {
  async fetch(req: Request, _env: unknown, ctx: Loopback): Promise<Response> {
    const url = new URL(req.url);
    iso ??= crypto.randomUUID().slice(0, 8);
    seq++;
    // Logged before any work, so a request the platform stops (exceededCpu) still tells the tail
    // which isolate it ran in and whether it was the isolate's first. run.mjs merges the lines.
    console.log(JSON.stringify({ iso, seq, first: seq === 1, prep: prepState, nprep: nebulaPrep, build: build_id }));
    const log: Record<string, unknown> = {};
    const done = (body: BodyInit, headers?: HeadersInit, status = 200) => {
      if (Object.keys(log).length) console.log(JSON.stringify(log));
      const h = new Headers(headers);
      h.set("x-pigment-build", build_id);
      return new Response(body, { status, headers: h });
    };
    if (url.pathname === "/noop") return done("ok");
    if (url.pathname === "/warm") return done(JSON.stringify({ iso, seq, first: seq === 1, prep: prepState, nprep: nebulaPrep, wasmReady, nebulaReady, build: build_id }), { "content-type": "application/json" });
    // The JS engine's Math against the nebula port's (track X1, packages/render/src/nebula-probe.ts).
    if (url.pathname === "/mathprobe") return done(JSON.stringify(internal.nebulaMathProbe()), { "content-type": "application/json" });
    if (url.pathname === "/calib") return done(await calib(url.searchParams.get("kind") ?? "js"));
    if (url.pathname === "/strips") {
      console.log(JSON.stringify({ inst: url.searchParams.get("child") === "rust" ? !nebulaReady : !wasmReady }));
      try {
        const r = await strips(url, ctx, log);
        if (Object.keys(log).length) console.log(JSON.stringify(log));
        r.headers.set("x-pigment-build", build_id);
        return r;
      } catch (e) {
        log.error = String(e).slice(0, 200);
        return done(String(e).slice(0, 200), undefined, 500);
      }
    }
    if (!["/init", "/tiny", "/build", "/rgba", "/prebuilt", "/"].includes(url.pathname)) return done("not found", undefined, 404);
    const n = Math.min(20, Math.max(1, Number(url.searchParams.get("n") ?? 1) | 0));
    const discard = url.searchParams.get("discard") === "1";
    // inst and r are known before any heavy work: log them now so a killed request keeps them.
    console.log(JSON.stringify({ inst: !wasmReady, r: renders }));
    const big = ["/rgba", "/prebuilt", "/"].includes(url.pathname);
    if (big) renders += n;
    const api = await loadPigment({ module: wasmModule });
    wasmReady = true;
    const commands = () => {
      if (!cached) { cached = build(); log.built = true; }
      return cached;
    };
    const reply = (out: Uint8Array, type: string) => (discard ? done(String(out.length)) : done(out, { "content-type": type }));
    switch (url.pathname) {
      case "/init":
        return done("ok");
      case "/tiny": {
        tiny ??= buildTiny();
        let png!: Uint8Array;
        for (let i = 0; i < n; i++) png = api.renderPng(tiny, "turbo", [], "speed", false);
        return reply(png, "image/png");
      }
      case "/build": {
        let len = 0;
        for (let i = 0; i < n; i++) len = build().length;
        return done(String(len));
      }
      case "/rgba": {
        const cmds = commands();
        let rgba!: Uint8Array;
        for (let i = 0; i < n; i++) rgba = api.render(cmds, "turbo", []);
        return reply(rgba, "application/octet-stream");
      }
      case "/prebuilt": {
        const cmds = commands();
        let png!: Uint8Array;
        for (let i = 0; i < n; i++) png = api.renderPng(cmds, "turbo", [], "speed", false);
        return reply(png, "image/png");
      }
      case "/": {
        let png!: Uint8Array;
        for (let i = 0; i < n; i++) png = api.renderPng(build(), "turbo", [], "speed", false);
        return reply(png, "image/png");
      }
      default:
        return done("not found", undefined, 404);
    }
  },
};
