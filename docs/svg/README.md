# pigment-svg: Pigment's own SVG reader

`crates/pigment-svg` reads SVG text and writes a Pigment command buffer, which
`pigment_render::render` draws. It is a proof of concept for the zero-dependency plan: its own XML
tokenizer, its own CSS, value and path parsers, and no rendering of its own. It ships in the svg
WASM build (`pigment-wasm` feature `svg`, `@pigment/render/svg`: `renderSvg(svgText)`), not in the
default or nebula builds.

```rust
let c = pigment_svg::convert(&svg_text)?;          // Result<Converted, pigment_svg::Error>
let png = pigment_render::render(&c.commands, Quality::Fast, &[])?;
for w in &c.unsupported { eprintln!("not drawn: {w}"); }  // lost content, each once
```

Malformed XML, a root that is not `svg`, and a size of 0 or over 8192 px are errors. Anything else
converts. What the reader does not support is skipped and listed in `Converted::unsupported`, the
lossy list (`strict: true` in `@pigment/render/svg` rejects on it, code "unsupported", so a host
can fall back). `Converted::warnings` holds those and also notes that lose nothing a browser
would draw: invalid values skipped as the spec skips them, unknown elements, missing `use`
targets and reference cycles, a filter region under rotation taken as its bounding box. It does
not panic, on any resvg test, any truncation of a document (`tests/robust.rs`), or the mutation
fuzzer's documents (`tests/fuzz.rs`: the fixtures and a Seedwall-like document, mutated byte by
byte and by structure, each converted and rendered in Fast, Exact and Turbo and as a strip;
`PIGMENT_FUZZ_ITERS` and `PIGMENT_FUZZ_SEED` set the run, CI runs 50,000 mutants on two seeds).

From JS every rejection is a `PigmentSvgError` with a `code`: "invalid", "unsupported" (strict),
"budget" (`planSvg`, below) or "internal" (a bug; a WASM trap is caught and the instance renewed).

## Strips

`renderSvgStrip` (and `render_rows` under it) renders only the rows a strip asks for, in every
quality: the canvas is the strip's rows plus 16 guard rows each side, and every layer, noise
region and grain pass is cut to the rows its parent needs plus the effect's reach (`3 sigma` of
its blur) and the guard. Fast's coarse-grid blur layers are still made whole, and every strip
reads and flattens all the geometry.

Geometry crossing a strip's edge is clipped and walked as in the whole frame (the rasterizer and
the hairline stroker take the whole frame's box, `raster::Uncut`, and blit only the strip's rows),
so curves and thin strokes do not change shape at the cut. What remains is `f32` rounding:
geometry is moved to the strip's rows, so a coordinate can round one way in the strip and the
other in the whole frame. Measured on all 37 Seedwall generators at 1920x1080 in 16 strips and at
1200x630 in 8: 35 match the whole render byte for byte or within 1 level, event-horizon within 8
on 101 pixels and padmanabha within 5 on 17 at 1080p and within 8 on 8 at 1200x630 (dash ends,
sub-pixel strokes). `tests/strips.rs`
holds every quality to 12 levels on at most 1% of the bytes (the Seedwall nebula's oled-quote reaches 9 at 4K in Turbo). Whole renders do not change (the byte
pins hold).

## The CPU guard

`planSvg(api, svg, { budgetMs = 10, maxStrips = 16 })` predicts each strip's CPU time from the
commands and picks the fewest strips whose costliest one fits the budget on Cloudflare, or rejects
with code "budget". One WASM call (`svg` mode 5, `pigment_render::cost::strip_features`) reads the
document once and returns every strip's features for every split up to `maxStrips`: counts that
every strip repeats (draws, segments, groups), the fill and stroke segments of the draws the strip
touches, and the areas it makes (canvas, draws, layers, full-resolution and grid blurs, noise,
grain), each cut to the strip's rows plus the guard rows and, inside a blur or noise layer, the
blur's reach, as the windowed renderer cuts them. Fast's coarse-grid layers count whole.

The weights are fitted by `bench/seedwall-cost.mjs` (non-negative least squares over 1,813 measured
strips: every generator's defaults and two presets at 1920x1080, 1200x630 and 1179x2556, in 1, 4
and 16 strips, Fast and Turbo, blur and noise scenes included) and written to
`packages/render/src/svg-cost-model.ts` with a margin covering 95% of the measured strips (3.0 in
both qualities; blur and noise scenes alone have a median ratio of measured to predicted of 1.05).
`bench/seedwall-guard.mjs` lists what the guard admits per generator; `--measure` renders the
planned strips and prints their time: every admitted plan measured under its budget.

What it admits (Workers Free: 10 ms with 0.7 headroom, so 7 ms of Cloudflare CPU per strip, at
2.7 times local):

| Strips allowed | 1200x630 | 1920x1080 |
|---|---|---|
| 16 | 9 of 37 | 5 of 37 |
| 34 (all 32-row bands of 1080p) | 9 of 37 | 9 of 37 |

The rest are over the budget even in the most strips: each strip still pays work that does not
divide, namely reading the SVG and flattening and stroking every path that touches it, the reach
of its blurs (a blur of 64 px reaches 200 rows each way, and mesh-gradient's 238 px reaches the
whole canvas), and Fast's coarse-grid layers, made whole. Milestone 3 (blur speed) and a cheaper
per-strip setup are what move these.

## What it reads

| Area | Supported |
|---|---|
| XML | UTF-8; attributes; the five basic entities and character references; CDATA; comments; processing instructions; DOCTYPE internal entities (also ones holding markup), nesting depth 4; namespaces (SVG elements by namespace, `xlink:href`); element depth 1024 |
| Structure | `svg` (width, height, viewBox, preserveAspectRatio, nested viewports with their clip), `g`, `a`, `defs`, `use` (of shapes, groups, `symbol` and `svg`), `switch` and conditional attributes, `title`/`desc`/`metadata` ignored |
| Shapes | `path` (the full grammar, arcs as cubics of at most 90 degrees), `rect` (rx, ry), `circle`, `ellipse`, `line`, `polyline`, `polygon` |
| Styling | presentation attributes, the `style` attribute, `<style>` sheets (type, `#id`, `.class`, `[attr]`, `[attr=v]`, `:first-child`, `*`, descendant and child combinators, specificity), `inherit`, `!important`; `transform` (all six functions), `transform-origin`; `display`, `visibility` |
| Paint | named colours, hex (3, 4, 6, 8 digits), `rgb()`/`rgba()`, `hsl()`/`hsla()`, `currentColor`, `none`, `url(#id) fallback`; `opacity`, `fill-opacity`, `stroke-opacity`, `fill-rule`, `stroke-width`, `stroke-linecap`, `stroke-linejoin`, `stroke-dasharray`, `stroke-dashoffset` |
| Gradients | `linearGradient`, `radialGradient` (fx, fy), `gradientUnits`, `gradientTransform`, `spreadMethod`, stops (offset, colour, opacity), `href` inheritance with cycle checks |
| Clipping and masks | `clipPath` (both units, `clip-rule`, transforms, nested `clip-path`), `mask` (both units, `maskContentUnits`, luminance) |
| Filters | `feGaussianBlur`; `feTurbulence`; `feColorMatrix` before a blur; the turbulence graph Seedwall's nebula uses; filter units, regions and `primitiveUnits` |
| Patterns | one case: a user-space tile holding a rect filtered by `feTurbulence` (and an optional `feColorMatrix`), which is film grain |

Not supported, each listed in `unsupported`: `text`, `image`, `marker` and the `marker-*` properties, `pattern`
in general, `foreignObject`, filter primitives other than the ones above, filter functions such
as `blur(2)`, filter primitive subregions, `fr` on radial gradients, `context-fill`/`context-stroke`, `paint-order`,
`mix-blend-mode` and `isolation`, `mask-type: alpha`, and `stroke-miterlimit` other than 4.
Approximated, each a note in `warnings` only: `shape-rendering` (always antialiased), anisotropic
or one-axis blur (averaged), and filter and mask regions under rotation (their bounding box).

## How SVG maps onto Pigment

- **Transforms** are flattened: every draw carries its full current transform in
  `DrawOpts.transform`, so groups never need one. Pigment does not allow a group transform together
  with blur or a colour matrix, and this way that never comes up.
- **An element with effects** becomes up to two groups. The outer group carries `opacity` and the
  clip path (as a mask, with a region of the clip box grown by a few pixels, as resvg's layer is);
  the inner one carries the filter and the mask. A shape with only opacity folds it into its draws
  unless it has both fill and stroke.
- **Clip paths and masks** become group masks. The mask ops are built once with a separate
  `SceneBuilder` and spliced into the group's mask closure (`SceneBuilder::raw_ops`). A clip path is
  its children drawn white; a mask is its content, whose luminance times alpha Pigment uses.
- **Filters**: `feGaussianBlur` becomes group blur, with the deviation scaled into device pixels.
  A `feColorMatrix` before it becomes the group's colour matrix. The turbulence graph (two
  `feTurbulence` sources, each layer an `feColorMatrix`, an arithmetic `feComposite` with the
  source graphic, and a blur, merged with `feMerge`) becomes one `NoiseLayers` op whose shape is the
  filtered content. A lone `feTurbulence` is the one-layer case.
- **Film grain**: a `pattern` fill whose tile is a turbulence-filtered rect becomes Pigment's
  `Grain` op over the filled shape.
- **Gradients** are resolved through `href` chains to Pigment linear or radial paints with the
  gradient transform folded in. A gradient that cannot be drawn (no stops, an empty bounding box)
  uses the paint's fallback, as resvg does.

Small resvg behaviours the reader matches on purpose are noted where they are handled in
`convert.rs` (for example: a malformed `gradientTransform` counts as identity, a negative stroke
width draws nothing, `numOctaves` is rounded).

## Fidelity

`examples/suite.rs` renders every test in resvg's suite with pigment-svg plus Pigment (Fast) and
with resvg, and reports pass rates by category against Pigment's bar (PSNR at least 45 dB, at least
95% of pixels within 2, 99.5% within 4, worst pixel at most 16 off):

```sh
git clone --depth 1 https://github.com/linebender/resvg /path/to/resvg
cargo run --release -p pigment-svg --example suite -- /path/to/resvg/crates/resvg/tests/tests out.tsv
```

The oracle is built without resvg's `text` feature, so in files with text neither side draws
the text. The "Trivial passes" column counts those passes, files both reject, and files resvg
draws blank; "Non-trivial pass rate" leaves them out.

Reader limits against hostile input: entity references expand to at most 16 times the input
plus 1 MiB, at most 250,000 element instances are drawn (counting every `use` instance), and
`numOctaves` is clamped to 24.

`tests/fixtures/` holds 40 of resvg's tests (credited in `THIRD_PARTY.md`) that
`tests/fixtures.rs` checks on every run, and `tests/nebula.rs` checks a generated nebula-like scene.
`examples/one.rs` writes both renderings of one file, and `examples/speed.rs` times `convert`
against `usvg::Tree::from_str`.
