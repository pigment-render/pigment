// A WASM instance whose call never returned is replaced on the next call (glue.js `broken` and
// `fresh`, api.mjs `renew`, load.ts). On Cloudflare, a request killed for CPU time part way through
// a render left its isolate's cached instance with memory in any state, and the next requests on
// that isolate failed with "RuntimeError: unreachable". Here the same states are made on purpose:
// a call stopped part way (an exception thrown from inside it, as the runtime's termination
// unwinds it), a real trap (memory overwritten, so the next export call faults), and both through
// the glue alone, through bindApi, and through loadPigment's cached Node and web instances. After
// each, the next call must succeed and give the reference bytes. Needs scripts/build-wasm.sh output.
import { readFileSync } from "node:fs";
import { beforeAll, describe, expect, it, vi } from "vitest";
import { bindApi } from "../wasm/api.mjs";
import { requireWasm } from "./helpers";

beforeAll(requireWasm);

const smoke = () => new Uint8Array(readFileSync(new URL("../../../fixtures/smoke.bin", import.meta.url)));
const wasmBytes = () => readFileSync(new URL("../wasm/web/pigment_wasm_bg.wasm", import.meta.url));

interface Glue {
  renderFlat(cmds: Uint8Array, q: string, rgba: Uint8Array, meta: Uint32Array): Uint8Array;
  renderPngFlat(cmds: Uint8Array, q: string, rgba: Uint8Array, meta: Uint32Array, encode: string, alpha: boolean): Uint8Array;
  encodePng(rgba: Uint8Array, w: number, h: number, alpha: boolean, encode: string): Uint8Array;
  readonly broken: boolean;
  fresh(module: WebAssembly.Module): Glue;
}
type Exports = Record<string, unknown> & { memory: WebAssembly.Memory };

/** glue.js itself (the file build-wasm.sh joins into both builds), evaluated to get `bind`. */
const bind: (x: Exports) => Glue = new Function(
  `${readFileSync(new URL("../../../crates/pigment-wasm/js/glue.js", import.meta.url), "utf8")}; return bind;`,
)();

const module = new WebAssembly.Module(wasmBytes());
/** Reference outputs from an instance nothing else touches. */
const ref = (() => {
  const g = bind(new WebAssembly.Instance(module, {}).exports as Exports);
  return {
    rgba: g.renderFlat(smoke(), "fast", new Uint8Array(0), new Uint32Array(0)),
    png: g.renderPngFlat(smoke(), "turbo", new Uint8Array(0), new Uint32Array(0), "speed", false),
  };
})();

/** An input whose copy into memory throws after pg_alloc ran: a call stopped part way, inside the glue. */
const stopsMidCopy = (): Uint8Array => ({ length: 64, get 0(): number { throw new Error("stopped mid-call"); } }) as unknown as Uint8Array;

/**
 * An instance whose pg_render_png can be made to stop part way: when `stop` is set it runs the real
 * export, overwrites the heap (the memory a killed render leaves is in no known state) and throws.
 */
function stoppable() {
  const inst = new WebAssembly.Instance(module, {});
  const real = inst.exports as Exports;
  const ctl = { stop: false, wipe: true };
  const x: Exports = {
    ...real,
    pg_render_png: (...a: number[]) => {
      const status = (real.pg_render_png as (...a: number[]) => number)(...a);
      if (!ctl.stop) return status;
      ctl.stop = false;
      if (ctl.wipe) new Uint8Array(real.memory.buffer).fill(0xa5, 1 << 16);
      throw new Error("terminated");
    },
  };
  return { glue: bind(x), real, ctl };
}

describe("glue.js: an instance whose call did not return is marked broken", () => {
  it("a normal call, and a call that returns an error status, leave it usable", () => {
    const { glue } = stoppable();
    expect(glue.broken).toBe(false);
    expect(glue.renderFlat(smoke(), "fast", new Uint8Array(0), new Uint32Array(0))).toEqual(ref.rgba);
    expect(() => glue.encodePng(new Uint8Array(4), 10, 10, true, "speed")).toThrow(/width \* height/);
    expect(() => glue.renderFlat(new Uint8Array([1, 2, 3]), "fast", new Uint8Array(0), new Uint32Array(0))).toThrow(Error);
    // Arguments refused before any call into the instance do not count either.
    expect(() => glue.renderFlat(smoke(), "bogus", new Uint8Array(0), new Uint32Array(0))).toThrow(/quality must be/);
    expect(glue.broken).toBe(false);
    expect(glue.renderPngFlat(smoke(), "turbo", new Uint8Array(0), new Uint32Array(0), "speed", false)).toEqual(ref.png);
  });

  it("a call stopped inside the export marks it broken; it refuses further calls; fresh() gives the reference bytes", () => {
    const { glue, ctl } = stoppable();
    ctl.stop = true;
    expect(() => glue.renderPngFlat(smoke(), "turbo", new Uint8Array(0), new Uint32Array(0), "speed", false)).toThrow("terminated");
    expect(glue.broken).toBe(true);
    expect(() => glue.renderFlat(smoke(), "fast", new Uint8Array(0), new Uint32Array(0))).toThrow(/stopped mid-call earlier/);
    const fresh = glue.fresh(module);
    expect(fresh.broken).toBe(false);
    expect(fresh.renderPngFlat(smoke(), "turbo", new Uint8Array(0), new Uint32Array(0), "speed", false)).toEqual(ref.png);
    expect(fresh.renderFlat(smoke(), "fast", new Uint8Array(0), new Uint32Array(0))).toEqual(ref.rgba);
  });

  it("a call stopped while copying an input in (after pg_alloc) marks it broken", () => {
    const { glue } = stoppable();
    expect(() => glue.renderFlat(stopsMidCopy(), "fast", new Uint8Array(0), new Uint32Array(0))).toThrow("stopped mid-call");
    expect(glue.broken).toBe(true);
    // Also on the second input (the externals' pixels), after the first was copied in.
    const g = stoppable().glue;
    expect(() => g.renderFlat(smoke(), "fast", stopsMidCopy(), new Uint32Array(0))).toThrow("stopped mid-call");
    expect(g.broken).toBe(true);
    // Metadata that is not a Uint32Array is converted before any call: that throw leaves it usable.
    const h = stoppable().glue;
    expect(() => h.renderFlat(smoke(), "fast", new Uint8Array(0), stopsMidCopy() as unknown as Uint32Array)).toThrow("stopped mid-call");
    expect(h.broken).toBe(false);
    expect(h.renderFlat(smoke(), "fast", new Uint8Array(0), new Uint32Array(0))).toEqual(ref.rgba);
  });

  it("a real trap (its memory overwritten, as a killed render can leave it) marks it broken", () => {
    const { glue, real } = stoppable();
    new Uint8Array(real.memory.buffer).fill(0xff, 1 << 16);
    let err: unknown;
    try {
      glue.renderPngFlat(smoke(), "turbo", new Uint8Array(0), new Uint32Array(0), "speed", false);
    } catch (e) {
      err = e;
    }
    expect(err).toBeInstanceOf(WebAssembly.RuntimeError);
    expect(glue.broken).toBe(true);
  });
});

describe("bindApi replaces a broken instance before the next call", () => {
  it("the call after one that was stopped succeeds with the reference bytes, for every entry point", () => {
    for (const next of ["render", "renderPng", "encodePng"] as const) {
      const { glue, ctl } = stoppable();
      const renew = vi.fn(() => glue.fresh(module));
      const api = bindApi(glue, renew);
      expect(api.renderPng(smoke(), "turbo", [], "speed", false)).toEqual(ref.png);
      ctl.stop = true;
      expect(() => api.renderPng(smoke(), "turbo", [], "speed", false)).toThrow("terminated");
      expect(renew).not.toHaveBeenCalled();
      if (next === "render") expect(api.render(smoke(), "fast", [])).toEqual(ref.rgba);
      if (next === "renderPng") expect(api.renderPng(smoke(), "turbo", [], "speed", false)).toEqual(ref.png);
      if (next === "encodePng") expect(api.encodePng(ref.rgba, 64, 48, true, "speed")).toEqual(bind(new WebAssembly.Instance(module, {}).exports as Exports).encodePng(ref.rgba, 64, 48, true, "speed"));
      expect(renew).toHaveBeenCalledTimes(1);
      // And it stays on the fresh instance: no more renewals.
      expect(api.render(smoke(), "fast", [])).toEqual(ref.rgba);
      expect(renew).toHaveBeenCalledTimes(1);
    }
  });

  it("after a real trap, the trapping call throws and the next one succeeds", () => {
    const { glue, real } = stoppable();
    const api = bindApi(glue, () => glue.fresh(module));
    new Uint8Array(real.memory.buffer).fill(0xff, 1 << 16);
    expect(() => api.renderPng(smoke(), "turbo", [], "speed", false)).toThrow(WebAssembly.RuntimeError);
    expect(api.renderPng(smoke(), "turbo", [], "speed", false)).toEqual(ref.png);
  });

  it("an error status does not renew (the instance is fine)", () => {
    const { glue } = stoppable();
    const renew = vi.fn(() => glue.fresh(module));
    const api = bindApi(glue, renew);
    expect(() => api.encodePng(new Uint8Array(4), 10, 10, true, "speed")).toThrow(/width \* height/);
    expect(api.render(smoke(), "fast", [])).toEqual(ref.rgba);
    expect(renew).not.toHaveBeenCalled();
  });

  it("breaks over and over: each time the next call renews and succeeds", () => {
    const { glue } = stoppable();
    const api = bindApi(glue, () => glue.fresh(module));
    for (let i = 0; i < 20; i++) {
      expect(() => api.render(stopsMidCopy(), "fast", [])).toThrow("stopped mid-call");
      expect(api.renderPng(smoke(), "turbo", [], "speed", false)).toEqual(ref.png);
    }
  });

  it("a renew that fails throws, and the call after it tries again", () => {
    const { glue, ctl } = stoppable();
    let fail = true;
    const api = bindApi(glue, () => {
      if (fail) throw new Error("out of memory");
      return glue.fresh(module);
    });
    ctl.stop = true;
    expect(() => api.renderPng(smoke(), "turbo", [], "speed", false)).toThrow("terminated");
    expect(() => api.render(smoke(), "fast", [])).toThrow("out of memory");
    fail = false;
    expect(api.render(smoke(), "fast", [])).toEqual(ref.rgba);
  });

  it("without renew (the web build fetched by URL), a broken instance throws a clear error, not a trap", () => {
    const { glue, ctl } = stoppable();
    const api = bindApi(glue);
    ctl.stop = true;
    expect(() => api.renderPng(smoke(), "turbo", [], "speed", false)).toThrow("terminated");
    expect(() => api.render(smoke(), "fast", [])).toThrow(/stopped mid-call earlier and cannot be used again/);
  });
});

describe("loadPigment's cached instances recover", () => {
  it("Node build: a call stopped part way, then the next call gives the reference bytes on the same api object", async () => {
    vi.resetModules();
    const { loadPigment } = await import("../src/load");
    const api = await loadPigment();
    expect(() => api.render(stopsMidCopy(), "fast", [])).toThrow("stopped mid-call");
    expect(api.renderPng(smoke(), "turbo", [], "speed", false)).toEqual(ref.png);
    expect(await loadPigment()).toBe(api);
    expect(api.render(smoke(), "fast", [])).toEqual(ref.rgba);
  });

  it("web build from a WebAssembly.Module (as a Worker loads it): the same", async () => {
    vi.resetModules();
    const { loadPigment } = await import("../src/load");
    const api = await loadPigment({ module });
    expect(() => api.renderPng(stopsMidCopy(), "turbo", [], "speed", false)).toThrow("stopped mid-call");
    expect(api.renderPng(smoke(), "turbo", [], "speed", false)).toEqual(ref.png);
    expect(() => api.encodePng(stopsMidCopy(), 4, 4, false, "speed")).toThrow("stopped mid-call");
    expect(api.render(smoke(), "fast", [])).toEqual(ref.rgba);
  });

  it("web build from bytes: compiled once, so it can recover too", async () => {
    vi.resetModules();
    const { loadPigment } = await import("../src/load");
    const api = await loadPigment({ module: new Uint8Array(wasmBytes()) });
    expect(() => api.render(stopsMidCopy(), "fast", [])).toThrow("stopped mid-call");
    expect(api.renderPng(smoke(), "turbo", [], "speed", false)).toEqual(ref.png);
  });

  it("renderToPng after a stopped call renders the right PNG", async () => {
    vi.resetModules();
    const { loadPigment } = await import("../src/load");
    const { renderToPng } = await import("../src/render");
    const api = await loadPigment();
    const draw = (c: import("../src/canvas").Canvas) => c.fill({ kind: "rect", x: 0, y: 0, w: 4, h: 4 }, { kind: "solid", color: "#f00" });
    const opts = { rasterizeExternal: async () => new Uint8Array(0), encode: "speed" as const };
    const want = await renderToPng(draw, { width: 4, height: 4 }, opts);
    expect(() => api.render(stopsMidCopy(), "fast", [])).toThrow("stopped mid-call");
    expect(await renderToPng(draw, { width: 4, height: 4 }, opts)).toEqual(want);
  });
});
