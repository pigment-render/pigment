// PigmentCanvas's command bytes, pinned: the nebula scenes (Seedwall's real draw when its worktree is
// there, and the contract-check sketch always) and a sweep of every Canvas contract call with its
// edge values, each buffer's SHA-256 against cmd-bytes.json. A change to how PigmentCanvas, the
// writer, the colour or path parsers resolve a call that moves one byte fails here; the
// renderer's own output is pinned separately (wasm-bytes.test.ts).
//
// The pins were made with stage-1 9bd4b1b, before round 21's cold-path changes. To re-pin after a
// deliberate change of bytes:
//   UPDATE_CMD_BYTES=1 npx vitest run test/cmd-bytes.test.ts
// SEEDWALL_DIR overrides where Seedwall's nebula branch is (default: ../seedwall-pigment-nebula
// next to the pigment checkout, as bench/scenes/nebula.ts).
import { createHash } from "node:crypto";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { describe, expect, it } from "vitest";
import type { Canvas, Paint } from "../src/canvas";
import { PigmentCanvas } from "../src/pigment-canvas";
import { draw as nebulaDraw } from "../../../docs/contract-check/nebula.draw";
import { nebula } from "../../../../Seedwall/src/generators/nebula";
import { resolveParams } from "../../../../Seedwall/src/generators/render";
import { createRng } from "../../../../Seedwall/src/generators/shared/rng";

const PINS = fileURLToPath(new URL("./cmd-bytes.json", import.meta.url));
const update = process.env.UPDATE_CMD_BYTES === "1";
const pins: Record<string, string> = update ? {} : JSON.parse(readFileSync(PINS, "utf8"));
const sha = (b: Uint8Array): string => `${b.length}:${createHash("sha256").update(b).digest("hex").slice(0, 32)}`;

type Draw = (c: Canvas) => void;
type NebulaDraw = (p: Record<string, unknown>, size: { w: number; h: number }, rng: () => number, c: Canvas) => void;

const sketch = (preset: string, pad = 0): Draw => (c) => {
  const p = resolveParams(nebula, preset) as Parameters<typeof nebulaDraw>[0];
  nebulaDraw(p, { w: c.width + pad, h: c.height + pad }, createRng(p.seed), c);
};

// Seedwall's real nebula draw (branch pigment-nebula), the scene the benchmark and the Worker build.
const seedwallDir = resolve(process.env.SEEDWALL_DIR ?? fileURLToPath(new URL("../../../../seedwall-pigment-nebula", import.meta.url)));
const hasSeedwall = existsSync(`${seedwallDir}/src/generators/nebula.ts`);
const seedwall = async (preset: string): Promise<Draw> => {
  const { nebula: gen } = (await import(pathToFileURL(`${seedwallDir}/src/generators/nebula.ts`).href)) as {
    nebula: { params: Record<string, { default: unknown }>; presets: { id: string; params: Record<string, unknown> }[]; draw: NebulaDraw };
  };
  const { createRng: rng } = (await import(pathToFileURL(`${seedwallDir}/src/generators/shared/rng.ts`).href)) as { createRng(seed: number): () => number };
  return (c) => {
    // As bench/scenes/nebula.ts: the defaults, then the preset.
    const p: Record<string, unknown> = Object.fromEntries(Object.entries(gen.params).map(([k, d]) => [k, d.default]));
    Object.assign(p, gen.presets.find((x) => x.id === preset)!.params);
    gen.draw(p, { w: c.width, h: c.height }, rng(p.seed as number), c);
  };
};

/** Every Canvas call, with the values that take each branch of PigmentCanvas: defaults, edge numbers, colour forms, path commands. */
const sweep: Draw = (c) => {
  const box: Paint = { kind: "radial", cx: 0.5, cy: 0.5, r: 0.5, units: "box", stops: [{ offset: 0, color: "#fff" }, { offset: 0.3, color: "#FfF", opacity: 0.75 }, { offset: 1, color: "#0a0B0c", opacity: 0 }] };
  const lin: Paint = { kind: "linear", x1: 0, y1: 0.25, x2: 1, y2: 0.75, spread: "reflect", transform: [1, 0.2, -0.2, 1, 0.1, 0], stops: [{ offset: 0, color: "#123" }, { offset: 1, color: "#abcdef", opacity: 0.333333 }] };
  const user: Paint = { kind: "radial", cx: 30, cy: 20, r: 12.3456, fx: 28, fy: 19.999, units: "user", spread: "repeat", stops: [{ offset: 0.5, color: "#ABCDEF" }] };
  // Solid fills: the fast path (ellipse, rect, with and without rx and opacities) and the general one (transform).
  c.fill({ kind: "rect", x: 0, y: 0, w: c.width, h: c.height }, { kind: "solid", color: "#06040f" });
  c.fill({ kind: "ellipse", cx: 10.004, cy: -3.005, rx: 0.001, ry: 1e6 }, { kind: "solid", color: "#fff4e8", opacity: 0.555 }, { opacity: 0.445 });
  c.fill({ kind: "ellipse", cx: -0, cy: 0.005, rx: 2, ry: 2 }, { kind: "solid", color: "#FFF" }, { opacity: 0 });
  c.fill({ kind: "rect", x: 1.125, y: 2.675, w: 3, h: 4, rx: 0.5 }, { kind: "solid", color: "#a1b2c3", opacity: 1 }, {});
  c.fill({ kind: "rect", x: -5, y: -5, w: 1e30, h: 0 }, { kind: "solid", color: "#000" }, { opacity: 1.5 });
  c.fill({ kind: "ellipse", cx: 5, cy: 6, rx: 7, ry: 8 }, { kind: "solid", color: "#336699", opacity: 0.5 }, { transform: [0.866, 0.5, -0.5, 0.866, 3.3333333, -1.25] });
  for (let i = 0; i < 40; i++) c.fill({ kind: "ellipse", cx: i * 1.37, cy: i * 0.61, rx: 0.06 + i / 100, ry: 0.06 + i / 100 }, { kind: "solid", color: ["#fff4e8", "#ffffff", "#cfe0ff", "#ffe2bf"][i % 4]! }, i % 3 ? { opacity: i / 41 } : undefined);
  // Gradients: box and user units, every spread, a transform, a focal point.
  c.fill({ kind: "ellipse", cx: 40, cy: 30, rx: 12, ry: 9 }, box, { opacity: 0.7 });
  c.fill({ kind: "rect", x: 2, y: 3, w: 50, h: 20, rx: 3 }, lin);
  c.fill({ kind: "ellipse", cx: 30, cy: 20, rx: 10, ry: 10 }, user, { transform: [1, 0, 0, 1, 0.5, 0.5] });
  c.fill({ kind: "path", path: "M10 10C20 0 30 20 40 10Q45 0 50 10Z" }, box);
  // Paths: every command, absolute and relative, implicit lines, separators, exponents, arcs; the builder.
  c.fill({ kind: "path", path: "M1,2 3 4L5 6l1-1H10h-2V3v.5C1 2 3 4 5 6c1 1 2 2 3 3S9 9 10 10s1 1 2 2Q4 4 5 5q1 1 2 2T8 8t1 1A5 3 30 0 1 20 20a2 2 0 1 0 3 3zm2 2l1e1 -1.5e-1 .5.5Z" }, { kind: "solid", color: "#fa0" }, { opacity: 0.45 });
  c.fill({ kind: "path", path: "\tM 0 0\n L 10 0 L 10 10 Z", fillRule: "evenodd" }, { kind: "solid", color: "#0f0" });
  c.fill({ kind: "path", path: (p) => p.moveTo(0.004, 0.005).lineTo(10, 0).quadTo(12, 5, 10, 10).cubicTo(8, 12, 2, 12, 0, 10).close() }, lin);
  // Strokes: every cap and join, dashes, a gradient.
  c.stroke({ kind: "rect", x: 4, y: 4, w: 20, h: 10 }, { kind: "solid", color: "#fff", opacity: 0.8 }, { width: 1.5 });
  c.stroke({ kind: "path", path: "M0 0L20 20L40 0" }, lin, { width: 2.345, cap: "round", join: "bevel", dash: [3, 1.5, 0.25], dashOffset: 0.75 }, { opacity: 0.5, transform: [2, 0, 0, 2, 0, 0] });
  c.stroke({ kind: "ellipse", cx: 9, cy: 9, rx: 3, ry: 4 }, box, { width: 3, cap: "square", join: "round" });
  // Groups: opacity, region, blur, colour matrix, colour space, a transform, masks, nesting.
  c.group({ opacity: 0.5, blur: 2.5, region: { x: 0, y: 0, w: c.width, h: c.height }, colorSpace: "linear", colorMatrix: Array.from({ length: 20 }, (_, i) => i / 7) }, (g) => {
    g.fill({ kind: "ellipse", cx: 20, cy: 20, rx: 9, ry: 6 }, { kind: "solid", color: "#6a2bd9", opacity: 0.5 });
    g.group({ transform: [1, 0, 0, 1, 3, 4], mask: (m) => m.fill({ kind: "rect", x: 0, y: 0, w: 30, h: 30 }, { kind: "solid", color: "#fff" }) }, (h) => {
      h.fill({ kind: "rect", x: 1, y: 1, w: 5, h: 5 }, user);
    });
  });
  c.group({ colorSpace: "srgb", mask: (m) => m.group({ blur: 1 }, (s) => s.fill({ kind: "rect", x: 2, y: 2, w: 8, h: 8, rx: 1 }, { kind: "solid", color: "#000", opacity: 0.8 })) }, (g) => g.fill({ kind: "ellipse", cx: 5, cy: 5, rx: 5, ry: 5 }, box));
  // Noise layers, grain, externals (inside, clamped, empty).
  c.noiseLayers(
    {
      sources: [{ type: "fractalNoise", baseFrequency: 0.0123456789, octaves: 2, seed: 9998 }, { type: "turbulence", baseFrequency: [0.02, 0.03], octaves: 4, seed: -3.7, stitch: true }],
      layers: [{ source: 0, matrix: Array.from({ length: 20 }, (_, i) => (i % 5) * 0.123), opacity: 0.95, blur: 7.5 }, { source: 1, matrix: Array.from({ length: 20 }, (_, i) => -i / 3) }],
      region: { x: 1.5, y: 2.5, w: 60, h: 40 },
      colorSpace: "srgb",
      opacity: 0.9,
    },
    (s) => s.fill({ kind: "ellipse", cx: 30, cy: 20, rx: 20, ry: 10 }, box, { transform: [1, 0.1, 0, 1, 0, 0] }),
  );
  c.grain({ source: { type: "fractalNoise", baseFrequency: 0.85, octaves: 2, seed: 3, stitch: true }, matrix: [2.4, 0, 0, 0, -0.7, 2.4, 0, 0, 0, -0.7, 2.4, 0, 0, 0, -0.7, 0, 0, 0, 0, 0.04], tile: { w: 256, h: 256 }, colorSpace: "linear" });
  c.external("<svg/>", { x: 2.5, y: 3.5, w: 10.2, h: 4 });
  c.external("<svg/>", { x: -100, y: -100, w: 1e4, h: 1e4 });
  c.external("<svg/>", { x: 1e5, y: 0, w: 5, h: 5 });
};

const cases: [string, () => Promise<Draw> | Draw, number, number, { x: number; y: number }?][] = [
  ["sketch violet", () => sketch("violet"), 1920, 1080],
  ["sketch violet", () => sketch("violet"), 1179, 2556],
  ["sketch violet", () => sketch("violet"), 1, 1],
  ["sketch violet", () => sketch("violet"), 3, 7],
  ["sketch violet crop 1,1", () => sketch("violet", 2), 481, 271, { x: 1, y: 1 }],
  ["sketch milky-way", () => sketch("milky-way"), 1920, 1080],
  ["sketch oled-quote", () => sketch("oled-quote"), 1920, 1080],
  ["sweep", () => sweep, 64, 48],
  ["sweep", () => sweep, 1, 1],
  ["sweep", () => sweep, 8192, 8192, { x: -0.5, y: 2.25 }],
];
const seedwallCases: [string, string, number, number][] = [
  ["seedwall violet", "violet", 1920, 1080],
  ["seedwall violet", "violet", 3840, 2160],
  ["seedwall violet", "violet", 1179, 2556],
  ["seedwall violet", "violet", 1, 1],
  ["seedwall milky-way", "milky-way", 1920, 1080],
  ["seedwall veil", "veil", 1920, 1080],
  ["seedwall oled-quote", "oled-quote", 1920, 1080],
];

const bytes = (draw: Draw, w: number, h: number, view?: { x: number; y: number }): Uint8Array => {
  const c = new PigmentCanvas(w, h, view);
  draw(c);
  return c.finish().cmds;
};

describe("PigmentCanvas command bytes (pinned in cmd-bytes.json)", () => {
  const seen: Record<string, string> = {};
  const check = (key: string, b: Uint8Array) => {
    seen[key] = sha(b);
    if (!update) expect(seen[key], key).toBe(pins[key]);
  };
  for (const [name, draw, w, h, view] of cases)
    it(`${name} ${w}x${h}`, async () => {
      const d = await draw();
      const b = bytes(d, w, h, view);
      check(`${name} ${w}x${h}`, b);
      // The same calls on a second canvas give the same bytes (no state carried between canvases).
      expect(sha(bytes(d, w, h, view))).toBe(sha(b));
    });
  for (const [name, preset, w, h] of seedwallCases)
    it.runIf(hasSeedwall)(`${name} ${w}x${h} (Seedwall's real draw)`, async () => check(`${name} ${w}x${h}`, bytes(await seedwall(preset), w, h)));
  it.runIf(update)("writes the pins", () => {
    // Keep a Seedwall pin made elsewhere when this checkout has no Seedwall worktree.
    const old: Record<string, string> = existsSync(PINS) ? JSON.parse(readFileSync(PINS, "utf8")) : {};
    writeFileSync(PINS, `${JSON.stringify({ ...old, ...seen }, null, 2)}\n`);
  });
});
