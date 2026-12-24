# Pigment: a fast renderer for generated images

Date: 7 Dec 2026. Status: draft for Suryansh's approval.
Name: **Pigment** (Suryansh's pick). Plain `pigment` is taken on both npm and crates.io (an unrelated colour library), so packages are `pigment-render` on crates.io and `@pigment/render` on npm (fallback `pigment-render` if the `@pigment` npm org can't be created).

## Why
Seedwall's slow wallpapers are slow because of SVG filters (blur, noise, colour matrix), and general SVG renderers treat those as an afterthought. The nebula proof of concept (this repo, `README.md`) showed a purpose-built Rust engine is about 27x faster than resvg-wasm and 10x faster than native resvg on the same picture, looks the same by eye (97.5% of pixels within ±2 of 255, PSNR 47.5 dB), and ships as 96 KB gzipped WASM.

Suryansh wants his own engine, not a wrapper: built for Seedwall first, open for anyone to use, and provably faster than what exists. "Beats the market" has to be a published, repeatable benchmark, not a claim.

## Goals
1. A Rust library that renders a defined set of 2D primitives and effects into RGBA pixels, plus a fast PNG encoder.
2. Runs in three places from one codebase: browser (WASM, the Seedwall studio), Node (native addon or WASM, the Seedwall API on Vercel), edge (WASM, Cloudflare Workers / Vercel Edge).
3. Faster than resvg on filter-heavy images by a wide margin, at equal visual quality, with numbers anyone can reproduce.
4. Seedwall switches over generator by generator without visible change for users.
5. Published as open source: a crate on crates.io and a package on npm, MIT or Apache-2.0 (match Seedwall's MIT unless he prefers otherwise).

## Non-goals
- Not a full SVG renderer. No SVG parser in v1; no CSS, animation, scripting, foreignObject, or the long tail of filters.
- No GPU path in v1 (Workers have no GPU; WebGPU can come later).
- Not pixel-identical to resvg. The bar is "same by eye", measured.

## Anti-goals (would make this a failure even if it works)
- Two copies of every Seedwall generator drifting apart with nobody noticing.
- A benchmark that only wins because it compares unequal work (different quality, different output).
- An API so tied to Seedwall that nobody else can use it.

## Approaches considered
| Approach | What it is | Trade-off | Verdict |
|---|---|---|---|
| A. Drawing API (chosen) | A small immediate-mode API: shapes, paths, gradients, and effect layers (noise, blur, colour matrix, grain) drawn into a canvas. Callers (Seedwall generators or anyone) describe the picture through it. | Clean, fast, reusable by anyone. Seedwall generators must target it instead of emitting SVG strings. | Chosen: it is what the POC proved, and it is what other people can adopt. |
| B. Fast SVG subset | Parse SVG (only the elements Seedwall uses) and render it fast. | Drop-in for anything that emits SVG; but inherits SVG's per-node overhead and the "how much SVG" scope creep, and competes head-on with resvg where it is strongest. | Rejected for v1; possible later as an adapter on top of A. |
| C. Seedwall-only scene format | A private description format compiled to pixels. | Fastest, but useless to anyone else. | Rejected: conflicts with "anyone can use it". |

## How it works (the parts that are decided)

### Core idea, from the POC
Anything that is going to be blurred is computed on a coarse grid and only its alpha is blurred, then composited at full size. That, not SIMD alone, is where most of the 27x comes from (an "exact" full-resolution mode was only 2.3x faster than native resvg). The engine keeps both modes: `fast` (default) and `exact` (reference quality, used in tests). A third, `turbo`, is opt in (Task 11 round 4): `fast` plus noise layers on the coarse grid, guarded by the caller's own parity checks against resvg rather than by `fast`'s no-regression rule.

### Scope of v1, from what Seedwall actually uses
Across all 37 generators the filter primitives in use are only: `feTurbulence` (4), `feGaussianBlur` (4), `feColorMatrix` (3), `feMerge` (1), `feComposite` (1), plus the shared grain filter used by most generators. Geometry: paths (33 generators), masks (29), linear gradients (13), radial gradients (7), patterns (7), clip paths (3), text (7). v1 covers:
- Canvas: RGBA8, premultiplied, size up to 8K; colour in sRGB.
- Geometry: fill and stroke of paths (move, line, cubic, quad, close), rects, ellipses; anti-aliased; transforms.
- Paint: solid, linear and radial gradients with stops; layer opacity; masks and clips.
- Effects (layers): turbulence/fractal noise (SVG spec compatible), Gaussian blur (fast and exact), colour matrix, merge/composite, grain.
- Output: fast PNG encoder (RGB or RGBA), raw RGBA buffer out (so browsers can draw it straight to a canvas without PNG at all).
- Text: not in the engine in v1. Text layers are rendered by resvg (or the browser) and composited, or generators keep text in SVG over the engine's background. Revisit after v1.

### Built on proven parts, not from scratch
- Start from the POC code in this repo (noise, blur, colour matrix, grain, PNG encoder, the RNG and the parity tests): it is ours and already measured.
- Geometry and paint follow `tiny-skia` (the rasteriser inside resvg: paths, strokes, anti-aliasing, gradients, masks, clips, transforms). Stage 1 began with it as a dependency; by round 18 every part Pigment uses is ported into `pigment-render` with tiny-skia's float operations in the same order, so the bytes are tiny-skia's. tiny-skia stays as the test oracle: the crate's tests compare every fill, stroke, gradient and type against it byte for byte.
- **No runtime dependencies.** `pigment-render`, `pigment-svg` and `pigment-wasm` depend on nothing outside std and alloc (and each other). Every crates.io crate (tiny-skia and resvg as oracles, png as a test decoder) is a dev-dependency. `scripts/check-deps.sh` fails if `cargo tree -e normal,build --target all --all-features` lists any crate from a registry or git; `scripts/check-wasm-size.sh` runs it.
- Bindings: raw WASM exports with Pigment's own small JS glue (`crates/pigment-wasm/js/`, since round 14; wasm-bindgen was used before), and `napi-rs` for the native Node addon.
- Not a resvg fork: that would pull back the full SVG scope this design avoids.

### Packaging
- Rust crate `pigment-render` (core, no_std-friendly where cheap, no unsafe outside SIMD).
- npm package with two builds behind one import: WASM (browser, edge, Node fallback) and a native Node addon (napi-rs) for the Vercel server, chosen automatically.
- JS/TS API mirrors the Rust API one to one; typed.
- Size budget: WASM under 250 KB gzipped for the full v1.

### Seedwall migration
- Order: shared pieces first (noise, blur, gradients, grain, PNG), then generators heaviest first (nebula, trinetra, cutting-mat, impasto, jyotirlinga, aurora, mesh-gradient, frutiger-aero, kintsugi, marble).
- Each migrated generator gets a parity test: same seeds and presets rendered by resvg (from its SVG) and by the engine; fail if PSNR < 45 dB or fewer than 95% of pixels within ±2.
- To avoid two copies drifting: the generator's layout logic stays in TypeScript and calls the engine's drawing API (approach A); the SVG output is kept only as the reference renderer for tests and as the fallback. No generator logic is ported to Rust.
- Seedwall's `/api/render` uses the engine when the generator is migrated and resvg otherwise, behind one function, so it can be switched off.

### Benchmark (the public proof)
- A separate `bench/` with fixed scenes (Seedwall wallpapers plus generic ones: an OG card background, a blurred gradient poster, a noise texture) at 1080p and 4K.
- Engines: fastpaint (native, WASM), resvg (native, WASM), sharp/libvips from SVG, skia-canvas or node-canvas where they can draw the same scene.
- Reports draw and encode separately, median of N runs, machine and versions recorded, plus fidelity numbers vs resvg. Same output size and quality for every engine.
- Run in CI on every release; results published in the README and on a page.
- Also run on a real Cloudflare Worker and record CPU time per request.

## Answers to the builder check (my calls unless marked)
1. **One source, two backends.** Generators are rewritten, one at a time, against a single TypeScript drawing interface with two backends: an SVG writer (keeps studio preview, SVG download, `format=svg` and the MCP's SVG links working exactly as today) and Pigment. Unmigrated generators keep their string `render()` until their turn. There is never a second hand-written copy of a generator. The interface's semantics are defined to match the SVG output (filter regions, `color-interpolation-filters`), and parity tests compare Pigment against resvg rendering the SVG backend's output of the same generator call.
2. **Benchmark fairness.** The public table shows `fast` and `exact` side by side, labelled. `fast` only counts as equal work when it meets the fidelity bar against resvg (PSNR at least 45 dB and at least 95% of pixels within ±2). Competitors that can't draw the identical scene are listed with their fidelity numbers next to their times, never ranked on speed alone.
3. **Text.** Pigment accepts an external RGBA layer with mask hooks. Text is drawn by resvg on Node and by the browser in the studio, then composited. On the edge, wallpapers with text turned on fall back to the cached or Node path in v1. cutting-mat (text is part of the artwork) moves after the filter-only generators.
5. **Order and scope.** Order by measured render time, filter-heavy generators first (nebula, trinetra, jyotirlinga, frutiger-aero), then the path-heavy ones, which only move if Pigment measures faster for them. The JS API is a batched command buffer (record draw calls, submit once) rather than one WASM call per shape. v1 adds what that first batch needs beyond the list above: dashed strokes, even-odd fill, and pattern tiles (tiny-skia supports all three).
6. **Browser studio.** v1 uses Pigment for PNG and set exports in the studio and for the server API; live preview stays on the browser's SVG renderer until Pigment is proven there. Monitor-span exports need viewport/crop rendering, which v1 includes.
4. **Edge (decided by Suryansh):** see the rollout stages under "Decided by Suryansh".
7. **Determinism.** Byte-identical output within one target (same build, same machine type), "same by eye" across targets. Cache keys for immutable images include the Pigment version and target so a change never serves mixed bytes under one URL.

## Decided by Suryansh
- Custom engine, open for anyone, Seedwall as first user.
- Name: Pigment.
- Don't start from scratch: build on existing work.
- Rollout in three stages: (1) build and prove Pigment locally, with Seedwall still on Vercel; (2) test Pigment on a real Cloudflare Worker (CPU time per request, plan limits); (3) then move Seedwall, and later his other projects, to Cloudflare. The 10 ms free-plan limit is not a v1 design constraint; free vs paid is decided at stage 2 with the measurements. Caching or pre-rendering PNGs is planned at stage 2 only if the free plan is chosen.
- Home: a GitHub organisation `pigment-render` (Suryansh creates it), crate `pigment-render`, npm `pigment-render` since 0.1.0, because the `@pigment` scope belongs to an unrelated company (was `@pigment/render`, fallback `pigment-render`).
- Proof of concept first (done, passed 4 of 5 criteria; heavy wallpapers still miss 10 ms on the free plan, simple ones fit).

## My calls (correct any)
- Approach A (drawing API) over a fast SVG subset.
- Text stays outside the engine in v1.
- License: MIT, like Seedwall.
- Lives in `03-Products/pigment` once approved; the POC stays in `05-Experiments/seedwall-fastpaint`.
- Generator layout stays in TypeScript; only rendering moves to Rust.

## Open for Suryansh
- Nothing open: name decided (Pigment).

## Left to the builder
Exact API naming, module layout, SIMD strategy per target, napi-rs vs WASM-only for Node if the native addon adds little, CI provider, and the parity thresholds per generator if one needs a documented exception.
