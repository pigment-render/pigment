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
import * as internal from "../../packages/render/src/internal.ts";
import { PigmentCanvas, loadPigment } from "../../packages/render/src/internal.ts";
// `seedwall-nebula` and `seedwall-rng` are aliased at deploy time to the Seedwall checkout (deploy.mjs, SEEDWALL_DIR).
import { nebula } from "seedwall-nebula";
import { createRng } from "seedwall-rng";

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

// Per-isolate state. Random values are not allowed in global scope, so the id is made lazily.
let iso: string | undefined;
let seq = 0;
let wasmReady = false;
let cached: Uint8Array | undefined;
let tiny: Uint8Array | undefined;
let renders = 0; // 1920x1080 renders this isolate has done before this request

export default {
  async fetch(req: Request): Promise<Response> {
    const url = new URL(req.url);
    iso ??= crypto.randomUUID().slice(0, 8);
    seq++;
    // Logged before any work, so a request the platform stops (exceededCpu) still tells the tail
    // which isolate it ran in and whether it was the isolate's first. run.mjs merges the lines.
    console.log(JSON.stringify({ iso, seq, first: seq === 1, prep: prepState }));
    const log: Record<string, unknown> = {};
    const done = (body: BodyInit, headers?: HeadersInit, status = 200) => {
      if (Object.keys(log).length) console.log(JSON.stringify(log));
      return new Response(body, { status, headers });
    };
    if (url.pathname === "/noop") return done("ok");
    if (url.pathname === "/warm") return done(JSON.stringify({ iso, seq, first: seq === 1, prep: prepState, wasmReady }), { "content-type": "application/json" });
    if (url.pathname === "/calib") return done(await calib(url.searchParams.get("kind") ?? "js"));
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
