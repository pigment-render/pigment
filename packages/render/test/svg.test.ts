// renderSvg (`@pigment/render/svg`, stage 2 milestone 1): SVG text in, PNG or RGBA out, with
// pigment-svg compiled into the svg WASM build. The pixels match resvg within the bar on a scene
// of shapes, a gradient, a blur and a clip; the PNG, RGBA, strip and command outputs agree with
// each other and with the default build rendering the same commands; skipped features come back
// as warnings; malformed SVG and bad options reject. The root entry must not reach the svg build.
import { existsSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { beforeAll, describe, expect, it } from "vitest";
import { loadPigment, type PigmentApi } from "../src/load";
import { stitchStrips } from "../src/strips";
import { loadSvg, PigmentSvgError, planSvg, renderSvg, renderSvgCommandsStrip, renderSvgStrip, renderSvgStripWith, renderSvgWith, svgCommands, svgCost } from "../src/svg";
import { decodePng, fidelity, meetsBar, requireWasm, resvgRgba, showFidelity, stripDiff, svgDoc } from "./helpers";

const W = 160, H = 90;
const scene = svgDoc(
  W,
  H,
  `<defs>
    <linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#1b1f3a"/><stop offset="1" stop-color="#5b3cc4"/></linearGradient>
    <filter id="b" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="4"/></filter>
    <clipPath id="c"><circle cx="120" cy="45" r="30"/></clipPath>
  </defs>
  <rect width="${W}" height="${H}" fill="url(#g)"/>
  <circle cx="50" cy="45" r="22" fill="#ff8a3d" filter="url(#b)"/>
  <g clip-path="url(#c)"><rect x="90" y="10" width="60" height="70" fill="#3ddcff" opacity="0.8"/></g>
  <path d="M10 80 C 40 60, 80 95, 150 70" stroke="#fff" stroke-width="3" fill="none" stroke-linecap="round"/>`,
);

let api: PigmentApi;

beforeAll(async () => {
  requireWasm();
  const glue = fileURLToPath(new URL("../wasm/svg/node/pigment_wasm.js", import.meta.url));
  if (!existsSync(glue)) throw new Error("packages/render/wasm/svg is missing: run scripts/build-wasm.sh from the repo root first");
  api = await loadSvg();
});

describe("renderSvg", () => {
  it("matches resvg within the bar, Fast and Exact", async () => {
    const want = resvgRgba(scene);
    for (const quality of ["fast", "exact"] as const) {
      const r = await renderSvg(scene, { quality, output: "rgba" });
      expect([r.width, r.height]).toEqual([W, H]);
      expect(r.warnings).toEqual([]);
      const f = fidelity(r.bytes, want.rgba, W);
      expect(meetsBar(f), `${quality}: ${showFidelity(f)}`).toBe(true);
    }
  });

  it("gives the same pixels as PNG, RGBA, stitched strips, and the commands through the default build", async () => {
    const png = await renderSvg(scene, { quality: "turbo", encode: "speed" });
    const rgba = await renderSvg(scene, { quality: "turbo", output: "rgba" });
    const decoded = decodePng(png.bytes);
    expect([decoded.width, decoded.height]).toEqual([W, H]);
    // An opaque scene: RGB PNG pixels are the RGBA pixels.
    expect(Buffer.from(decoded.rgba).equals(Buffer.from(rgba.bytes))).toBe(true);
    const strips = [];
    for (const rows of [[0, 31], [31, 64], [64, 90]] as [number, number][]) strips.push((await renderSvgStrip(scene, { quality: "turbo", encode: "speed", rows })).bytes);
    // Strips deflate in their own blocks: the stitched PNG has the whole render's pixels (within a
    // strip's rounding, `stripDiff`).
    const stitched = decodePng(await stitchStrips(strips));
    expect([stitched.width, stitched.height]).toEqual([W, H]);
    expect(stripDiff(stitched.rgba, rgba.bytes)).toBeNull();
    const cmds = svgCommands(api, scene);
    const base = await loadPigment();
    expect(Buffer.from(base.renderPng(cmds.bytes, "turbo", [], "speed", false)).equals(Buffer.from(png.bytes))).toBe(true);
  });

  it("lists skipped features as warnings and still draws the rest", () => {
    const doc = svgDoc(W, H, `<rect width="${W}" height="${H}" fill="#123"/><text x="10" y="40" font-size="20" fill="#fff">hello</text>`);
    const r = renderSvgWith(api, doc, { output: "rgba" });
    expect(r.warnings.length).toBeGreaterThan(0);
    expect(r.warnings.join("\n")).toMatch(/text/);
    expect(Array.from(r.bytes.subarray(0, 4))).toEqual([0x11, 0x22, 0x33, 0xff]);
  });

  it("rejects malformed SVG and bad options", async () => {
    await expect(renderSvg("<svg")).rejects.toThrow(/^svg invalid: /);
    await expect(renderSvg("<svg")).rejects.toMatchObject({ name: "PigmentSvgError", code: "invalid" });
    await expect(renderSvg("<g/>")).rejects.toThrow(/<svg>/);
    await expect(renderSvg(svgDoc(0, 10, ""))).rejects.toThrow(/size/);
    await expect(renderSvg(42 as unknown as string)).rejects.toThrow(/must be a string/);
    await expect(renderSvg(scene, { output: "jpeg" as "png" })).rejects.toThrow(/output/);
    await expect(renderSvg(scene, { quality: "best" as "fast" })).rejects.toThrow(/quality/);
    await expect(renderSvgStrip(scene, { rows: [10, 5] })).rejects.toThrow(/rows/);
    await expect(renderSvgStrip(scene, { rows: [0, H + 1] })).rejects.toThrow(/rows/);
    // The instance is still usable after the errors.
    expect(renderSvgWith(api, scene).bytes.length).toBeGreaterThan(0);
  });

  it("lists lossy features as unsupported, and with strict rejects with code \"unsupported\"", async () => {
    const doc = svgDoc(W, H, `<rect width="${W}" height="${H}" fill="#123"/><text x="10" y="40" font-size="20" fill="#fff">hello</text>`);
    const r = renderSvgWith(api, doc, { output: "rgba" });
    expect(r.unsupported.join("\n")).toMatch(/text/);
    let err: unknown;
    try {
      renderSvgWith(api, doc, { strict: true });
    } catch (e) {
      err = e;
    }
    expect(err).toBeInstanceOf(PigmentSvgError);
    expect((err as PigmentSvgError).code).toBe("unsupported");
    expect((err as PigmentSvgError).features.join("\n")).toMatch(/text/);
    // Notes (an invalid value skipped as the spec says) are warnings, not unsupported: strict passes.
    const noted = svgDoc(W, H, `<rect width="${W}" height="${H}" fill="#123" transform="nonsense"/>`);
    const n = renderSvgWith(api, noted, { strict: true });
    expect(n.warnings.length).toBeGreaterThan(0);
    expect(n.unsupported).toEqual([]);
    // A supported scene passes strict with nothing listed.
    expect(renderSvgWith(api, scene, { strict: true }).unsupported).toEqual([]);
  });

  it("measures cost and plans strips within the Workers Free budget, or rejects with code \"budget\"", () => {
    const c = svgCost(api, scene);
    expect([c.width, c.height]).toEqual([W, H]);
    expect(c.features.canvas_mp).toBeCloseTo((W * H) / 1e6, 6);
    expect(c.features.draws).toBeGreaterThan(0);
    // A plain scene (no blur, no noise) small enough for one request.
    const plain = svgDoc(W, H, `<rect width="${W}" height="${H}" fill="#123"/><circle cx="50" cy="45" r="22" fill="#ff8a3d"/>`);
    const small = planSvg(api, plain);
    expect(small.strips).toBe(1);
    expect(small.rows).toEqual([[0, H]]);
    expect(small.predictedMs).toBeLessThanOrEqual(7);
    // Blur and noise are predicted too, strip by strip (their reach counted in each strip).
    const blurred = planSvg(api, scene);
    expect(blurred.strips).toBeGreaterThanOrEqual(1);
    expect(blurred.predictedMs).toBeLessThanOrEqual(7);
    // A blur over a share card: within a budget, in more strips than one when it is tight.
    const blurCard = svgDoc(
      1200,
      630,
      `<defs><filter id="b"><feGaussianBlur stdDeviation="3"/></filter></defs><rect width="1200" height="630" fill="#123"/><g filter="url(#b)">${Array.from({ length: 24 }, (_, i) => `<circle cx="${50 * i + 25}" cy="${(i * 197) % 630}" r="40" fill="#ff8a3d"/>`).join("")}</g>`,
    );
    // A tight budget (6 ms, so 4.2 per strip) makes it split.
    const split = planSvg(api, blurCard, { maxStrips: 20, budgetMs: 6 });
    expect(split.strips).toBeGreaterThan(1);
    expect(split.predictedMs).toBeLessThanOrEqual(4.2);
    expect(split.rows[0]![0]).toBe(0);
    expect(split.rows.at(-1)![1]).toBe(630);
    // The plan read the SVG once: its commands are pigment-svg's, and each strip renders from them
    // to the bytes renderSvgStrip makes from the SVG.
    expect(Buffer.from(split.commands).equals(Buffer.from(svgCommands(api, blurCard).bytes))).toBe(true);
    expect(split.predictedReadMs).toBeGreaterThan(0);
    for (const rows of [split.rows[0]!, split.rows.at(-1)!]) {
      const fromCommands = renderSvgCommandsStrip(api, split.commands, { quality: "turbo", encode: "speed", rows });
      const fromSvg = renderSvgStripWith(api, blurCard, { quality: "turbo", encode: "speed", rows }).bytes;
      expect(Buffer.from(fromCommands).equals(Buffer.from(fromSvg))).toBe(true);
    }
    expect(() => renderSvgCommandsStrip(api, split.commands, { rows: [10, 5] })).toThrow(PigmentSvgError);
    expect(() => renderSvgCommandsStrip(api, "x" as unknown as Uint8Array, { rows: [0, 32] })).toThrow(/commands must be a Uint8Array/);
    // A host's own margin per generator: a smaller one plans no more strips.
    expect(planSvg(api, blurCard, { maxStrips: 20, budgetMs: 6, margin: 0.5 }).strips).toBeLessThan(split.strips);
    expect(() => planSvg(api, blurCard, { margin: -1 })).toThrow(/margin/);
    // A plain 4K frame in one request is over 10 ms; with room it is planned.
    const big = svgDoc(3840, 2160, `<rect width="3840" height="2160" fill="#123"/><circle cx="1900" cy="1000" r="900" fill="#ff8a3d"/>`);
    expect(() => planSvg(api, big, { maxStrips: 1 })).toThrow(/svg budget: predicted/);
    const roomy = planSvg(api, big, { budgetMs: 1e6 });
    expect(roomy.strips).toBe(1);
    expect(roomy.rows).toEqual([[0, 2160]]);
  });

  it("is not reachable from the root entry or its build", async () => {
    const root = readFileSync(fileURLToPath(new URL("../src/index.ts", import.meta.url)), "utf8");
    expect(root).not.toMatch(/svg\.js|wasm\/svg/);
    const base = await loadPigment();
    expect(() => base.svg(scene, 1, "fast", "speed", false)).toThrow(/no SVG reader/);
  });
});
