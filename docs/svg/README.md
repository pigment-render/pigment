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

## The CPU guard

`planSvg(api, svg, { budgetMs = 10 })` predicts a render's CPU time from its commands
(`pigment_render::cost::features`: counts and bounding-box areas, no rasterising) and picks the
fewest strips whose costliest one fits the budget on Cloudflare, or rejects with code "budget".
The model is fitted by `bench/seedwall-cost.mjs` on Seedwall's generators (defaults and two
presets at 1920x1080, 1200x630 and 1179x2556; 1, 4 and 16 strips) and written to
`packages/render/src/svg-cost-model.ts`. Two limits, measured:

- Blur and noise do not follow the features (the same blur features cost 13 ms in nebula and
  110 ms in spirograph), so the model is fitted without them and a scene with any of them is
  rejected as not predictable.
- Strips divide the work only in Fast's and Turbo's coarse frame (a blur of 12 px or more). Any
  other scene is drawn whole and cut, so each strip costs about what the whole render does.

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
