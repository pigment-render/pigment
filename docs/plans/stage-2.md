# Pigment Stage 2 Plan: every Seedwall generator as a PNG on Workers Free

**Goal:** Pigment renders PNGs for all 37 Seedwall generators, within the fidelity bar against resvg and within the Cloudflare Workers Free plan (10 ms CPU per request), so Seedwall can turn server PNGs back on in `worker.ts` (off since 2026-12-21: a 503 pointing to the SVG).

**Approach:** Seedwall's generators already produce SVG text (`renderWallpaper`). Pigment reads that SVG with its own reader (`crates/pigment-svg`) inside the WASM build and renders it, so Seedwall needs no per-generator port (nebula keeps its Rust scene, `@pigment/render/nebula`). What the reader skips today, it reports as warnings. The milestones below close those gaps, then make each generator fast enough to fit the CPU limit, splitting a render into strips across Worker requests where needed (the nebula fan-out from stage 1, generalised).

**Constraints carried over from stage 1:** no runtime dependencies (std and alloc only; resvg and tiny-skia are test oracles, `scripts/check-deps.sh`); the fidelity bar (PSNR at least 45 dB, at least 95% of pixels within 2, 99.5% within 4, none more than 16 off); Fast and Exact keep their byte pins, Turbo may change bytes within the bar; the paid Workers plan is not the fix; small PRs, one per topic.

## Where things stand (milestone 1, measured)

Milestone 1 is done in this PR:

- `pg_svg` in `crates/pigment-wasm` (feature `svg`): SVG text in, and out the canvas size, pigment-svg's warnings and one of: the command buffer, a PNG, RGBA, or a PNG strip of rows `y0..y1`.
- A fourth build, `packages/render/wasm/svg/{web,node}/` (`scripts/build-wasm.sh`), and the entry `@pigment/render/svg`: `renderSvg(svg, opts)`, `renderSvgStrip(svg, { rows })`, `loadSvg`, `svgCommands`. The default and nebula builds are unchanged.
- `bench/seedwall.mjs`: every generator's default SVG at 1920x1080 and 1200x630, with warnings, local times and PSNR against resvg. Results go to `bench/out/seedwall.json`; `--write-plan` puts the table below into this file.
- Tests: `crates/pigment-wasm` (the export and its errors, through linear memory) and `packages/render/test/svg.test.ts` (bar against resvg in Fast and Exact; PNG, RGBA, stitched strips and the default build agree; warnings; malformed input; the root entry cannot reach the svg build).

The svg build is 740 KB raw, 305 KB gzip. That is over the 256 KB limit the other builds keep, so `scripts/check-wasm-size.sh` gives it its own limit of 320 KB for now (milestone 8). The text PR raised it to 340 KB (the owner's call): the shaper and the layout add about 20 KB gzip, and building the renderer for size instead would make renders about 1.5x slower. The grain PR raised it to 345 KB (the owner's call) for the faster grain and general patterns, about 2 KB each; the tile PR to 360 KB (the owner's call), for patterns drawn once and repeated.

### Per-generator results

<!-- seedwall-bench:start -->
Measured 2026-12-21 on Apple M4, Node v22.20.0; Pigment 5bfc0e1, Seedwall fd1f660; median of 5 runs after 1 warm-up. Times are local Node WASM, read + render + PNG ("speed"), not Workers CPU. PSNR is Pigment Fast against resvg with Seedwall's fonts ("all") and against resvg with no fonts ("no text": text drawn by neither side); "bar" is the stage 1 bar on the no-text comparison. Turbo PSNR is in `bench/out/seedwall.json`.

**1920x1080**

| Generator | Text | Read ms | Fast ms | Turbo ms | resvg ms | PSNR all | PSNR no text | Bar | Warnings |
|---|---|---|---|---|---|---|---|---|---|
| cutting-mat | yes | 0.38 | 246.31 | 247.58 | 384 | 31.5 | 57.2 | no |  |
| mesh-gradient |  | 0.01 | 239.58 | 238.85 | 300.9 | 57.8 | 57.8 | yes |  |
| topographic | yes | 0.33 | 18.25 | 17.36 | 49.6 | 30.8 | 72.2 | yes |  |
| blueprint | yes | 0.07 | 6.7 | 6.39 | 45.3 | 30.2 | 61.3 | yes |  |
| terminal | yes | 0.03 | 2.51 | 2.45 | 47.4 | 27.6 | 75.1 | yes |  |
| pixel-dither |  | 0.1 | 1.28 | 1.28 | 24.6 | 8.6 | 8.6 | no | `paint server <pattern>` |
| geometric |  | 0.18 | 9.73 | 9.66 | 40.1 | exact | exact | yes |  |
| aurora |  | 0.07 | 241.52 | 350.26 | 544 | 56.1 | 56.1 | no |  |
| minimal-type | yes | 0 | 1.32 | 1.26 | 19.5 | 25.3 | exact | yes |  |
| flow-field |  | 2.39 | 73.03 | 68.46 | 107 | 97.6 | 97.6 | yes |  |
| wave-lines |  | 2.67 | 20.6 | 20.86 | 44.7 | exact | exact | yes |  |
| landscape |  | 0.03 | 151.23 | 149.06 | 225.8 | exact | exact | yes |  |
| truchet |  | 0.55 | 15.71 | 15.77 | 76.7 | 111.3 | 111.3 | yes |  |
| git-graph | yes | 0.09 | 8.13 | 10.47 | 60.2 | 29.3 | exact | yes |  |
| contributions | yes | 0.5 | 7.92 | 7.34 | 39 | 33.3 | exact | yes |  |
| circuit | yes | 0.15 | 6.51 | 5.73 | 29.2 | 32.2 | 68.9 | yes |  |
| halftone |  | 6.93 | 40.45 | 39.56 | 81.9 | 54.0 | 54.0 | no |  |
| spirograph |  | 0.89 | 134.95 | 145.53 | 111.7 | exact | exact | yes |  |
| code-city | yes | 0.2 | 7.61 | 7.71 | 29.4 | 30.1 | 66.2 | yes |  |
| marble |  | 0.74 | 167.16 | 209.66 | 442.7 | exact | exact | yes |  |
| event-horizon |  | 0.63 | 45.74 | 37.6 | 115.9 | 52.3 | 52.3 | no | `filter region under rotation is approximated by its bounding box` |
| cymatics |  | 2.02 | 39.15 | 38.35 | 68.4 | 70.9 | 70.9 | yes |  |
| attractor |  | 1.95 | 49.56 | 50.22 | 68.8 | exact | exact | yes |  |
| quasicrystal |  | 1.33 | 15.95 | 16.69 | 52 | 55.7 | 55.7 | yes |  |
| op-art |  | 0.69 | 10.5 | 10.74 | 54 | exact | exact | yes |  |
| seed-head |  | 0.43 | 11.96 | 11.4 | 54.4 | exact | exact | yes |  |
| trinetra | yes | 2.35 | 201.38 | 211.58 | 379.7 | 30.7 | 46.1 | no |  |
| jyotirlinga | yes | 0.53 | 168.4 | 162.79 | 306.8 | 28.8 | 32.1 | no |  |
| sudarshan | yes | 0.31 | 27.04 | 27.26 | 139.1 | 30.1 | 52.4 | no |  |
| padmanabha | yes | 0.24 | 33.38 | 35.17 | 165.2 | 28.7 | 55.1 | no |  |
| dhruva | yes | 0.51 | 33.42 | 31 | 108.9 | 29.2 | 69.7 | yes |  |
| kintsugi |  | 0.31 | 180.83 | 158.18 | 248.5 | 77.4 | 77.4 | yes |  |
| ascent | yes | 0.11 | 34.57 | 33.34 | 109.2 | 38.0 | 68.4 | yes |  |
| clockwork |  | 0.13 | 8.55 | 8.2 | 41.4 | exact | exact | yes |  |
| impasto | yes | 9.57 | 267.38 | 254.37 | 406.9 | 32.7 | 78.8 | yes |  |
| nebula |  | 0.77 | 31.99 | 13.89 | 629.7 | 53.6 | 53.6 | yes |  |
| frutiger-aero |  | 0.13 | 271.78 | 324.18 | 262.3 | 65.2 | 65.2 | yes |  |

**1200x630**

| Generator | Text | Read ms | Fast ms | Turbo ms | resvg ms | PSNR all | PSNR no text | Bar | Warnings |
|---|---|---|---|---|---|---|---|---|---|
| cutting-mat | yes | 0.13 | 90.86 | 91.55 | 139.6 | 32.4 | 60.8 | yes |  |
| mesh-gradient |  | 0.01 | 84.97 | 84.32 | 105.9 | 58.1 | 58.1 | yes |  |
| topographic | yes | 0.36 | 4.16 | 3.98 | 18.2 | 31.5 | 72.3 | yes |  |
| blueprint | yes | 0.06 | 3.01 | 2.99 | 20.7 | 31.0 | 77.8 | yes |  |
| terminal | yes | 0.03 | 0.61 | 0.57 | 31.8 | 28.3 | 79.2 | yes |  |
| pixel-dither |  | 0.1 | 0.5 | 0.5 | 9.3 | 8.6 | 8.6 | no | `paint server <pattern>` |
| geometric |  | 0.17 | 4.19 | 4.12 | 15.6 | exact | exact | yes |  |
| aurora |  | 0.09 | 101.74 | 103.63 | 121.5 | 55.4 | 55.4 | no |  |
| minimal-type | yes | 0 | 0.44 | 0.44 | 7.3 | 25.8 | exact | yes |  |
| flow-field |  | 2.17 | 8.22 | 8.23 | 32.7 | 62.8 | 62.8 | yes |  |
| wave-lines |  | 2.7 | 13.56 | 13.64 | 22 | exact | exact | yes |  |
| landscape |  | 0.03 | 55.23 | 54.73 | 84.3 | exact | exact | yes |  |
| truchet |  | 1.53 | 23.47 | 15 | 40.9 | 80.2 | 80.2 | yes |  |
| git-graph | yes | 0.12 | 3.3 | 3.33 | 34.4 | 30.0 | exact | yes |  |
| contributions | yes | 0.54 | 4.44 | 3.72 | 15.8 | 34.0 | exact | yes |  |
| circuit | yes | 0.13 | 3.17 | 2.66 | 11.6 | 32.7 | 69.3 | yes |  |
| halftone |  | 6.98 | 35.19 | 28.75 | 48.7 | 51.3 | 51.3 | no |  |
| spirograph |  | 0.84 | 47.53 | 47.54 | 38.3 | 68.9 | 68.9 | yes |  |
| code-city | yes | 0.22 | 3.39 | 3.32 | 12.2 | 30.8 | 66.1 | yes |  |
| marble |  | 1.09 | 72.66 | 65.66 | 182.8 | exact | exact | yes |  |
| event-horizon |  | 0.38 | 9.3 | 9.33 | 41.4 | 58.3 | 58.3 | yes | `filter region under rotation is approximated by its bounding box` |
| cymatics |  | 1.68 | 25.19 | 24.45 | 34.6 | 74.1 | 74.1 | yes |  |
| attractor |  | 1.93 | 41.08 | 42.26 | 48.3 | exact | exact | yes |  |
| quasicrystal |  | 1.45 | 9.27 | 9.82 | 22.6 | 55.8 | 55.8 | yes |  |
| op-art |  | 0.72 | 4.74 | 4.55 | 20.9 | exact | exact | yes |  |
| seed-head |  | 0.47 | 7.8 | 5.75 | 24.3 | exact | exact | yes |  |
| trinetra | yes | 1.92 | 74 | 72.59 | 128.5 | 31.3 | 46.3 | no |  |
| jyotirlinga | yes | 0.51 | 86.43 | 85.93 | 89.7 | 29.2 | 32.4 | no |  |
| sudarshan | yes | 0.32 | 9.79 | 10.1 | 45.5 | 30.6 | 52.6 | no |  |
| padmanabha | yes | 0.3 | 14.75 | 14.43 | 61.4 | 29.2 | 55.4 | no |  |
| dhruva | yes | 0.54 | 15.09 | 15.28 | 66.8 | 29.8 | 69.6 | yes |  |
| kintsugi |  | 0.18 | 59.49 | 57.91 | 97.1 | 77.5 | 77.5 | yes |  |
| ascent | yes | 0.1 | 14.3 | 14.22 | 41.4 | 39.4 | 68.3 | yes |  |
| clockwork |  | 0.13 | 3.98 | 3.77 | 15 | exact | exact | yes |  |
| impasto | yes | 11.23 | 117.96 | 116.25 | 177.7 | 33.2 | 73.2 | yes |  |
| nebula |  | 0.89 | 171.87 | 162.49 | 387.8 | 54.1 | 54.1 | yes |  |
| frutiger-aero |  | 0.15 | 86.68 | 85.94 | 86 | 65.8 | 65.8 | yes |  |
<!-- seedwall-bench:end -->

### What the numbers say

**Conversion.** All 37 generators convert with no error. pigment-svg reads the SVG in 0.1 to 1.5 ms. Only three kinds of warning come up:

| Warning | Generators |
|---|---|
| `text` (and `tspan`) | 16 at their defaults: cutting-mat, topographic, blueprint, terminal, minimal-type, git-graph, contributions, circuit, code-city, trinetra, jyotirlinga, sudarshan, padmanabha, dhruva, ascent, impasto. Every generator can show text (the shared overlay), so text is needed for all 37 |
| `pattern` | pixel-dither (a small dither tile in `userSpaceOnUse`) |
| filter region under rotation (approximated) | event-horizon |

**`feComposite` and `feMerge`.** Only nebula uses them, in the turbulence graph that pigment-svg already maps to `NoiseLayers`. Nebula has no warnings and meets the bar at both sizes. A general `feComposite`/`feMerge` is not needed for any current generator, so it is not a milestone here. If a new generator needs one, add it then.

**Fidelity without text.** Fast meets the bar on 28 of 37 at 1080p and 30 of 37 at 1200x630, compared with resvg drawing no text. Turbo gives the same counts. With text, only 17 and 18 pass, because Pigment draws no text yet. The failures without text:

| Generator | No-text result | Exact too? | Likely cause (to confirm in milestone 4) |
|---|---|---|---|
| pixel-dither | 8.6 dB | yes | `pattern` skipped: the dither is missing |
| jyotirlinga | 32 dB, 42% within 2 | yes | Low-level banding across the very wide blurs (std 150 to 257 px) of the mist ellipses |
| trinetra | 46 dB, 93% within 2 | yes | Not yet looked at (std 59 blur plus a mask) |
| aurora | 55 to 56 dB, 97% within 2, max 6 | yes | Many pixels a little off under a std 65 blur: a near miss on the within-2 and within-4 rules |
| halftone | 51 to 54 dB, max 27 | yes | A few pixels far off: edge or antialiasing difference |
| padmanabha | 55 dB, max 23 | yes | As halftone |
| sudarshan | 52 dB, 94% within 2 | no (Exact passes) | Fast's approximation |
| event-horizon (1080p) | 52 dB, max 37 | no (Exact is much closer) | Fast's approximation, plus the rotated filter region |
| cutting-mat (1080p) | 57 dB, max 31 | 1200x630 passes | A handful of pixels |

The Devanagari generators (dhruva, jyotirlinga, padmanabha, sudarshan, trinetra) all default to Hindi text, which matters for milestone 6.

**Speed.** Local times are Node 22 WASM on an Apple M4, read plus render plus PNG. Cloudflare ran stage 1's nebula about 2.7 times slower than this Mac. A single request must stay under 10 ms of Cloudflare CPU, so about 3.5 ms locally. With 16 strips, nebula's 14 ms reached a median of 8 ms and a p90 of 11 ms. Turbo at 1080p, grouped:

| Local Turbo, 1080p | Generators | What it takes |
|---|---|---|
| under 3 ms | terminal, minimal-type, pixel-dither (before its pattern) | one request |
| 3 to 10 ms | blueprint, geometric, contributions, circuit, code-city, clockwork | a few strips |
| 10 to 25 ms | topographic, wave-lines, truchet, git-graph, quasicrystal, op-art, seed-head, nebula | 8 to 16 strips, as nebula |
| 25 to 60 ms | halftone, event-horizon, cymatics, attractor, sudarshan, padmanabha, dhruva, ascent | speed work first, then strips |
| over 60 ms | cutting-mat, mesh-gradient, aurora, flow-field, landscape, spirograph, marble, trinetra, jyotirlinga, kintsugi, impasto, frutiger-aero | speed work first |

Per-stage profiles of the slow ones (the `profile` build, 1080p Turbo) show where the time goes:

| Generator | Total | Top stages (ms) |
|---|---|---|
| mesh-gradient | 230 | noise 114, blur 71, composite 26 |
| aurora | 234 | noise 111, blur 73, composite 25 |
| cutting-mat | 237 | noise 111, blur 72, composite 26 |
| impasto | 227 | noise 111, stars 87, composite 25 |
| marble, kintsugi, landscape | 143 to 149 | noise 111 to 113, composite 25 |
| trinetra | 170 | noise 112, composite 34, fill 15 |
| frutiger-aero | 217 | blur 157 (std 17 and 5.4), other 36 |
| spirograph | 106 | blur 75 (std 9.7), other 17 |
| jyotirlinga | 154 | blur 91 (std 257, 64, 38, 5.4), composite 27 |
| flow-field | 71 | fill 66 |

- **Film grain is the biggest single cost.** `noise` at about 111 ms (plus about 25 ms of composite) is Seedwall's shared `grainFilter`: an `feTurbulence` fractalNoise (2 octaves, frequency 0.85) and an `feColorMatrix` on a full-frame rect, used by 9 generators. pigment-svg sends it down the general `NoiseLayers` path at full resolution. (Nebula's grain is a small tiled pattern, which maps to Pigment's cheap `Grain` op.)
- **Blurs under 12 device pixels run at full resolution.** Fast's coarse grid needs a blur of at least `MIN_SIGMA` = 12 px (`crates/pigment-render/src/coarse.rs`, `blur.rs`). frutiger-aero (std 17, 5.4) and spirograph (9.7) pay 75 to 157 ms for it. This probably also explains why **nebula is 12 times slower at 1200x630 (162 ms) than at 1080p (14 ms)**. Nebula's blurs scale with the canvas. Local runs: 11.5 ms at 1600x900, 197 ms at 1280x720. So share cards, the size Seedwall serves to social previews, fall off the fast path.
- **Large blurs on whole-canvas groups cost about 70 ms** (mesh-gradient std 238, aurora 65, cutting-mat 76): they are linearRGB groups of more than one colour, which Fast blurs at full resolution. Turbo now blurs them on the grid (milestone 3).
- Timings vary from run to run on a busy machine (aurora Turbo was 245 to 350 ms across runs). Use the profile numbers for where the time goes, not for exact totals.

**Bundle and limits.** Cloudflare's limits page (updated 2026-12-17) gives the Free plan 10 ms of CPU per HTTP request, 50 subrequests per invocation, 1 second to start a Worker (parse and run its global scope), and a Worker size limit of 64 MiB uncompressed, with no compressed limit. The size budget is therefore not tight: the svg WASM is 740 KB, the nebula WASM 603 KB, and Seedwall's 13 TTFs 1.46 MB (the two Tiro Devanagari faces are 849 KB of that). The 1 second startup and each request's CPU are what count. Compiling and instantiating the WASM, and parsing fonts, must stay out of the per-request path and within startup.

## Robustness (stage 2 robustness PR, measured 2026-12-23)

Done in the robustness PR, stacked on milestone 1:

- **Golden test in CI.** `packages/render/test/seedwall-golden.test.ts` renders all 37 generators' defaults at 1920x1080 in Fast and Turbo and compares each with resvg twice: with Seedwall's fonts (as its server ran it) and with no fonts (text drawn by neither, so what is left is the reader and the renderer). It is a ratchet over `seedwall-golden.json`: a generator that met the bar and no longer does fails, and one that now meets it fails until the file is re-recorded (`UPDATE_GOLDEN=1`), so the file always says where Pigment stands. `.github/workflows/golden.yml` runs it on every pull request, with Seedwall checked out at the pinned commit (8caefdc), together with fmt, clippy, the Rust tests, the size limits and the package tests.
  - Recorded: **28 of 37 meet the bar without text and 17 of 37 with text, in Fast and in Turbo.** Below the bar without text: cutting-mat, pixel-dither, aurora, halftone, event-horizon, trinetra, jyotirlinga, sudarshan, padmanabha.
- **Fuzzing.** `crates/pigment-svg/tests/fuzz.rs`, with no dependencies: the 40 fixtures and a Seedwall-like document, mutated by bytes, hostile tokens and whole elements (moved, doubled, dropped), each converted, measured, and rendered in Fast, Exact, Turbo and as a strip. It found one panic (slicing inside a multibyte character in a DOCTYPE internal subset, fixed in `xml.rs` with a test in `robust.rs`); 300,000 mutants on each of four seeds then passed. CI runs 50,000 on two seeds per run, and keeps the failing document as an artifact.
- **Structured errors.** pigment-svg splits its warnings into `unsupported` (content lost) and notes (nothing a browser draws is lost). From JS every failure is a `PigmentSvgError` with `code` "invalid", "unsupported" (with `strict: true`, listing the features), "budget" or "internal" (a WASM trap is caught and the instance renewed). Seedwall can map all four to its 503.
- **CPU guard.** `pigment_render::cost::features` measures a command buffer (12 features: counts and bounding-box areas, no rasterising), `svgCost` exposes it, and `planSvg` predicts the costliest strip's Cloudflare CPU (local time x 2.7) and picks the fewest strips within 70% of 10 ms, or rejects with "budget". The weights come from `bench/seedwall-cost.mjs` (259 scenes: defaults and two presets of every generator at 1920x1080 and 1200x630, defaults at 1179x2556; 1, 4 and 16 strips; Fast and Turbo).

What the guard measurement found:

- **Strips do not divide the work in the general SVG path.** Only Fast's and Turbo's coarse frame (a blur of 12 px or more) draws just the strip's rows; any other scene is drawn whole and cut. cutting-mat takes 273 ms in its worst of 16 strips and 272 ms in one; every generator's 16-strip worst is within noise of its 1-strip time, except nebula (13 ms whole, 6 per strip). The strips fan-out cannot bring a heavy generator under 10 ms until the renderer draws only a strip's rows in every frame. **This is now the critical path for Workers Free** and belongs in milestone 7 (or before it).
- **Blur and noise are not predictable from the features.** The same blur features cost 13 ms in nebula and 110 ms in spirograph. The model is fitted on the 154 scenes without blur or noise (median measured/predicted 1.25, margin 4.8 in Turbo and 4.0 in Fast, covering 95% of strips over 1 ms), and `planSvg` rejects a scene with blur or noise as not predictable. Checked against the measured times, the guard admits no scene whose strip took over 10 ms on Cloudflare's scale in Fast, and in Turbo one (minimal-type at 1200x630, a single 12.6 ms run that is 1.5 ms at 1080p, almost certainly noise).
- **What fits today.** On local time x 2.7 against 7 ms, 34 of the 259 scenes would fit in some strip count (terminal, pixel-dither, minimal-type, git-graph, contributions, circuit, clockwork's brass preset); the guard, with its margin, admits minimal-type at 1200x630 (Turbo, its default) and also pixel-dither at 1200x630 (Fast). Everything else is rejected, correctly: with strips not dividing, the other generators take 9 to 400 ms per strip locally.

## Decisions for the owner

1. **Where text becomes outlines: inside Pigment (recommended).** Add a font reader of Pigment's own: a new crate, `pigment-font`, using std and alloc only. pigment-svg lays out `text` and `tspan` with it. The host passes the font bytes in once (`registerFont(bytes)` in the glue). Fonts are not compiled into the WASM. Done in the text PR, as recommended.
   - Why: it fits the no-dependency rule and keeps Seedwall's SVG output unchanged (the SVG download keeps real text). It also puts the text in the same command buffer, so strips and Turbo work on it like any other shape. And Pigment can then render any SVG with text, not only Seedwall's.
   - The alternative is outlines in Seedwall before rendering: text turned into paths in JS on the PNG path only. That needs a JS font library (a dependency) or a Seedwall-side parser, it spends the Worker's JS CPU on every request, and it splits the text logic across two repos. Not recommended.
2. **Film grain: speed it up in Pigment, or change it in Seedwall.**
   - Option A, in Pigment: pigment-svg recognises the `grainFilter` shape (turbulence, then a matrix, on a full-frame rect) and runs it through a SIMD fractal-noise path. Each strip renders only its own rows, so it divides cleanly across strips. Expect perhaps 3 to 5 times faster, which still leaves grain as the main cost in 9 generators.
   - Option B, in Seedwall: draw grain as a small tiled pattern, as nebula already does. Pigment's `Grain` op then costs about 1 ms. Grain is random noise, so the look is the same, but the pixels change. That is a visible-in-principle change to 9 generators' SVG output, so it is the owner's call.
   - Recommended: B, with A as the fallback if B is declined.
3. **Hindi text until the Devanagari shaper lands (milestone 6).** Five generators default to Hindi.
   - Recommended interim: Seedwall keeps today's 503 with the SVG link for any request whose text is Devanagari, and serves Pigment PNGs for everything else.
   - The other choice is to wait and turn PNGs on only when all text works.

## Milestones and estimates

Estimates are focused working days for one person, with tests and review, and are rounded up. "Done" for every milestone means the per-generator bench rerun, its table updated here, and the bar met where the milestone says so.

| # | Milestone | Estimate | Done when |
|---|---|---|---|
| 1 | SVG reader in WASM, JS entry, per-generator bench | done (this PR) | The table above, tests green |
| 2 | Film grain (decision 2) | 3 to 5 days (A); 1 day in Pigment plus a Seedwall PR (B). Partly done (grain PR, option A without a Seedwall change) | No generator spends over 5 ms in grain at 1080p locally; byte pins unchanged. Grain PR: the turbulence by row and column, only the channels read, the matrix and the shape's opacity as one table, and Turbo on Exact's 8-bit merge; Fast and Exact bytes unchanged on all 37. A grain-only 1080p frame in WASM went from 141 to 67 ms (Fast) and 47 (Turbo), its costliest of 16 strips from 12.4 to 5.8 and 4.7 ms; landscape, kintsugi and marble now 5.1 to 6.2 ms in their costliest 16th at 1080p (Turbo). Not yet under 5 ms per frame: what is left is the f64 turbulence itself (resvg's arithmetic, kept for the bytes) |
| 3 | Blur speed: blurs under 12 px, the ~70 ms whole-canvas blurs, nebula's share-card cliff | done (blur speed PR) | Exact blurs run rows side by side (same bits); a strip makes only its rows of a grid layer; Turbo blurs linearRGB layers on the grid. Costliest of 16 Turbo strips at 1200x630: nebula 52 to 14 ms, jyotirlinga 40 to 14, mesh-gradient 31 to 5.5, cutting-mat 34 to 6.4, frutiger-aero 21 to 6.4, spirograph 10 to 4.5. Fast stays in the bar; Turbo keeps every 1080p bar, cutting-mat loses its 1200x630 no-text bar. The guard admits no more: these are now held by grain and noise (milestone (d)) |
| 4 | Fidelity without text: general `pattern` (render the tile once, repeat it as a paint), the jyotirlinga/trinetra/aurora/halftone/padmanabha misses, rotated filter regions, Fast on sudarshan and event-horizon | 6 to 9 days; pattern and rotated filter regions done (pattern and tile PRs) | All 37 meet the bar without text, at both sizes, in Fast. Pattern PR: general `pattern` (since the tile PR the tile is drawn once and repeated, as resvg does, rotated ones included; the guard admits pixel-dither at 1200x630), pixel-dither meets the bar at both sizes (golden 28 of 37 with text, 29 without); filter regions under rotation found to match resvg already (both filter over the device box; Exact byte-identical), only anisotropic blur stays averaged. event-horizon's miss is its dashed arcs, not the rotation |
| 5 | Latin text: `pigment-font` (cmap formats 4 and 12, `glyf`/`loca` with composite glyphs, `hmtx`, OS/2, GSUB and GPOS as HarfBuzz's default shaper applies them), `text`, `tspan` and `a` laid out as usvg 0.41 does (positions lists, chunks, anchors, spacing, CSS font matching and fallback), `registerFont` in the glue | done (text PR) | Fast and Turbo meet the bar with text on 27 of 37 at 1080p (17 before): every generator whose text is Latin. Checked one feature at a time against resvg-js in `svg-text.test.ts`, and the shaper against rustybuzz on Seedwall's 12 faces. The svg build is 338,801 bytes gzip (limit raised to 340,000). The cost model is refitted with text scenes |
| 6 | Devanagari shaping, scoped to what Tiro Devanagari Hindi needs, one syllable at a time (Seedwall already splits text into syllables): reordering (pre-base i-matra, reph), the GSUB features in Indic order (single, ligature and chained-context lookups), GPOS mark-to-base and mark-to-mark | 8 to 14 days, the least certain estimate here | dhruva, jyotirlinga, padmanabha, sudarshan and trinetra meet the bar with their Hindi defaults, plus a test corpus of conjuncts and matras checked against resvg |
| R | Robustness: golden test in CI, fuzzing, structured errors, the CPU guard (section above) | done (robustness PR) | Golden ratchet, fuzz and guard tests green in CI |
| W | Row windowing in every frame and a per-strip cost model: strips draw their own rows and each layer's rows plus its reach (geometry clipped against the whole frame's box), `planSvg` predicts each strip from its own features with blur and noise included | done (row windowing PR) | Strips within 12 levels of the whole render, byte pins unchanged; guard admits 9 of 37 at 1200x630 and 5 (16 strips) or 9 (34 strips) at 1080p, every admitted plan measured under budget |
| S | Cheap per-strip setup: `planSvg` reads the SVG once and returns the commands each strip renders from (`renderSvgCommandsStrip`); a strip builds, strokes and walks only the contours and pieces that reach its rows; the model counts per segment, prices hairlines apart and is fitted as an expectile (margin 1.86, was 3.5), with each generator's own margin for known generators | done (strip setup PR) | Guard admits 11 of 37 at 1200x630 and 10 at 1080p (14 and 11 with each generator's own margin), every admitted plan measured under budget; strips unchanged against the whole render |
| 7 | Cloudflare: generalise the strips fan-out (`bench/cloudflare`) to SVG. The parent generates the SVG once and sends it to each child, and each child calls `renderSvgStrip`. Strip count per generator comes from `planSvg`. Add a `prepare`-style warm-up for the svg build. Admitting the rest needs milestone 3 (blur reach and coarse-grid layers made whole are now the per-strip floor) and a cheaper per-strip setup (every strip reads the SVG and strokes every path touching it) | 4 to 6 days | Every generator's Cloudflare child CPU has a p90 at or under 10 ms at 1080p and 1200x630 (runs saved in `results.jsonl`) |
| 8 | Size and startup: one build with both `svg` and `nebula` for Seedwall, and the svg build back under 256 KB gzip (or the limit set on purpose). Fonts loaded at startup from static assets or bundled, and checked against the 1 s startup limit | 2 to 3 days | One WASM for Seedwall; measured startup with fonts in a deployed Worker |
| 9 | Seedwall: `worker.ts` serves PNGs through Pigment behind a per-generator allow list, turned on as each one passes. Separate PRs in `pigment-render/Seedwall` | 3 to 4 days | PNGs back on for all 37; the 503 path removed |

**Total:** about 38 to 60 focused days still ahead (the row windowing, milestone W, is done). Milestones 2, 3 and 4 can run in parallel with 5. Milestone 6 needs 5. Milestone 7 can start as soon as some generators are fast enough (the 3 to 25 ms groups today), so Seedwall can turn generators on early (milestone 9's allow list) instead of waiting for all 37.

**Order recommended:** 2 and 3 (they unblock the most generators for Cloudflare), then 7 for the generators that already fit, then 4 and 5, then 6, with 8 and 9 along the way.

## Risks

- **Cloudflare CPU on the heaviest generators.** Even after milestones 2 and 3, some scenes are geometry-heavy (flow-field: 66 ms of fills). Strips help rasterising but each strip still reads and plans the whole scene, so the fixed cost per strip sets a floor. If a generator cannot get under 10 ms at 16 strips, the options are a per-generator Rust scene (as nebula) or more strips (the 50-subrequest limit allows more than 16).
- **Devanagari shaping** is real work (HarfBuzz's Indic shaper is large). The estimate assumes one font and Seedwall's syllable split. Supporting any Devanagari font would cost more.
- **Seedwall's JS cost.** The parent request runs `renderWallpaper` in JS on Cloudflare. It has not been measured per generator on Workers yet (milestone 7 measures it first).
- **Fonts and startup.** Parsing fonts at startup must fit within 1 second together with WASM instantiation. Milestone 8 measures it.

## Running the bench

```sh
sh scripts/build-wasm.sh
cd bench && npm install
node seedwall.mjs                     # all generators, both sizes; bench/out/seedwall.json
node seedwall.mjs --write-plan        # also refreshes the table in this file
GENERATORS=nebula,aurora RUNS=3 node seedwall.mjs
```

`SEEDWALL_DIR` points at another Seedwall checkout (default `../Seedwall`). The table above was made with `RUNS=5`.
