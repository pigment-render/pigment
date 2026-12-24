// SVG text (stage 2 milestone 5, Latin text): `@pigment/render/svg` with fonts given to
// `registerFont`, against resvg-js (Seedwall's rasteriser) with the same fonts, one feature per
// case, each held to the stage 1 bar. The fonts are Seedwall's (OFL 1.1, public/fonts); without
// Seedwall the test is skipped locally and fails in CI, as the golden test does.
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { Resvg } from "@resvg/resvg-js";
import { beforeAll, describe, expect, it } from "vitest";
import type { PigmentApi } from "../src/load";
import { loadSvg, PigmentSvgError, registerFontWith, renderSvgWith } from "../src/svg";
import { fidelity, meetsBar, requireWasm, showFidelity, svgDoc } from "./helpers";

const seedwall = resolve(process.env.SEEDWALL_DIR ?? fileURLToPath(new URL("../../../../Seedwall", import.meta.url)));
const fontDir = join(seedwall, "public/fonts");
const has = existsSync(fontDir);
if (!has && process.env.CI) throw new Error(`the text test needs Seedwall's fonts at ${fontDir} (SEEDWALL_DIR)`);
const W = 480, H = 160;

let api: PigmentApi;
let fontFiles: string[] = [];

const resvg = (svg: string): Uint8Array =>
  new Uint8Array(
    new Resvg(svg, {
      font: { fontFiles, loadSystemFonts: false, defaultFontFamily: "Inter" },
      fitTo: { mode: "original" },
      shapeRendering: 2,
      textRendering: 1,
    }).render().pixels,
  );

const BG = `<rect width="${W}" height="${H}" fill="#0b1020"/>`;
const CASES: Record<string, string> = {
  plain: `<text x="20" y="60" font-family="Inter" font-size="36" fill="#fff">Wallpapers, daily.</text>`,
  italic: `<text x="20" y="60" font-family="Lora" font-style="italic" font-size="40" fill="#fc6">Look further</text>`,
  serif: `<text x="20" y="80" font-family="'Instrument Serif', Georgia, serif" font-size="56" fill="#fff">Look <tspan font-style="italic">further</tspan>.</text>`,
  mono: `<text x="10" y="60" font-family="'JetBrains Mono', monospace" font-size="22" fill="#7f7">$ git commit -m "fix: =&gt; != ==="</text>`,
  kerning: `<text x="20" y="70" font-family="Inter" font-size="48" fill="#fff">AVATAR Wave To</text>`,
  "no kerning": `<text x="20" y="70" font-family="Inter" font-size="48" fill="#fff" style="font-kerning: none">AVATAR Wave To</text>`,
  anchors: `<g font-family="Inter" font-size="24" fill="#fff"><text x="240" y="40" text-anchor="start">start</text><text x="240" y="80" text-anchor="middle">middle</text><text x="240" y="120" text-anchor="end">end</text></g>`,
  "letter spacing": `<text x="20" y="80" font-family="'Schibsted Grotesk'" font-size="28" letter-spacing="6" fill="#9cf">SCALE 1:1 · UNITS MM</text>`,
  "word spacing": `<text x="20" y="80" font-family="Inter" font-size="28" word-spacing="18" fill="#fff">one two three</text>`,
  "spaces collapsed": `<text x="20" y="80" font-family="Inter" font-size="28" fill="#fff">  a    b
     c  </text>`,
  "spaces kept": `<text x="20" y="80" font-family="'JetBrains Mono'" font-size="24" fill="#fff" xml:space="preserve">  a    b  c</text>`,
  "tspan paint": `<text x="20" y="80" font-family="'JetBrains Mono'" font-size="24" fill="#ccc"><tspan fill="#f66">const</tspan> x = <tspan fill="#6cf" fill-opacity="0.6">42</tspan>;</text>`,
  "tspan positions": `<text x="20" y="60" font-family="Inter" font-size="24" fill="#fff">line one<tspan x="20" dy="34">line two</tspan><tspan dx="12" dy="-10">up</tspan></text>`,
  "per character": `<text x="20 50 80 110" y="80" dy="0 -6 -12 -18" rotate="0 10 20 30" font-family="Inter" font-size="30" fill="#fff">ABCDEF</text>`,
  rotated: `<text x="240" y="80" transform="rotate(-12 240 80)" text-anchor="middle" font-family="Lora" font-size="34" fill="#fff">rotated text</text>`,
  "opacity and stroke": `<text x="20" y="90" font-family="Inter" font-size="64" fill="#36f" stroke="#fff" stroke-width="2" opacity="0.7">Outline</text>`,
  gradient: `<defs><linearGradient id="g" x1="0" x2="1"><stop offset="0" stop-color="#f0f"/><stop offset="1" stop-color="#0ff"/></linearGradient></defs><text x="20" y="100" font-family="Inter" font-size="72" fill="url(#g)">Gradient</text>`,
  "css classes": `<style>.t{font-family:'JetBrains Mono';font-size:20px;fill:#8f8}.d{fill-opacity:.4}</style><text x="16" y="60" class="t">main <tspan class="d">a1b2c3d</tspan> merge</text>`,
  "missing glyph falls back": `<text x="20" y="80" font-family="'Instrument Serif'" font-size="32" fill="#fff">plus ± half ½ up ↑ µ²</text>`,
  "em and percent": `<text x="5%" y="50%" font-family="Inter" font-size="2em" fill="#fff">sized 2em</text>`,
};

describe.skipIf(!has)("SVG text against resvg-js with Seedwall's fonts", () => {
  beforeAll(async () => {
    requireWasm();
    api = await loadSvg();
    api.fontsClear();
    fontFiles = readdirSync(fontDir).filter((f) => f.endsWith(".ttf")).map((f) => join(fontDir, f));
    for (const f of fontFiles) registerFontWith(api, readFileSync(f));
  });

  for (const [name, body] of Object.entries(CASES))
    it(`draws ${name} as resvg does`, () => {
      const svg = svgDoc(W, H, BG + body);
      const want = resvg(svg);
      for (const quality of ["fast", "turbo"] as const) {
        const r = renderSvgWith(api, svg, { quality, output: "rgba", strict: true });
        const f = fidelity(r.bytes, want, W);
        expect(meetsBar(f), `${name} ${quality}: ${showFidelity(f)}`).toBe(true);
      }
    });

  it("reports a font's family, style and weight", () => {
    const f = registerFontWith(api, readFileSync(join(fontDir, "Lora-Italic.ttf")));
    expect(f).toEqual({ family: "Lora", style: "italic", weight: 400 });
  });

  it("rejects text it cannot draw with code \"unsupported\" under strict", () => {
    const cases = [
      `<text x="10" y="40" font-family="Comic Neue" font-size="20">no such font</text>`,
      `<text x="10" y="40" font-family="'Tiro Devanagari Hindi'" font-size="20">ध्रुव</text>`,
      `<text x="10" y="40" font-family="Inter" font-size="20" text-decoration="underline">underlined</text>`,
      `<text x="10" y="40" font-family="Inter" font-size="20">漢字</text>`,
    ];
    for (const body of cases) {
      let err: unknown;
      try {
        renderSvgWith(api, svgDoc(W, H, body), { strict: true });
      } catch (e) {
        err = e;
      }
      expect(err, body).toBeInstanceOf(PigmentSvgError);
      expect((err as PigmentSvgError).code, body).toBe("unsupported");
    }
  });

  it("rejects bytes that are not a TrueType font with code \"invalid\"", () => {
    expect(() => registerFontWith(api, new Uint8Array([1, 2, 3, 4]))).toThrow(PigmentSvgError);
    try {
      registerFontWith(api, new Uint8Array(64));
    } catch (e) {
      expect((e as PigmentSvgError).code).toBe("invalid");
    }
  });
});
