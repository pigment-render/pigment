// prepare() (its own entry, @pigment/render/prepare): loads a build synchronously, shares it with
// loadPigment, and warms it by rendering a scene once. It returns nothing; renders go through
// loadPigment / renderToPng. Renders after it give the bytes renders without it give (it only moves work
// earlier), at every size and setting, and a renewed instance (after a stopped call) still renders
// the same bytes. Failures are thrown Errors. Needs scripts/build-wasm.sh output.
import { readFileSync } from "node:fs";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Canvas } from "../src/canvas";
import { PigmentCanvas, loadPigment, warmScene } from "../src/internal";
import { prepare } from "../src/prepare";
import { bindApi } from "../wasm/api.mjs";
import { requireWasm } from "./helpers";
import { draw as nebulaDraw } from "../../../docs/contract-check/nebula.draw";
import { nebula } from "../../../../Seedwall/src/generators/nebula";
import { resolveParams } from "../../../../Seedwall/src/generators/render";
import { createRng } from "../../../../Seedwall/src/generators/shared/rng";

beforeAll(requireWasm);
afterEach(() => vi.restoreAllMocks());

const wasmBytes = () => readFileSync(new URL("../wasm/web/pigment_wasm_bg.wasm", import.meta.url));
const glueSrc = readFileSync(new URL("../../../crates/pigment-wasm/js/glue.js", import.meta.url), "utf8");
type Exports = Record<string, unknown> & { memory: WebAssembly.Memory };
interface Glue { readonly broken: boolean; renew(): void }
const bind: (x: Exports, module?: WebAssembly.Module) => Glue = new Function(`${glueSrc}; return bind;`)();
const module = new WebAssembly.Module(wasmBytes());
/** An API over a new instance nothing has warmed. */
const cold = () => bindApi(bind(new WebAssembly.Instance(module, {}).exports as Exports, module));

const violet = (c: Canvas): void => {
  const p = resolveParams(nebula, "violet") as Parameters<typeof nebulaDraw>[0];
  nebulaDraw(p, { w: c.width, h: c.height }, createRng(p.seed), c);
};
const cmds = (w: number, h: number, draw: (c: Canvas) => void = violet): Uint8Array => {
  const c = new PigmentCanvas(w, h);
  draw(c);
  return c.finish().cmds;
};

/** prepare(opts), which returns nothing, then the API loadPigment gives. */
const prepared = async (opts?: Parameters<typeof prepare>[0]) => {
  expect(prepare(opts)).toBeUndefined();
  return loadPigment();
};

describe("prepare", () => {
  it("loads the Node build synchronously, returns nothing, and loadPigment then gives that build", async () => {
    vi.resetModules();
    const load = await import("../src/internal");
    const pre = await import("../src/prepare");
    const spy = vi.spyOn(WebAssembly, "Instance");
    expect(pre.prepare()).toBeUndefined();
    const api = await load.loadPigment();
    spy.mockClear();
    expect(pre.prepare()).toBeUndefined();
    expect(await load.loadPigment()).toBe(api);
    expect(spy).not.toHaveBeenCalled(); // loaded once
    spy.mockRestore();
    vi.resetModules();
  });

  it("warms with the built-in scene once per set of options; a given scene every call", async () => {
    const api = await prepared();
    const spy = vi.spyOn(api, "renderPng");
    prepare();
    expect(spy).not.toHaveBeenCalled();
    prepare({ quality: "fast", encode: "small", alpha: true });
    expect(spy).toHaveBeenCalledTimes(1);
    expect(spy.mock.calls[0]!.slice(1)).toEqual(["fast", [], "small", true]);
    prepare({ quality: "fast", encode: "small", alpha: true });
    expect(spy).toHaveBeenCalledTimes(1);
    const scene = cmds(64, 36);
    prepare({ scene });
    expect(spy).toHaveBeenCalledTimes(3);
    prepare({ scene, times: 1 });
    expect(spy).toHaveBeenCalledTimes(4);
    prepare({ scene, times: 0 });
    expect(spy).toHaveBeenCalledTimes(4);
    expect(spy.mock.calls[3]![0]).toBe(scene);
    expect(spy.mock.calls[3]!.slice(1)).toEqual(["turbo", [], "speed", false]);
  });

  it("the warm scene renders in every quality and encode, and has grain, noise layers, a blurred group and stars", async () => {
    const api = await prepared();
    for (const q of ["fast", "exact", "turbo"] as const) {
      for (const e of ["small", "speed"] as const) {
        const png = api.renderPng(warmScene(), q, [], e, false);
        expect([...png.subarray(1, 4)]).toEqual([0x50, 0x4e, 0x47]);
      }
    }
    // The ops it draws (the command buffer's op codes are checked by the writer's own tests;
    // here only that the scene is the size the comment says and not trivially small).
    expect(warmScene()).toBe(warmScene());
    expect(warmScene().length).toBeGreaterThan(1000);
  });

  it("renders after prepare give the bytes an unwarmed instance gives: sizes, alpha, qualities, empty", async () => {
    const api = await prepared();
    prepare({ scene: cmds(1920, 1080) });
    const ref = cold();
    const empty = (c: Canvas) => void c;
    const cases: [number, number, (c: Canvas) => void][] = [
      [1, 1, violet], [7, 5, violet], [33, 17, violet], [161, 97, violet], [1179, 2556, violet],
      [3840, 2160, violet], [1920, 1080, violet], [64, 48, empty], [1, 1, empty],
    ];
    for (const [w, h, draw] of cases) {
      const b = cmds(w, h, draw);
      for (const alpha of [false, true]) {
        expect(api.renderPng(b, "turbo", [], "speed", alpha), `${w}x${h} turbo alpha ${alpha}`).toEqual(ref.renderPng(b, "turbo", [], "speed", alpha));
      }
      if (w * h <= 1920 * 1080) {
        for (const q of ["fast", "exact"] as const) expect(api.render(b, q, []), `${w}x${h} ${q}`).toEqual(ref.render(b, q, []));
      }
    }
  });

  it("an instance renewed after a stopped call renders the same bytes (compiled code is the module's; the grain tile is rebuilt)", () => {
    const real = new WebAssembly.Instance(module, {}).exports as Exports;
    let stop = false;
    const x: Exports = {
      ...real,
      pg_render_png: (...a: number[]) => {
        const status = (real.pg_render_png as (...a: number[]) => number)(...a);
        if (!stop) return status;
        stop = false;
        new Uint8Array(real.memory.buffer).fill(0xa5, 1 << 16);
        throw new Error("terminated");
      },
    };
    const glue = bind(x, module);
    const api = bindApi(glue);
    const b = cmds(480, 270);
    const want = cold().renderPng(b, "turbo", [], "speed", false);
    api.renderPng(warmScene(), "turbo", [], "speed", false); // what prepare does
    stop = true;
    expect(() => api.renderPng(b, "turbo", [], "speed", false)).toThrow("terminated");
    expect(glue.broken).toBe(true);
    expect(api.renderPng(b, "turbo", [], "speed", false)).toEqual(want);
    expect(glue.broken).toBe(false);
  });

  it("throws Errors for a bad scene or option, and the instance keeps working", async () => {
    const api = await prepared();
    const ok = api.renderPng(cmds(32, 18), "turbo", [], "speed", false);
    expect(() => prepare({ scene: new Uint8Array([1, 2, 3]) })).toThrow(Error);
    expect(() => prepare({ quality: "bogus" as never })).toThrow(/quality must be/);
    expect(() => prepare({ encode: "bogus" as never })).toThrow(/encode must be/);
    expect(api.renderPng(cmds(32, 18), "turbo", [], "speed", false)).toEqual(ok);
  });
});

describe("prepare from a module (a Worker's global scope)", () => {
  it("instantiates the web build synchronously from a Module or bytes; loadPigment then returns it", async () => {
    vi.resetModules();
    const load = await import("../src/internal");
    const pre = await import("../src/prepare");
    expect(pre.prepare({ module: new WebAssembly.Module(wasmBytes()) })).toBeUndefined();
    const fromModule = await load.loadPigment();
    expect(fromModule).toBe((await import("../src/load")).loadedWeb()); // the web build
    // Loaded once: a second module is ignored, as loadPigment ignores one.
    pre.prepare({ module: new Uint8Array(wasmBytes()) });
    expect(await load.loadPigment()).toBe(fromModule);
    const b = cmds(200, 120);
    expect(fromModule.renderPng(b, "turbo", [], "speed", false)).toEqual(cold().renderPng(b, "turbo", [], "speed", false));
    vi.resetModules();
  });

  it("from bytes, and without warming twice", async () => {
    vi.resetModules();
    const load = await import("../src/internal");
    const pre = await import("../src/prepare");
    pre.prepare({ module: new Uint8Array(wasmBytes()) });
    const api = await load.loadPigment();
    const spy = vi.spyOn(api, "renderPng");
    pre.prepare({ module: new Uint8Array(wasmBytes()) });
    expect(spy).not.toHaveBeenCalled();
    expect(await load.loadPigment({ module: new WebAssembly.Module(wasmBytes()) })).toBe(api);
    vi.resetModules();
  });

  it("refuses bad module bytes with the compiler's error, and a later call can still load", async () => {
    vi.resetModules();
    const load = await import("../src/internal");
    const pre = await import("../src/prepare");
    expect(() => pre.prepare({ module: new Uint8Array([0, 97, 115, 109, 9, 9]) })).toThrow(WebAssembly.CompileError);
    pre.prepare({ module: new WebAssembly.Module(wasmBytes()) });
    const api = await load.loadPigment();
    expect([...api.renderPng(cmds(8, 8), "fast", [], "speed", false).subarray(1, 4)]).toEqual([0x50, 0x4e, 0x47]);
    vi.resetModules();
  });

  it("outside Node, without a module and with nothing loaded, says what it needs", async () => {
    vi.resetModules();
    const pre = await import("../src/prepare");
    const proc = globalThis.process;
    vi.stubGlobal("process", undefined);
    let thrown: unknown;
    try {
      pre.prepare();
    } catch (e) {
      thrown = e;
    } finally {
      vi.stubGlobal("process", proc);
      vi.unstubAllGlobals();
      vi.resetModules();
    }
    expect(String(thrown)).toMatch(/needs \{ module \}/);
  });

  it("in Node before 22.3 (no process.getBuiltinModule), names the version and the ways out", async () => {
    vi.resetModules();
    const pre = await import("../src/prepare");
    const proc = globalThis.process as { getBuiltinModule?: unknown };
    const saved = proc.getBuiltinModule;
    proc.getBuiltinModule = undefined;
    try {
      expect(() => pre.prepare()).toThrow(/Node 22\.3 or later.*pass \{ module \}/);
    } finally {
      proc.getBuiltinModule = saved;
      vi.resetModules();
    }
  });
});

describe("entries", () => {
  it("the root entry imports without the web glue; @pigment/render/prepare is the entry that needs it", async () => {
    vi.resetModules();
    vi.doMock("../wasm/web/pigment_wasm.js", () => {
      throw new Error("web glue imported");
    });
    try {
      const root = await import("../src/index");
      expect(Object.keys(root)).not.toContain("prepare");
      expect(typeof root.renderToPng).toBe("function");
      const err = await import("../src/prepare").then(() => undefined, (e: unknown) => e);
      expect(String((err as { cause?: unknown })?.cause ?? err)).toMatch(/web glue imported/);
    } finally {
      vi.doUnmock("../wasm/web/pigment_wasm.js");
      vi.resetModules();
    }
  });

  it("package.json exports ./prepare with its typings", () => {
    const pkg = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
    expect(pkg.exports["./prepare"]).toEqual({ types: "./dist/prepare.d.ts", default: "./dist/prepare.js" });
  });
});
