// The WASM build's bytes, pinned: every quality on a few scenes and sizes, through `render` (RGBA)
// and `renderPng` ("speed", with and without alpha), each output's SHA-256 against
// wasm-bytes.json. Several paths exist only on wasm32 with simd128 (`simd::fixed`'s blend and
// alpha clamp, the F4 cell write, the PNG row pack), so the crate's native tests never run them;
// this fails if a change to one of them, or to the intrinsics they use, changes a byte.
//
// The pins were made with the round 8 build (997650d), whose WASM output for the nebula is also
// byte for byte the native build's. To re-pin after a deliberate change of bytes:
//   UPDATE_WASM_BYTES=1 npx vitest run test/wasm-bytes.test.ts
// Needs scripts/build-wasm.sh output.
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { beforeAll, describe, expect, it } from "vitest";
import type { Canvas, Paint } from "../src/canvas";
import { PigmentCanvas, loadPigment, type PigmentApi } from "../src/internal";
import { requireWasm } from "./helpers";
import { draw as nebulaDraw } from "../../../docs/contract-check/nebula.draw";
import { nebula } from "../../../../Seedwall/src/generators/nebula";
import { resolveParams } from "../../../../Seedwall/src/generators/render";
import { createRng } from "../../../../Seedwall/src/generators/shared/rng";

const PINS = fileURLToPath(new URL("./wasm-bytes.json", import.meta.url));
const update = process.env.UPDATE_WASM_BYTES === "1";
const pins: Record<string, string> = update ? {} : JSON.parse(readFileSync(PINS, "utf8"));

type Draw = (c: Canvas) => void;
type Quality = "fast" | "turbo" | "exact";

const violet: Draw = (c) => {
  const w = c.width, h = c.height;
  const p = resolveParams(nebula, "violet") as Parameters<typeof nebulaDraw>[0];
  nebulaDraw(p, { w, h }, createRng(p.seed), c);
};

// On a transparent canvas: a blurred flat group (Fast's grid, the cells), soft noise layers and
// translucent grain, so the final pass's clamp to alpha and the grain blend below opacity 1 run.
const soft: Draw = (c) => {
  const w = c.width, h = c.height;
  c.group({ blur: w / 40, region: { x: 0, y: 0, w, h }, colorSpace: "linear", opacity: 0.7 }, (g) => {
    g.fill({ kind: "ellipse", cx: w * 0.3, cy: h * 0.4, rx: w * 0.2, ry: h * 0.25 }, { kind: "solid", color: "#8a5cff", opacity: 0.6 });
    g.fill({ kind: "ellipse", cx: w * 0.65, cy: h * 0.55, rx: w * 0.25, ry: h * 0.2 }, { kind: "solid", color: "#8a5cff", opacity: 0.5 });
  });
  const blob: Paint = { kind: "radial", cx: 0.5, cy: 0.5, r: 0.5, units: "box", stops: [{ offset: 0, color: "#fff" }, { offset: 0.3, color: "#fff", opacity: 0.75 }, { offset: 1, color: "#fff", opacity: 0 }] };
  c.noiseLayers(
    {
      sources: [{ type: "turbulence", baseFrequency: 0.012, octaves: 3, seed: 17 }],
      layers: [
        { source: 0, matrix: [0, 0, 0, 0, 0.9, 0, 0, 0, 0, 0.5, 0, 0, 0, 0, 0.8, 2.2, 0, 0, 0, -0.4], opacity: 0.8, blur: w / 300 },
        { source: 0, matrix: [0, 0, 0, 0, 0.3, 0, 0, 0, 0, 0.4, 0, 0, 0, 0, 0.9, 1.6, 0, 0, 0, -0.2], opacity: 0.6, blur: w / 100 },
      ],
      region: { x: w * 0.1, y: h * 0.1, w: w * 0.8, h: h * 0.8 },
      colorSpace: "srgb",
    },
    (s) => s.fill({ kind: "ellipse", cx: w * 0.5, cy: h * 0.5, rx: w * 0.35, ry: h * 0.35 }, blob),
  );
  c.grain({ source: { type: "fractalNoise", baseFrequency: 0.85, octaves: 2, seed: 3, stitch: true }, matrix: [2.4, 0, 0, 0, -0.7, 2.4, 0, 0, 0, -0.7, 2.4, 0, 0, 0, -0.7, 0, 0, 0, 0, 0.5], tile: { w: 64, h: 64 } });
};

// The violet scene two pixels larger, seen through a view one pixel in on each axis (pass the
// view to the canvas): a crop whose anchor is odd, so the cell grid's origin sits three pixels
// before pixel 0 (`coarse::Cells::new`: `ox = oy = -3`) and Turbo's final pass runs its odd phase
// (`d0 = 3`) along x, and its rows' other weighting along y; every other case has view (0, 0),
// `d0 = 2`. The scene is larger so its backdrop still covers the canvas and the frame stays on
// the cell grid (at view (1, 1) on its own size it does not).
const violetCrop: Draw = (c) => {
  const p = resolveParams(nebula, "violet") as Parameters<typeof nebulaDraw>[0];
  nebulaDraw(p, { w: c.width + 2, h: c.height + 2 }, createRng(p.seed), c);
};

const cases: [string, Draw, number, number, Quality[], { x: number; y: number }?][] = [
  ["violet", violet, 480, 270, ["fast", "turbo", "exact"]],
  ["violet", violet, 1001, 667, ["fast", "turbo", "exact"]],
  ["violet", violet, 1920, 1080, ["fast", "turbo"]],
  ["violet", violet, 1179, 2556, ["fast", "turbo"]],
  ["soft", soft, 640, 360, ["fast", "turbo", "exact"]],
  ["soft", soft, 333, 190, ["fast", "turbo", "exact"]],
  ["violet crop 1,1", violetCrop, 481, 271, ["turbo"], { x: 1, y: 1 }],
];

const sha = (b: Uint8Array): string => createHash("sha256").update(b).digest("hex").slice(0, 32);

let api: PigmentApi;
beforeAll(async () => {
  requireWasm();
  api = await loadPigment();
});

describe("WASM output bytes (pinned in wasm-bytes.json)", () => {
  const seen: Record<string, string> = {};
  for (const [name, draw, w, h, qualities, view] of cases)
    for (const q of qualities)
      it(`${name} ${w}x${h} ${q}`, { timeout: 60_000 }, () => {
        const c = new PigmentCanvas(w, h, view);
        draw(c);
        const { cmds } = c.finish();
        const outputs: [string, Uint8Array][] = [
          ["rgba", api.render(cmds, q)],
          ["png", api.renderPng(cmds, q, [], "speed", false)],
          ["png alpha", api.renderPng(cmds, q, [], "speed", true)],
        ];
        for (const [kind, bytes] of outputs) {
          const key = `${name} ${w}x${h} ${q} ${kind}`;
          seen[key] = sha(bytes);
          if (!update) expect(seen[key], key).toBe(pins[key]);
        }
      });
  it.runIf(update)("writes the pins", () => {
    writeFileSync(PINS, `${JSON.stringify(seen, null, 2)}\n`);
  });
});
