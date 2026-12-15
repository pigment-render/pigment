// A WASM instance whose call never returned is renewed in place on the next call (glue.js `busy`,
// `broken`, `renew`; api.mjs; both builds' loaders keep the compiled module). On Cloudflare, a
// request killed for CPU time part way through a render left its isolate's cached instance with
// memory in any state, and the next requests on that isolate failed with "RuntimeError:
// unreachable". Here those states are made on purpose: a call stopped inside the export (the heap
// overwritten, then an exception, as the runtime's termination unwinds it), a call stopped in
// pg_alloc, and a real trap from overwritten memory; through the glue alone, through bindApi, and
// through the real web.js and node.js loaders. After each, the next call must succeed and give
// the reference bytes, and the old instance must be left to the GC. Inputs of the wrong type must
// be refused before the instance is touched, leaving it usable. Needs scripts/build-wasm.sh output.
import { readFileSync } from "node:fs";
import { setFlagsFromString } from "node:v8";
import { runInNewContext } from "node:vm";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { bindApi } from "../wasm/api.mjs";
import { requireWasm } from "./helpers";

beforeAll(requireWasm);
afterEach(() => vi.restoreAllMocks());

const smoke = () => new Uint8Array(readFileSync(new URL("../../../fixtures/smoke.bin", import.meta.url)));
const wasmBytes = () => readFileSync(new URL("../wasm/web/pigment_wasm_bg.wasm", import.meta.url));
const none = () => [new Uint8Array(0), new Uint32Array(0)] as const;

interface Glue {
  renderFlat(cmds: unknown, q: string, rgba: unknown, meta: unknown): Uint8Array;
  renderPngFlat(cmds: unknown, q: string, rgba: unknown, meta: unknown, encode: string, alpha: boolean): Uint8Array;
  encodePng(rgba: unknown, w: number, h: number, alpha: boolean, encode: string): Uint8Array;
  readonly broken: boolean;
  readonly renewable: boolean;
  renew(): void;
}
type Exports = Record<string, unknown> & { memory: WebAssembly.Memory };

const glueSrc = readFileSync(new URL("../../../crates/pigment-wasm/js/glue.js", import.meta.url), "utf8");
/** glue.js itself (the file build-wasm.sh joins into both builds), evaluated to get `bind`. */
const bind: (x: Exports, module?: WebAssembly.Module) => Glue = new Function(`${glueSrc}; return bind;`)();

const module = new WebAssembly.Module(wasmBytes());
/** Reference outputs from an instance nothing else touches. */
const ref = (() => {
  const g = bind(new WebAssembly.Instance(module, {}).exports as Exports);
  return {
    rgba: g.renderFlat(smoke(), "fast", ...none()),
    png: g.renderPngFlat(smoke(), "turbo", ...none(), "speed", false),
    enc: g.encodePng(g.renderFlat(smoke(), "fast", ...none()), 64, 48, true, "speed"),
  };
})();

/**
 * Exports that can be made to stop part way. `ctl.render`: pg_render_png runs the real export,
 * then overwrites the heap (a killed render leaves memory in no known state) and throws.
 * `ctl.alloc`: pg_alloc throws on its next call (the first input already copied in, if any).
 */
function stoppable(real: Exports) {
  const ctl = { render: false, alloc: false };
  const x: Exports = {
    ...real,
    pg_alloc: (n: number) => {
      if (ctl.alloc) {
        ctl.alloc = false;
        throw new Error("stopped in pg_alloc");
      }
      return (real.pg_alloc as (n: number) => number)(n);
    },
    pg_render_png: (...a: number[]) => {
      const status = (real.pg_render_png as (...a: number[]) => number)(...a);
      if (!ctl.render) return status;
      ctl.render = false;
      new Uint8Array(real.memory.buffer).fill(0xa5, 1 << 16);
      throw new Error("terminated");
    },
  };
  return { x, ctl };
}
const fresh = () => {
  const real = new WebAssembly.Instance(module, {}).exports as Exports;
  return { real, ...stoppable(real) };
};

describe("glue.js: wrong inputs are refused before the instance is touched", () => {
  const bad: [string, unknown][] = [["null", null], ["undefined", undefined], ["a number", 42], ["a plain object", { length: 4, 0: 1 }], ["a string", "abcd"], ["a DataView", new DataView(new ArrayBuffer(4))]];
  it("render, renderPng and encodePng give a clean TypeError and the instance stays usable, with no renewal", () => {
    const { x } = fresh();
    const g = bind(x, module);
    const renew = vi.spyOn(g, "renew");
    for (const [what, v] of bad) {
      expect(() => g.renderFlat(v, "fast", ...none()), what).toThrow(TypeError);
      expect(() => g.renderFlat(smoke(), "fast", v, new Uint32Array(0)), what).toThrow(/input 1 must be a Uint8Array or an array of bytes/);
      expect(() => g.renderPngFlat(v, "turbo", ...none(), "speed", false), what).toThrow(/input 0 must be a Uint8Array or an array of bytes/);
      expect(() => g.encodePng(v, 4, 4, false, "speed"), what).toThrow(/input 0 must be a Uint8Array or an array of bytes/);
      expect(g.broken, what).toBe(false);
    }
    expect(g.renderPngFlat(smoke(), "turbo", ...none(), "speed", false)).toEqual(ref.png);
    expect(renew).not.toHaveBeenCalled();
  });
  it("through loadPigment's api too (render(null), encodePng(undefined) and the others)", async () => {
    vi.resetModules();
    const { loadPigment } = await import("../src/load");
    const api = await loadPigment();
    for (const [what, v] of bad) {
      expect(() => api.render(v as Uint8Array, "fast", []), what).toThrow(TypeError);
      expect(() => api.renderPng(v as Uint8Array, "turbo", [], "speed", false), what).toThrow(TypeError);
      expect(() => api.encodePng(v as Uint8Array, 4, 4, false, "speed"), what).toThrow(TypeError);
    }
    expect(api.renderPng(smoke(), "turbo", [], "speed", false)).toEqual(ref.png);
  });
  it("scalars whose coercion throws (BigInt, Symbol, a throwing valueOf) give a clean error and leave it usable", () => {
    const g = bind(fresh().x, module);
    const renew = vi.spyOn(g, "renew");
    const throwing = { valueOf() { throw new Error("valueOf threw"); } };
    const scalars: [string, unknown, RegExp | ErrorConstructor][] = [["a BigInt", 64n, TypeError], ["a Symbol", Symbol("w"), TypeError], ["a throwing valueOf", throwing, /valueOf threw/]];
    for (const [what, v, err] of scalars) {
      expect(() => g.encodePng(ref.rgba, v as number, 48, true, "speed"), `width ${what}`).toThrow(err);
      expect(() => g.encodePng(ref.rgba, 64, v as number, true, "speed"), `height ${what}`).toThrow(err);
      expect(() => g.encodePng(ref.rgba, 64, 48, v as boolean, "speed"), `alpha ${what}`).toThrow(err);
      expect(() => g.renderPngFlat(smoke(), "turbo", ...none(), "speed", v as boolean), `renderPng alpha ${what}`).toThrow(err);
      expect(g.broken, what).toBe(false);
    }
    expect(g.encodePng(ref.rgba, 64, 48, true, "speed")).toEqual(ref.enc);
    expect(g.renderPngFlat(smoke(), "turbo", ...none(), "speed", false)).toEqual(ref.png);
    expect(renew).not.toHaveBeenCalled();
  });

  it("still takes plain arrays and other typed arrays of bytes, as before", () => {
    const g = bind(fresh().x, module);
    const rgba = ref.rgba;
    expect(g.encodePng([...rgba], 64, 48, true, "speed")).toEqual(ref.enc);
    expect(g.encodePng(new Uint8ClampedArray(rgba), 64, 48, true, "speed")).toEqual(ref.enc);
    expect(g.renderFlat(smoke(), "fast", [], [])).toEqual(ref.rgba);
  });
});

describe("glue.js: an instance whose call did not return is marked broken and renewed in place", () => {
  it("normal calls and error statuses leave it usable", () => {
    const g = bind(fresh().x, module);
    expect(g.renderFlat(smoke(), "fast", ...none())).toEqual(ref.rgba);
    expect(() => g.encodePng(new Uint8Array(4), 10, 10, true, "speed")).toThrow(/width \* height/);
    expect(() => g.renderFlat(new Uint8Array([1, 2, 3]), "fast", ...none())).toThrow(Error);
    expect(() => g.renderFlat(smoke(), "bogus", ...none())).toThrow(/quality must be/);
    expect(g.broken).toBe(false);
    expect(g.renderPngFlat(smoke(), "turbo", ...none(), "speed", false)).toEqual(ref.png);
  });

  it("a call stopped inside the export: broken, refused, then renew() gives the reference bytes on the same object", () => {
    const { x, ctl } = fresh();
    const g = bind(x, module);
    ctl.render = true;
    expect(() => g.renderPngFlat(smoke(), "turbo", ...none(), "speed", false)).toThrow("terminated");
    expect(g.broken).toBe(true);
    expect(() => g.renderFlat(smoke(), "fast", ...none())).toThrow(/stopped mid-call earlier/);
    g.renew();
    expect(g.broken).toBe(false);
    expect(g.renderPngFlat(smoke(), "turbo", ...none(), "speed", false)).toEqual(ref.png);
    expect(g.renderFlat(smoke(), "fast", ...none())).toEqual(ref.rgba);
  });

  it("a call stopped in pg_alloc, on the first or a later input, marks it broken", () => {
    for (const first of [true, false]) {
      const { x, ctl } = fresh();
      const g = bind(x, module);
      if (first) ctl.alloc = true;
      else {
        // Let the first allocation through, stop the second.
        const alloc = x.pg_alloc as (n: number) => number;
        let n = 0;
        x.pg_alloc = (len: number) => (++n === 2 ? (ctl.alloc = true, alloc(len)) : alloc(len));
      }
      expect(() => g.renderFlat(smoke(), "fast", ...none())).toThrow("stopped in pg_alloc");
      expect(g.broken).toBe(true);
      g.renew();
      expect(g.renderFlat(smoke(), "fast", ...none())).toEqual(ref.rgba);
    }
  });

  it("a real trap (its memory overwritten) marks it broken", () => {
    const { x, real } = fresh();
    const g = bind(x, module);
    new Uint8Array(real.memory.buffer).fill(0xff, 1 << 16);
    expect(() => g.renderPngFlat(smoke(), "turbo", ...none(), "speed", false)).toThrow(WebAssembly.RuntimeError);
    expect(g.broken).toBe(true);
  });

  it("without a module it cannot renew, and says so", () => {
    const { x, ctl } = fresh();
    const g = bind(x);
    expect(g.renewable).toBe(false);
    ctl.render = true;
    expect(() => g.renderPngFlat(smoke(), "turbo", ...none(), "speed", false)).toThrow("terminated");
    expect(() => g.renew()).toThrow(/cannot be used again/);
  });
});

describe("bindApi renews a broken instance before the next call", () => {
  it("for every entry point, once, on the same api object", () => {
    for (const next of ["render", "renderPng", "encodePng"] as const) {
      const { x, ctl } = fresh();
      const g = bind(x, module);
      const renew = vi.spyOn(g, "renew");
      const api = bindApi(g);
      expect(api.renderPng(smoke(), "turbo", [], "speed", false)).toEqual(ref.png);
      ctl.render = true;
      expect(() => api.renderPng(smoke(), "turbo", [], "speed", false)).toThrow("terminated");
      expect(renew).not.toHaveBeenCalled();
      if (next === "render") expect(api.render(smoke(), "fast", [])).toEqual(ref.rgba);
      if (next === "renderPng") expect(api.renderPng(smoke(), "turbo", [], "speed", false)).toEqual(ref.png);
      if (next === "encodePng") expect(api.encodePng(ref.rgba, 64, 48, true, "speed")).toEqual(ref.enc);
      expect(api.render(smoke(), "fast", [])).toEqual(ref.rgba);
      expect(renew).toHaveBeenCalledTimes(1);
    }
  });

  it("after a real trap, the trapping call throws and the next one succeeds", () => {
    const { x, real } = fresh();
    const api = bindApi(bind(x, module));
    new Uint8Array(real.memory.buffer).fill(0xff, 1 << 16);
    expect(() => api.renderPng(smoke(), "turbo", [], "speed", false)).toThrow(WebAssembly.RuntimeError);
    expect(api.renderPng(smoke(), "turbo", [], "speed", false)).toEqual(ref.png);
  });

  it("breaks over and over: each time the next call renews and succeeds", () => {
    // Every instance the glue makes is stoppable too, so each renewed one can be stopped again.
    const Real = WebAssembly.Instance;
    let ctl = { render: false, alloc: false };
    vi.spyOn(WebAssembly, "Instance").mockImplementation(function (m: WebAssembly.Module, i?: WebAssembly.Imports) {
      const s = stoppable(new Real(m, i).exports as Exports);
      ctl = s.ctl;
      return { exports: s.x };
    } as never);
    const first = fresh();
    ctl = first.ctl;
    const api = bindApi(bind(first.x, module));
    for (let i = 0; i < 20; i++) {
      if (i % 2) ctl.alloc = true;
      else ctl.render = true;
      expect(() => api.renderPng(smoke(), "turbo", [], "speed", false)).toThrow(i % 2 ? "stopped in pg_alloc" : "terminated");
      expect(api.renderPng(smoke(), "turbo", [], "speed", false)).toEqual(ref.png);
    }
  });

  it("a renewal that fails throws, and the call after it tries again", () => {
    const { x, ctl } = fresh();
    const api = bindApi(bind(x, module));
    ctl.render = true;
    expect(() => api.renderPng(smoke(), "turbo", [], "speed", false)).toThrow("terminated");
    const spy = vi.spyOn(WebAssembly, "Instance").mockImplementationOnce(function () {
      throw new RangeError("out of memory");
    } as never);
    expect(() => api.render(smoke(), "fast", [])).toThrow("out of memory");
    spy.mockRestore();
    expect(api.render(smoke(), "fast", [])).toEqual(ref.rgba);
  });

  it("the old instance and its memory are left to the GC", async () => {
    setFlagsFromString("--expose-gc");
    const gc = runInNewContext("gc") as () => void;
    // Everything holding the first instance stays inside this function; only weak refs leave it.
    const make = () => {
      const { x, real, ctl } = fresh();
      const api = bindApi(bind(x, module));
      api.renderPng(smoke(), "turbo", [], "speed", false);
      ctl.render = true;
      expect(() => api.renderPng(smoke(), "turbo", [], "speed", false)).toThrow("terminated");
      expect(api.render(smoke(), "fast", [])).toEqual(ref.rgba); // renewed
      return { api, old: new WeakRef(real.memory), oldExports: new WeakRef(real) };
    };
    const { api, old, oldExports } = make();
    for (let i = 0; i < 10 && (old.deref() || oldExports.deref()); i++) {
      await new Promise((r) => setTimeout(r, 0));
      gc();
    }
    expect(old.deref()).toBeUndefined();
    expect(oldExports.deref()).toBeUndefined();
    expect(api.render(smoke(), "fast", [])).toEqual(ref.rgba);
  });
});

describe("the real loaders keep the module and recover", () => {
  /** Makes the next instance the code under test creates a stoppable one; returns its controls. */
  const stopNext = (how: "Instance" | "instantiate" | "instantiateStreaming") => {
    const box: { ctl?: { render: boolean; alloc: boolean } } = {};
    const wrap = (inst: WebAssembly.Instance) => {
      const s = stoppable(inst.exports as Exports);
      box.ctl = s.ctl;
      return { exports: s.x } as unknown as WebAssembly.Instance;
    };
    if (how === "Instance") {
      const Real = WebAssembly.Instance;
      // A function, not an arrow: the glue calls it with `new`.
      vi.spyOn(WebAssembly, "Instance").mockImplementationOnce(function (m: WebAssembly.Module, i?: WebAssembly.Imports) { return wrap(new Real(m, i)); } as never);
    } else {
      const real = WebAssembly[how].bind(WebAssembly) as (...a: unknown[]) => Promise<WebAssembly.Instance | WebAssembly.WebAssemblyInstantiatedSource>;
      vi.spyOn(WebAssembly, how).mockImplementationOnce((async (...a: unknown[]) => {
        const r = await real(...a);
        return r instanceof WebAssembly.Instance ? wrap(r) : { module: r.module, instance: wrap(r.instance) };
      }) as never);
    }
    return box;
  };
  const exercise = (api: { render: Function; renderPng: Function }, ctl: { render: boolean; alloc: boolean }) => {
    ctl.render = true;
    expect(() => api.renderPng(smoke(), "turbo", [], "speed", false)).toThrow("terminated");
    expect(api.renderPng(smoke(), "turbo", [], "speed", false)).toEqual(ref.png);
    expect(api.render(smoke(), "fast", [])).toEqual(ref.rgba);
  };

  it("node.js (the Node build, evaluated as Node loads it): renews from its own compiled module, no second compile", () => {
    const src = readFileSync(new URL("../wasm/node/pigment_wasm.js", import.meta.url), "utf8");
    const box = stopNext("Instance");
    const compile = vi.spyOn(WebAssembly, "Module");
    const mod: { exports?: unknown } = {};
    const dir = new URL("../wasm/node/", import.meta.url).pathname;
    new Function("require", "module", "__dirname", src)((id: string) => (id === "node:fs" ? { readFileSync } : id === "node:path" ? { join: (a: string, b: string) => a + "/" + b } : undefined), mod, dir);
    expect(compile).toHaveBeenCalledTimes(1);
    exercise(bindApi(mod.exports), box.ctl!);
    expect(compile).toHaveBeenCalledTimes(1);
  });

  it("web.js from a WebAssembly.Module, through loadPigment (as a Worker loads it)", async () => {
    vi.resetModules();
    const box = stopNext("instantiate");
    const { loadPigment } = await import("../src/load");
    const api = await loadPigment({ module });
    exercise(api, box.ctl!);
  });

  it("web.js from bytes, through loadPigment", async () => {
    vi.resetModules();
    const box = stopNext("instantiate");
    const { loadPigment } = await import("../src/load");
    const api = await loadPigment({ module: new Uint8Array(wasmBytes()) });
    exercise(api, box.ctl!);
  });

  it("web.js fetched by URL (instantiateStreaming): keeps the module it returns, so it recovers too", async () => {
    vi.resetModules();
    const box = stopNext("instantiateStreaming");
    vi.spyOn(globalThis, "fetch").mockImplementationOnce(async () => new Response(wasmBytes(), { headers: { "Content-Type": "application/wasm" } }));
    // @ts-ignore: generated by scripts/build-wasm.sh.
    const glue = (await import("../wasm/web/pigment_wasm.js")) as { default(m?: unknown): Promise<unknown> };
    const api = bindApi(await glue.default());
    exercise(api, box.ctl!);
  });

  it("renderToPng after a stopped call renders the right PNG", async () => {
    vi.resetModules();
    const box = stopNext("instantiate");
    const { loadPigment } = await import("../src/load");
    const { renderToPng } = await import("../src/render");
    await loadPigment({ module });
    const draw = (c: import("../src/canvas").Canvas) => c.fill({ kind: "rect", x: 0, y: 0, w: 4, h: 4 }, { kind: "solid", color: "#f00" });
    const opts = { rasterizeExternal: async () => new Uint8Array(0), encode: "speed" as const };
    const want = await renderToPng(draw, { width: 4, height: 4 }, opts);
    box.ctl!.alloc = true;
    await expect(renderToPng(draw, { width: 4, height: 4 }, opts)).rejects.toThrow("stopped in pg_alloc");
    expect(await renderToPng(draw, { width: 4, height: 4 }, opts)).toEqual(want);
  });
});
