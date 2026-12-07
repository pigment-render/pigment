# Pigment Stage 1 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. Use mattpocock-skills:tdd for every task's red, green, refactor loop.

**Goal:** Build Pigment (a Rust drawing engine with fast effects, a WASM build and a TypeScript drawing interface), prove it locally inside Seedwall on `nebula` at equal visual quality, and tune it until nebula 1080p renders to PNG in 5 ms or less. Nothing is published and nothing deploys in this stage.

**Architecture:** One deep TypeScript module, `@pigment/render`, with a two function interface: `renderToSvg(draw, size)` and `renderToPng(draw, size, opts)`. Inside it, a `Canvas` seam has two adapters: `SvgCanvas` (writes the same SVG Seedwall writes today) and `PigmentCanvas` (writes a binary command buffer). The Rust core decodes the buffer and renders it: `tiny-skia` for geometry and paint, the proof of concept's own code for noise, blur on a coarse grid, colour matrices, grain and PNG. Callers inject the one thing Pigment cannot do (rasterising text), so Seedwall never touches command buffers.

**Tech Stack:** Rust stable 1.100 (edition 2024; `export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"`), `tiny-skia` 0.12, `png` 0.18, `fdeflate`, `wasm-bindgen` 0.2 with `+simd128`, `resvg` (Rust dev-dependency, the reference), TypeScript, vitest, Node 22, `@resvg/resvg-js` and `@resvg/resvg-wasm` (references).

**Spec:** `/Users/suryansh/Documents/Projects/05-Experiments/seedwall-fastpaint/docs/2026-12-07-engine-design.md`. POC to port from: `/Users/suryansh/Documents/Projects/05-Experiments/seedwall-fastpaint/src/` (`rng.rs`, `turb.rs`, `blur.rs`, `f4.rs`, `paint.rs`, `lib.rs`), `tests/layout_parity.rs`, `build-wasm.sh`, `bench/`. Reviews folded in: a builder check, a Fable engineering review, and a codebase-design pass (deep module, injected dependency, tests through the interface).

## Global Constraints
- Repo: `/Users/suryansh/Documents/Projects/03-Products/pigment`, git initialised, `.git/info/exclude` contains `Icon[\r]` (literal carriage return inside the brackets). No remote until Suryansh creates the GitHub org `pigment-render`.
- Names: Rust crates `pigment-render` (core) and `pigment-wasm`; npm package `@pigment/render` (`private: true` in stage 1). The native Node addon (napi) is deferred until the benchmark shows it is worth it.
- License: MIT, copyright Suryansh Chaudhary 2026.
- No SVG parser in the core crate. No GPU. No `unsafe` outside `crates/pigment-render/src/simd/`.
- WASM: built with `RUSTFLAGS="-C target-feature=+simd128"` and a `[profile.wasm-release]` (`inherits = "release"`, `panic = "abort"`, `lto = true`, `codegen-units = 1`, `opt-level = 3`); `pigment_wasm_bg.wasm` under 250 KB gzipped.
- Canvas: premultiplied RGBA, sRGB, max 8192 x 8192 (larger returns an error). 8K is guaranteed natively; in WASM it is best effort in stage 1.
- **Fidelity bar** (every parity check vs resvg, measured over the drawn region, not the whole frame): PSNR at least 45 dB, at least 95% of pixels within ±2, at least 99.5% within ±4, and no pixel more than 16 off. `Exact` must meet it with margin; `Fast` must meet it.
- **Speed gates:** after Task 6, nebula violet 1920 x 1080 Fast is at most 60 ms native and 100 ms WASM (draw + encode). **Final target (decided by Suryansh): at most 5 ms WASM, median of 9 runs on this Mac, draw + PNG encode, bigger PNG files accepted.**
- Determinism: byte-identical for the same build and target; across targets the fidelity bar.
- Seedwall: default renderer stays resvg; Pigment only when `SEEDWALL_RENDERER=pigment`. No Seedwall output changes with the flag unset. Branch `pigment-nebula`; no push, no merge. Leave the untracked `AGENTS.md` alone. Consume the package via `"@pigment/render": "file:../pigment/packages/render"`.
- No dashes (— or –) in user-facing copy (README, docs, benchmark page).
- Never start a second `next dev` in a folder where one may already run.

## Review Focus
1. Very large output (8K natively; 8193 wide): 8K renders natively; over the cap returns an error and never aborts the process or the WASM instance. Pinned in Task 5.
2. Degenerate input (zero radius, empty path, zero-size rect, blur std 0, noise in an empty region, NaN or infinite numbers): draws nothing or errors, never panics. Pinned in Task 3 and Task 4.
3. Odd and phone sizes and crops (1 x 1, 1179 x 2556, a crop window whose origin is off the coarse grid): edge falloff matches resvg, no seams, and a crop equals the same window of the full render. Pinned in Task 6 and Task 9.
4. Malformed command buffers (truncated, wrong magic, huge counts, random bytes): an error with the byte offset, no huge allocation, no panic. Pinned in Task 3.
5. Wallpapers with text on or true black on: text still appears and true black is exact with Pigment on. Pinned in Task 9.

---

### Task 1: The drawing contract, proven on nebula before anything is built

**Files:**
- Create: `packages/render/src/canvas.ts`, `packages/render/{package.json,tsconfig.json}`, `docs/contract-check/nebula.draw.ts`, repo scaffolding (`LICENSE`, `README.md`, `.gitignore` with `target/`, `node_modules/`, `pkg/`, `bench/out/`)
- Test: `npx tsc --noEmit -p packages/render` and `docs/contract-check/nebula.draw.ts` type-checks

**Interfaces:**
- Produces: `canvas.ts`, the contract every later task and Seedwall code against:

```ts
export type Color = string; // "#rgb" or "#rrggbb"
export type Matrix = [number, number, number, number, number, number];
export interface Stop { offset: number; color: Color; opacity?: number }
export type Paint =
  | { kind: "solid"; color: Color; opacity?: number }
  | { kind: "linear"; x1: number; y1: number; x2: number; y2: number; stops: Stop[]; units?: "user" | "box"; transform?: Matrix; spread?: "pad" | "reflect" | "repeat" }
  | { kind: "radial"; cx: number; cy: number; r: number; fx?: number; fy?: number; stops: Stop[]; units?: "user" | "box"; transform?: Matrix; spread?: "pad" | "reflect" | "repeat" };
export interface PathBuilder { moveTo(x: number, y: number): this; lineTo(x: number, y: number): this; quadTo(x1: number, y1: number, x: number, y: number): this; cubicTo(x1: number, y1: number, x2: number, y2: number, x: number, y: number): this; close(): this }
export type Shape =
  | { kind: "rect"; x: number; y: number; w: number; h: number; rx?: number }
  | { kind: "ellipse"; cx: number; cy: number; rx: number; ry: number }
  | { kind: "path"; path: string | ((p: PathBuilder) => void); fillRule?: "nonzero" | "evenodd" };
export interface Region { x: number; y: number; w: number; h: number }
export interface StrokeStyle { width: number; dash?: number[]; dashOffset?: number; cap?: "butt" | "round" | "square"; join?: "miter" | "round" | "bevel" }
export type ColorSpace = "srgb" | "linear"; // SVG color-interpolation-filters; SVG's default is "linear"
export interface DrawOpts { opacity?: number; transform?: Matrix }
export interface NoiseSource { type: "turbulence" | "fractalNoise"; baseFrequency: number | [number, number]; octaves: number; seed: number; stitch?: boolean }
export interface NoiseLayer { source: number; matrix: number[]; opacity?: number; blur?: number }
export interface GroupOpts { opacity?: number; region?: Region; transform?: Matrix; blur?: number; colorMatrix?: number[]; colorSpace?: ColorSpace; mask?: (c: Canvas) => void }
export interface Canvas {
  readonly width: number;
  readonly height: number;
  fill(shape: Shape, paint: Paint, opts?: DrawOpts): void;
  stroke(shape: Shape, paint: Paint, style: StrokeStyle, opts?: DrawOpts): void;
  /** Children into a layer, then colorMatrix, then blur, then mask (full resolution, user space over the canvas), then composite with opacity. A transform with blur or colorMatrix is rejected. */
  group(opts: GroupOpts, body: (c: Canvas) => void): void;
  /** SVG's turbulence filter graph in one call: noise sources, each layer = matrix(source) x shape alpha, optionally blurred, merged in order. Shape alpha comes from `shape`, drawn like a group body. */
  noiseLayers(opts: { sources: NoiseSource[]; layers: NoiseLayer[]; region: Region; colorSpace?: ColorSpace; opacity?: number }, shape: (c: Canvas) => void): void;
  /** Film grain: a noise tile rendered once and repeated over the canvas. */
  grain(opts: { source: NoiseSource; matrix: number[]; tile: { w: number; h: number }; colorSpace?: ColorSpace; opacity?: number }): void;
  /** Host drawn content (text). SvgCanvas writes the markup inline; PigmentCanvas asks the host to rasterise it inside `bounds`. */
  external(svgMarkup: string, bounds: Region): void;
}
```

- [ ] **Step 1:** Write `canvas.ts` exactly as above.
- [ ] **Step 2:** Write `docs/contract-check/nebula.draw.ts`: Seedwall's `nebula.render` (`/Users/suryansh/Documents/Projects/03-Products/Seedwall/src/generators/nebula.ts`) rewritten as `draw(p, size, rng, c: Canvas)` using only this contract (import Seedwall's helpers by relative path or stub their types). Every SVG element and filter primitive nebula emits must map to a call; list any that do not at the top of the file. Expected: none.
- [ ] **Step 3:** Run `npx tsc --noEmit -p packages/render` and type-check the sketch; expect PASS. If anything nebula needs is missing, extend `canvas.ts` now and note why in the commit message.
- [ ] **Step 4:** Commit `docs: drawing contract proven against nebula`.

### Task 2: Workspace and ported POC core

**Files:**
- Create: `Cargo.toml` (workspace), `crates/pigment-render/{Cargo.toml,src/lib.rs,src/rng.rs,src/turb.rs,src/blur.rs,src/encode.rs,src/simd/mod.rs,src/simd/f4.rs}`
- Test: `crates/pigment-render/tests/core.rs`

**Interfaces:**
- Produces: `rng::Rng` (mulberry32, equals Seedwall `createRng`), `turb::Turbulence::new(seed: i32)` and `sample(x: f32, y: f32, freq: [f32; 2], octaves: u32, fractal: bool, stitch: Option<Stitch>) -> [f32; 4]`, `blur::gaussian(buf: &mut [f32], w: usize, h: usize, sigma: f32, tmp: &mut Vec<f32>)` (box approximation, std ≥ 2) and `blur::iir(…)` (resvg's IIR for std < 2), `encode::encode_png(rgba: &[u8], w: u32, h: u32, alpha: bool, mode: EncodeMode) -> Vec<u8>` with `EncodeMode { Small, Speed }`.

- [ ] **Step 1: Failing tests:** `rng_matches_seedwall`, `turbulence_matches_resvg_reference`, `blur_radii_match_resvg` (POC assertions verbatim), `small_std_uses_iir` (std 1.5 output equals resvg's within ±1 on a test image rendered by the `resvg` dev-dependency), `png_roundtrip_both_modes`.
- [ ] **Step 2:** `cargo test -p pigment-render`; expect FAIL.
- [ ] **Step 3:** Port the POC modules; add the IIR path; `EncodeMode::Speed` uses `fdeflate` fastest (or stored) with no filtering.
- [ ] **Step 4:** Run; expect PASS. Commit `chore: workspace and ported POC core`.

### Task 3: Command buffer, decoder and Rust scene builder

**Files:**
- Create: `crates/pigment-render/src/cmd.rs`, `crates/pigment-render/src/builder.rs` (a Rust `SceneBuilder` mirroring `Canvas`, used by every Rust test and to write fixtures), `docs/command-buffer.md`, `fixtures/scene-all-ops.bin`
- Test: `crates/pigment-render/tests/cmd.rs`

**Interfaces:**
- Produces: `cmd::decode(bytes: &[u8]) -> Result<Scene, DecodeError>`, `DecodeError { offset: usize, reason: &'static str }`; `SceneBuilder` with one method per `Canvas` method, `finish() -> Vec<u8>`.

Format (little endian; `f32` numbers; colours are 4 x `f32` straight-alpha 0..1; counts `u32`): header `b"PGM1"`, `u32 width`, `u32 height`, `f32 view_x`, `f32 view_y` (crop origin in scene coordinates; noise and coarse grids anchor to scene coordinates). Ops, each `u8 code` + fields:

| Op | Code | Fields |
|---|---|---|
| BeginGroup | 1 | opacity, region?, transform?, blur (0 = none), colorMatrix? (20), colorSpace `u8`, has_mask `u8` |
| BeginMask / EndMask | 2 / 3 | none |
| EndGroup | 5 | none |
| Fill | 10 | shape, paint, opacity, transform? |
| Stroke | 11 | shape, paint, width, cap `u8`, join `u8`, dash count + f32s, dashOffset, opacity, transform? |
| NoiseLayers | 12 | source count + (fractal `u8`, fx, fy, octaves `u32`, seed `i32`, stitch `u8`) each; layer count + (source `u32`, 20 matrix, opacity, blur) each; region; colorSpace `u8`; opacity; then a shape body (ops) closed by EndShape (code 14) |
| Grain | 13 | one source, 20 matrix, tile w h, colorSpace `u8`, opacity |
| External | 15 | slot `u32`, bounds x y w h |

`?` = `u8` present flag then the fields. Shapes: 1 rect `x,y,w,h,rx`; 2 ellipse `cx,cy,rx,ry`; 3 path: fill rule `u8`, segment count, segments (`u8` verb: 0 move, 1 line, 2 quad, 3 cubic, 4 close + coords). Paints: 1 solid colour; 2 linear `x1,y1,x2,y2`; 3 radial `cx,cy,r,fx,fy`; gradients then `u8 spread`, transform? (6), stops (count + `offset` + colour each); coordinates already in user space (the writer resolves `units: "box"` into the transform).

- [ ] **Step 1: Failing tests:** `builder_roundtrip_every_op` (build one of each op, decode, equal), writes `fixtures/scene-all-ops.bin`; `rejects_bad_magic`; `rejects_truncated_at_every_byte` (always `Err`, offset ≤ cut, no panic); `rejects_huge_counts` (a count larger than the remaining bytes allow → `Err` before allocating); `rejects_non_finite` (NaN or ±inf anywhere → `Err`); `rejects_unbalanced_groups`; `rejects_oversize`; `fuzz_random_bytes` (10,000 seeded random buffers: never panics).
- [ ] **Step 2:** Run; expect FAIL. **Step 3:** Implement `cmd.rs`, `builder.rs`, the doc. **Step 4:** Run; expect PASS. Commit `feat: command buffer, decoder and scene builder`.

### Task 4: Geometry and paints, tested through `render`

**Files:**
- Create: `crates/pigment-render/src/draw.rs` (private), `crates/pigment-render/src/render.rs` (layer stack, fills and strokes only for now)
- Test: `crates/pigment-render/tests/geometry.rs`

**Interfaces:**
- Produces (public, stable from here on): `pub enum Quality { Fast, Exact }`, `pub struct External<'a> { pub rgba: &'a [u8], pub bounds: (u32, u32, u32, u32) }` (premultiplied, bounds-sized), `pub fn render(cmds: &[u8], quality: Quality, externals: &[External]) -> Result<Image, Error>`, `pub struct Image { pub width: u32, pub height: u32, pub rgba: Vec<u8> }`, `pub enum Error { Decode(DecodeError), Size, External(u32) }`.
- Tests build scenes with `SceneBuilder` and compare `render(…)` against `resvg` (dev-dependency) rendering an equivalent hand-written SVG, using the fidelity bar. `tiny-skia` never appears in a test.

- [ ] **Step 1: Failing tests:** `solid_rect`, `ellipse_edge_antialias`, `evenodd_hole`, `dash_with_offset`, `linear_gradient`, `radial_stop_opacity`, **`rotated_elliptical_radial_box_units`** (nebula's blob: box units on a rotated ellipse with rx ≠ ry), `transform_rotates`, `degenerate_shapes_draw_nothing`.
- [ ] **Step 2:** Run; FAIL. **Step 3:** Implement with `tiny_skia`. **Step 4:** PASS. Commit `feat: geometry and paints`.

### Task 5: Groups, masks, externals and limits

**Files:** Modify `render.rs`; Test: `crates/pigment-render/tests/groups.rs`

- [ ] **Step 1: Failing tests (vs resvg):** `group_opacity_over_overlapping_children`, `mask_luminance_times_alpha`, `mask_applied_after_blur` (blur then mask differs from mask then blur, and matches resvg), `transform_with_effects_rejected`, `external_composites_in_bounds`, `missing_external_errors`, `renders_8k_native`, `rejects_over_cap`, `crop_equals_window_of_full_render` (view_x, view_y set).
- [ ] **Step 2:** FAIL. **Step 3:** Implement; layers come from a pool and are sized to the group region. **Step 4:** PASS. Commit `feat: groups, masks, externals, limits`.

### Task 6: Effects in Exact and Fast, with the first speed gate

**Files:**
- Create: `crates/pigment-render/src/effects.rs`, `crates/pigment-render/src/fast.rs`
- Test: `crates/pigment-render/tests/effects.rs`, `crates/pigment-render/benches/nebula.rs` (a native timing binary that renders the Task 1 nebula scene from a fixture written by Task 8's harness; until then from a Rust port of the scene in the test)

**Interfaces:**
- Fast rule: content that will be blurred with std σ (in device pixels) is computed on a grid of step `s = clamp(round(0.75 × σ), 1, 16)` anchored to scene coordinates, blurred at that scale with `σ / s`, and upsampled bilinearly; masks and everything after the blur run at full resolution. Layers whose content is one flat colour times coverage store alpha only (A8) and blur one channel. `Exact` uses `s = 1`.

- [ ] **Step 1: Failing tests (vs resvg):** `blur_box_std_8`, `blur_iir_std_1_5`, `blur_at_region_edge_matches_resvg_falloff`, `region_origin_off_grid`, `color_matrix_srgb_and_linear`, `noise_layers_nebula_gas` (two sources, five layers, shape alpha multiply, then blur, then merge), `grain_tile_linear_stitched` (256 tile repeated, linearRGB), `fast_meets_bar_for_each` (every case above in Fast), `odd_sizes_1x1_and_1179x2556`.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS.
- [ ] **Step 5: Speed gate:** `cargo run --release --bin nebula-bench` prints nebula violet 1080p Fast draw + encode; must be ≤ 60 ms native. Commit `feat: effects, fast mode, first speed gate`.

### Task 7: WASM binding

**Files:** Create `crates/pigment-wasm/{Cargo.toml,src/lib.rs}`, `scripts/build-wasm.sh`; Test: `scripts/check-wasm-size.sh`

**Interfaces:**
- Produces (JS): `render(cmds: Uint8Array, exact: boolean, externals: { rgba: Uint8Array; x: number; y: number; w: number; h: number }[]): Uint8Array`, `renderPng(…same, encode: "small" | "speed", alpha: boolean): Uint8Array`, `encodePng(rgba: Uint8Array, width: number, height: number, alpha: boolean, encode: "small" | "speed"): Uint8Array`. Errors throw with the Rust error text. Builds `--target web` and `--target nodejs` into `packages/render/wasm/{web,node}/`, `wasm-opt -O3 --enable-simd` if installed.

- [ ] **Step 1:** `check-wasm-size.sh` (gzip size ≤ 256000 bytes); run; FAIL. **Step 2:** Implement. **Step 3:** PASS, print size. Commit `feat: wasm binding`.

### Task 8: The TypeScript package: two functions, two adapters

**Files:**
- Create: `packages/render/src/{index.ts,render.ts,svg-canvas.ts,pigment-canvas.ts,path.ts,load.ts,internal.ts}`, `packages/render/vitest.config.ts`
- Test: `packages/render/test/{svg-canvas.test.ts,writer.test.ts,render.test.ts}`

**Interfaces:**
- Produces (the package interface; everything else is internal):

```ts
export * from "./canvas";
export function renderToSvg(draw: (c: Canvas) => void, size: { width: number; height: number }): string;
export function renderToPng(
  draw: (c: Canvas) => void,
  size: { width: number; height: number },
  opts: {
    quality?: "fast" | "exact";          // default "fast"
    encode?: "small" | "speed";          // default "small"
    alpha?: boolean;                     // default false
    view?: { x: number; y: number };     // crop origin, default 0,0
    rasterizeExternal: (svgMarkup: string, bounds: Region) => Promise<Uint8Array>; // premultiplied RGBA, bounds-sized
  },
): Promise<Uint8Array>;
```

- `@pigment/render/internal` (bench only): `PigmentCanvas`, `SvgCanvas`, `loadPigment()`.
- `SvgCanvas` emits SVG equivalent to Seedwall's today: numbers rounded by one shared `n()` (2 decimals, Seedwall's rule), ids `pg0…` in creation order, `color-interpolation-filters` written only when `colorSpace: "srgb"` (SVG's default is linear, as in Seedwall's blur and grain), `noiseLayers` as `feTurbulence` + `feColorMatrix` + `feComposite k1` + `feGaussianBlur` + `feMerge`, `grain` as a `pattern` tile.
- `PigmentCanvas` writes Task 3's format; `path.ts` parses `d` (M L H V C S Q T A Z, relative and absolute; arcs to cubics) or takes the builder directly.

- [ ] **Step 1: Failing tests:** `svg-canvas.test.ts` (each call renders through resvg to the expected pixels; ids stable across runs); `writer.test.ts` (the TS writer's bytes for the all-ops scene equal `fixtures/scene-all-ops.bin` from Task 3: Rust is the source of truth); `render.test.ts` (`renderToPng` vs resvg of `renderToSvg` for the same draw function meets the fidelity bar; `rasterizeExternal` is called once per external with its bounds; a throwing rasterizer rejects the promise).
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS; re-run `cargo test`. Commit `feat: TypeScript package`.

### Task 9: Seedwall: nebula on the contract, Pigment behind a flag

Repo `/Users/suryansh/Documents/Projects/03-Products/Seedwall`, branch `pigment-nebula` from `main`.

**Files:**
- Modify: `package.json` (local dependency), `src/generators/types.ts` (`draw?(p: P, size: Size, rng: () => number, c: Canvas): void`), `src/generators/render.ts` (`renderWallpaper` returns `renderToSvg` output when `gen.draw` exists), `src/generators/nebula.ts` (Task 1's sketch becomes real; `render` delegates), `src/lib/server/imageResponse.ts`, `src/lib/server/rasterize.ts`
- Create: `src/lib/server/pigment.ts`, `scripts/pigment-fixtures.ts`
- Test: `tests/pigment/nebula.test.ts`

**Interfaces:**
- Produces: `renderPngWithPigment(gen: AnyGenerator, params: Params, size: Size): Promise<Buffer | null>` (null without `draw` or over 8192); its `rasterizeExternal` adapter renders the markup with resvg-js into a bounds-sized premultiplied buffer. `wallpaperResponse` awaits it only when `SEEDWALL_RENDERER === "pigment"`, falls back to resvg on null or error (logged once), and uses `encode: "speed"`.

- [ ] **Step 1:** Before touching nebula, run `scripts/pigment-fixtures.ts` to save resvg PNGs of today's SVG for every nebula preset x seeds `[1, 7, 42]` x sizes `[1920x1080, 1179x2556]`, plus a 1920 x 1080 crop window at (333, 217). Commit the script and fixtures.
- [ ] **Step 2: Failing tests:** `svg_unchanged` (new `renderWallpaper` SVG through resvg vs fixtures: PSNR ≥ 50 dB); `pigment_parity` (Pigment PNG vs fixtures: fidelity bar, Fast and Exact); `text_and_true_black` (`oled-quote`: text box pixels differ from the `text.none` render and the corner is exactly `#000000`); `crop_parity` (view at (333, 217) equals the fixture crop within the bar).
- [ ] **Step 3:** FAIL. **Step 4:** Implement. **Step 5:** PASS, plus the whole Seedwall suite and `npm run typecheck`.
- [ ] **Step 6: Speed gate:** a vitest timing case, nebula violet 1080p Fast through WASM ≤ 100 ms. Manual check: `SEEDWALL_RENDERER=pigment npm run build && SEEDWALL_RENDERER=pigment npx next start -p 3500`, fetch `/api/render?g=nebula&p=violet&w=1920&h=1080`, confirm a correct PNG, stop the server. Commit `feat: nebula on Pigment behind SEEDWALL_RENDERER`.

### Task 10: Benchmark

**Files:** Create `bench/scenes/*.ts` (nebula violet and milky-way via Seedwall's `draw`, an OG card background with blurred blobs, a noise texture, a plain gradient), `bench/run.mjs`, `bench/report.mjs`, `docs/benchmark.md`

- [ ] **Step 1:** Write `run.mjs --check` (non-zero if any engine lacks fidelity numbers or Pigment misses the bar); run; FAIL.
- [ ] **Step 2:** Implement: each scene via `SvgCanvas` for resvg-js and resvg-wasm, via `PigmentCanvas` for Pigment WASM Fast and Exact (and native Rust via `nebula-bench` where available); 1080p and 4K; median of 9 after 2 warm-ups; draw and encode separately; fidelity for every engine with the full bar; results JSON with machine and versions. `report.mjs` writes one table per scene, Fast and Exact labelled, fidelity beside every time.
- [ ] **Step 3:** PASS. Commit `feat: benchmark`.

### Task 11: Performance loop to 5 ms

**Files:** Create `bench/perf.mjs`, `docs/perf-log.md`; modify whatever the profile points at.
- Test: `node bench/perf.mjs --gate` exits 0 only when nebula violet 1080p WASM Fast, draw + `encode: "speed"`, median of 9 ≤ 5.0 ms AND the fidelity bar holds.

- [ ] **Step 1:** Per stage timing (decode, noise, blur, composite, stars, grain, encode) from a `profile` cargo feature; `perf.mjs` prints the table and total. Record the baseline in `docs/perf-log.md`.
- [ ] **Step 2 (repeat per round):** profile (`perf.mjs`, plus `cargo flamegraph` on `nebula-bench`), change the single biggest cost, run `cargo test`, the Seedwall parity tests and `perf.mjs`; append a row (round, change, per stage ms, total, PSNR, % within ±2 and ±4, max error, PNG bytes); commit `perf: <change>`.
- [ ] **Design rule (decided 7 Dec, from Suryansh's "think differently" ask):** 5 ms at 1080p in WASM buys about four full-resolution passes in total, encode included. So: (1) every soft effect (gas, haze, glow, blobs) is computed at coarse scale only, never as a full-size layer; (2) one fused final pass per pixel does upsample + stars + grain + output conversion + PNG row write (filter 0, stored deflate) + running CRC32 and Adler32, with no intermediate full-size buffers; (3) constants are baked: the grain tile (fixed seed 3) ships precomputed, stars are pre-drawn sprites; (4) noise is evaluated on the coarse grid only, four lanes at once with `simd128`, with cache-friendly lattice tables.
- [ ] **Dependency diet (Suryansh: fewer dependencies, own the hot code):** replace `png` and `fdeflate` with an owned encoder (`encode.rs`: stored deflate blocks, slice-by-8 or SIMD CRC32, Adler32) used by both encode modes or by "speed" only if "small" still needs real compression; replace `kurbo` with an owned arc-to-cubic function matching usvg's output; keep `tiny-skia` only for coarse layers and general paths, and copy the specific routines (BSD-3) into `src/raster/` only if the profile shows it on the hot path; `resvg` stays a dev-dependency.
- [ ] Levers, in order after the design rule: coarse-only soft effects; fused final pass with PNG writing; baked grain and star sprites; SIMD coarse noise; owned encoder; zero per-frame allocation (pool); measure tiny-skia share and replace if it is above 10% of the total.
- [ ] **Stop rule:** stop when `--gate` passes, or after 3 consecutive rounds each gaining under 10%; write the outcome and the remaining blocker in `docs/perf-log.md`. Commit.

---

## Out of this plan (next plans)
- Other generators (a task each, heaviest first, same tests as Task 9).
- Studio PNG and set exports through Pigment WASM in the browser worker (deferred from stage 1 to keep it focused; the server path proves the engine first).
- The native Node addon, only if the benchmark shows a worthwhile gain over WASM.
- Stage 2: a real Cloudflare Worker (CPU per request; free vs paid). Then publishing, CI and the GitHub org remote.
