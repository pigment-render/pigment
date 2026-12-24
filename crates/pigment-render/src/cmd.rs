//! The command buffer: the scene types shared by [`decode`] and [`crate::builder::SceneBuilder`],
//! and the decoder. The byte layout is specified in `docs/command-buffer.md`; keep the two in step.
//!
//! [`decode`] never panics and its memory is linear in the input length: every count is checked
//! against the bytes left before anything is allocated, a count reserves at most
//! [`MAX_PREALLOC`] elements up front (lists longer than that grow as their bytes are read), and
//! nesting is tracked on an explicit stack capped at [`MAX_DEPTH`], so hostile input cannot
//! exhaust the native or WASM stack. The largest ratio of decoded to encoded size is a path
//! segment: a 1 byte `close` decodes to a 28 byte [`Segment`].

use std::fmt;

/// The four magic bytes every buffer starts with.
pub const MAGIC: [u8; 4] = *b"PGM1";
/// Largest width or height accepted, in pixels.
pub const MAX_SIZE: u32 = 8192;
/// Most containers (group body, mask body, noise shape body, tile body) open at once.
pub const MAX_DEPTH: usize = 256;
/// Most octaves a noise source may ask for; the renderer refuses a scene with more
/// (`Error::Invalid`). Skia's limit: past it Chrome draws no noise.
pub const MAX_OCTAVES: u32 = 255;
/// Most noise layers nested in each other's shape bodies; the renderer refuses a scene with more
/// (`Error::Invalid`). Each level takes about 20 KB of WASM's 1 MiB stack in Fast.
pub const MAX_NOISE_DEPTH: usize = 16;

/// Op codes. `END` closes the buffer and must be its last byte.
pub mod op {
    pub const END: u8 = 0;
    pub const BEGIN_GROUP: u8 = 1;
    pub const BEGIN_MASK: u8 = 2;
    pub const END_MASK: u8 = 3;
    pub const END_GROUP: u8 = 5;
    pub const FILL: u8 = 10;
    pub const STROKE: u8 = 11;
    pub const NOISE_LAYERS: u8 = 12;
    pub const GRAIN: u8 = 13;
    pub const END_SHAPE: u8 = 14;
    pub const EXTERNAL: u8 = 15;
    pub const BEGIN_TILE: u8 = 16;
    pub const END_TILE: u8 = 17;
}

/// 2D affine transform `[a, b, c, d, e, f]` in SVG order: `x' = a x + c y + e`, `y' = b x + d y + f`.
pub type Matrix = [f32; 6];
/// A 5 x 4 colour matrix in SVG `feColorMatrix type="matrix"` order (row major, 20 values).
pub type ColorMatrix = [f32; 20];
/// Straight-alpha RGBA, each channel 0..1.
pub type Color = [f32; 4];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Region {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// SVG `color-interpolation-filters`. SVG's default, and ours, is `Linear`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorSpace {
    Srgb = 0,
    #[default]
    Linear = 1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FillRule {
    #[default]
    NonZero = 0,
    EvenOdd = 1,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Segment {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    QuadTo(f32, f32, f32, f32),
    CubicTo(f32, f32, f32, f32, f32, f32),
    Close,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rx: f32,
    },
    Ellipse {
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
    },
    Path {
        fill_rule: FillRule,
        segments: Vec<Segment>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Spread {
    #[default]
    Pad = 0,
    Reflect = 1,
    Repeat = 2,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stop {
    pub offset: f32,
    /// Stop opacity is already folded into alpha.
    pub color: Color,
}

/// Coordinates are in user space: the writer has already resolved `units: "box"` into `transform`.
#[derive(Debug, Clone, PartialEq)]
pub enum Paint {
    /// Paint opacity is already folded into alpha.
    Solid(Color),
    Linear {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        spread: Spread,
        transform: Option<Matrix>,
        stops: Vec<Stop>,
    },
    Radial {
        cx: f32,
        cy: f32,
        r: f32,
        fx: f32,
        fy: f32,
        spread: Spread,
        transform: Option<Matrix>,
        stops: Vec<Stop>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineCap {
    #[default]
    Butt = 0,
    Round = 1,
    Square = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineJoin {
    #[default]
    Miter = 0,
    Round = 1,
    Bevel = 2,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct StrokeStyle {
    pub width: f32,
    pub dash: Vec<f32>,
    pub dash_offset: f32,
    pub cap: LineCap,
    pub join: LineJoin,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawOpts {
    pub opacity: f32,
    pub transform: Option<Matrix>,
}

impl Default for DrawOpts {
    fn default() -> Self {
        DrawOpts {
            opacity: 1.0,
            transform: None,
        }
    }
}

/// A group's options. The mask is not here: the builder takes it as a closure and the decoded
/// [`Op::Group`] carries it as a subtree.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroupOpts {
    pub opacity: f32,
    pub region: Option<Region>,
    pub transform: Option<Matrix>,
    /// Gaussian standard deviation; 0 means no blur.
    pub blur: f32,
    pub color_matrix: Option<ColorMatrix>,
    pub color_space: ColorSpace,
}

impl Default for GroupOpts {
    fn default() -> Self {
        GroupOpts {
            opacity: 1.0,
            region: None,
            transform: None,
            blur: 0.0,
            color_matrix: None,
            color_space: ColorSpace::Linear,
        }
    }
}

/// SVG `feTurbulence type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoiseKind {
    Turbulence = 0,
    FractalNoise = 1,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoiseSource {
    pub kind: NoiseKind,
    /// `[fx, fy]`; a single `baseFrequency` is written as the same value twice.
    pub base_frequency: [f32; 2],
    pub octaves: u32,
    pub seed: i32,
    pub stitch: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoiseLayer {
    /// Index into [`NoiseLayersOpts::sources`]; the decoder checks it is in range.
    pub source: u32,
    pub matrix: ColorMatrix,
    pub opacity: f32,
    pub blur: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NoiseLayersOpts {
    pub sources: Vec<NoiseSource>,
    pub layers: Vec<NoiseLayer>,
    pub region: Region,
    pub color_space: ColorSpace,
    pub opacity: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GrainOpts {
    pub source: NoiseSource,
    pub matrix: ColorMatrix,
    pub tile_w: f32,
    pub tile_h: f32,
    pub color_space: ColorSpace,
    pub opacity: f32,
}

/// Largest area of a tile ([`TileOpts`]), in pixels; the renderer refuses a scene with a larger one
/// (`Error::Invalid`).
pub const MAX_TILE_PIXELS: u32 = 1 << 24;

/// A picture drawn once and repeated over the whole canvas: SVG's `pattern` paint, as resvg does
/// it. `width` x `height` pixels, drawn by the tile's body with its origin at the tile's corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileOpts {
    pub width: u32,
    pub height: u32,
    /// Tile pixels to user space.
    pub transform: Matrix,
    pub opacity: f32,
}

impl TileOpts {
    /// The tile resvg makes for a pattern whose tile is `rect` (`x`, `y`, `w`, `h` in pattern
    /// space), `pattern` its `patternTransform` and `shape` the painted shape's transform to the
    /// device, with the scale its content is drawn at; `None` when resvg paints nothing (a tile
    /// under half a pixel) or the tile has a side over [`MAX_SIZE`]. In resvg's f32 steps: whether
    /// the tile lands unscaled, so is sampled at its nearest pixel, turns on their rounding.
    pub fn for_pattern(
        shape: &Matrix,
        pattern: &Matrix,
        [x, y, w, h]: [f32; 4],
    ) -> Option<(TileOpts, [f32; 2])> {
        let (shape, pattern) = (
            crate::draw::transform(shape),
            crate::draw::transform(pattern),
        );
        let (sx, sy) = shape.pre_concat(pattern).get_scale();
        let (tw, th) = ((w * sx).round(), (h * sy).round());
        let side = 1.0..=MAX_SIZE as f32;
        if !(side.contains(&tw) && side.contains(&th)) {
            return None;
        }
        let t = pattern
            .pre_concat(crate::geom::Transform::from_translate(x, y))
            .pre_scale(1.0 / sx, 1.0 / sy)
            .post_concat(shape);
        let opts = TileOpts {
            width: tw as u32,
            height: th as u32,
            transform: [t.sx, t.ky, t.kx, t.sy, t.tx, t.ty],
            opacity: 1.0,
        };
        opts.transform
            .iter()
            .all(|v| v.is_finite())
            .then_some((opts, [sx, sy]))
    }
}

/// One node of the scene tree, in paint order.
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Fill {
        shape: Shape,
        paint: Paint,
        opts: DrawOpts,
    },
    Stroke {
        shape: Shape,
        paint: Paint,
        style: StrokeStyle,
        opts: DrawOpts,
    },
    /// `mask` is `Some` exactly when the buffer's `has_mask` was 1 (it may be an empty list).
    Group {
        opts: GroupOpts,
        mask: Option<Vec<Op>>,
        children: Vec<Op>,
    },
    /// `shape` is the body drawn for shape alpha.
    NoiseLayers {
        opts: NoiseLayersOpts,
        shape: Vec<Op>,
    },
    Grain(GrainOpts),
    /// `children` draw the tile. Externals are not allowed in it.
    Tile {
        opts: TileOpts,
        children: Vec<Op>,
    },
    /// `bounds` are integral, non-negative device pixels inside the canvas (checked on decode).
    External {
        slot: u32,
        bounds: Region,
    },
}

/// A decoded buffer: the header plus the top level ops.
#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    pub width: u32,
    pub height: u32,
    /// Crop origin in scene coordinates: device pixel (0, 0) is scene point (view_x, view_y).
    pub view_x: f32,
    pub view_y: f32,
    pub ops: Vec<Op>,
}

/// Why and where decoding stopped. `offset` is the byte where the bad field (or the missing
/// byte) starts and is never past the buffer length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeError {
    pub offset: usize,
    pub reason: &'static str,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "bad command buffer at byte {}: {}",
            self.offset, self.reason
        )
    }
}

impl std::error::Error for DecodeError {}

/// Decode a command buffer into a [`Scene`].
pub fn decode(bytes: &[u8]) -> Result<Scene, DecodeError> {
    let mut r = Reader { b: bytes, p: 0 };
    if bytes.get(..4) != Some(&MAGIC[..]) {
        return Err(DecodeError {
            offset: 0,
            reason: "magic",
        });
    }
    r.p = 4;
    let width = r.size()?;
    let height = r.size()?;
    let view_x = r.f32()?;
    let view_y = r.f32()?;

    // Open containers, innermost last. The root frame is the scene's top level.
    let mut stack: Vec<Frame> = vec![Frame {
        open: Open::Root,
        ops: Vec::new(),
    }];
    // External slots must run 0, 1, 2, ... in byte order.
    let mut next_slot: u64 = 0;
    loop {
        let at = r.p;
        let code = r.u8()?;
        let node = match code {
            op::END => {
                if stack.len() != 1 {
                    return Err(DecodeError {
                        offset: at,
                        reason: "unbalanced",
                    });
                }
                if r.p != bytes.len() {
                    return Err(DecodeError {
                        offset: r.p,
                        reason: "trailing",
                    });
                }
                let ops = stack.pop().map(|f| f.ops).unwrap_or_default();
                return Ok(Scene {
                    width,
                    height,
                    view_x,
                    view_y,
                    ops,
                });
            }
            op::BEGIN_GROUP => {
                check_depth(&stack, at)?;
                let opts = r.group_opts()?;
                let has_mask = r.flag()?;
                if has_mask {
                    let mask_at = r.p;
                    if r.u8()? != op::BEGIN_MASK {
                        return Err(DecodeError {
                            offset: mask_at,
                            reason: "mask",
                        });
                    }
                    stack.push(Frame {
                        open: Open::Mask(opts),
                        ops: Vec::new(),
                    });
                } else {
                    stack.push(Frame {
                        open: Open::Body(opts, None),
                        ops: Vec::new(),
                    });
                }
                continue;
            }
            op::NOISE_LAYERS => {
                check_depth(&stack, at)?;
                let opts = r.noise_layers_opts()?;
                stack.push(Frame {
                    open: Open::Shape(opts),
                    ops: Vec::new(),
                });
                continue;
            }
            op::BEGIN_TILE => {
                check_depth(&stack, at)?;
                let opts = TileOpts {
                    width: r.size()?,
                    height: r.size()?,
                    transform: r.matrix()?,
                    opacity: r.f32()?,
                };
                stack.push(Frame {
                    open: Open::Tile(opts),
                    ops: Vec::new(),
                });
                continue;
            }
            op::END_TILE => match stack.pop() {
                Some(Frame {
                    open: Open::Tile(opts),
                    ops,
                }) => Op::Tile {
                    opts,
                    children: ops,
                },
                _ => {
                    return Err(DecodeError {
                        offset: at,
                        reason: "unbalanced",
                    });
                }
            },
            op::END_MASK => match stack.pop() {
                Some(Frame {
                    open: Open::Mask(opts),
                    ops,
                }) => {
                    stack.push(Frame {
                        open: Open::Body(opts, Some(ops)),
                        ops: Vec::new(),
                    });
                    continue;
                }
                _ => {
                    return Err(DecodeError {
                        offset: at,
                        reason: "unbalanced",
                    });
                }
            },
            op::END_GROUP => match stack.pop() {
                Some(Frame {
                    open: Open::Body(opts, mask),
                    ops,
                }) => Op::Group {
                    opts,
                    mask,
                    children: ops,
                },
                _ => {
                    return Err(DecodeError {
                        offset: at,
                        reason: "unbalanced",
                    });
                }
            },
            op::END_SHAPE => match stack.pop() {
                Some(Frame {
                    open: Open::Shape(opts),
                    ops,
                }) => Op::NoiseLayers { opts, shape: ops },
                _ => {
                    return Err(DecodeError {
                        offset: at,
                        reason: "unbalanced",
                    });
                }
            },
            op::BEGIN_MASK => {
                return Err(DecodeError {
                    offset: at,
                    reason: "unbalanced",
                });
            }
            op::FILL => {
                let shape = r.shape()?;
                let paint = r.paint()?;
                let opacity = r.f32()?;
                let transform = r.opt_matrix()?;
                Op::Fill {
                    shape,
                    paint,
                    opts: DrawOpts { opacity, transform },
                }
            }
            op::STROKE => {
                let shape = r.shape()?;
                let paint = r.paint()?;
                let width = r.f32()?;
                let cap = match r.enum_u8(2)? {
                    0 => LineCap::Butt,
                    1 => LineCap::Round,
                    _ => LineCap::Square,
                };
                let join = match r.enum_u8(2)? {
                    0 => LineJoin::Miter,
                    1 => LineJoin::Round,
                    _ => LineJoin::Bevel,
                };
                let n = r.count(4)?;
                let mut dash = Vec::with_capacity(n.min(MAX_PREALLOC));
                for _ in 0..n {
                    dash.push(r.f32()?);
                }
                let dash_offset = r.f32()?;
                let opacity = r.f32()?;
                let transform = r.opt_matrix()?;
                Op::Stroke {
                    shape,
                    paint,
                    style: StrokeStyle {
                        width,
                        dash,
                        dash_offset,
                        cap,
                        join,
                    },
                    opts: DrawOpts { opacity, transform },
                }
            }
            op::GRAIN => {
                let source = r.noise_source()?;
                let matrix = r.color_matrix()?;
                let tile_w = r.f32()?;
                let tile_h = r.f32()?;
                let color_space = r.color_space()?;
                let opacity = r.f32()?;
                Op::Grain(GrainOpts {
                    source,
                    matrix,
                    tile_w,
                    tile_h,
                    color_space,
                    opacity,
                })
            }
            op::EXTERNAL => {
                let slot_at = r.p;
                let slot = r.u32()?;
                if u64::from(slot) != next_slot {
                    return Err(DecodeError {
                        offset: slot_at,
                        reason: "slot",
                    });
                }
                next_slot += 1;
                let bounds = r.external_bounds(width, height)?;
                Op::External { slot, bounds }
            }
            _ => {
                return Err(DecodeError {
                    offset: at,
                    reason: "opcode",
                });
            }
        };
        // `stack` always holds the root here: only END pops it, and END returns.
        match stack.last_mut() {
            Some(top) => top.ops.push(node),
            None => {
                return Err(DecodeError {
                    offset: at,
                    reason: "unbalanced",
                });
            }
        }
    }
}

enum Open {
    Root,
    /// A group's mask body; the group body follows it.
    Mask(GroupOpts),
    /// A group's body, with its mask if it had one.
    Body(GroupOpts, Option<Vec<Op>>),
    /// A noise layers shape body.
    Shape(NoiseLayersOpts),
    /// A tile's body.
    Tile(TileOpts),
}

struct Frame {
    open: Open,
    ops: Vec<Op>,
}

fn check_depth(stack: &[Frame], at: usize) -> Result<(), DecodeError> {
    // The root frame is not a container.
    if stack.len() > MAX_DEPTH {
        return Err(DecodeError {
            offset: at,
            reason: "depth",
        });
    }
    Ok(())
}

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let end = self.p.checked_add(N).filter(|&e| e <= self.b.len());
        match end.and_then(|e| self.b.get(self.p..e)) {
            Some(s) => {
                let mut out = [0u8; N];
                out.copy_from_slice(s);
                self.p += N;
                Ok(out)
            }
            None => Err(DecodeError {
                offset: self.p,
                reason: "truncated",
            }),
        }
    }

    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take::<1>()?[0])
    }

    fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_le_bytes(self.take()?))
    }

    fn i32(&mut self) -> Result<i32, DecodeError> {
        Ok(i32::from_le_bytes(self.take()?))
    }

    /// A finite f32.
    fn f32(&mut self) -> Result<f32, DecodeError> {
        let at = self.p;
        let v = f32::from_le_bytes(self.take()?);
        if v.is_finite() {
            Ok(v)
        } else {
            Err(DecodeError {
                offset: at,
                reason: "non-finite",
            })
        }
    }

    /// A `u8` that must be at most `max`.
    fn enum_u8(&mut self, max: u8) -> Result<u8, DecodeError> {
        let at = self.p;
        let v = self.u8()?;
        if v <= max {
            Ok(v)
        } else {
            Err(DecodeError {
                offset: at,
                reason: "enum",
            })
        }
    }

    fn flag(&mut self) -> Result<bool, DecodeError> {
        Ok(self.enum_u8(1)? == 1)
    }

    /// A `u32` count of items at least `min_size` bytes each, checked against the bytes left.
    fn count(&mut self, min_size: usize) -> Result<usize, DecodeError> {
        let at = self.p;
        let n = self.u32()? as usize;
        let left = self.b.len() - self.p;
        match n.checked_mul(min_size) {
            Some(need) if need <= left => Ok(n),
            _ => Err(DecodeError {
                offset: at,
                reason: "count",
            }),
        }
    }

    fn size(&mut self) -> Result<u32, DecodeError> {
        let at = self.p;
        let v = self.u32()?;
        if (1..=MAX_SIZE).contains(&v) {
            Ok(v)
        } else {
            Err(DecodeError {
                offset: at,
                reason: "size",
            })
        }
    }

    fn region(&mut self) -> Result<Region, DecodeError> {
        Ok(Region {
            x: self.f32()?,
            y: self.f32()?,
            w: self.f32()?,
            h: self.f32()?,
        })
    }

    fn matrix(&mut self) -> Result<Matrix, DecodeError> {
        let mut m = [0.0; 6];
        for v in &mut m {
            *v = self.f32()?;
        }
        Ok(m)
    }

    fn opt_matrix(&mut self) -> Result<Option<Matrix>, DecodeError> {
        if self.flag()? {
            Ok(Some(self.matrix()?))
        } else {
            Ok(None)
        }
    }

    fn color_matrix(&mut self) -> Result<ColorMatrix, DecodeError> {
        let mut m = [0.0; 20];
        for v in &mut m {
            *v = self.f32()?;
        }
        Ok(m)
    }

    fn color(&mut self) -> Result<Color, DecodeError> {
        Ok([self.f32()?, self.f32()?, self.f32()?, self.f32()?])
    }

    fn color_space(&mut self) -> Result<ColorSpace, DecodeError> {
        Ok(if self.flag()? {
            ColorSpace::Linear
        } else {
            ColorSpace::Srgb
        })
    }

    fn shape(&mut self) -> Result<Shape, DecodeError> {
        let at = self.p;
        match self.u8()? {
            1 => Ok(Shape::Rect {
                x: self.f32()?,
                y: self.f32()?,
                w: self.f32()?,
                h: self.f32()?,
                rx: self.f32()?,
            }),
            2 => Ok(Shape::Ellipse {
                cx: self.f32()?,
                cy: self.f32()?,
                rx: self.f32()?,
                ry: self.f32()?,
            }),
            3 => {
                let fill_rule = if self.flag()? {
                    FillRule::EvenOdd
                } else {
                    FillRule::NonZero
                };
                let n = self.count(1)?;
                let mut segments = Vec::with_capacity(n.min(MAX_PREALLOC));
                for _ in 0..n {
                    let at = self.p;
                    segments.push(match self.u8()? {
                        0 => Segment::MoveTo(self.f32()?, self.f32()?),
                        1 => Segment::LineTo(self.f32()?, self.f32()?),
                        2 => Segment::QuadTo(self.f32()?, self.f32()?, self.f32()?, self.f32()?),
                        3 => Segment::CubicTo(
                            self.f32()?,
                            self.f32()?,
                            self.f32()?,
                            self.f32()?,
                            self.f32()?,
                            self.f32()?,
                        ),
                        4 => Segment::Close,
                        _ => {
                            return Err(DecodeError {
                                offset: at,
                                reason: "enum",
                            });
                        }
                    });
                }
                Ok(Shape::Path {
                    fill_rule,
                    segments,
                })
            }
            _ => Err(DecodeError {
                offset: at,
                reason: "enum",
            }),
        }
    }

    /// Spread, optional transform and stops, shared by both gradients.
    fn gradient_tail(&mut self) -> Result<(Spread, Option<Matrix>, Vec<Stop>), DecodeError> {
        let spread = match self.enum_u8(2)? {
            0 => Spread::Pad,
            1 => Spread::Reflect,
            _ => Spread::Repeat,
        };
        let transform = self.opt_matrix()?;
        let n = self.count(20)?;
        let mut stops = Vec::with_capacity(n.min(MAX_PREALLOC));
        for _ in 0..n {
            stops.push(Stop {
                offset: self.f32()?,
                color: self.color()?,
            });
        }
        Ok((spread, transform, stops))
    }

    fn paint(&mut self) -> Result<Paint, DecodeError> {
        let at = self.p;
        match self.u8()? {
            1 => Ok(Paint::Solid(self.color()?)),
            2 => {
                let (x1, y1, x2, y2) = (self.f32()?, self.f32()?, self.f32()?, self.f32()?);
                let (spread, transform, stops) = self.gradient_tail()?;
                Ok(Paint::Linear {
                    x1,
                    y1,
                    x2,
                    y2,
                    spread,
                    transform,
                    stops,
                })
            }
            3 => {
                let (cx, cy, r) = (self.f32()?, self.f32()?, self.f32()?);
                let (fx, fy) = (self.f32()?, self.f32()?);
                let (spread, transform, stops) = self.gradient_tail()?;
                Ok(Paint::Radial {
                    cx,
                    cy,
                    r,
                    fx,
                    fy,
                    spread,
                    transform,
                    stops,
                })
            }
            _ => Err(DecodeError {
                offset: at,
                reason: "enum",
            }),
        }
    }

    fn group_opts(&mut self) -> Result<GroupOpts, DecodeError> {
        let opacity = self.f32()?;
        let region = if self.flag()? {
            Some(self.region()?)
        } else {
            None
        };
        let transform = self.opt_matrix()?;
        let blur = self.f32()?;
        let color_matrix = if self.flag()? {
            Some(self.color_matrix()?)
        } else {
            None
        };
        let color_space = self.color_space()?;
        Ok(GroupOpts {
            opacity,
            region,
            transform,
            blur,
            color_matrix,
            color_space,
        })
    }

    fn noise_source(&mut self) -> Result<NoiseSource, DecodeError> {
        let kind = if self.flag()? {
            NoiseKind::FractalNoise
        } else {
            NoiseKind::Turbulence
        };
        let base_frequency = [self.f32()?, self.f32()?];
        let octaves = self.u32()?;
        // The noise lattice negates a non-positive seed, which overflows for `i32::MIN` (resvg
        // panics on it). Skia's order, `-(seed % (RAND_M - 1)) + 1`, and the spec's `long`
        // arithmetic make it lattice seed 3, as they do -2: it decodes as -2.
        let seed = match self.i32()? {
            i32::MIN => -2,
            s => s,
        };
        let stitch = self.flag()?;
        Ok(NoiseSource {
            kind,
            base_frequency,
            octaves,
            seed,
            stitch,
        })
    }

    fn noise_layers_opts(&mut self) -> Result<NoiseLayersOpts, DecodeError> {
        let n = self.count(SOURCE_SIZE)?;
        let mut sources = Vec::with_capacity(n.min(MAX_PREALLOC));
        for _ in 0..n {
            sources.push(self.noise_source()?);
        }
        let n = self.count(LAYER_SIZE)?;
        let mut layers = Vec::with_capacity(n.min(MAX_PREALLOC));
        for _ in 0..n {
            let at = self.p;
            let source = self.u32()?;
            if source as usize >= sources.len() {
                return Err(DecodeError {
                    offset: at,
                    reason: "source",
                });
            }
            let matrix = self.color_matrix()?;
            let opacity = self.f32()?;
            let blur = self.f32()?;
            layers.push(NoiseLayer {
                source,
                matrix,
                opacity,
                blur,
            });
        }
        let region = self.region()?;
        let color_space = self.color_space()?;
        let opacity = self.f32()?;
        Ok(NoiseLayersOpts {
            sources,
            layers,
            region,
            color_space,
            opacity,
        })
    }

    /// Ruling R1: integral, non-negative device pixels inside the canvas.
    fn external_bounds(&mut self, width: u32, height: u32) -> Result<Region, DecodeError> {
        let mut v = [0f32; 4];
        let mut at = [0usize; 4];
        for i in 0..4 {
            at[i] = self.p;
            v[i] = self.f32()?;
            if v[i] < 0.0 || v[i].fract() != 0.0 {
                return Err(DecodeError {
                    offset: at[i],
                    reason: "bounds",
                });
            }
        }
        let [x, y, w, h] = v;
        if f64::from(x) + f64::from(w) > f64::from(width) {
            return Err(DecodeError {
                offset: at[2],
                reason: "bounds",
            });
        }
        if f64::from(y) + f64::from(h) > f64::from(height) {
            return Err(DecodeError {
                offset: at[3],
                reason: "bounds",
            });
        }
        Ok(Region { x, y, w, h })
    }
}

/// Most elements reserved up front from a count. Longer lists grow as their bytes are read, so a
/// count can never reserve memory that the bytes behind it do not pay for.
pub const MAX_PREALLOC: usize = 4096;
/// Bytes in an encoded [`NoiseSource`].
const SOURCE_SIZE: usize = 18;
/// Bytes in an encoded [`NoiseLayer`].
const LAYER_SIZE: usize = 92;
