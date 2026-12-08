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
