// renderToPng (Pigment WASM) against resvg rendering renderToSvg's output for the same draw
// function, over the fidelity bar; the rasterizeExternal protocol. Needs scripts/build-wasm.sh output.
import { createHash } from "node:crypto";
import { beforeAll, describe, expect, it, vi } from "vitest";
import type { Canvas, Paint, Region } from "../src/canvas";
import { renderToPng, renderToSvg } from "../src/index";
import { decodePng, fidelity, meetsBar, requireWasm, resvgExternal, resvgRgba, showFidelity } from "./helpers";
import { draw as nebulaDraw } from "../../../docs/contract-check/nebula.draw";
import { nebula } from "../../../../Seedwall/src/generators/nebula";
import { resolveParams } from "../../../../Seedwall/src/generators/render";
import { createRng } from "../../../../Seedwall/src/generators/shared/rng";

beforeAll(requireWasm);

type Draw = (c: Canvas) => void;

const shapes: Draw = (c) => {
  c.fill({ kind: "rect", x: 0, y: 0, w: 160, h: 120 }, { kind: "solid", color: "#0b1020" });
  c.fill({ kind: "rect", x: 8.3, y: 6.7, w: 50, h: 30, rx: 6 }, { kind: "solid", color: "#e0459b", opacity: 0.8 });
  c.fill({ kind: "ellipse", cx: 100, cy: 25, rx: 30, ry: 18 }, { kind: "linear", x1: 0, y1: 0, x2: 1, y2: 1, units: "box", stops: [{ offset: 0, color: "#3f8cff" }, { offset: 1, color: "#fff4e8", opacity: 0.3 }] }, { transform: [0.96, 0.28, -0.28, 0.96, 11, -27] });
  c.fill({ kind: "ellipse", cx: 40, cy: 80, rx: 25, ry: 25 }, { kind: "radial", cx: 0.5, cy: 0.5, r: 0.5, fx: 0.35, fy: 0.4, units: "box", stops: [{ offset: 0, color: "#fff" }, { offset: 0.4, color: "#6a2bd9", opacity: 0.7 }, { offset: 1, color: "#6a2bd9", opacity: 0 }] });
  c.fill({ kind: "path", path: "M80 60a20 20 0 1 1 40 0a20 20 0 1 1 -40 0zM90 60h20v12h-20z", fillRule: "evenodd" }, { kind: "solid", color: "#5fe0c8" }, { opacity: 0.9 });
  c.stroke({ kind: "path", path: "M10 110C40 90 70 118 100 100S140 90 150 112" }, { kind: "linear", x1: 10, y1: 0, x2: 150, y2: 0, units: "user", spread: "reflect", stops: [{ offset: 0, color: "#f29a3a" }, { offset: 1, color: "#c2401c" }] }, { width: 3, dash: [8, 3], cap: "round", join: "round" });
  c.stroke({ kind: "rect", x: 125, y: 70, w: 25, h: 25, rx: 4 }, { kind: "solid", color: "#fff" }, { width: 1.5, join: "bevel" }, { opacity: 0.6 });
  c.fill({ kind: "path", path: (p) => p.moveTo(130, 10).lineTo(155, 15).quadTo(150, 40, 135, 35).close() }, { kind: "solid", color: "#ffe2bf" });
};

const groups: Draw = (c) => {
  c.fill({ kind: "rect", x: 0, y: 0, w: 160, h: 120 }, { kind: "solid", color: "#101418" });
  c.group({ opacity: 0.6 }, (g) => {
    g.fill({ kind: "ellipse", cx: 30, cy: 30, rx: 20, ry: 20 }, { kind: "solid", color: "#f00" });
    g.fill({ kind: "ellipse", cx: 45, cy: 30, rx: 20, ry: 20 }, { kind: "solid", color: "#0f0" });
  });
  c.group({ region: { x: 70, y: 5, w: 40, h: 40 }, transform: [1, 0, 0, 1, 4, 2] }, (g) => g.fill({ kind: "ellipse", cx: 85, cy: 25, rx: 30, ry: 15 }, { kind: "solid", color: "#3af" }));
  c.group({ region: { x: 110, y: 0, w: 50, h: 60 }, blur: 3, colorMatrix: [0.5, 0, 0, 0, 0.2, 0, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0], colorSpace: "srgb" }, (g) =>
    g.fill({ kind: "rect", x: 120, y: 12, w: 28, h: 30 }, { kind: "solid", color: "#fc0" }),
  );
  c.group(
    {
      opacity: 0.9,
      mask: (m) => {
        m.fill({ kind: "rect", x: 0, y: 0, w: 160, h: 120 }, { kind: "solid", color: "#fff" });
        m.group({ blur: 4, region: { x: 0, y: 0, w: 160, h: 120 }, colorSpace: "linear" }, (s) =>
          s.fill({ kind: "rect", x: 40, y: 70, w: 50, h: 25, rx: 4 }, { kind: "solid", color: "#000", opacity: 0.8 }),
        );
      },
    },
    (g) => g.fill({ kind: "rect", x: 10, y: 60, w: 140, h: 50 }, { kind: "linear", x1: 0, y1: 0, x2: 1, y2: 0, units: "box", stops: [{ offset: 0, color: "#e0459b" }, { offset: 1, color: "#3f8cff" }] }),
  );
};

const noise: Draw = (c) => {
  c.fill({ kind: "rect", x: 0, y: 0, w: 200, h: 140 }, { kind: "solid", color: "#06040f" });
  const blob: Paint = { kind: "radial", cx: 0.5, cy: 0.5, r: 0.5, units: "box", stops: [{ offset: 0, color: "#fff" }, { offset: 0.5, color: "#fff", opacity: 0.5 }, { offset: 1, color: "#fff", opacity: 0 }] };
  c.noiseLayers(
    {
      sources: [
        { type: "fractalNoise", baseFrequency: 0.03, octaves: 2, seed: 11 },
        { type: "turbulence", baseFrequency: 0.04, octaves: 3, seed: 29 },
      ],
      layers: [
        { source: 0, matrix: [0, 0, 0, 0, 0.42, 0, 0, 0, 0, 0.17, 0, 0, 0, 0, 0.85, 2.4, 0, 0, 0, -0.6], opacity: 0.9, blur: 2 },
        { source: 1, matrix: [0, 0, 0, 0, 0.88, 0, 0, 0, 0, 0.27, 0, 0, 0, 0, 0.61, -3.2, 0, 0, 0, 1.1], opacity: 0.7, blur: 0.6 },
      ],
      region: { x: 10, y: 10, w: 180, h: 120 },
      colorSpace: "srgb",
    },
    (s) => {
      s.fill({ kind: "ellipse", cx: 70, cy: 60, rx: 50, ry: 35 }, blob);
      s.fill({ kind: "ellipse", cx: 130, cy: 80, rx: 55, ry: 40 }, blob);
    },
  );
  c.grain({ source: { type: "fractalNoise", baseFrequency: 0.85, octaves: 2, seed: 3, stitch: true }, matrix: [2.4, 0, 0, 0, -0.7, 2.4, 0, 0, 0, -0.7, 2.4, 0, 0, 0, -0.7, 0, 0, 0, 0, 0.06], tile: { w: 64, h: 64 } });
};

/** Pigment's PNG decoded, against resvg of renderToSvg; alpha false, so scenes are opaque. */
async function parity(name: string, draw: Draw, width: number, height: number, quality: "fast" | "exact" | "turbo") {
  const png = await renderToPng(draw, { width, height }, { quality, rasterizeExternal: resvgExternal() });
  const got = decodePng(png);
  expect([got.width, got.height]).toEqual([width, height]);
  const want = resvgRgba(renderToSvg(draw, { width, height })).rgba;
  const f = fidelity(got.rgba, want, width);
  console.log(`fidelity ${name} ${quality}: ${showFidelity(f)}`);
  expect(meetsBar(f), `${name} ${quality}: ${showFidelity(f)}`).toBe(true);
}

describe("renderToPng against resvg of renderToSvg (fidelity bar)", () => {
  for (const quality of ["fast", "exact", "turbo"] as const) {
    it(`shapes, paths with arcs, strokes, gradients (${quality})`, () => parity("shapes", shapes, 160, 120, quality));
    it(`groups: opacity, region, blur and colour matrix, mask (${quality})`, () => parity("groups", groups, 160, 120, quality));
    it(`noise layers and grain (${quality})`, () => parity("noise", noise, 200, 140, quality));
    for (const [preset, w, h] of [["violet", 480, 300], ["milky-way", 300, 480], ["oled-quote", 480, 300]] as const) {
      it(`nebula ${preset} ${w}x${h} (${quality})`, () => {
        const p = resolveParams(nebula, preset) as Parameters<typeof nebulaDraw>[0];
        return parity(`nebula ${preset}`, (c) => nebulaDraw(p, { w, h }, createRng(p.seed), c), w, h, quality);
      });
    }
  }
});

// Turbo (noise layers on the coarse cells) is not held to Fast's no-regression rule; it must meet
// the bar on the nebula scenes the benchmark draws, at its sizes.
describe("Turbo on the benchmark's nebula scenes (fidelity bar)", () => {
  for (const preset of ["violet", "milky-way"] as const)
    for (const [w, h] of [[1920, 1080], [3840, 2160]] as const)
      it(`nebula ${preset} ${w}x${h} (turbo)`, { timeout: 60_000 }, () => {
        const p = resolveParams(nebula, preset) as Parameters<typeof nebulaDraw>[0];
        return parity(`nebula ${preset} ${w}x${h}`, (c) => nebulaDraw(p, { w, h }, createRng(p.seed), c), w, h, "turbo");
      });
});

// Turbo's milky way at 1080p, pinned (sha-256 of the decoded RGBA, first 32 hex digits) to its
// bytes at 4afb7d5 (round 21): Turbo may change bytes, but only in a commit that re-pins with the
// fidelity table, so drift (as on round 22's fused flat layers, which must keep these bytes) shows
// up here. The nebula violet's Turbo pin is crates/pigment-render/tests/golden.rs.
const TURBO_MILKY_WAY_1080P = "7e7593cc1a72462c8feaeff1050f2105";

it("Turbo nebula milky-way 1920x1080 matches its pin", { timeout: 60_000 }, async () => {
  const p = resolveParams(nebula, "milky-way") as Parameters<typeof nebulaDraw>[0];
  const [w, h] = [1920, 1080];
  const draw: Draw = (c) => nebulaDraw(p, { w, h }, createRng(p.seed), c);
  const png = await renderToPng(draw, { width: w, height: h }, { quality: "turbo", rasterizeExternal: resvgExternal() });
  const got = createHash("sha256").update(decodePng(png).rgba).digest("hex").slice(0, 32);
  expect(got).toBe(TURBO_MILKY_WAY_1080P);
});

describe("renderToPng options and externals", () => {
  const withExternals: Draw = (c) => {
    c.fill({ kind: "rect", x: 0, y: 0, w: 64, h: 48 }, { kind: "solid", color: "#222" });
    c.external(`<circle cx="20" cy="16" r="9" fill="#e33"/>`, { x: 10.6, y: 6.2, w: 19.5, h: 20 });
    c.group({ opacity: 0.5 }, (g) => g.external(`<rect x="30" y="20" width="30" height="24" fill="#3e3"/>`, { x: 30, y: 20, w: 40, h: 40 }));
  };

  it("defaults: fast, small, no alpha (an RGB PNG)", async () => {
    const png = await renderToPng(shapes, { width: 160, height: 120 }, { rasterizeExternal: resvgExternal() });
    expect(decodePng(png).colorType).toBe(2);
    const withAlpha = await renderToPng(shapes, { width: 160, height: 120 }, { alpha: true, encode: "speed", rasterizeExternal: resvgExternal() });
    expect(decodePng(withAlpha).colorType).toBe(6);
  });

  it("calls rasterizeExternal once per external, in slot order, with integer output-pixel bounds", async () => {
    const view = { x: 3.5, y: 2 };
    const calls: [string, Region][] = [];
    const raster = resvgExternal(view);
    const rasterizeExternal = vi.fn(async (markup: string, bounds: Region) => {
      calls.push([markup, { ...bounds }]);
      return raster(markup, bounds);
    });
    const png = await renderToPng(withExternals, { width: 50, height: 40 }, { view, quality: "exact", rasterizeExternal });
    expect(rasterizeExternal).toHaveBeenCalledTimes(2);
    // Scene x 10.6..30.1, y 6.2..26.2 minus the view (3.5, 2): 7.1..26.6, 4.2..24.2, rounded outward.
    expect(calls[0]![1]).toEqual({ x: 7, y: 4, w: 20, h: 21 });
    expect(calls[0]![0]).toContain("circle");
    // Scene 30..70, 20..60 minus the view: 26.5..66.5, 18..58, rounded outward and clamped to 50 x 40.
    expect(calls[1]![1]).toEqual({ x: 26, y: 18, w: 24, h: 22 });
    // The crop matches the same window of the full SVG render.
    const full = resvgRgba(renderToSvg(withExternals, { width: 64, height: 48 }).replace(`viewBox="0 0 64 48"`, `viewBox="3.5 2 50 40"`).replace(`width="64" height="48"`, `width="50" height="40"`)).rgba;
    const f = fidelity(decodePng(png).rgba, full, 50);
    console.log(`fidelity externals with view: ${showFidelity(f)}`);
    expect(meetsBar(f), showFidelity(f)).toBe(true);
  });

  it("rejects when the rasterizer throws or rejects, or when draw throws", async () => {
    const size = { width: 64, height: 48 };
    await expect(renderToPng(withExternals, size, { rasterizeExternal: async () => { throw new Error("no fonts"); } })).rejects.toThrow("no fonts");
    await expect(renderToPng(withExternals, size, { rasterizeExternal: () => { throw new Error("sync"); } })).rejects.toThrow("sync");
    await expect(renderToPng(() => { throw new Error("draw failed"); }, size, { rasterizeExternal: resvgExternal() })).rejects.toThrow("draw failed");
    await expect(renderToPng((c) => c.group({ transform: [1, 0, 0, 1, 1, 1], blur: 2 }, () => {}), size, { rasterizeExternal: resvgExternal() })).rejects.toThrow(/transform/);
    await expect(renderToPng((c) => c.fill({ kind: "path", path: "M0 0L1 1Z 2 2" }, { kind: "solid", color: "#fff" }), size, { rasterizeExternal: resvgExternal() })).rejects.toThrow(/after Z/);
  });

  it("rejects a rasterizer image of the wrong size, and a bad canvas size", async () => {
    await expect(renderToPng(withExternals, { width: 64, height: 48 }, { rasterizeExternal: async () => new Uint8Array(4) })).rejects.toThrow();
    await expect(renderToPng(shapes, { width: 0, height: 10 }, { rasterizeExternal: resvgExternal() })).rejects.toThrow(/size/);
    await expect(renderToPng(shapes, { width: 10.5, height: 10 }, { rasterizeExternal: resvgExternal() })).rejects.toThrow(/size/);
  });
});
