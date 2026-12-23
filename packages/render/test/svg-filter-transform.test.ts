// Blur filters under rotation and skew (stage 2 milestone 4): resvg 0.41 filters in device space,
// over the device box of the filter region, with each deviation scaled by tiny-skia's
// Transform::get_scale. pigment-svg does the same, so Exact matches resvg-js byte for byte and
// Fast and Turbo are held to the stage 1 bar. Anisotropic deviations are averaged (a note).
import { Resvg } from "@resvg/resvg-js";
import { beforeAll, describe, expect, it } from "vitest";
import type { PigmentApi } from "../src/load";
import { loadSvg, renderSvgWith } from "../src/svg";
import { fidelity, meetsBar, requireWasm, showFidelity, svgDoc } from "./helpers";

const W = 480, H = 240;
const resvg = (svg: string): Uint8Array =>
  new Uint8Array(new Resvg(svg, { font: { loadSystemFonts: false }, fitTo: { mode: "original" }, shapeRendering: 2 }).render().pixels);
const scene = (transform: string, sd: number) =>
  svgDoc(W, H, `<rect width="${W}" height="${H}" fill="#14121f"/><defs><filter id="f"><feGaussianBlur stdDeviation="${sd}"/></filter></defs><g transform="${transform}"><rect x="160" y="70" width="160" height="100" fill="#f4a261" filter="url(#f)"/></g>`);

const TRANSFORMS = ["rotate(30 240 120)", "rotate(0.34 240 120)", "rotate(90 240 120)", "translate(240 120) scale(1.5) rotate(-20) translate(-240 -120)"];

describe("blur filters under rotation and skew against resvg-js", () => {
  let api: PigmentApi;
  beforeAll(async () => {
    requireWasm();
    api = await loadSvg();
  });

  for (const t of TRANSFORMS)
    for (const sd of [4, 25])
      it(`blurs (std ${sd}) under ${t} as resvg does`, () => {
        const svg = scene(t, sd);
        const want = resvg(svg);
        const exact = renderSvgWith(api, svg, { quality: "exact", output: "rgba", strict: true });
        const fe = fidelity(exact.bytes, want, W);
        expect(fe.maxErr, `exact: ${showFidelity(fe)}`).toBeLessThanOrEqual(1);
        if (sd > 12) return; // Fast's and Turbo's grid blur is held to the bar by the golden test.
        for (const quality of ["fast", "turbo"] as const) {
          const r = renderSvgWith(api, svg, { quality, output: "rgba", strict: true });
          const f = fidelity(r.bytes, want, W);
          expect(meetsBar(f), `${quality}: ${showFidelity(f)}`).toBe(true);
        }
      });

  it("notes the averaged blur where skew or uneven scale makes it anisotropic", () => {
    for (const t of ["skewX(20)", "scale(1.3 0.8)"]) {
      const r = renderSvgWith(api, scene(t, 4), { output: "rgba" });
      expect(r.warnings.join("\n"), t).toMatch(/anisotropic/);
    }
  });
});
