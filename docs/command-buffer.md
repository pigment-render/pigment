# Command buffer format (PGM1)

The command buffer is how a `Canvas` scene travels from TypeScript to the Rust renderer. The
TypeScript writer (`PigmentCanvas`) produces it, `cmd::decode` in `crates/pigment-render/src/cmd.rs`
reads it into a `Scene` tree, and the Rust `SceneBuilder` (`crates/pigment-render/src/builder.rs`)
is the reference writer. For the same calls, the TypeScript writer must produce exactly the bytes
the Rust builder produces. `fixtures/scene-all-ops.bin` (written by the
`builder_roundtrip_every_op` test in `crates/pigment-render/tests/cmd.rs`) holds one of every op
and is the byte level reference.

## Primitive types

Everything is little endian. There is no padding and no alignment anywhere.

| Name | Bytes | Meaning |
|---|---|---|
| `u8` | 1 | unsigned byte |
| `u32` | 4 | unsigned 32 bit integer |
| `i32` | 4 | signed 32 bit integer, two's complement |
| `f32` | 4 | IEEE 754 single. Must be finite: NaN, +inf and -inf are rejected everywhere |
| `count` | 4 | a `u32` number of items that follow |
| `flag` | 1 | a `u8` that must be 0 or 1 |
| `opt<T>` | 1 or 1 + T | a `flag`; when it is 1, a `T` follows. When it is 0, nothing follows |
| `colour` | 16 | 4 x `f32`: r, g, b, a, straight (not premultiplied) alpha, each 0..1 |
| `matrix` | 24 | 6 x `f32`: a, b, c, d, e, f in SVG order (`x' = a x + c y + e`, `y' = b x + d y + f`) |
| `colorMatrix` | 80 | 20 x `f32`: an SVG `feColorMatrix type="matrix"`, row major, 4 rows of 5 |
| `region` | 16 | 4 x `f32`: x, y, w, h |
| `colorSpace` | 1 | `u8`: 0 = `srgb`, 1 = `linear` (SVG's default) |

Numbers from JavaScript are written with `DataView.setFloat32(offset, value, true)`, which rounds
to the nearest `f32` exactly as Rust's `as f32` does.

## Layout

```
buffer  = header op* end
header  = "PGM1" (4 bytes: 0x50 0x47 0x4d 0x31)
          u32 width          1..=8192
          u32 height         1..=8192
          f32 view_x         crop origin, scene coordinates
          f32 view_y
end     = u8 0               the last byte of the buffer; nothing may follow it
```

`view_x` and `view_y` give the crop origin: device pixel (0, 0) is scene point (view_x, view_y).
Noise and the coarse blur grids anchor to scene coordinates, so a crop renders the same pixels as
the same window of the full scene.

The `end` byte is a decision beyond the plan's table: without it, a buffer cut at an op boundary
would decode as a valid, shorter scene. With it, every truncation is an error.

## Ops

Each op is a `u8` code followed by its fields, in exactly the order listed.

| Op | Code | Fields |
|---|---|---|
| End | 0 | none (see above) |
| BeginGroup | 1 | `f32 opacity`, `opt<region> region`, `opt<matrix> transform`, `f32 blur` (standard deviation; 0 = none), `opt<colorMatrix> colorMatrix`, `colorSpace`, `flag has_mask` |
| BeginMask | 2 | none |
| EndMask | 3 | none |
| EndGroup | 5 | none |
| Fill | 10 | `shape`, `paint`, `f32 opacity`, `opt<matrix> transform` |
| Stroke | 11 | `shape`, `paint`, `f32 width`, `u8 cap`, `u8 join`, `count` dashes + that many `f32`, `f32 dashOffset`, `f32 opacity`, `opt<matrix> transform` |
| NoiseLayers | 12 | `count` sources + that many `source`; `count` layers + that many `layer`; `region`; `colorSpace`; `f32 opacity`; then the shape body (ops) closed by EndShape |
| Grain | 13 | `source`, `colorMatrix matrix`, `f32 tile_w`, `f32 tile_h`, `colorSpace`, `f32 opacity` |
| EndShape | 14 | none |
| External | 15 | `u32 slot`, `region bounds` |
| BeginTile | 16 | `u32 width`, `u32 height` (1 to 8192), `matrix transform`, `f32 opacity`; then the tile's body (ops) closed by EndTile |
| EndTile | 17 | none |

Codes 4, 6 to 9 and 18 to 255 are unused and rejected.

### Enumerations

| Field | Values |
|---|---|
| `cap` | 0 butt, 1 round, 2 square |
| `join` | 0 miter, 1 round, 2 bevel |
| fill rule | 0 nonzero, 1 evenodd |
| `spread` | 0 pad, 1 reflect, 2 repeat |
| noise type | 0 turbulence, 1 fractalNoise |

Any other value is rejected.

### Shapes

A `u8` kind, then its fields.

| Kind | Fields |
|---|---|
| 1 rect | `f32 x, y, w, h, rx` (the writer writes `rx` as 0 when absent) |
| 2 ellipse | `f32 cx, cy, rx, ry` |
| 3 path | `u8` fill rule, `count` segments, then each segment |

A segment is a `u8` verb and its coordinates, all `f32`:

| Verb | Coordinates |
|---|---|
| 0 move | x, y |
| 1 line | x, y |
| 2 quad | x1, y1, x, y |
| 3 cubic | x1, y1, x2, y2, x, y |
| 4 close | none |

The path is already absolute segments: the TypeScript writer parses an SVG `d` string (or runs a
`PathBuilder` callback) and converts relative commands, arcs, H and V into these verbs. The fill
rule is written for every path, strokes included; strokes ignore it. A path with no segments is
valid (it draws nothing).

### Paints

A `u8` kind, then its fields.

| Kind | Fields |
|---|---|
| 1 solid | `colour` |
| 2 linear | `f32 x1, y1, x2, y2`, then the gradient tail |
| 3 radial | `f32 cx, cy, r, fx, fy`, then the gradient tail |

Gradient tail: `u8 spread`, `opt<matrix> transform`, `count` stops, then per stop `f32 offset`
and `colour` (20 bytes per stop).

What the writer resolves before writing:

- Colours: `#rgb` and `#rrggbb` become `channel / 255` per channel, alpha 1.
- A solid paint's `opacity` is multiplied into the colour's alpha. A stop's `opacity` is
  multiplied into that stop's alpha.
- Radial `fx` and `fy` default to `cx` and `cy`.
- `spread` defaults to pad.
- `units: "box"` is resolved into the gradient transform, so all gradient coordinates are user
  space. With box units the writer computes the shape's bounding box `(bx, by, bw, bh)` and writes
  `transform = B * T` with `B = [bw, 0, 0, bh, bx, by]` and `T` the paint's own transform (identity
  if none): a gradient point goes through `T` first, then the box mapping, as SVG's
  `gradientTransform` does with `objectBoundingBox`. User units write the paint's transform as is
  (or no transform).

### Noise sources and layers

A `source` is 18 bytes:

| Field | Type |
|---|---|
| type | `u8` (0 turbulence, 1 fractalNoise) |
| fx, fy | `f32`, `f32` (a single `baseFrequency` is written twice) |
| octaves | `u32` |
| seed | `i32` (the writer truncates toward zero, as usvg does with `seed.trunc() as i32`; `i32::MIN` is read as -2, which Skia's seed rule maps to the same lattice seed, 3) |
| stitch | `flag` |

A `layer` is 92 bytes: `u32 source` (index into this op's sources), `colorMatrix matrix`,
`f32 opacity` (default 1), `f32 blur` (default 0). The `matrix` in `NoiseLayer` and in `grain` is
always 20 numbers.

Grain's tile size is written as `f32 tile_w`, `f32 tile_h`.

### Externals

`slot` numbers the externals in call order: 0, 1, 2, and so on, counted in byte order across the
whole buffer (externals inside groups, masks and noise shape bodies included). The decoder rejects
any other numbering with `slot`. The host supplies one rasterised image per slot, in that order. `bounds` are integer device pixels (pixels of the output image,
after the crop), stored as `f32`.

### Groups

A group's `transform` applies to its children only; its `region` and mask body are in the
parent's user space (at the top level, the canvas's). `region` is the layer's box: it clips the
children, and with blur or a colour matrix it is the filter region. The mask is a luminance mask
(luminance x alpha, as `canvas.ts` documents). A blur of 0 or less is none. The decoder accepts a
transform together with blur or a colour matrix (the format can express it), but the renderer
rejects such a scene before drawing with `Error::Invalid`. The full rendering rules are in
`crates/pigment-render/src/render.rs`.

### Defaults the writer fills in

Absent optional numbers are written as these values (not as absent): opacity 1, blur 0, dash
offset 0, rect `rx` 0, cap butt, join miter, fill rule nonzero, colorSpace linear, stitch 0. A
stroke with no `dash` writes a dash count of 0.

## Nesting

Three ops open a container and their closers end it:

```
group      = BeginGroup(has_mask = 0) op* EndGroup
           | BeginGroup(has_mask = 1) BeginMask op* EndMask op* EndGroup
noiseLayer = NoiseLayers op* EndShape
```

When `has_mask` is 1, the very next byte must be BeginMask. The mask body comes first, then the
group's children. BeginMask anywhere else, and EndMask, EndGroup or EndShape that does not close
the innermost open container, is an error. Every op may appear in every body.

Depth is the number of containers open at once (a group body, a mask body and a noise shape body
each count as one; a group's mask and children are at the same depth). The cap is 256
(`cmd::MAX_DEPTH`): opening a 257th container is an error.

## The decoded `Scene`

`decode` returns a tree, not a flat list, so the renderer walks children recursively:

```rust
pub struct Scene { pub width: u32, pub height: u32, pub view_x: f32, pub view_y: f32, pub ops: Vec<Op> }

pub enum Op {
    Fill { shape: Shape, paint: Paint, opts: DrawOpts },
    Stroke { shape: Shape, paint: Paint, style: StrokeStyle, opts: DrawOpts },
    Group { opts: GroupOpts, mask: Option<Vec<Op>>, children: Vec<Op> },
    NoiseLayers { opts: NoiseLayersOpts, shape: Vec<Op> },
    Grain(GrainOpts),
    Tile { opts: TileOpts, children: Vec<Op> },
    External { slot: u32, bounds: Region },
}
```

`ops`, `children`, `mask` and `shape` are in paint order. `mask` is `Some` exactly when
`has_mask` was 1, possibly an empty list. The types are shared with `SceneBuilder`, which takes the
same structs, so a test can build a scene and compare the decoded tree to a literal.

## Validation

`decode` never panics, never recurses (nesting uses an explicit stack) and uses memory linear in the
input length: every count is checked against the bytes left before anything is allocated, a count
reserves at most 4096 elements up front (`cmd::MAX_PREALLOC`; longer lists grow as their bytes are
read), and the largest ratio of decoded to encoded size is a path segment (a 1 byte `close`
becomes a 28 byte `Segment`). Every error is a `DecodeError { offset, reason }`. `offset`
is the byte where the bad field starts, or where a missing byte should have been, and is never
past the buffer length.

| Reason | When |
|---|---|
| `magic` | the buffer does not start with `PGM1` (offset 0) |
| `size` | width or height is 0 or over 8192 (offset of that field) |
| `truncated` | the buffer ends inside a field, or before the `end` byte |
| `non-finite` | any `f32` is NaN, +inf or -inf |
| `count` | a count times the smallest item size (dash 4, segment 1, stop 20, source 18, layer 92) is more than the bytes left; checked before anything is allocated |
| `opcode` | an unknown op code |
| `enum` | an enum, shape kind, paint kind, verb or flag byte out of range |
| `unbalanced` | a closer with no matching opener, BeginMask outside a masked group's first position, or `end` with a container still open |
| `mask` | `has_mask` is 1 and the next byte is not BeginMask |
| `depth` | a container would open past depth 256 |
| `source` | a noise layer's source index is not below the op's source count |
| `slot` | an External slot is not the next in call order (0 for the first External, then 1, 2, ...); offset of the slot field |
| `bounds` | an External bound is fractional or negative (offset of that field), or `x + w > width` (offset of `w`), or `y + h > height` (offset of `h`) |
| `trailing` | bytes after the `end` byte |

Decoding checks the format only. Values that are well formed but out of range or degenerate pass
through to the renderer, which handles them:

- Colour channels, opacities and gradient stop offsets are clamped to 0..1 when rendering. Stop
  offsets are also made non-decreasing (each is at least the one before it), as in SVG.
- Degenerate geometry draws nothing: a rect with `w` or `h` at most 0, an ellipse with `rx` or
  `ry` at most 0, a path with no segments or no area, a stroke `width` at most 0, an opacity of 0,
  a gradient with no stops, and a singular shape or gradient transform. A negative rect `rx`
  counts as 0.
- A dash list that is odd repeats once (SVG); one with a negative entry or a zero total strokes
  solid.
- A linear gradient with `x1, y1` equal to `x2, y2`, or a radial gradient with `r` at most 0,
  paints its last stop's colour (SVG).
- A noise source (in `noise_layers` or `grain`) with more than 255 octaves (`cmd::MAX_OCTAVES`,
  Skia's limit), or `noise_layers` nested more than 16 deep in each other's shape bodies
  (`cmd::MAX_NOISE_DEPTH`, counted through groups and masks), makes `render` return
  `Error::Invalid` before drawing anything.
- A tile's body is drawn once, on a `width` x `height` canvas of its own, and repeated over the
  whole output canvas; `transform` takes tile pixels to user space. It is sampled as resvg samples a
  pattern: the nearest pixel when it lands unscaled and unrotated, bicubically otherwise. A tile over
  16,777,216 pixels (`cmd::MAX_TILE_PIXELS`) makes `render` return `Error::Invalid`, and an external
  inside a tile `Error::External`. pigment-svg writes this op for `pattern`; the JS canvas has no
  call for it.
- Other degenerate values (zero blur, a transform together with blur) are the renderer's to
  handle: it draws nothing or returns its own error.

### Far paths

Pigment's fill copies tiny-skia's, which rounds a path's device-space box out to whole pixels in
32-bit integers. Far enough out that arithmetic overflows: tiny-skia then aborts on some paths and
draws wrong coverage on others (resvg, which uses it, does the same). Telling the two apart would
take tiny-skia's own scan conversion, so Pigment draws nothing for every fill where the overflow
changes what tiny-skia does. This is a deliberate deviation from tiny-skia and resvg. It needs a
device coordinate past about ±5e8 pixels; nothing nearer is affected.

The exact condition, for a fill, for a stroke wider than a pixel (drawn as a filled outline;
hairlines are not affected), and for the two things tiny-skia draws as an anti-aliased fill of a
rect: a group layer composited onto its parent, and grain whose tile does not land on whole
pixels (the rect is the layer's box, or the canvas, in the target's pixels). Take the path's box in device pixels (after its transform), rounded
out to whole pixels, each edge held to ±2,147,483,520. A pixmap wider or taller than 8191 pixels
is checked one 8191-pixel tile at a time, as tiny-skia draws it, with the box moved onto the
tile; if any tile fails, the whole fill draws nothing. A box that misses the tile passes.

- Rows: tiny-skia numbers four sample rows per pixel, so a box top or bottom at 2^29 pixels
  (536,870,912) or more from row 0 overflows and wraps. The fill draws nothing when the first or
  last sample row tiny-skia walks after the wrap differs from the one it would walk without it.
  Both are clamped to the tile, unless the box lies wholly inside it. A wrapped row that comes out
  negative passes, since tiny-skia then stops before drawing.
- Columns: a box wider than 2,147,483,647 pixels is cut to that width from its left edge. The fill
  draws nothing when the cut box ends left of both the tile's right edge and the box's true right
  edge.

### Paints tiny-skia cannot make

A linear gradient whose two ends are distinct but closer than tiny-skia's `DEGENERATE_THRESHOLD`
(1/32768 of a unit, after the paint's transform), with `spread` Reflect or Repeat, paints the
average colour of its stops. (Ends exactly equal are SVG's zero-length vector: the last stop's
colour, as a solid paint.) tiny-skia 0.12 computes that average in f32 and aborts if rounding
puts any channel outside 0..1 (an unwrap in `average_gradient_color`); resvg does the same. Pigment
draws nothing for such a fill or stroke. The average is a weighted mean of colours already in
0..1, so only float rounding can push it out; no such stop list has been found by the fuzz tests.

## Worked example

A 2 x 2 canvas filled with an opaque red rect:

```rust
let mut b = SceneBuilder::new(2, 2);
b.fill(
    Shape::Rect { x: 0.0, y: 0.0, w: 2.0, h: 2.0, rx: 0.0 },
    Paint::Solid([1.0, 0.0, 0.0, 1.0]),
    DrawOpts::default(),
);
let bytes = b.finish();
```

66 bytes:

```
50 47 4d 31                      "PGM1"
02 00 00 00  02 00 00 00         width 2, height 2
00 00 00 00  00 00 00 00         view_x 0, view_y 0
0a                               Fill
01                               rect
00 00 00 00  00 00 00 00         x 0, y 0
00 00 00 40  00 00 00 40         w 2, h 2
00 00 00 00                      rx 0
01                               solid
00 00 80 3f  00 00 00 00         r 1, g 0
00 00 00 00  00 00 80 3f         b 0, a 1
00 00 80 3f                      opacity 1
00                               no transform
00                               end
```

The `doc_example_bytes` test pins these bytes.
