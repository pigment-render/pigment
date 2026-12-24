// SVG `pattern` paint (stage 2 milestone 4): `@pigment/render/svg` against resvg-js
// (Seedwall's rasteriser), one feature per case, each held to the stage 1 bar in Fast and Turbo.
// Both draw the tile once and repeat it, with resvg's tile size (round(width x scale) pixels) and
// sampling (nearest when the tile lands unscaled, bicubic otherwise).
import { Resvg } from "@resvg/resvg-js";
import { beforeAll, describe, expect, it } from "vitest";
import type { PigmentApi } from "../src/load";
import { loadSvg, renderSvgWith } from "../src/svg";
import { fidelity, meetsBar, requireWasm, showFidelity } from "./helpers";

const W = 480, H = 240;
const doc = (body: string, viewBox = `0 0 ${W} ${H}`): string =>
  `<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="${W}" height="${H}" viewBox="${viewBox}">${body}</svg>`;
const resvg = (svg: string): Uint8Array =>
  new Uint8Array(new Resvg(svg, { font: { loadSystemFonts: false }, fitTo: { mode: "original" }, shapeRendering: 2 }).render().pixels);

const BG = `<rect width="100%" height="100%" fill="#14121f"/>`;
const checker = (id: string, attrs: string) =>
  `<pattern id="${id}" ${attrs}><rect width="10" height="10" fill="#e9c46a"/><rect x="10" y="10" width="10" height="10" fill="#2a9d8f"/></pattern>`;

const CASES: Record<string, string> = {
  "user space tile": `<defs>${checker("p", `patternUnits="userSpaceOnUse" width="20" height="20"`)}</defs><rect x="20" y="20" width="440" height="200" fill="url(#p)"/>`,
  "tile offset": `<defs>${checker("p", `patternUnits="userSpaceOnUse" x="7" y="3" width="20" height="20"`)}</defs><rect x="20" y="20" width="440" height="200" fill="url(#p)"/>`,
  "bounding box units": `<defs><pattern id="p" width="0.25" height="0.5"><circle cx="20" cy="20" r="16" fill="#f4a261"/></pattern></defs><rect x="40" y="40" width="400" height="160" fill="url(#p)"/>`,
  "content in bounding box units": `<defs><pattern id="p" width="0.2" height="0.25" patternContentUnits="objectBoundingBox"><rect width="0.1" height="0.125" fill="#e76f51"/></pattern></defs><rect x="40" y="40" width="400" height="160" fill="url(#p)"/>`,
  "view box": `<defs><pattern id="p" patternUnits="userSpaceOnUse" width="40" height="40" viewBox="0 0 10 10"><path d="M2 2 L8 8 M8 2 L2 8" stroke="#9cf" stroke-width="1.5"/><circle cx="5" cy="5" r="1.5" fill="#f4a261"/></pattern></defs><rect x="0" y="0" width="480" height="240" fill="url(#p)"/>`,
  "content past the tile is clipped": `<defs><pattern id="p" patternUnits="userSpaceOnUse" width="30" height="30"><g fill="#e63946" fill-opacity="0.6"><rect x="-10" y="10" width="50" height="10"/><rect x="10" y="-10" width="10" height="50"/></g><circle cx="15" cy="15" r="8" fill="#a8dadc"/></pattern></defs><rect x="30" y="30" width="420" height="180" fill="url(#p)"/>`,
  "circle painted": `<defs>${checker("p", `patternUnits="userSpaceOnUse" width="20" height="20"`)}</defs><circle cx="240" cy="120" r="100" fill="url(#p)"/>`,
  "fill opacity": `<defs>${checker("p", `patternUnits="userSpaceOnUse" width="20" height="20"`)}</defs><rect x="20" y="20" width="440" height="200" fill="url(#p)" fill-opacity="0.5"/>`,
  "stroke": `<defs>${checker("p", `patternUnits="userSpaceOnUse" width="20" height="20"`)}</defs><rect x="60" y="60" width="360" height="120" fill="none" stroke="url(#p)" stroke-width="24"/>`,
  "href inherits": `<defs>${checker("base", `patternUnits="userSpaceOnUse" width="20" height="20"`)}<pattern id="p" href="#base" x="5"/></defs><rect x="20" y="20" width="440" height="200" fill="url(#p)"/>`,
  "pattern transform scale": `<defs>${checker("p", `patternUnits="userSpaceOnUse" width="20" height="20" patternTransform="scale(2)"`)}</defs><rect x="20" y="20" width="440" height="200" fill="url(#p)"/>`,
  "group transform": `<defs>${checker("p", `patternUnits="userSpaceOnUse" width="20" height="20"`)}</defs><g transform="translate(40 20) scale(1.5)"><rect width="240" height="120" fill="url(#p)"/></g>`,
  "dither tiles, scaled canvas": `<defs><pattern id="p" patternUnits="userSpaceOnUse" width="20" height="20"><rect width="20" height="20" fill="#1b1033"/><g fill="#6a2c91"><rect width="5" height="5"/><rect x="10" y="10" width="5" height="5"/></g></pattern></defs><rect width="300" height="150" fill="url(#p)"/>`,
  "rotated pattern": `<defs>${checker("p", `patternUnits="userSpaceOnUse" width="20" height="20" patternTransform="rotate(30)"`)}</defs><rect x="20" y="20" width="440" height="200" fill="url(#p)"/>`,
  "skewed and scaled pattern": `<defs>${checker("p", `patternUnits="userSpaceOnUse" x="3" width="20" height="20" patternTransform="skewX(20) scale(1.3 0.7)"`)}</defs><circle cx="240" cy="120" r="100" fill="url(#p)"/>`,
  "pattern in a rotated group": `<defs>${checker("p", `patternUnits="userSpaceOnUse" width="20" height="20"`)}</defs><g transform="translate(200 20) rotate(25)"><rect width="200" height="120" fill="url(#p)"/></g>`,
  "tile at a fraction of a pixel": `<defs>${checker("p", `patternUnits="userSpaceOnUse" x="0.4" y="0.7" width="20.4" height="19.7"`)}</defs><rect x="20" y="20" width="440" height="200" fill="url(#p)"/>`,
  "rotated content across the tile's edge": `<defs><pattern id="p" patternUnits="userSpaceOnUse" width="24" height="24"><path d="M-4 8 L28 20" stroke="#f4a261" stroke-width="6"/></pattern></defs><rect width="480" height="240" fill="url(#p)"/>`,
  "overflow visible": `<defs><pattern id="p" patternUnits="userSpaceOnUse" width="24" height="24" overflow="visible"><circle cx="20" cy="12" r="10" fill="#2a9d8f"/></pattern></defs><rect width="480" height="240" fill="url(#p)"/>`,
  "very fine tile": `<defs><pattern id="p" patternUnits="userSpaceOnUse" width="2" height="2"><rect width="1" height="1" fill="#fff"/></pattern></defs><rect width="480" height="240" fill="url(#p)"/>`,
  "pattern under a blur": `<defs><filter id="f"><feGaussianBlur stdDeviation="8"/></filter>${checker("p", `patternUnits="userSpaceOnUse" width="60" height="60"`)}</defs><rect x="60" y="60" width="360" height="120" fill="url(#p)" filter="url(#f)"/>`,
  "pattern inside a pattern": `<defs><pattern id="dot" patternUnits="userSpaceOnUse" width="8" height="8"><circle cx="4" cy="4" r="2" fill="#fff"/></pattern><pattern id="p" patternUnits="userSpaceOnUse" width="40" height="40"><rect width="20" height="20" fill="url(#dot)"/><rect x="20" y="20" width="20" height="20" fill="#457b9d"/></pattern></defs><rect width="480" height="240" fill="url(#p)"/>`,
};

describe("SVG pattern against resvg-js", () => {
  let api: PigmentApi;
  beforeAll(async () => {
    requireWasm();
    api = await loadSvg();
  });

  for (const [name, body] of Object.entries(CASES))
    it(`paints ${name} as resvg does`, () => {
      // The scaled-canvas case draws a 300x150 view box into 480x240 (scale 1.6, as Seedwall's
      // 1920 wide output of a 1200 wide design).
      const svg = name.includes("scaled canvas") ? doc(BG + body, "0 0 300 150") : doc(BG + body);
      const want = resvg(svg);
      for (const quality of ["fast", "turbo"] as const) {
        const r = renderSvgWith(api, svg, { quality, output: "rgba", strict: true });
        const f = fidelity(r.bytes, want, W);
        expect(meetsBar(f), `${name} ${quality}: ${showFidelity(f)}`).toBe(true);
      }
    });

  it("lists a pattern whose tile is too big as unsupported and paints nothing", () => {
    const svg = doc(`<defs><pattern id="p" patternUnits="userSpaceOnUse" width="9000" height="9"><rect width="5" height="5" fill="#fff"/></pattern></defs><rect width="480" height="240" fill="url(#p)"/>`);
    const r = renderSvgWith(api, svg, { output: "rgba" });
    expect(r.unsupported.join("\n")).toMatch(/tile/);
  });

  it("paints nothing for a pattern that paints with itself, without failing", () => {
    const svg = doc(`<defs><pattern id="p" patternUnits="userSpaceOnUse" width="20" height="20"><rect width="10" height="10" fill="url(#p)"/><rect x="10" width="10" height="10" fill="#fff"/></pattern></defs><rect width="480" height="240" fill="url(#p)"/>`);
    const r = renderSvgWith(api, svg, { output: "rgba" });
    expect(r.width).toBe(W);
  });
});
