//! [`SceneBuilder`]: writes a command buffer, one method per `Canvas` method of
//! `packages/render/src/canvas.ts`. It is the reference writer: the TypeScript writer must produce
//! the same bytes for the same calls (`fixtures/scene-all-ops.bin`).
//!
//! The builder does no validation; [`crate::cmd::decode`] does. Its inputs are already resolved
//! the way the TypeScript writer resolves them: colours are straight-alpha `[f32; 4]` with any
//! paint or stop opacity folded in, paths are segments, gradient coordinates are in user space.

use crate::cmd::{
    ColorMatrix, ColorSpace, DrawOpts, GrainOpts, GroupOpts, MAGIC, Matrix, NoiseLayersOpts,
    NoiseSource, Paint, Region, Segment, Shape, Spread, Stop, StrokeStyle, TileOpts, op,
};

pub struct SceneBuilder {
    buf: Vec<u8>,
    width: u32,
    height: u32,
    next_slot: u32,
}

impl SceneBuilder {
    /// A builder for a `width` x `height` canvas whose origin is scene point (0, 0).
    pub fn new(width: u32, height: u32) -> Self {
        Self::with_view(width, height, 0.0, 0.0)
    }

    /// A builder for a crop window: device pixel (0, 0) is scene point (`view_x`, `view_y`).
    pub fn with_view(width: u32, height: u32, view_x: f32, view_y: f32) -> Self {
        let mut b = SceneBuilder {
            buf: Vec::with_capacity(256),
            width,
            height,
            next_slot: 0,
        };
        b.buf.extend_from_slice(&MAGIC);
        b.u32(width);
        b.u32(height);
        b.f32(view_x);
        b.f32(view_y);
        b
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn fill(&mut self, shape: Shape, paint: Paint, opts: DrawOpts) {
        self.u8(op::FILL);
        self.shape(&shape);
        self.paint(&paint);
        self.f32(opts.opacity);
        self.opt_matrix(opts.transform.as_ref());
    }

    pub fn stroke(&mut self, shape: Shape, paint: Paint, style: StrokeStyle, opts: DrawOpts) {
        self.u8(op::STROKE);
        self.shape(&shape);
        self.paint(&paint);
        self.f32(style.width);
        self.u8(style.cap as u8);
        self.u8(style.join as u8);
        self.count(style.dash.len());
        for &d in &style.dash {
            self.f32(d);
        }
        self.f32(style.dash_offset);
        self.f32(opts.opacity);
        self.opt_matrix(opts.transform.as_ref());
    }

    /// Children drawn by `body` into a layer; `mask`, when given, draws the mask content.
    pub fn group(
        &mut self,
        opts: GroupOpts,
        mask: Option<&dyn Fn(&mut SceneBuilder)>,
        body: impl FnOnce(&mut SceneBuilder),
    ) {
        self.u8(op::BEGIN_GROUP);
        self.f32(opts.opacity);
        match opts.region {
            Some(r) => {
                self.u8(1);
                self.region(r);
            }
            None => self.u8(0),
        }
        self.opt_matrix(opts.transform.as_ref());
        self.f32(opts.blur);
        match &opts.color_matrix {
            Some(m) => {
                self.u8(1);
                self.color_matrix(m);
            }
            None => self.u8(0),
        }
        self.color_space(opts.color_space);
        self.u8(mask.is_some() as u8);
        if let Some(mask) = mask {
            self.u8(op::BEGIN_MASK);
            mask(self);
            self.u8(op::END_MASK);
        }
        body(self);
        self.u8(op::END_GROUP);
    }

    /// Noise layers whose shape alpha comes from the ops `shape` draws.
    pub fn noise_layers(&mut self, opts: NoiseLayersOpts, shape: impl FnOnce(&mut SceneBuilder)) {
        self.u8(op::NOISE_LAYERS);
        self.count(opts.sources.len());
        for s in &opts.sources {
            self.noise_source(s);
        }
        self.count(opts.layers.len());
        for l in &opts.layers {
            self.u32(l.source);
            self.color_matrix(&l.matrix);
            self.f32(l.opacity);
            self.f32(l.blur);
        }
        self.region(opts.region);
        self.color_space(opts.color_space);
        self.f32(opts.opacity);
        shape(self);
        self.u8(op::END_SHAPE);
    }

    pub fn grain(&mut self, opts: GrainOpts) {
        self.u8(op::GRAIN);
        self.noise_source(&opts.source);
        self.color_matrix(&opts.matrix);
        self.f32(opts.tile_w);
        self.f32(opts.tile_h);
        self.color_space(opts.color_space);
        self.f32(opts.opacity);
    }

    /// A tile drawn by `body` and repeated over the canvas. While `body` runs, the builder's size
    /// is the tile's.
    pub fn tile(&mut self, opts: TileOpts, body: impl FnOnce(&mut SceneBuilder)) {
        self.u8(op::BEGIN_TILE);
        self.u32(opts.width);
        self.u32(opts.height);
        for v in opts.transform {
            self.f32(v);
        }
        self.f32(opts.opacity);
        let size = (self.width, self.height);
        (self.width, self.height) = (opts.width, opts.height);
        body(self);
        (self.width, self.height) = size;
        self.u8(op::END_TILE);
    }

    /// Host drawn content inside `bounds` (integral device pixels). Returns its slot: externals
    /// are numbered 0, 1, 2, ... in call order, and the renderer takes them in that order.
    pub fn external(&mut self, bounds: Region) -> u32 {
        let slot = self.next_slot;
        self.next_slot += 1;
        self.u8(op::EXTERNAL);
        self.u32(slot);
        self.region(bounds);
        slot
    }

    /// Append the ops of another builder's finished buffer (its header and `End` byte dropped).
    /// For writers that build a body separately (`crate::scenes`); the spliced ops must not
    /// contain externals, whose slots would not be renumbered.
    #[doc(hidden)]
    pub fn raw_ops(&mut self, finished: &[u8]) {
        const HEADER: usize = 20;
        if finished.len() > HEADER {
            self.buf
                .extend_from_slice(&finished[HEADER..finished.len() - 1]);
        }
    }

    /// Close the buffer (writes `End`) and return its bytes.
    pub fn finish(mut self) -> Vec<u8> {
        self.u8(op::END);
        self.buf
    }

    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn count(&mut self, n: usize) {
        self.u32(u32::try_from(n).expect("count fits in u32"));
    }

    fn f32(&mut self, v: f32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn region(&mut self, r: Region) {
        for v in [r.x, r.y, r.w, r.h] {
            self.f32(v);
        }
    }

    fn opt_matrix(&mut self, m: Option<&Matrix>) {
        match m {
            Some(m) => {
                self.u8(1);
                for &v in m {
                    self.f32(v);
                }
            }
            None => self.u8(0),
        }
    }

    fn color_matrix(&mut self, m: &ColorMatrix) {
        for &v in m {
            self.f32(v);
        }
    }

    fn color_space(&mut self, c: ColorSpace) {
        self.u8(c as u8);
    }

    fn color(&mut self, c: &[f32; 4]) {
        for &v in c {
            self.f32(v);
        }
    }

    fn noise_source(&mut self, s: &NoiseSource) {
        self.u8(s.kind as u8);
        self.f32(s.base_frequency[0]);
        self.f32(s.base_frequency[1]);
        self.u32(s.octaves);
        self.buf.extend_from_slice(&s.seed.to_le_bytes());
        self.u8(s.stitch as u8);
    }

    fn shape(&mut self, s: &Shape) {
        match s {
            Shape::Rect { x, y, w, h, rx } => {
                self.u8(1);
                for v in [*x, *y, *w, *h, *rx] {
                    self.f32(v);
                }
            }
            Shape::Ellipse { cx, cy, rx, ry } => {
                self.u8(2);
                for v in [*cx, *cy, *rx, *ry] {
                    self.f32(v);
                }
            }
            Shape::Path {
                fill_rule,
                segments,
            } => {
                self.u8(3);
                self.u8(*fill_rule as u8);
                self.count(segments.len());
                for seg in segments {
                    match *seg {
                        Segment::MoveTo(x, y) => {
                            self.u8(0);
                            self.f32(x);
                            self.f32(y);
                        }
                        Segment::LineTo(x, y) => {
                            self.u8(1);
                            self.f32(x);
                            self.f32(y);
                        }
                        Segment::QuadTo(x1, y1, x, y) => {
                            self.u8(2);
                            for v in [x1, y1, x, y] {
                                self.f32(v);
                            }
                        }
                        Segment::CubicTo(x1, y1, x2, y2, x, y) => {
                            self.u8(3);
                            for v in [x1, y1, x2, y2, x, y] {
                                self.f32(v);
                            }
                        }
                        Segment::Close => self.u8(4),
                    }
                }
            }
        }
    }

    fn gradient_tail(&mut self, spread: Spread, transform: Option<&Matrix>, stops: &[Stop]) {
        self.u8(spread as u8);
        self.opt_matrix(transform);
        self.count(stops.len());
        for s in stops {
            self.f32(s.offset);
            self.color(&s.color);
        }
    }

    fn paint(&mut self, p: &Paint) {
        match p {
            Paint::Solid(c) => {
                self.u8(1);
                self.color(c);
            }
            Paint::Linear {
                x1,
                y1,
                x2,
                y2,
                spread,
                transform,
                stops,
            } => {
                self.u8(2);
                for v in [*x1, *y1, *x2, *y2] {
                    self.f32(v);
                }
                self.gradient_tail(*spread, transform.as_ref(), stops);
            }
            Paint::Radial {
                cx,
                cy,
                r,
                fx,
                fy,
                spread,
                transform,
                stops,
            } => {
                self.u8(3);
                for v in [*cx, *cy, *r, *fx, *fy] {
                    self.f32(v);
                }
                self.gradient_tail(*spread, transform.as_ref(), stops);
            }
        }
    }
}
