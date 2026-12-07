// loadPigment: the Node build through createRequire, the web build from a WebAssembly.Module (as
// Cloudflare Workers import .wasm), one cached instance. Needs scripts/build-wasm.sh output.
import { readFileSync } from "node:fs";
import { beforeAll, describe, expect, it } from "vitest";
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
