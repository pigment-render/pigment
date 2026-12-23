# pigment-svg: Pigment's own SVG reader

`crates/pigment-svg` reads SVG text and writes a Pigment command buffer, which
`pigment_render::render` draws. It is a proof of concept for the zero-dependency plan: its own XML
tokenizer, its own CSS, value and path parsers, and no rendering of its own. It ships in the svg
WASM build (`pigment-wasm` feature `svg`, `@pigment/render/svg`: `renderSvg(svgText)`), not in the
default or nebula builds.

```rust
let c = pigment_svg::convert(&svg_text)?;          // Result<Converted, pigment_svg::Error>
// With text: pass the fonts (see Text, below).
let c = pigment_svg::convert_with_fonts(&svg_text, &faces)?;
let png = pigment_render::render(&c.commands, Quality::Fast, &[])?;
for w in &c.unsupported { eprintln!("not drawn: {w}"); }  // lost content, each once
```

Malformed XML, a root that is not `svg`, and a size of 0 or over 8192 px are errors. Anything else
converts. What the reader does not support is skipped and listed in `Converted::unsupported`, the
lossy list (`strict: true` in `@pigment/render/svg` rejects on it, code "unsupported", so a host
can fall back). `Converted::warnings` holds those and also notes that lose nothing a browser
would draw: invalid values skipped as the spec skips them, unknown elements, missing `use`
targets and reference cycles, an anisotropic blur averaged. It does
not panic, on any resvg test, any truncation of a document (`tests/robust.rs`), or the mutation
fuzzer's documents (`tests/fuzz.rs`: the fixtures and a Seedwall-like document, mutated byte by
byte and by structure, each converted and rendered in Fast, Exact and Turbo and as a strip;
`PIGMENT_FUZZ_ITERS` and `PIGMENT_FUZZ_SEED` set the run, CI runs 50,000 mutants on two seeds).

From JS every rejection is a `PigmentSvgError` with a `code`: "invalid", "unsupported" (strict),
"budget" (`planSvg`, below) or "internal" (a bug; a WASM trap is caught and the instance renewed).

## Text

Latin text is laid out with fonts the caller passes in; none are built into any WASM build.
`crates/pigment-font` reads them (TrueType outlines, `.ttf`; no CFF, no collections), maps
characters to glyphs, shapes with the font's own GSUB and GPOS (ligatures, contextual alternates,
kerning, mark positioning) and draws glyph outlines. It has no dependencies, and is checked
against ttf-parser and rustybuzz (`crates/pigment-font/tests/oracle.rs`: outlines, advances,
character maps and metrics of every glyph of Seedwall's 12 faces equal ttf-parser's; shaping
equals rustybuzz's on Seedwall's text and on 40,000 random strings over the 10 Latin faces).

```ts
import { loadSvg, registerFont, registerFontWith, renderSvgWith } from "@pigment/render/svg";
const api = await loadSvg({ module });
registerFontWith(api, interBytes);                 // { family: "Inter", style: "normal", weight: 400 }
renderSvgWith(api, svg, { strict: true });         // text drawn with the fonts added
```

`registerFont` adds a font for the instance's life (the glue adds it again to an instance renewed
after a stopped call); add each once per isolate. Text becomes paths in the command buffer, so
strips (`renderSvgCommandsStrip`) need no fonts.

The layout follows usvg 0.41, the version in resvg-js 2.6 that Seedwall's server ran:

- `text`, and `tspan` and `a` inside it; `x`, `y`, `dx`, `dy` and `rotate` lists per character;
  a chunk at each absolute position, `text-anchor` per chunk; `xml:space` and usvg's trimming of
  spaces across text nodes; `letter-spacing` and `word-spacing`; `kerning` and `font-kerning`;
- each chunk shaped whole with each span's font, each span keeping its own glyphs;
- fonts matched as CSS matches them: `font-family` lists (names compared ignoring case; generic
  families are resvg's defaults: serif Times New Roman, sans-serif Arial, monospace Courier New,
  cursive Comic Sans MS, fantasy Impact), then stretch, `font-style` and `font-weight`; text with no
  `font-family` asks for Times New Roman, as usvg's default does;
- a character the matched font lacks comes from the first font added that has it and is not
  unlike the matched one in all of style, weight and stretch (usvg's fallback);
- fill and stroke per span with any paint, fill rule nonzero, `opacity` and effects on the `text`
  element; the default font size is 12 (usvg's), so `em` lengths match resvg.

Not drawn, each listed in `unsupported` (so `strict` rejects with code "unsupported" and a host
falls back): text whose family matches no font added, characters no font added has, Devanagari,
right-to-left and other complex scripts (milestone 6 brings Devanagari with the same
`registerFont`), `textPath`, `tref`, `text-decoration`, `baseline-shift`, `dominant-baseline` and
`alignment-baseline` other than the alphabetic baseline, vertical `writing-mode`, `direction: rtl`,
`font-variant`, the `font` shorthand and `textLength`. Decomposed accents (a letter then a combining
mark) are not recomposed as HarfBuzz does: they are positioned by the font's marks.

Every Seedwall generator with Latin text meets the bar with text (`seedwall-golden.json`), and
`packages/render/test/svg-text.test.ts` holds 20 cases (anchors, spacing, whitespace, position
lists, rotation, tspan paint, CSS, gradients, fallback, `em` and `%`) to resvg-js with Seedwall's
fonts.

**Size.** The shaper and the layout add about 20 KB gzip to the svg build, which is why its budget
went from 320,000 to 340,000 bytes (`scripts/check-wasm-size.sh`); pigment-svg is built at
opt-level `z` to fit (the renderer, at full speed, is most of the build; built for size it ran
about 1.5x slower). The cost is in the read: reading an SVG takes up to 0.5 ms more on the
generators the guard admits. The font crate stays at full speed (at `z` it read terminal 3x slower).

The budget is now 345,000: the faster film grain and general patterns add about 2 KB each.

**Speed.** Reading terminal (61 lines of JetBrains Mono) takes about 0.7 ms natively, 1.7 ms in
WASM. Each lookup keeps the set of glyphs a match can start at (built once per face, on its first
shaping), so the shaper skips the font's other lookups at each glyph: JetBrains Mono's 139
contextual lookups made terminal's read 6 ms before. The first text read in a fresh instance also
compiles the shaper (V8 compiles WASM lazily): warm it with one small text read at startup.

### Fonts as assets

Seedwall's fonts (`public/fonts`, OFL 1.1, unmodified, with their LICENSE.md):

| Face | Raw | gzip -9 | brotli 11 |
|---|---|---|---|
| InstrumentSerif Regular / Italic | 70,012 / 71,592 | 35,590 / 35,981 | 30,100 / 30,787 |
| Inter Regular / Italic | 66,912 / 67,940 | 31,761 / 33,466 | 26,590 / 28,392 |
| JetBrainsMono Regular / Italic | 57,800 / 59,084 | 27,926 / 29,602 | 24,473 / 25,876 |
| Lora Regular / Italic | 47,652 / 48,992 | 27,427 / 29,695 | 23,375 / 25,028 |
| SchibstedGrotesk Regular / Italic | 56,056 / 57,240 | 30,780 / 32,426 | 26,620 / 28,283 |
| The 10 Latin faces | 603,280 | 314,654 | 269,524 |
| TiroDevanagariHindi Regular / Italic (milestone 6) | 423,224 / 425,636 | 192,366 / 199,573 | 160,137 / 167,386 |

Adding the 10 Latin faces to an instance takes 1 to 3 ms in Node (the bytes are copied in and
their headers read; outlines and shaping tables are read when used). The instance holds them
(about 0.6 MB) and the glue keeps a copy to re-add after a renew (another 0.6 MB).

How a Cloudflare Worker can serve them, one load per isolate:

1. **Bundled as Data modules (recommended).** A wrangler rule (`{ type: "Data", globs:
   ["**/*.ttf"] }`) makes `import inter from "./fonts/Inter-Regular.ttf"` an `ArrayBuffer`. The
   Worker adds the fonts and warms the shaper in its global scope (`initSync` on the svg module,
   `registerFontWith` for each face, one small text read), which runs under the startup limit,
   not a request's CPU. The 10 Latin faces add 603 KB to the Worker (Cloudflare's Worker size limit
   is 64 MiB uncompressed, docs/plans/stage-2.md); Devanagari later adds 849 KB more.
2. **As static assets.** Seedwall's Worker already serves `public/` through its `ASSETS` binding,
   so `env.ASSETS.fetch(new URL("/fonts/Inter-Regular.ttf", request.url))` returns them without a
   subrequest. Global scope cannot fetch, so the first request that needs text fetches and adds
   them (kept in a module-level promise for the isolate's life) and pays the warm-up: a first text
   read in a fresh instance took 7 to 20 ms locally. Such a request should not also render; plan
   strips after it.

The OFL allows bundling the fonts unmodified with their license. Subsetting further would make a
Modified Version, which may not use the reserved font names.

## Strips

`renderSvgStrip` (and `render_rows` under it) renders only the rows a strip asks for, in every
quality: the canvas is the strip's rows plus 16 guard rows each side, and every layer, noise
region and grain pass is cut to the rows its parent needs plus the effect's reach (`3 sigma` of
its blur) and the guard. A layer blurred on Fast's and Turbo's coarse grid is blurred on every
cell, but its children are drawn only into the cell rows within the blur's reach and two cells
more (`fast::strip_cells`), and the full-resolution layer and its exact edge strips only on the
strip's rows.

A strip draws only the geometry that reaches its rows: a fill's or a hairline's contours whose
points lie wholly off its rows are not built (`draw::path_near`), a wider stroke's contours whose
outline cannot reach them are not stroked (`stroke::cut_contours`, by the box test the whole-path
cull used), and the edge builder and the hairline stroker skip each piece wholly above or below
them. Each is exact: such geometry adds no winding and paints no pixel on the strip's rows. What
every strip still repeats is reading the command buffer and testing every contour.

Geometry crossing a strip's edge is clipped and walked as in the whole frame (the rasterizer and
the hairline stroker take the whole frame's box, `raster::Uncut`, and blit only the strip's rows),
so curves and thin strokes do not change shape at the cut. What remains is `f32` rounding:
geometry is moved to the strip's rows, so a coordinate can round one way in the strip and the
other in the whole frame. Measured on all 37 Seedwall generators at 1920x1080 in 16 strips and at
1200x630 in 8: 35 match the whole render byte for byte or within 1 level, event-horizon within 8
on 101 pixels and padmanabha within 5 on 17 at 1080p and within 8 on 8 at 1200x630 (dash ends,
sub-pixel strokes). `tests/strips.rs`
holds every quality to 12 levels on at most 1% of the bytes (the Seedwall nebula's oled-quote reaches 9 at 4K in Turbo). Whole renders do not change (the byte
pins hold). With the grid layers cut to a strip's rows (milestone 3), every generator is still
within that tolerance at 1200x630 in 16 strips; the most moved are cutting-mat in Turbo (6 levels
on 1,269 pixels) and sudarshan (2 levels on 284).

## Blurs

Exact blurs (and Fast's and Turbo's where the grid does not apply) run resvg's passes with the
same bits, but several rows at once: the box blur's row pass runs eight rows interleaved, and the
IIR blur's (sigma under 2) row pass runs as a column pass on the plane turned on its side, each
row's steps in the same order as alone. The nebula's share-card strip, two small IIR blurs, falls
from about 50 to 20 ms in WASM.

Turbo blurs linearRGB groups of more than one colour on the coarse grid too, where Fast blurs
them at full resolution (resvg rounds each of its passes to 8 bits in linearRGB, which a float
grid blur does not copy). Against resvg, every generator keeps its bar at 1080p; at 1200x630
cutting-mat loses its no-text bar (its near-black mat moves a level or two over 14% of its
pixels; it has text, and does not meet the bar with it), and aurora, which did not meet it,
moves further from it. The costliest of 16 Turbo strips at 1200x630, native:

| Generator | Before | After |
|---|---|---|
| nebula | 51.9 ms | 13.9 ms |
| jyotirlinga | 40.0 ms | 13.6 ms |
| cutting-mat | 34.0 ms | 6.4 ms |
| mesh-gradient | 31.0 ms | 5.5 ms |
| aurora | 22.4 ms | 11.3 ms |
| frutiger-aero | 21.2 ms | 6.4 ms |
| spirograph | 10.0 ms | 4.5 ms |

They are still over the 2.6 ms a strip has locally. What dominated their strips next was grain
and noise (`feTurbulence`, made faster since: see Film grain below), and jyotirlinga's and aurora's
remaining full-resolution blurs.

## Film grain

Seedwall's grain (`grainFilter`: fractalNoise at 0.85, 2 octaves, stitched, then a colour matrix
reading only the noise's red, on a full-frame rect) is a noise layer with no blur, which every
quality makes as resvg does, at full resolution. It costs less now, with the same bytes:

- **The turbulence by row and column.** A pixel's lattice indices, fractions and smoothsteps
  along x depend only on its column and along y only on its row, so they are made once per
  column and row (`ExactTurbulence::axis`) with the same f64 steps, and each pixel reads them
  (`ExactTurbulence::grid`). Up to 16 octaves; more take the per-pixel path.
- **Only the channels a matrix reads**, and alpha, which the premultiplied round trip reads. A
  channel no matrix reads comes out 0: it is multiplied by a zero, which gives the same signed zero
  for every level.
- **The colour matrix and the shape's opacity as one table.** A matrix reading at most one colour
  channel makes each pixel from that channel and alpha alone; where the shape is opaque, the matrix
  and the `arithmetic` composite with it are one function of those two bytes, remembered as each
  pair is first met (`layer::Memo`).
- **Turbo takes Exact's merge** for noise layers with no blur at full resolution (resvg's own
  8-bit merge), not Fast's float planes. Fast keeps its merge and its bytes.

Fast and Exact are byte-identical before and after on every Seedwall generator at both sizes;
Turbo changes only where Fast's merge differed from Exact's (none of the 37). A grain-only frame
at 1080p in WASM: 141 ms before, 67 in Fast and 47 in Turbo now; the costliest of 16 strips 12.4
ms before, 5.8 and 4.7. Per generator (WASM, fastest of 3, from commands):

| Generator | Turbo 1080p, 1 strip | Turbo 1080p, worst of 16 | Fast 1080p, worst of 16 | Turbo 1200x630, worst of 16 |
|---|---|---|---|---|
| landscape | 146.6 to 53.6 ms | 12.4 to 5.2 ms | 12.4 to 6.3 ms | 5.1 to 2.4 ms |
| kintsugi | 150.8 to 51.6 ms | 12.9 to 5.1 ms | 12.6 to 6.1 ms | 5.2 to 2.4 ms |
| marble | 163.3 to 59.9 ms | 14.6 to 6.2 ms | 15.1 to 7.3 ms | 6.4 to 3.4 ms |
| trinetra | 173.3 to 79.8 ms | 20.2 to 13.1 ms | 20.9 to 14.2 ms | 10.1 to 7.4 ms |
| impasto | 247.0 to 135.1 ms | 22.6 to 14.9 ms | 22.7 to 15.7 ms | 13.1 to 10.1 ms |
| cutting-mat | 178.3 to 85.8 ms | 16.5 to 9.4 ms | 54.6 to 48.2 ms | 7.5 to 4.4 ms |
| mesh-gradient | 168.1 to 75.5 ms | 15.3 to 7.4 ms | 108.2 to 70.6 ms | 7.2 to 3.3 ms |
| aurora | 172.7 to 75.5 ms | 16.3 to 8.5 ms | 58.1 to 46.9 ms | 14.3 to 10.7 ms |

The guard's Turbo weight on noise fell from 33.3 to 12.4 ms per megapixel. Grain no longer holds
marble or trinetra (their read of the SVG does: the same prediction at 16 and 34 strips); the
others are held by their other work (impasto's stars, aurora's blurs, the rest of landscape and
kintsugi).

## The CPU guard

`planSvg(api, svg, { budgetMs = 10, maxStrips = 16, margin })` reads the SVG once into commands,
predicts each strip's CPU time from them, and picks the fewest strips whose costliest one fits the
budget on Cloudflare, or rejects with code "budget". It returns the commands with the plan: each
strip renders from them (`renderSvgCommandsStrip`, the same bytes as `renderSvgStrip`), so no
strip reads the SVG again, and the parent's read is predicted too (`predictedReadMs`; a read over
the budget rejects). One WASM call (`svg` mode 6) reads the document and returns the commands and
every strip's features for every split up to `maxStrips` (`pigment_render::cost::strip_features`):
counts every strip repeats (draws, segments, groups), the fill, stroke and hairline segments the
strip draws (a fill's and a hairline's segments that meet its rows, a wider stroke's contours that
reach them), and the areas it makes (canvas, draws, layers, full-resolution and grid blurs, noise,
grain), each cut to the strip's rows plus the guard rows and, inside a blur or noise layer, the
blur's reach, as the windowed renderer cuts them. Fast's coarse-grid layers count whole.

The weights are fitted by `bench/seedwall-cost.mjs` on 1,813 measured strips (every generator's
defaults and two presets at 1920x1080, 1200x630 and 1179x2556, in 1, 4 and 16 strips, Fast and
Turbo, rendered from commands, each the fastest of 3 runs: `STAT=min`, which load on the machine
cannot inflate) and written to `packages/render/src/svg-cost-model.ts`. The features depend on the
quality (Turbo blurs on the grid what Fast does not). The fit is an expectile regression
(non-negative, leaning over the measured times at 0.9): its margin, the 95th percentile of
measured over predicted, is 2.13 in Turbo and 1.73 in Fast (fitted with Seedwall's fonts registered, so
text is drawn and priced). Held out by generator (fitted without
it, with the others' margin), 10% of a generator's strips run over the prediction; most by under
1.5 times, Turbo's grid blurs (jyotirlinga, nebula, frutiger-aero, aurora) by up to 3.5, halftone by
up to 1.8. The read is fitted apart, on the KB of SVG and of commands and the number of draws (margin
2.31; the reader is built for size, so its time follows the elements as much as the bytes). The script also writes each generator's own
margin (the 95th percentile of its measured over predicted, times 1.25) to
`bench/out/seedwall-margins.json`, for a host that serves known generators to pass as `margin`.
`bench/seedwall-guard.mjs` lists what the guard admits per generator (`--per-generator` with those
margins); `--measure` renders the planned strips and reads the SVG and prints their time: every
admitted plan measured under its budget (the costliest strip 6.4 ms of 7).

What it admits (Workers Free: 10 ms with 0.7 headroom, so 7 ms of Cloudflare CPU per strip, at
2.7 times local):

| Margin | Strips allowed | Turbo 1200x630 | Turbo 1080p | Fast 1200x630 | Fast 1080p |
|---|---|---|---|---|---|
| the model's | 16 | 9 of 37 | 3 of 37 | 10 of 37 | 9 of 37 |
| the model's | 34 (all 32-row bands of 1080p) | 9 of 37 | 8 of 37 | 11 of 37 | 9 of 37 |
| each generator's own | 16 | 12 of 37 | 10 of 37 | 13 of 37 | 10 of 37 |
| each generator's own | 34 | 13 of 37 | 11 of 37 | 13 of 37 | 11 of 37 |

That is one fewer everywhere than before general patterns: pixel-dither was admitted while its
pattern was skipped. Drawn, it meets the bar, but its tiles are about 40,000 draws, whose read
takes 20 to 36 ms in WASM, so the guard rejects it. The model is not refitted for it: it
predicts pixel-dither's strips at about three times their time or more, and a refit loosened
every generator's margin.

The rest are over the budget even in the most strips. Measured from commands in WASM, flow-field,
seed-head, dhruva and sudarshan fit (1.1 to 2.1 ms local at 1200x630 in 16 strips) but the margin
puts them at 8 to 13 ms. For the others the work that does not divide is the reach of the
largest blurs, the noise that remains (grain costs two to three times less since the grain PR), and
stroking long paths.

Text costs the guard some admissions it had when text was skipped (before, the same table read 11,
8, 12 and 11): terminal's read is 1.6 ms locally with its 61 lines shaped and outlined, which the
model puts at 8.1 ms on Cloudflare, over the 7 the parent has; git-graph's and ascent's strips at
1080p now carry their labels. Caching glyph outlines per face and glyph, and shaping a repeated run
once, would cut terminal's read (shaping is about a quarter of it, outlines a seventh).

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
| Patterns | `pattern` fills and strokes: `patternUnits`, `patternContentUnits`, `viewBox` and `preserveAspectRatio`, `patternTransform`, `overflow`, `href` inheritance, patterns inside patterns (see Patterns); film grain (a tile holding a turbulence-filtered rect) as Pigment's `Grain` op |
| Text | Latin `text`, `tspan` and `a` with the fonts passed in (see Text) |

Not supported, each listed in `unsupported`: text without a font passed in (and what Text, above,
lists), `image`, `marker` and the `marker-*` properties, a pattern of over 20,000 tiles for
one shape, `foreignObject`, filter primitives other than the ones above, filter functions such
as `blur(2)`, filter primitive subregions, `fr` on radial gradients, `context-fill`/`context-stroke`, `paint-order`,
`mix-blend-mode` and `isolation`, `mask-type: alpha`, and `stroke-miterlimit` other than 4.
Approximated, each a note in `warnings` only: `shape-rendering` (always antialiased), anisotropic
or one-axis blur (averaged), and mask regions under rotation (their bounding box). A filter region
under rotation or skew is its device bounding box, as in resvg 0.41, which filters in device space
too: an isotropic blur in a rotated group matches resvg byte for byte in Exact
(`svg-filter-transform.test.ts`).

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
- **Patterns** (any other): Pigment has no image paint, so the tile's content is drawn again at
  every tile position the painted shape reaches on the canvas, as geometry, inside a group masked by
  the shape (fill or stroke). The tile's period is resvg's: resvg renders the tile into a pixmap of
  `round(width x sx)` by `round(height x sy)` pixels (sx and sy: tiny-skia's scale of the shape's
  transform times `patternTransform`) and repeats it, so the period in pattern space is
  `round(width x sx) / sx`, and the content is clipped to it (each tile gets a clip only when its
  content reaches past the tile). A tile under half a pixel paints nothing, as in resvg. Over 20,000
  tiles for one shape is listed as unsupported. Where the tile's device transform is a translation,
  resvg samples its pixmap at nearest and the two agree exactly (pixel-dither: 65 to 68 dB). Under
  rotation or a non-integer offset resvg samples bicubically, which softens every tile edge (a
  rotated checker: 42 dB); and where content crosses the tile's border at an angle, tiny-skia
  anti-aliases the few rows its pixmap clips differently. `svg-pattern.test.ts` holds 14 cases
  to resvg-js.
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

The oracle is built without resvg's `text` feature and the suite passes pigment-svg no fonts,
so in files with text neither side draws the text (text is checked in `svg-text.test.ts`). The "Trivial passes" column counts those passes, files both reject, and files resvg
draws blank; "Non-trivial pass rate" leaves them out.

Reader limits against hostile input: entity references expand to at most 16 times the input
plus 1 MiB, at most 250,000 element instances are drawn (counting every `use` instance), and
`numOctaves` is clamped to 24.

`tests/fixtures/` holds 40 of resvg's tests (credited in `THIRD_PARTY.md`) that
`tests/fixtures.rs` checks on every run, and `tests/nebula.rs` checks a generated nebula-like scene.
`examples/one.rs` writes both renderings of one file, and `examples/speed.rs` times `convert`
against `usvg::Tree::from_str`.
