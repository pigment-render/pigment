// loadPigment: the Node build through createRequire, the web build from a WebAssembly.Module (as
// Cloudflare Workers import .wasm), one cached instance. Needs scripts/build-wasm.sh output.
import { readFileSync } from "node:fs";
import { beforeAll, describe, expect, it, vi } from "vitest";
import { loadPigment } from "../src/load";
import { requireWasm } from "./helpers";

beforeAll(requireWasm);

const smoke = () => new Uint8Array(readFileSync(new URL("../../../fixtures/smoke.bin", import.meta.url)));

describe("loadPigment", () => {
  it("loads the Node build and renders fixtures/smoke.bin (64 x 48)", async () => {
    const api = await loadPigment();
    const rgba = api.render(smoke(), false, []);
    expect(rgba.length).toBe(64 * 48 * 4);
    const png = api.renderPng(smoke(), true, [], "speed", false);
    expect([...png.subarray(1, 4)]).toEqual([0x50, 0x4e, 0x47]);
  });

  it("takes the quality by name (fast, exact, turbo) or as a boolean (true is exact)", async () => {
    const api = await loadPigment();
    expect(api.render(smoke(), "exact", [])).toEqual(api.render(smoke(), true, []));
    expect(api.render(smoke(), "fast", [])).toEqual(api.render(smoke(), false, []));
    // No noise layers in the smoke scene: Turbo draws Fast's pixels.
    expect(api.render(smoke(), "turbo", [])).toEqual(api.render(smoke(), "fast", []));
    expect(() => api.render(smoke(), "bogus" as never, [])).toThrow(/quality must be/);
  });

  it("caches: the same instance every call", async () => {
    expect(await loadPigment()).toBe(await loadPigment());
  });

  it("loads the web build from a WebAssembly.Module or bytes, and draws the same pixels as the Node build", async () => {
    const bytes = readFileSync(new URL("../wasm/web/pigment_wasm_bg.wasm", import.meta.url));
    const node = (await loadPigment()).render(smoke(), true, []);
    const fromModule = await loadPigment({ module: new WebAssembly.Module(bytes) });
    expect(fromModule.render(smoke(), true, [])).toEqual(node);
    const fromBytes = await loadPigment({ module: new Uint8Array(bytes) });
    expect(fromBytes.render(smoke(), true, [])).toEqual(node);
  });
});

describe("Pigment's own glue (no wasm-bindgen)", () => {
  const wasmBytes = () => readFileSync(new URL("../wasm/web/pigment_wasm_bg.wasm", import.meta.url));

  it("the .wasm imports nothing and exports only memory and the raw pg_* functions", () => {
    const mod = new WebAssembly.Module(wasmBytes());
    expect(WebAssembly.Module.imports(mod)).toEqual([]);
    expect(WebAssembly.Module.exports(mod).map((e) => e.name).sort()).toEqual(
      // pg_render_rows, pg_render_png_strip, pg_stitch_parts and pg_stitch_png: strips (round 23 X2).
      ["memory", "pg_alloc", "pg_encode_png", "pg_free", "pg_out_free", "pg_out_len", "pg_out_ptr", "pg_render", "pg_render_png", "pg_render_png_strip", "pg_render_rows", "pg_stitch_parts", "pg_stitch_png"],
    );
    // The nebula variant (@pigment/render/nebula): the same (strips included), plus pg_nebula.
    const neb = new WebAssembly.Module(readFileSync(new URL("../wasm/nebula/web/pigment_wasm_bg.wasm", import.meta.url)));
    expect(WebAssembly.Module.imports(neb)).toEqual([]);
    expect(WebAssembly.Module.exports(neb).map((e) => e.name).sort()).toEqual(
      ["memory", "pg_alloc", "pg_encode_png", "pg_free", "pg_nebula", "pg_out_free", "pg_out_len", "pg_out_ptr", "pg_render", "pg_render_png", "pg_render_png_strip", "pg_render_rows", "pg_stitch_parts", "pg_stitch_png"],
    );
  });

  it("Node and web builds share one .wasm (the same bytes)", () => {
    expect(readFileSync(new URL("../wasm/node/pigment_wasm_bg.wasm", import.meta.url))).toEqual(wasmBytes());
  });

  it("errors are Errors carrying the Rust message, and the instance keeps working after one", async () => {
    const api = await loadPigment();
    const ok = api.render(smoke(), "fast", []);
    const err = (() => {
      try {
        api.encodePng(ok, 10, 10, true, "small");
      } catch (e) {
        return e;
      }
    })();
    expect(err).toBeInstanceOf(Error);
    expect((err as Error).message).toMatch(/width \* height/);
    expect(() => api.render(new Uint8Array([1, 2, 3]), "fast", [])).toThrow(Error);
    expect(() => api.renderPng(smoke(), "fast", [], "bogus" as never, false)).toThrow('encode must be "small" or "speed", got "bogus"');
    expect(() => api.render(smoke(), "bogus" as never, [])).toThrow('quality must be "fast", "exact" or "turbo", got "bogus"');
    expect(api.render(smoke(), "fast", [])).toEqual(ok);
  });

  it("takes externals and plain arrays as wasm-bindgen did", async () => {
    const api = await loadPigment();
    const rgba = new Uint8Array(4 * 4 * 4).fill(255);
    const withExt = api.render(smoke(), "fast", [{ rgba, x: 1, y: 2, w: 4, h: 4 }]);
    expect(withExt.length).toBe(64 * 48 * 4);
    const plain = api.render(smoke(), "fast", []);
    const png = api.encodePng(plain, 64, 48, true, "speed");
    expect(api.encodePng([...plain] as unknown as Uint8Array, 64, 48, true, "speed")).toEqual(png);
    expect(api.encodePng(new Uint8ClampedArray(plain) as unknown as Uint8Array, 64, 48, true, "speed")).toEqual(png);
  });

  it("renders many times without growing memory unboundedly (inputs and outputs are freed)", async () => {
    const api = await loadPigment();
    const first = api.renderPng(smoke(), "fast", [], "small", true);
    for (let i = 0; i < 200; i++) expect(api.renderPng(smoke(), "fast", [], "small", true)).toEqual(first);
  });
});

describe("a preloaded web build wins over the Node build (I2)", () => {
  it("renderToPng uses the web build loaded with { module } even where process.versions.node is set", async () => {
    vi.resetModules();
    // Fresh modules with the Node path made to fail, as in a Worker with nodejs_compat (no fs, no createRequire).
    const createRequire = vi.fn(() => () => {
      throw new Error("node path taken");
    });
    vi.doMock("node:module", () => ({ createRequire }));
    try {
      const load = await import("../src/load");
      const render = await import("../src/render");
      // Sanity: with nothing preloaded, the mocked Node path really fails.
      await expect(load.loadPigment()).rejects.toThrow(/node path taken/);
      const bytes = readFileSync(new URL("../wasm/web/pigment_wasm_bg.wasm", import.meta.url));
      const web = await load.loadPigment({ module: new WebAssembly.Module(bytes) });
      expect(await load.loadPigment()).toBe(web);
      const png = await render.renderToPng(
        (c) => c.fill({ kind: "rect", x: 0, y: 0, w: 4, h: 4 }, { kind: "solid", color: "#f00" }),
        { width: 4, height: 4 },
        { rasterizeExternal: async () => new Uint8Array(0) },
      );
      expect([...png.subarray(1, 4)]).toEqual([0x50, 0x4e, 0x47]);
    } finally {
      vi.doUnmock("node:module");
      vi.resetModules();
    }
  });
});
