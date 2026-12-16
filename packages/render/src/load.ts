// loadPigment: the WASM renderer, loaded once.
//
// Pigment's own glue (no wasm-bindgen): `wasm/{node,web}/pigment_wasm.js` copy inputs into the
// .wasm's linear memory, call its raw exports and copy the output back (see
// crates/pigment-wasm/js/glue.js); `../wasm/api.mjs` turns those into the contract functions.
//
// - Node: the Node build (`wasm/node/pigment_wasm.js`, CommonJS, reads its .wasm from disk).
// - Browsers and edge runtimes: the web build (`wasm/web/pigment_wasm.js`, an ES module), which
//   fetches `pigment_wasm_bg.wasm` next to itself, or instantiates the `module` given. Cloudflare
//   Workers import a .wasm file as a `WebAssembly.Module`: pass it as `{ module }` on the first call.
//
// Both builds come from `scripts/build-wasm.sh`. The result is cached per build: later calls get
// the same instance (a `module` passed after the web build is loaded is ignored).
//
// An instance whose call never returned (a trap, or a Worker request killed for CPU time part way
// through a render: the isolate lives on with the instance's memory in any state) is replaced in
// place on the next call with a new instance of the same compiled module, which both builds' glue
// keeps (crates/pigment-wasm/js/glue.js `renew`, api.mjs).
//
// `prepare` (prepare.ts) loads a build synchronously and warms it; it shares these caches, so
// `loadPigment` afterwards returns the instance it warmed.

import { bindApi, type ExternalImage, type PigmentApi } from "../wasm/api.mjs";

export type { ExternalImage, PigmentApi };

export interface LoadOptions {
  /** The compiled web build (`pigment_wasm_bg.wasm`) or its bytes. Selects the web build, in any runtime. */
  module?: WebAssembly.Module | BufferSource;
}

const MISSING = "Pigment's WASM build is missing: run scripts/build-wasm.sh from the repo root (it writes packages/render/wasm/{web,node}/)";

/** The MISSING error when `e` is the build itself not being found; otherwise `e` wrapped, as the cause. */
function loadError(e: unknown, notFound: boolean): Error {
  const message = e instanceof Error ? e.message : String(e);
  if (notFound && message.includes("pigment_wasm")) return new Error(MISSING, { cause: e });
  return new Error(`Pigment: loading the WASM build failed: ${message}`, { cause: e });
}

let nodeApi: Promise<PigmentApi> | undefined;
let webApi: Promise<PigmentApi> | undefined;
/** The builds loaded so far, for code that cannot await (`prepare`). */
const loaded: { node?: PigmentApi; web?: PigmentApi } = {};

/**
 * The build `kind` already loaded, else `make()`'s, kept as the loaded one (internal, for
 * prepare.ts). A load still in flight then resolves to this one.
 */
export function loadedOr(kind: "node" | "web", make: () => PigmentApi): PigmentApi {
  const have = loaded[kind];
  if (have) return have;
  const api = make();
  loaded[kind] = api;
  if (kind === "node") nodeApi = Promise.resolve(api);
  else webApi = Promise.resolve(api);
  return api;
}

/** The web build when it is loaded, as `loadPigment` prefers it (internal, for prepare.ts). */
export const loadedWeb = (): PigmentApi | undefined => loaded.web;

/** The Node build when it is loaded (internal, for prepare.ts). */
export const loadedNode = (): PigmentApi | undefined => loaded.node;

const isNode = (): boolean => {
  const p = (globalThis as { process?: { versions?: { node?: string } } }).process;
  return typeof p?.versions?.node === "string";
};

export function loadPigment(opts: LoadOptions = {}): Promise<PigmentApi> {
  // A web build loaded earlier (say from a Worker's WebAssembly.Module) wins, even where
  // process.versions.node is set (Workers with nodejs_compat), so renderToPng uses it.
  if (opts.module === undefined && webApi) return webApi;
  if (opts.module === undefined && isNode()) return (nodeApi ??= retryable(keep("node", loadNode()), () => (nodeApi = undefined)));
  return (webApi ??= retryable(keep("web", loadWeb(opts.module)), () => (webApi = undefined)));
}

/** Records the API `p` resolves to as the loaded `kind`, unless `prepare` loaded one first (then that one). */
async function keep(kind: "node" | "web", p: Promise<PigmentApi>): Promise<PigmentApi> {
  const api = await p;
  return (loaded[kind] ??= api);
}

/** A failed load is not cached, so a later call can try again. */
function retryable(p: Promise<PigmentApi>, forget: () => void): Promise<PigmentApi> {
  p.catch(forget);
  return p;
}

async function loadNode(): Promise<PigmentApi> {
  // A computed specifier keeps browser bundlers from pulling in a Node builtin.
  const builtin = "node:module";
  const { createRequire } = (await import(builtin)) as { createRequire(from: string): (id: string) => unknown };
  const require = createRequire(import.meta.url);
  let wasm: unknown;
  try {
    wasm = require("../wasm/node/pigment_wasm.js");
  } catch (e) {
    throw loadError(e, (e as { code?: string }).code === "MODULE_NOT_FOUND");
  }
  return bindApi(wasm);
}

interface WebGlue {
  /** Instantiates the web build once (from `module`, or by fetching it) and returns its functions. */
  default(module?: WebAssembly.Module | BufferSource): Promise<unknown>;
}

async function loadWeb(module?: WebAssembly.Module | BufferSource): Promise<PigmentApi> {
  let glue: WebGlue;
  try {
    // @ts-ignore: generated by scripts/build-wasm.sh, absent until it runs.
    glue = (await import("../wasm/web/pigment_wasm.js")) as WebGlue;
  } catch (e) {
    const code = (e as { code?: string }).code;
    throw loadError(e, code === "ERR_MODULE_NOT_FOUND" || /Cannot find module|Failed to fetch dynamically imported module/.test(String(e)));
  }
  return bindApi(await glue.default(module));
}
