//! Pigment's own anti-aliased fill: tiny-skia 0.12's, copied so it draws the same bytes, for
//! the cases tiny-skia fills on its simple route. Round 7 started it for the nebula's star dots
//! (1,777 of them, about 2 µs each in tiny-skia, mostly setup: a path, its transformed copy, an
//! edge list, alpha runs and two compiled raster pipelines per fill) and its glows; round 12
//! added large solid ellipses; round 15 (track S1) generalised it from ellipses to any
//! device-space path ([`fill_path`]): lines, quads and cubics in any number of contours, under
//! the non-zero or even-odd rule, which `crate::draw` routes every fill and stroke outline to
//! (rects, rounded rects, paths, large ellipses).
//!
//! The steps are tiny-skia's: the outline (usvg's cubics for an ellipse, `crate::arc`; a
//! tiny-skia `Path` otherwise), in device space, turned into fixed-point edges as
//! `BasicEdgeBuilder` does (each contour closed, curves chopped at their y extrema, vertical
//! lines combined, quads and cubics flattened by forward differencing in `QuadraticEdge` and
//! `CubicEdge`), sorted stably by top and x, walked by `walk_edges` on 4 sub-scanlines per pixel
//! row (x in quarter pixels, rounded as `fdot16::round_to_i32`; a span where the winding count,
//! masked for even-odd, leaves zero), accumulated per pixel as `SuperBlitter` and `AlphaRuns` do
//! (partial ends in sixteenths of 256, full pixels 64 per sub-scanline and 63 on the last, with
//! their overflow catch), and blended with the lowp pipeline's integer arithmetic
//! (`div255(v) = (v + 255) >> 8`): source-over for a translucent colour or a gradient, source (a
//! lerp by coverage) for an opaque colour, a plain store at full coverage. A gradient's colour is
//! the lowp pipeline's, pixel by pixel ([`Radial`]). An exact circle (x extents from
//! `sqrt(r^2 - dy^2)`) reads differently on many edge pixels, since tiny-skia flattens small
//! cubics into a few lines: see the tests.
//!
//! Faster with the same bytes: pixels covered on all four sub-scanlines of a row are blended in
//! bulk without accumulating them ([`SuperBlitter::flush`]), four at a time for a gradient; a
//! rect over the whole pixmap is blended straight ([`fill_cover`], [`fill_cover_solid`]); and
//! the per-fill setup is a few reused buffers ([`Scratch`]) instead of pipelines.
//!
//! Since round 16 (track S3), [`fill_path`] also takes what tiny-skia clips and tiles: a path
//! whose pixel box leaves the pixmap has its edges clipped as `EdgeClipper` does (`crate::clip`:
//! lines cut or projected onto the side as verticals, curves chopped at the clip), and a pixmap
//! of 8192 pixels or more a side is filled tile by tile as `DrawTiler` does (the path moved to
//! each 8191-pixel tile and back, with a gradient moved along, as tiny-skia moves its shader).
//! Since round 18 (track S6) it takes every path `crate::draw`'s far-path guard passes, with
//! tiny-skia's own 32-bit pixel box. An ellipse ([`Outline::ellipse_within`])
//! still needs its box inside the pixmap, and with a gradient at most [`MAX_RADIAL_SIDE`] pixels
//! a side. A simple radial (focus on the centre, pad) is [`Radial`]; every other linear or radial
//! gradient is `crate::gradient`'s (round 16, track S4), which picks tiny-skia's lowp or highp
//! pipeline per shader. Where [`Outline::ellipse_within`] or [`Radial::new`] declines, the
//! caller takes [`fill_path`] with `crate::gradient`'s paint.
//!
//! Adapted from tiny-skia 0.12.0 (`scan/path_aa.rs`, `scan/path.rs`, `edge.rs`,
//! `edge_builder.rs`, `alpha_runs.rs`, `fixed_point.rs`, `path_geometry.rs`, `pipeline/lowp.rs`,
//! `pipeline/blitter.rs`) and tiny-skia-path 0.12.0 (`path_geometry.rs`, `transform.rs`),
//! https://github.com/linebender/tiny-skia, under this notice:
//!
//! Copyright (c) 2011 Google Inc. All rights reserved.
//! Copyright (c) 2020 Yevhenii Reizner All rights reserved.
//!
//! Redistribution and use in source and binary forms, with or without modification, are
//! permitted provided that the following conditions are met:
//!
//! * Redistributions of source code must retain the above copyright notice, this list of
//!   conditions and the following disclaimer.
//! * Redistributions in binary form must reproduce the above copyright notice, this list of
//!   conditions and the following disclaimer in the documentation and/or other materials
//!   provided with the distribution.
//! * Neither the name of the copyright holder nor the names of its contributors may be used to
//!   endorse or promote products derived from this software without specific prior written
//!   permission.
//!
//! THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR
//! IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY
//! AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR
//! CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
//! CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
//! SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
//! THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR
//! OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
//! POSSIBILITY OF SUCH DAMAGE.

use crate::geom;
use geom::Point;

use crate::clip::{Clip, Piece, clip_edge};
use crate::gradient::Gradient;
use crate::simd::F4;

/// The largest pixel box side (width and height) drawn here. Chosen by measurement (round 7,
/// native, per ellipse against tiny-skia): faster at every radius up to 63 (solid translucent
/// 30 against 47 µs, radial 82 against 119), level for an opaque solid at 63 (25 against 25).
pub(crate) const MAX_SIDE: u32 = 128;

/// The largest pixel box side for a solid colour: any box inside the pixmap. Full-coverage
/// spans are blended in bulk ([`solid_span`]), so a large flat ellipse (the nebula's haze, 100
/// to 260 pixels a side on its grid) is cheaper here than in tiny-skia's pipeline too.
pub(crate) const MAX_SOLID_SIDE: u32 = MAX_PIXMAP;

/// The largest pixel box side for a simple radial gradient: any box inside the pixmap.
/// Full-coverage spans run four pixels at a time ([`Radial::over4`]) for any shape since round
/// 15, which keeps it ahead of tiny-skia's pipeline at every size (native, 24 radial ellipses
/// 300 to 1,000 pixels across with 2 to 5 stops: 27 to 34 ms against 52 to 56). Round 12 had
/// it at 256 (the nebula's core on the coarse grid, 243 cells across).
pub(crate) const MAX_RADIAL_SIDE: u32 = MAX_PIXMAP;

/// Boxes at most this wide accumulate every span as it comes ([`SuperBlitter`]).
const HOLD_MIN: u32 = 32;

/// tiny-skia's supersampling: 4 sub-scanlines per pixel row, x in quarter pixels.
const SHIFT: i32 = 2;
const SCALE: u32 = 1 << SHIFT;
const MASK: u32 = SCALE - 1;
/// tiny-skia tiles pixmaps larger than this a side (`DrawTiler`).
const MAX_PIXMAP: u32 = 8192 - 1;
/// Each quarter arc is one cubic, or two where float rounding makes its sweep a hair over a
/// quarter turn (kurbo's `n_err` is clamped to 3.999999, not 4).
const MAX_SEGS: usize = 8;
/// tiny-skia's `MAX_COEFF_SHIFT`.
const MAX_COEFF_SHIFT: i32 = 6;
/// tiny-skia's `SCALAR_NEARLY_ZERO`.
pub(crate) const NEARLY_ZERO: f32 = 1.0 / (1 << 12) as f32;

/// An ellipse outline as usvg makes it, ready to fill: the start point and its segments (a cubic
/// or, for a degenerate arc, a line), in device pixels.
pub(crate) struct Outline {
    start: Point,
    segs: [Seg; MAX_SEGS],
    n_segs: usize,
    /// The pixel box: `left`, `top`, `width`, `height` (path_aa's `ir`).
    pub(crate) ir: (u32, u32, u32, u32),
    /// The device bounds' area, for the profile.
    pub(crate) area: f32,
}

#[derive(Clone, Copy)]
enum Seg {
    Line(Point),
    Cubic(Point, Point, Point),
}

impl Outline {
    /// usvg's outline of the ellipse at (`cx`, `cy`) with radii `rx`, `ry` (both positive),
    /// mapped by `ts`, when this module can fill it on a `width` x `height` pixmap with any
    /// paint: `None` otherwise (draw it with tiny-skia).
    #[cfg(test)]
    pub(crate) fn ellipse(
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        ts: geom::Transform,
        width: u32,
        height: u32,
    ) -> Option<Outline> {
        Self::ellipse_within(cx, cy, rx, ry, ts, width, height, MAX_SIDE)
    }

    /// [`Outline::ellipse`] with a pixel box of at most `max_side` a side: [`MAX_SIDE`] for any
    /// paint, [`MAX_RADIAL_SIDE`] for a simple radial, or the pixmap's size
    /// ([`MAX_SOLID_SIDE`]) for a solid colour.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ellipse_within(
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        ts: geom::Transform,
        width: u32,
        height: u32,
        max_side: u32,
    ) -> Option<Outline> {
        if width > MAX_PIXMAP || height > MAX_PIXMAP {
            return None;
        }
        // The outline passes through the ends of both axes: when they already span more than
        // `max_side`, skip the arcs (a large ellipse takes the general fill).
        let mut ends = [
            Point::from_xy(cx + rx, cy),
            Point::from_xy(cx - rx, cy),
            Point::from_xy(cx, cy + ry),
            Point::from_xy(cx, cy - ry),
        ];
        ts.map_points(&mut ends);
        // A NaN end would pass the span check (`max` and `min` skip NaN) and make no arcs.
        if !ends.iter().all(|p| p.x.is_finite() && p.y.is_finite()) {
            return None;
        }
        let span = |f: fn(&Point) -> f32| {
            let v = ends.map(|p| f(&p));
            v.iter().copied().fold(f32::NEG_INFINITY, f32::max)
                - v.iter().copied().fold(f32::INFINITY, f32::min)
        };
        if !(span(|p| p.x) <= max_side as f32 && span(|p| p.y) <= max_side as f32) {
            return None;
        }
        // `draw::ellipse`: four arcs from the rightmost point, clockwise on screen.
        let start = Point::from_xy(cx + rx, cy);
        let ends = [(cx, cy + ry), (cx - rx, cy), (cx, cy - ry), (cx + rx, cy)];
        let mut segs = [Seg::Line(start); MAX_SEGS];
        let mut n_segs = 0;
        let mut last = start;
        for &(x, y) in &ends {
            let mut fits = true;
            let curved = crate::arc::to_cubics(
                (f64::from(last.x), f64::from(last.y)),
                (f64::from(x), f64::from(y)),
                (f64::from(rx), f64::from(ry)),
                0.0,
                false,
                true,
                0.1,
                |p1, p2, p| {
                    let pt = |q: (f64, f64)| Point::from_xy(q.0 as f32, q.1 as f32);
                    match segs.get_mut(n_segs) {
                        Some(seg) => *seg = Seg::Cubic(pt(p1), pt(p2), pt(p)),
                        None => fits = false,
                    }
                    n_segs += 1;
                },
            );
            if !curved {
                match segs.get_mut(n_segs) {
                    Some(seg) => *seg = Seg::Line(Point::from_xy(x, y)),
                    None => fits = false,
                }
                n_segs += 1;
            }
            if !fits {
                // A large arc in several cubics: past this module's size anyway.
                return None;
            }
            last = match segs[n_segs - 1] {
                Seg::Line(p) | Seg::Cubic(_, _, p) => p,
            };
        }
        let mut o = Outline {
            start,
            segs,
            n_segs,
            ir: (0, 0, 0, 0),
            area: 0.0,
        };
        o.map(ts);

        // Path bounds (`Rect::from_points`), then the painter's and path_aa's checks.
        let (mut l, mut t, mut r, mut b) = (o.start.x, o.start.y, o.start.x, o.start.y);
        o.each_point(|p| {
            l = l.min(p.x);
            t = t.min(p.y);
            r = r.max(p.x);
            b = b.max(p.y);
        });
        if !(l.is_finite() && t.is_finite() && r.is_finite() && b.is_finite()) {
            return None;
        }
        let (bw, bh) = (r - l, b - t);
        if !(bw > NEARLY_ZERO && bh > NEARLY_ZERO) {
            return None;
        }
        o.area = bw * bh;
        // path_aa's `ir`: rounded out, at least one pixel a side. tiny-skia skips edge clipping
        // when it lies inside the pixmap; only that case is drawn here.
        let (il, it) = (l.floor(), t.floor());
        let (ir_, ib) = (r.ceil(), b.ceil());
        if il < 0.0 || it < 0.0 || ir_ > width as f32 || ib > height as f32 {
            return None;
        }
        let (il, it) = (il as u32, it as u32);
        let iw = (ir_ as u32).saturating_sub(il).max(1);
        let ih = (ib as u32).saturating_sub(it).max(1);
        if iw > max_side || ih > max_side || il + iw > width || it + ih > height {
            return None;
        }
        o.ir = (il, it, iw, ih);
        Some(o)
    }

    /// tiny-skia-path's `Transform::map_points`, branch for branch.
    fn map(&mut self, ts: geom::Transform) {
        let f: &dyn Fn(Point) -> Point = if ts.is_identity() {
            return;
        } else if ts.is_translate() {
            &|p: Point| Point::from_xy(p.x + ts.tx, p.y + ts.ty)
        } else if ts.is_scale_translate() {
            &|p: Point| Point::from_xy(p.x * ts.sx + ts.tx, p.y * ts.sy + ts.ty)
        } else {
            &|p: Point| {
                Point::from_xy(
                    p.x * ts.sx + p.y * ts.kx + ts.tx,
                    p.x * ts.ky + p.y * ts.sy + ts.ty,
                )
            }
        };
        self.start = f(self.start);
        for s in &mut self.segs[..self.n_segs] {
            *s = match *s {
                Seg::Line(p) => Seg::Line(f(p)),
                Seg::Cubic(a, b, c) => Seg::Cubic(f(a), f(b), f(c)),
            };
        }
    }

    fn each_point(&self, mut f: impl FnMut(Point)) {
        for s in &self.segs[..self.n_segs] {
            match *s {
                Seg::Line(p) => f(p),
                Seg::Cubic(a, b, c) => {
                    f(a);
                    f(b);
                    f(c);
                }
            }
        }
    }
}

/// What fills an [`Outline`]: a solid colour (straight alpha), a simple radial gradient, or any
/// other gradient tiny-skia makes (`crate::gradient`).
// Made once per fill on the stack, never stored in bulk: the size difference costs nothing.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Paint {
    Solid(geom::Color),
    Radial(Radial),
    Gradient(Gradient),
}

/// The storage a fill works in, kept for every fill on this thread: clearing or allocating a
/// fresh edge list cost each star more than the rest of its setup (round 13). A fill writes
/// every entry it reads, so what an earlier fill left is never read.
struct Scratch {
    /// The edges, the list's head at 0 and its tail last.
    edges: Vec<Edge>,
    /// The edges' indices in walk order, and room to merge them ([`sort_edges`]).
    order: Vec<u32>,
    tmp: Vec<u32>,
    /// The row storage of [`SuperBlitter`].
    rows: Rows,
}

/// The most entries each list of [`Scratch`] keeps between fills: a huge path's lists are freed
/// after it, not held for the thread's life.
const KEEP: usize = 4096;

impl Scratch {
    fn trim(&mut self) {
        if self.edges.capacity() > KEEP {
            self.edges = Vec::new();
        }
        for v in [&mut self.order, &mut self.tmp] {
            if v.capacity() > KEEP {
                *v = Vec::new();
            }
        }
        let r = &mut self.rows;
        if r.held.capacity() > KEEP {
            r.held = Vec::new();
        }
        for v in [&mut r.full, &mut r.line, &mut r.both] {
            if v.capacity() > KEEP {
                *v = Vec::new();
            }
        }
    }
}

thread_local! {
    static SCRATCH: std::cell::RefCell<Scratch> = const {
        std::cell::RefCell::new(Scratch {
            edges: Vec::new(),
            order: Vec::new(),
            tmp: Vec::new(),
            rows: Rows {
                held: Vec::new(),
                full: Vec::new(),
                line: Vec::new(),
                both: Vec::new(),
            },
        })
    };
}

/// Fill `o` with `paint`, anti-aliased, source-over onto `pm`: the bytes tiny-skia's
/// `fill_path` writes for the same path and paint.
pub(crate) fn fill(pm: &mut geom::PixmapMut, o: &Outline, paint: &Paint) {
    SCRATCH.with_borrow_mut(|s| {
        let edges = &mut s.edges;
        edges.clear();
        // Index 0 is the list's head, filled in by `fill_edges`.
        edges.push(Edge::NONE);
        let mut last = o.start;
        for seg in &o.segs[..o.n_segs] {
            match *seg {
                Seg::Line(p) => {
                    push_line(edges, last, p);
                    last = p;
                }
                Seg::Cubic(p1, p2, p3) => {
                    push_cubic(edges, &[last, p1, p2, p3]);
                    last = p3;
                }
            }
        }
        // The edge iterator closes the contour with a line back to the start.
        push_line(edges, last, o.start);
        let right_clip = pm.width() << SHIFT;
        let top = (o.ir.1 << SHIFT) as i32;
        fill_edges(pm, s, o.ir, 0, right_clip, false, paint, top, 0);
    });
}

/// The line pieces tiny-skia walks for `o` (for `crate::turbo_raster`, which samples them its
/// own way): the edges [`fill`] builds, each curve's lines in turn as the walk steps through them,
/// as `f(x, dx, first_y, last_y, winding)` (`x` in 16.16 quarter pixels on sub-scanline
/// `first_y`, `dx` per sub-scanline, through `last_y`).
pub(crate) fn outline_lines(o: &Outline, mut f: impl FnMut(i32, i32, i32, i32, i8)) {
    SCRATCH.with_borrow_mut(|s| {
        let edges = &mut s.edges;
        edges.clear();
        edges.push(Edge::NONE);
        let mut last = o.start;
        for seg in &o.segs[..o.n_segs] {
            match *seg {
                Seg::Line(p) => {
                    push_line(edges, last, p);
                    last = p;
                }
                Seg::Cubic(p1, p2, p3) => {
                    push_cubic(edges, &[last, p1, p2, p3]);
                    last = p3;
                }
            }
        }
        push_line(edges, last, o.start);
        for e in &mut edges[1..] {
            loop {
                f(e.x, e.dx, e.first_y, e.last_y, e.winding);
                let more = match e.curve {
                    Some(Curve {
                        quad: true,
                        curve_count,
                        ..
                    }) => curve_count > 0 && quad_update(e),
                    Some(Curve { curve_count, .. }) => curve_count < 0 && cubic_update(e),
                    None => false,
                };
                if !more {
                    break;
                }
            }
        }
    });
}

thread_local! {
    /// See [`Uncut`]: the pixmap-row extent of the box a strip's pixmap stands for.
    static UNCUT: std::cell::Cell<Option<(i32, i32)>> = const { std::cell::Cell::new(None) };
}

/// For its lifetime, [`fill_path`] treats the pixmap as rows of a taller box, rows `v0..v1` in
/// the pixmap's own rows (`v0 <= 0`, `v1 >=` its height): a strip render's canvas or cut layer
/// (`crate::render::Target::uncut`). Paths are clipped against that box and walked from its
/// top, as the whole frame does, and blitted on the pixmap's rows only, so those rows get the
/// whole frame's bytes (up to the rounding of the move by whole rows).
pub(crate) struct Uncut(Option<(i32, i32)>);

impl Uncut {
    pub(crate) fn set(rows: Option<(i32, i32)>) -> Uncut {
        Uncut(UNCUT.replace(rows))
    }

    /// The rows set for an untiled pixmap `th` rows tall, when they stand for a taller box: the
    /// rows the box reaches above the pixmap and the box's height.
    pub(crate) fn get(th: u32) -> Option<(u32, u32)> {
        UNCUT
            .get()
            .filter(|&(v0, v1)| v0 <= 0 && v1 >= th as i32 && (v0, v1) != (0, th as i32))
            .map(|(v0, v1)| (v0.unsigned_abs(), (v1 - v0) as u32))
    }
}

impl Drop for Uncut {
    fn drop(&mut self) {
        UNCUT.set(self.0);
    }
}

/// tiny-skia's `is_too_big_for_math`: a path reaching past a quarter of `f32::MAX` either way
/// draws nothing.
const TOO_BIG: f32 = f32::MAX * 0.25;

/// Fill the device-space `path` (tiny-skia's, already transformed) with `paint` under the
/// even-odd rule or (`even_odd` false) non-zero, anti-aliased, source-over onto `pm`, with the
/// bytes tiny-skia's `fill_path` writes with the identity transform (nothing, when it draws
/// nothing). A path crossing the pixmap's edge has its edges clipped as tiny-skia clips them
/// ([`crate::clip`]); on a pixmap of 8192 pixels or more a side it is filled tile by tile, as
/// tiny-skia's `DrawTiler` does. There tiny-skia moves the shader with the path, so a gradient
/// is made for each tile by `tile_paint`, given the moves made so far (each tile's, then back);
/// `None` skips the tile, as tiny-skia skips a tile its shader draws nothing on. `crate::draw`'s
/// far-path guard (`draw::in_range`) declines first every path whose box tiny-skia's 32-bit
/// arithmetic would walk wrongly; on the rest, the box here is tiny-skia's own ([`fill_tile`]).
pub(crate) fn fill_path(
    pm: &mut geom::PixmapMut,
    path: &geom::Path,
    even_odd: bool,
    paint: &Paint,
    tile_paint: &mut dyn FnMut(&[geom::Transform]) -> Option<Paint>,
) {
    let (w, h) = (pm.width(), pm.height());
    // The painter's checks: empty paths and horizontal or vertical lines draw nothing, nor does
    // a path too big for its math.
    let b = path.bounds();
    if b.width() <= NEARLY_ZERO || b.height() <= NEARLY_ZERO {
        return;
    }
    if !(b.left() >= -TOO_BIG
        && b.top() >= -TOO_BIG
        && b.right() <= TOO_BIG
        && b.bottom() <= TOO_BIG)
    {
        return;
    }
    if w <= MAX_PIXMAP && h <= MAX_PIXMAP {
        fill_tile(pm, path, (0, 0, w, h), even_odd, paint);
        return;
    }
    // `DrawTiler`: tiles of at most `MAX_PIXMAP` a side, by rows. The path is moved onto each
    // tile and back with tiny-skia's own `transform`, so its points drift as tiny-skia's do; a
    // move that fails ends the fill there, as it does in tiny-skia.
    let mut path = path.clone();
    let mut moves = Vec::new();
    for y in (0..h).step_by(MAX_PIXMAP as usize) {
        for x in (0..w).step_by(MAX_PIXMAP as usize) {
            let tile = (x, y, (w - x).min(MAX_PIXMAP), (h - y).min(MAX_PIXMAP));
            let to = geom::Transform::from_translate(-(x as f32), -(y as f32));
            let Some(moved) = path.transform(to) else {
                return;
            };
            moves.push(to);
            if let Paint::Solid(_) = paint {
                fill_tile(pm, &moved, tile, even_odd, paint);
            } else if let Some(p) = tile_paint(&moves) {
                fill_tile(pm, &moved, tile, even_odd, &p);
            }
            let back = geom::Transform::from_translate(x as f32, y as f32);
            let Some(back_path) = moved.transform(back) else {
                return;
            };
            moves.push(back);
            path = back_path;
        }
    }
}

/// path_aa's `fill_path` on one tile `(x, y, width, height)` of `pm` (the whole pixmap when it
/// is not tiled), `path` already moved so the tile's top left is its origin. Inside the tile
/// (`path_contained_in_clip`) the edges are built as they are; otherwise each is clipped to the
/// tile first, and only the box's part on the tile is walked.
fn fill_tile(
    pm: &mut geom::PixmapMut,
    path: &geom::Path,
    tile: (u32, u32, u32, u32),
    even_odd: bool,
    paint: &Paint,
) {
    let (tx, ty, tw, th) = tile;
    // A strip's pixmap (`Uncut`, untiled): it holds rows of a taller box, rows `v0..v1` in its
    // own rows. The path is moved down by `-v0` whole rows into that box's own coordinates (as
    // the whole frame has it: fixed point truncates negative coordinates the other way), clipped
    // and walked there from its top, and only the rows on the pixmap are blitted.
    let uncut = UNCUT
        .get()
        .filter(|&(v0, v1)| (tx, ty) == (0, 0) && v0 <= 0 && v1 >= th as i32 && v0 < v1);
    let (v0, v1) = uncut.unwrap_or((0, th as i32));
    let shift = -v0;
    let moved;
    let path = if shift > 0 {
        let Some(p) = path
            .clone()
            .transform(geom::Transform::from_translate(0.0, shift as f32))
        else {
            return;
        };
        moved = p;
        &moved
    } else {
        path
    };
    let box_h = (v1 - v0) as u32;
    // path_aa's `ir`, as tiny-skia makes it in `i32`: rounded out (saturating), at least one
    // pixel a side, then its part on the tile. A box it cannot make draws nothing.
    let b = path.bounds();
    let Some(ir) = geom::Rect::from_ltrb(
        b.left().floor(),
        b.top().floor(),
        b.right().ceil(),
        b.bottom().ceil(),
    )
    .and_then(|r| r.round_out()) else {
        return;
    };
    let Some(clip) = geom::IntRect::from_xywh(0, 0, tw, box_h) else {
        return;
    };
    let Some(on) = ir.intersect(&clip) else {
        // Off the tile.
        return;
    };
    let contained = ir.x() >= 0 && ir.y() >= 0 && clip.contains(&ir);
    // `fill_path_impl`'s last row, in quarter rows shifted in `i32` (which wraps) and clamped to
    // the tile: a negative one ends the fill before the walk. Otherwise, where the far-path
    // guard passes, the rows walked are the box's on the tile (`draw::in_range`).
    if !contained
        && ir
            .bottom()
            .wrapping_shl(SHIFT as u32)
            .min((box_h << SHIFT) as i32)
            < 0
    {
        return;
    }
    // Walked from the box's top; blitted on the pixmap's rows (`shift..shift + th` here).
    let walk_top = on.y() << SHIFT;
    let Some(on) = geom::IntRect::from_xywh(0, shift, tw, th).and_then(|p| on.intersect(&p)) else {
        return;
    };
    let sect = (
        on.x() as u32,
        (on.y() - shift) as u32,
        on.width(),
        on.height(),
    );
    let origin = (ty as usize * pm.width() as usize + tx as usize) * 4;
    SCRATCH.with_borrow_mut(|s| {
        let edges = &mut s.edges;
        edges.clear();
        // Index 0 is the list's head, filled in by `fill_edges`.
        edges.push(Edge::NONE);
        // `BasicEdgeBuilder::build`, with a clip unless the path is contained. Each clipped
        // piece is already monotonic, so quads and cubics are not chopped again; a piece with a
        // point that is not finite ends the build, and nothing is drawn. One walk for both, so
        // the WASM holds one copy of it.
        let clip = (!contained).then_some(Clip {
            left: 0.0,
            top: 0.0,
            right: tw as f32,
            bottom: box_h as f32,
        });
        let mut finite = true;
        // A strip's pixmap: a piece wholly above or below its rows (with a row to spare) adds
        // no winding on them, so it is not built. One with a point that is not finite is kept,
        // as it ends the build.
        let rows = uncut.map(|_| ((shift - 1) as f32, (shift + th as i32 + 1) as f32));
        let off = |pts: &[Point]| {
            rows.is_some_and(|(lo, hi)| {
                pts.iter().all(|p| p.y.is_finite() && p.y < lo)
                    || pts.iter().all(|p| p.y.is_finite() && p.y > hi)
            })
        };
        path_edges(path, |e| match (&clip, e) {
            (_, Piece::Line(p0, p1)) if off(&[p0, p1]) => {}
            (_, Piece::Quad(p)) if off(&p) => {}
            (_, Piece::Cubic(p)) if off(&p) => {}
            (None, Piece::Line(p0, p1)) => push_line(edges, p0, p1),
            (None, Piece::Quad(p)) => push_quad(edges, &p),
            (None, Piece::Cubic(p)) => push_cubic(edges, &p),
            (Some(clip), e) => {
                if finite {
                    clip_edge(e, clip, &mut |piece| finite &= push_clipped(edges, piece));
                }
            }
        });
        if finite {
            fill_edges(
                pm,
                s,
                sect,
                origin,
                tw << SHIFT,
                even_odd,
                paint,
                walk_top,
                shift << SHIFT,
            );
        }
        s.trim();
    });
}

/// `BasicEdgeBuilder`'s push of one clipped piece (monotonic already, so not chopped again):
/// `false`, pushing nothing, when a point is not finite.
#[inline(never)]
fn push_clipped(edges: &mut Vec<Edge>, piece: Piece) -> bool {
    let ok = |p: &[Point]| p.iter().all(|q| q.x.is_finite() && q.y.is_finite());
    match piece {
        Piece::Line(p0, p1) if ok(&[p0, p1]) => push_line(edges, p0, p1),
        Piece::Quad(p) if ok(&p) => edges.extend(quad_edge(&p)),
        Piece::Cubic(p) if ok(&p) => edges.extend(cubic_edge(&p)),
        _ => return false,
    }
    true
}

/// `PathEdgeIter`: each line, quad and cubic of `path` from the point before it, every contour
/// closed with a line back to its start.
#[inline(always)]
fn path_edges(path: &geom::Path, mut f: impl FnMut(Piece)) {
    let (mut last, mut start, mut open) = (Point::zero(), Point::zero(), false);
    for seg in path.segments() {
        match seg {
            geom::PathSegment::MoveTo(p) => {
                if open {
                    f(Piece::Line(last, start));
                    open = false;
                }
                (start, last) = (p, p);
            }
            geom::PathSegment::Close => {
                if open {
                    f(Piece::Line(last, start));
                    open = false;
                }
            }
            geom::PathSegment::LineTo(p) => {
                open = true;
                f(Piece::Line(last, p));
                last = p;
            }
            geom::PathSegment::QuadTo(p1, p) => {
                open = true;
                f(Piece::Quad([last, p1, p]));
                last = p;
            }
            geom::PathSegment::CubicTo(p1, p2, p) => {
                open = true;
                f(Piece::Cubic([last, p1, p2, p]));
                last = p;
            }
        }
    }
    if open {
        f(Piece::Line(last, start));
    }
}

/// Sort and link `s.edges` (after its head at 0), add the tail, and walk them over the pixel box
/// `ir` (`left`, `top`, `width`, `height`, on the tile whose top left pixel starts at byte
/// `origin` of `pm`), blending `paint`. `right_clip` is the tile's width in quarter pixels.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn fill_edges(
    pm: &mut geom::PixmapMut,
    s: &mut Scratch,
    ir: (u32, u32, u32, u32),
    origin: usize,
    right_clip: u32,
    even_odd: bool,
    paint: &Paint,
    walk_top: i32,
    shift: i32,
) {
    let edges = &mut s.edges;
    // `build_edges` gives up with fewer than two.
    if edges.len() - 1 < 2 {
        return;
    }
    // A strip (see `fill_tile`): the edges as the walk leaves them on the first row blitted,
    // without walking the rows above. Each edge's walk is its own (its x steps by `dx` per
    // sub-scanline, a curve steps to its next line at the line's last one), so it is the
    // whole walk's state there; only the order of edges at equal x can differ, which changes
    // no span.
    let blit_y = ((ir.1 << SHIFT) as i32) + shift;
    let walk_top = if walk_top < blit_y {
        // One pass, keeping the survivors in order (the sort below is stable).
        let mut kept = 1;
        for k in 1..edges.len() {
            if advance(&mut edges[k], blit_y) {
                edges.swap(kept, k);
                kept += 1;
            }
        }
        edges.truncate(kept);
        if edges.len() - 1 < 2 {
            // Too few edges left to make a span on the rows blitted.
            return;
        }
        blit_y
    } else {
        walk_top
    };
    let n = edges.len();
    // tiny-skia's stable `sort_by` on (first_y, x). The walk follows the links only, so the
    // edges stay where they are and are linked in that order: `order[1..n]` sorts their
    // indices, between the head (0) and the tail (`n`). A short list (an ellipse's, at most
    // 25) is sorted on the stack.
    let mut small = [0u32; SMALL_EDGES + 1];
    let order = if n <= SMALL_EDGES {
        let key = |i: u32| (edges[i as usize].first_y, edges[i as usize].x);
        for i in 1..n {
            small[i] = i as u32;
            let mut j = i;
            while j > 1 && key(small[j - 1]) > key(small[j]) {
                small.swap(j - 1, j);
                j -= 1;
            }
        }
        &mut small[..=n]
    } else {
        let order = &mut s.order;
        sort_edges(edges, order, &mut s.tmp);
        // The head before, the tail's slot after.
        order.insert(0, 0);
        order.push(0);
        &mut order[..]
    };
    order[n] = n as u32;
    for k in 1..n {
        let e = &mut edges[order[k] as usize];
        e.prev = Some(order[k - 1]);
        e.next = Some(order[k + 1]);
    }
    edges[0] = Edge {
        prev: None,
        next: Some(order[1]),
        x: i32::MIN,
        first_y: i32::MIN,
        ..Edge::NONE
    };
    edges.push(Edge {
        prev: Some(order[n - 1]),
        next: None,
        first_y: i32::MAX,
        ..Edge::NONE
    });

    let (_, top, width, height) = ir;
    // `AlphaRuns` holds the box's width plus one: on the stack up to `MAX_SIDE` (the stars), on
    // the heap past it.
    let mut small = [0; MAX_SIDE as usize + 1];
    let mut large;
    let runs = if width <= MAX_SIDE {
        &mut small[..]
    } else {
        large = vec![0; width as usize + 1];
        &mut large[..]
    };
    let src = match paint {
        Paint::Solid(color) => Src::Solid(premultiplied(*color), color.is_opaque()),
        Paint::Radial(g) => Src::Radial(g),
        Paint::Gradient(g) => Src::Gradient(g),
    };
    let mut blitter = SuperBlitter::new(pm, src, ir, origin, runs, &mut s.rows);
    // `ir`'s rows are the pixmap's; the edges are `shift` sub-scanlines lower (see `fill_tile`).
    walk_edges(
        if even_odd { 1 } else { -1 },
        walk_top.min(blit_y),
        blit_y,
        ((top + height) << SHIFT) as i32 + shift,
        shift,
        right_clip,
        edges,
        &mut blitter,
    );
    blitter.flush();
}

/// Edge lists up to this long (with the head) are sorted on the stack.
const SMALL_EDGES: usize = 32;

/// A stable sort of the edges after the head by (`first_y`, `x`) into `order`, as tiny-skia's
/// `sort_by`: insertion sorts of short runs, then merges
/// (std's stable sort would add kilobytes to the WASM).
fn sort_edges(edges: &[Edge], order: &mut Vec<u32>, tmp: &mut Vec<u32>) {
    const RUN: usize = 16;
    let key = |i: u32| (edges[i as usize].first_y, edges[i as usize].x);
    order.clear();
    order.extend(1..edges.len() as u32);
    for run in order.chunks_mut(RUN) {
        for i in 1..run.len() {
            let mut j = i;
            while j > 0 && key(run[j - 1]) > key(run[j]) {
                run.swap(j - 1, j);
                j -= 1;
            }
        }
    }
    let len = order.len();
    if len <= RUN {
        return;
    }
    tmp.clear();
    tmp.resize(len, 0);
    let (mut src, mut dst) = (&mut *order, &mut *tmp);
    let mut width = RUN;
    let mut swapped = false;
    while width < len {
        for start in (0..len).step_by(2 * width) {
            let mid = (start + width).min(len);
            let end = (start + 2 * width).min(len);
            let (mut a, mut b) = (start, mid);
            for out in &mut dst[start..end] {
                // The left run first on equal keys: stable.
                if b >= end || (a < mid && key(src[a]) <= key(src[b])) {
                    *out = src[a];
                    a += 1;
                } else {
                    *out = src[b];
                    b += 1;
                }
            }
        }
        std::mem::swap(&mut src, &mut dst);
        swapped = !swapped;
        width *= 2;
    }
    if swapped {
        order.copy_from_slice(tmp);
    }
}

/// Whether `rect` drawn with `ts` covers every pixel of a `w` x `h` pixmap (and tiny-skia would
/// not tile it): `ts` only scales and translates, and the mapped rect, computed as tiny-skia maps
/// the path's points, reaches every edge. Then its anti-aliased fill covers each pixel fully.
pub(crate) fn covers(rect: geom::Rect, ts: geom::Transform, w: u32, h: u32) -> bool {
    if ts.kx != 0.0 || ts.ky != 0.0 || w > MAX_PIXMAP || h > MAX_PIXMAP {
        return false;
    }
    let (ax, bx) = (rect.left() * ts.sx + ts.tx, rect.right() * ts.sx + ts.tx);
    let (ay, by) = (rect.top() * ts.sy + ts.ty, rect.bottom() * ts.sy + ts.ty);
    ax.min(bx) <= 0.0 && ay.min(by) <= 0.0 && ax.max(bx) >= w as f32 && ay.max(by) >= h as f32
}

/// Fill every pixel of `pm` with `g`, source-over at full coverage: the bytes tiny-skia writes
/// for a rect that [`covers`] the pixmap.
/// A gradient of two stops (one interval, the sky's) runs four pixels at a time: the radius
/// and alpha with a lane per pixel, then each pixel's colour, premultiply and source-over with a
/// lane per channel, in f32 on whole numbers. The same values as [`Radial::color`] and
/// [`blend`]: `v as u16` of the positive `v` is its floor, and every product and sum of the
/// integer steps (`(x + 255) >> 8` with `x` at most 255 * 255 + 255) is exact in f32.
///
/// `under`: every pixel of `pm` holds this colour (premultiplied), as after an opaque solid fill
/// that covers it. Each pixel is then written without being read: the same bytes as filling
/// `pm` with `under` first. In the four-pixel path the source-over term `div255(d (255 - a))`
/// of the constant `d` comes from a table by `a`, made with the same steps.
pub(crate) fn fill_cover(pm: &mut geom::PixmapMut, g: &Radial, under: Option<[u8; 4]>) {
    let w = pm.width() as usize;
    let m = &g.ts;
    let (zero, one) = (F4::splat(0.0), F4::splat(1.0));
    let (k255, half, inv256) = (F4::splat(255.0), F4::splat(0.5), F4::splat(1.0 / 256.0));
    let (sx, ky) = (F4::splat(m.sx), F4::splat(m.ky));
    let (f, b) = (F4::load(&g.f[0]), F4::load(&g.b[0]));
    let (fa, ba) = (F4::splat(g.f[0][3]), F4::splat(g.b[0][3]));
    // `round_f32_to_u16`, as whole numbers in f32.
    let level = |v: F4| v.max(zero).min(one).mul(k255).add(half).floor();
    // `div255(d (255 - a))` of `under` for every whole `a`, as the loop computes it per pixel.
    let over_under: Option<[[f32; 4]; 256]> = under.filter(|_| g.len == 1).map(|u| {
        let d = F4::from_u8(&u);
        std::array::from_fn(|a| {
            let d = d.mul(F4::splat(255.0 - a as f32));
            d.add(k255).mul(inv256).floor().to_array()
        })
    });
    let rows = crate::render::cover_rows(pm.height() as usize);
    let data = &mut pm.data_mut()[rows.start * w * 4..rows.end * w * 4];
    for (y, row) in (rows.start..).zip(data.chunks_exact_mut(w * 4)) {
        let fy = y as f32 + 0.5;
        let (row_x, row_y) = (F4::splat(fy * m.kx + m.tx), F4::splat(fy * m.sy + m.ty));
        let (quads, rest) = row.as_chunks_mut::<16>();
        if g.len == 1 {
            for (i, q) in quads.iter_mut().enumerate() {
                let x0 = (i * 4) as f32;
                let xs = F4::load(&[x0 + 0.5, x0 + 1.5, x0 + 2.5, x0 + 3.5]);
                // `transform`, `xy_to_radius`, `pad_x1`.
                let nx = xs.mul(sx).add(row_x);
                let ny = xs.mul(ky).add(row_y);
                let mut t = nx.mul(nx).add(ny.mul(ny)).sqrt();
                if g.pad {
                    t = t.max(zero).min(one);
                }
                let alpha = level(t.mul(fa).add(ba)).to_array();
                let t = t.to_array();
                let px = q.as_chunks::<4>().0;
                let out: [F4; 4] = std::array::from_fn(|j| {
                    let mut c = level(F4::splat(t[j]).mul(f).add(b));
                    let a = alpha[j];
                    if g.premul {
                        // `div255(c a)` on the colour; alpha's own lane `(256 a + 255) >> 8`.
                        c = c
                            .mul(F4::load(&[a, a, a, 256.0]))
                            .add(k255)
                            .mul(inv256)
                            .floor();
                    }
                    // `source_over_rgba`: `c + div255(d (255 - a))`.
                    if let Some(t) = &over_under {
                        // `a` is a whole number in 0..=255.
                        return c.add(F4::load(&t[a as usize & 255]));
                    }
                    let d = F4::from_u8(&px[j]).mul(F4::splat(255.0 - a));
                    c.add(d.add(k255).mul(inv256).floor())
                });
                *q = F4::pack4(out);
            }
        } else {
            for (i, q) in quads.iter_mut().enumerate() {
                for (j, p) in q.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    if let Some(u) = under {
                        *p = u;
                    }
                    blend(p, g.color((i * 4 + j) as f32 + 0.5, fy), false, 255);
                }
            }
        }
        let done = quads.len() * 4;
        for (j, p) in rest.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if let Some(u) = under {
                *p = u;
            }
            blend(p, g.color((done + j) as f32 + 0.5, fy), false, 255);
        }
    }
}

/// Fill every pixel of `pm` with `color` at full coverage: the bytes tiny-skia writes for a rect
/// that [`covers`] the pixmap (its memset for an opaque colour, else `source_over_rgba`).
pub(crate) fn fill_cover_solid(pm: &mut geom::PixmapMut, color: geom::Color) {
    let s = premultiplied(color);
    let w = pm.width() as usize;
    let rows = crate::render::cover_rows(pm.height() as usize);
    let data = &mut pm.data_mut()[rows.start * w * 4..rows.end * w * 4];
    solid_span(data.as_chunks_mut::<4>().0, s, color.is_opaque());
}

// ---- fixed point (tiny-skia `fixed_point.rs`, `math.rs`) ----

fn left_shift(value: i32, shift: i32) -> i32 {
    ((value as u32) << shift) as i32
}

fn left_shift64(value: i64, shift: i32) -> i64 {
    ((value as u64) << shift) as i64
}

fn fdot6_round(n: i32) -> i32 {
    (n + 32) >> 6
}

fn fdot6_to_fdot16(n: i32) -> i32 {
    left_shift(n, 10)
}

fn fdot6_div(a: i32, b: i32) -> i32 {
    if i16::try_from(a).is_ok() {
        left_shift(a, 16) / b
    } else {
        let v = left_shift64(i64::from(a), 16) / i64::from(b);
        v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    }
}

fn fdot16_mul(a: i32, b: i32) -> i32 {
    ((i64::from(a) * i64::from(b)) >> 16) as i32
}

fn fdot16_round_to_i32(x: i32) -> i32 {
    (x + (1 << 15)) >> 16
}

// ---- edges (tiny-skia `edge.rs`, `edge_builder.rs`) ----

/// A line edge, or a quadratic or cubic edge with its current line (tiny-skia's `Edge`), linked
/// into the walk's list by index.
#[derive(Clone, Copy)]
struct Edge {
    prev: Option<u32>,
    next: Option<u32>,
    x: i32,
    dx: i32,
    first_y: i32,
    last_y: i32,
    winding: i8,
    curve: Option<Curve>,
}

impl Edge {
    const NONE: Edge = Edge {
        prev: None,
        next: None,
        x: 0,
        dx: 0,
        first_y: 0,
        last_y: 0,
        winding: 0,
        curve: None,
    };
}

/// A curve's forward differencing (`QuadraticEdge` or `CubicEdge`): a quad counts its lines down
/// to 0 and uses the `c*` fields up to `cddy`; a cubic counts up to 0 and uses them all.
#[derive(Clone, Copy, Default)]
struct Curve {
    quad: bool,
    curve_count: i8,
    curve_shift: u8,
    dshift: u8,
    cx: i32,
    cy: i32,
    cdx: i32,
    cdy: i32,
    cddx: i32,
    cddy: i32,
    cdddx: i32,
    cdddy: i32,
    c_last_x: i32,
    c_last_y: i32,
}

/// `LineEdge::new` at the supersampled shift.
fn line_edge(p0: Point, p1: Point) -> Option<Edge> {
    let scale = (1 << (SHIFT + 6)) as f32;
    let mut x0 = (p0.x * scale) as i32;
    let mut y0 = (p0.y * scale) as i32;
    let mut x1 = (p1.x * scale) as i32;
    let mut y1 = (p1.y * scale) as i32;
    let mut winding = 1;
    if y0 > y1 {
        std::mem::swap(&mut x0, &mut x1);
        std::mem::swap(&mut y0, &mut y1);
        winding = -1;
    }
    let top = fdot6_round(y0);
    let bottom = fdot6_round(y1);
    if top == bottom {
        return None;
    }
    let slope = fdot6_div(x1 - x0, y1 - y0);
    let dy = compute_dy(top, y0);
    Some(Edge {
        x: fdot6_to_fdot16(x0 + fdot16_mul(slope, dy)),
        dx: slope,
        first_y: top,
        last_y: bottom - 1,
        winding,
        ..Edge::NONE
    })
}

/// `LineEdge::update`.
fn line_update(e: &mut Edge, x0: i32, y0: i32, x1: i32, y1: i32) -> bool {
    let (y0, y1) = (y0 >> 10, y1 >> 10);
    let top = fdot6_round(y0);
    let bottom = fdot6_round(y1);
    if top == bottom {
        return false;
    }
    let (x0, x1) = (x0 >> 10, x1 >> 10);
    let slope = fdot6_div(x1 - x0, y1 - y0);
    let dy = compute_dy(top, y0);
    e.x = fdot6_to_fdot16(x0 + fdot16_mul(slope, dy));
    e.dx = slope;
    e.first_y = top;
    e.last_y = bottom - 1;
    true
}

fn compute_dy(top: i32, y0: i32) -> i32 {
    left_shift(top, 6) + 32 - y0
}

/// `BasicEdgeBuilder::push_line`, with its vertical-line combining. `edges[0]` is the list's
/// head, not an edge.
fn push_line(edges: &mut Vec<Edge>, p0: Point, p1: Point) {
    let Some(edge) = line_edge(p0, p1) else {
        return;
    };
    if edge.dx == 0
        && edges.len() > 1
        && let Some(last) = edges.last_mut()
        && last.curve.is_none()
    {
        match combine_vertical(&edge, last) {
            Combine::Total => {
                edges.pop();
                return;
            }
            Combine::Partial => return,
            Combine::No => {}
        }
    }
    edges.push(edge);
}

/// `BasicEdgeBuilder::build` for a quad: chopped at its y extremum, an edge per piece.
fn push_quad(edges: &mut Vec<Edge>, points: &[Point; 3]) {
    let mut mono = [Point::zero(); 5];
    let k = chop_quad_at_y_extrema(points, &mut mono);
    for i in 0..=k {
        if let Some(e) = quad_edge(&mono[i * 2..i * 2 + 3]) {
            edges.push(e);
        }
    }
}

/// `BasicEdgeBuilder::build` for a cubic: chopped at its y extrema, an edge per piece.
#[inline(always)]
fn push_cubic(edges: &mut Vec<Edge>, points: &[Point; 4]) {
    let mut mono = [Point::zero(); 10];
    let k = chop_cubic_at_y_extrema(points, &mut mono);
    for i in 0..=k {
        if let Some(e) = cubic_edge(&mono[i * 3..i * 3 + 4]) {
            edges.push(e);
        }
    }
}

enum Combine {
    No,
    Partial,
    Total,
}

/// `combine_vertical`.
fn combine_vertical(edge: &Edge, last: &mut Edge) -> Combine {
    if last.dx != 0 || edge.x != last.x {
        return Combine::No;
    }
    if edge.winding == last.winding {
        return if edge.last_y + 1 == last.first_y {
            last.first_y = edge.first_y;
            Combine::Partial
        } else if edge.first_y == last.last_y + 1 {
            last.last_y = edge.last_y;
            Combine::Partial
        } else {
            Combine::No
        };
    }
    if edge.first_y == last.first_y {
        return if edge.last_y == last.last_y {
            Combine::Total
        } else if edge.last_y < last.last_y {
            last.first_y = edge.last_y + 1;
            Combine::Partial
        } else {
            last.first_y = last.last_y + 1;
            last.last_y = edge.last_y;
            last.winding = edge.winding;
            Combine::Partial
        };
    }
    if edge.last_y == last.last_y {
        if edge.first_y > last.first_y {
            last.last_y = edge.first_y - 1;
        } else {
            last.last_y = last.first_y - 1;
            last.first_y = edge.first_y;
            last.winding = edge.winding;
        }
        return Combine::Partial;
    }
    Combine::No
}

/// `CubicEdge::new` at the supersampled shift.
fn cubic_edge(points: &[Point]) -> Option<Edge> {
    let scale = (1 << (SHIFT + 6)) as f32;
    let mut x0 = (points[0].x * scale) as i32;
    let mut y0 = (points[0].y * scale) as i32;
    let mut x1 = (points[1].x * scale) as i32;
    let mut y1 = (points[1].y * scale) as i32;
    let mut x2 = (points[2].x * scale) as i32;
    let mut y2 = (points[2].y * scale) as i32;
    let mut x3 = (points[3].x * scale) as i32;
    let mut y3 = (points[3].y * scale) as i32;

    let mut winding = 1;
    if y0 > y3 {
        std::mem::swap(&mut x0, &mut x3);
        std::mem::swap(&mut x1, &mut x2);
        std::mem::swap(&mut y0, &mut y3);
        std::mem::swap(&mut y1, &mut y2);
        winding = -1;
    }
    let top = fdot6_round(y0);
    let bot = fdot6_round(y3);
    if top == bot {
        return None;
    }

    let dx = cubic_delta_from_line(x0, x1, x2, x3);
    let dy = cubic_delta_from_line(y0, y1, y2, y3);
    let shift = (diff_to_shift(dx, dy, 2) + 1).min(MAX_COEFF_SHIFT);

    let mut up_shift = 6;
    let mut down_shift = shift + up_shift - 10;
    if down_shift < 0 {
        down_shift = 0;
        up_shift = 10 - shift;
    }

    let mut b = left_shift(3 * (x1 - x0), up_shift);
    let mut c = left_shift(3 * (x0 - x1 - x1 + x2), up_shift);
    let mut d = left_shift(x3 + 3 * (x1 - x2) - x0, up_shift);
    let cx = fdot6_to_fdot16(x0);
    let cdx = b + (c >> shift) + (d >> (2 * shift));
    let cddx = 2 * c + ((3 * d) >> (shift - 1));
    let cdddx = (3 * d) >> (shift - 1);

    b = left_shift(3 * (y1 - y0), up_shift);
    c = left_shift(3 * (y0 - y1 - y1 + y2), up_shift);
    d = left_shift(y3 + 3 * (y1 - y2) - y0, up_shift);
    let cy = fdot6_to_fdot16(y0);
    let cdy = b + (c >> shift) + (d >> (2 * shift));
    let cddy = 2 * c + ((3 * d) >> (shift - 1));
    let cdddy = (3 * d) >> (shift - 1);

    let mut e = Edge {
        winding,
        curve: Some(Curve {
            quad: false,
            curve_count: left_shift(-1, shift) as i8,
            curve_shift: shift as u8,
            dshift: down_shift as u8,
            cx,
            cy,
            cdx,
            cdy,
            cddx,
            cddy,
            cdddx,
            cdddy,
            c_last_x: fdot6_to_fdot16(x3),
            c_last_y: fdot6_to_fdot16(y3),
        }),
        ..Edge::NONE
    };
    cubic_update(&mut e).then_some(e)
}

/// `CubicEdge::update`: the next line of the flattened cubic.
fn cubic_update(e: &mut Edge) -> bool {
    let Some(mut c) = e.curve else {
        return false;
    };
    let mut success;
    let mut count = c.curve_count;
    let mut oldx = c.cx;
    let mut oldy = c.cy;
    let mut newx;
    let mut newy;
    let ddshift = c.curve_shift;
    let dshift = c.dshift;
    loop {
        count += 1;
        if count < 0 {
            newx = oldx + (c.cdx >> dshift);
            c.cdx += c.cddx >> ddshift;
            c.cddx += c.cdddx;
            newy = oldy + (c.cdy >> dshift);
            c.cdy += c.cddy >> ddshift;
            c.cddy += c.cdddy;
        } else {
            newx = c.c_last_x;
            newy = c.c_last_y;
        }
        if newy < oldy {
            newy = oldy;
        }
        success = line_update(e, oldx, oldy, newx, newy);
        oldx = newx;
        oldy = newy;
        if count == 0 || success {
            break;
        }
    }
    c.cx = newx;
    c.cy = newy;
    c.curve_count = count;
    e.curve = Some(c);
    success
}

/// `QuadraticEdge::new` at the supersampled shift.
#[inline(never)]
fn quad_edge(points: &[Point]) -> Option<Edge> {
    let scale = (1 << (SHIFT + 6)) as f32;
    let mut x0 = (points[0].x * scale) as i32;
    let mut y0 = (points[0].y * scale) as i32;
    let x1 = (points[1].x * scale) as i32;
    let y1 = (points[1].y * scale) as i32;
    let mut x2 = (points[2].x * scale) as i32;
    let mut y2 = (points[2].y * scale) as i32;
    let mut winding = 1;
    if y0 > y2 {
        std::mem::swap(&mut x0, &mut x2);
        std::mem::swap(&mut y0, &mut y2);
        winding = -1;
    }
    let top = fdot6_round(y0);
    let bottom = fdot6_round(y2);
    if top == bottom {
        return None;
    }
    let dx = (left_shift(x1, 1) - x0 - x2) >> 2;
    let dy = (left_shift(y1, 1) - y0 - y2) >> 2;
    let shift = diff_to_shift(dx, dy, SHIFT).clamp(1, MAX_COEFF_SHIFT);
    // A and B at half their value, `curve_shift` one less (tiny-skia's overflow guard).
    let half = |v: i32| left_shift(v, 16 - 6 - 1);
    let (a, b) = (half(x0 - x1 - x1 + x2), fdot6_to_fdot16(x1 - x0));
    let (cx, cdx, cddx) = (fdot6_to_fdot16(x0), b + (a >> shift), a >> (shift - 1));
    let (a, b) = (half(y0 - y1 - y1 + y2), fdot6_to_fdot16(y1 - y0));
    let (cy, cdy, cddy) = (fdot6_to_fdot16(y0), b + (a >> shift), a >> (shift - 1));
    let mut e = Edge {
        winding,
        curve: Some(Curve {
            quad: true,
            curve_count: (1 << shift) as i8,
            curve_shift: (shift - 1) as u8,
            cx,
            cy,
            cdx,
            cdy,
            cddx,
            cddy,
            c_last_x: fdot6_to_fdot16(x2),
            c_last_y: fdot6_to_fdot16(y2),
            ..Curve::default()
        }),
        ..Edge::NONE
    };
    quad_update(&mut e).then_some(e)
}

/// `QuadraticEdge::update`: the next line of the flattened quad.
fn quad_update(e: &mut Edge) -> bool {
    let Some(mut c) = e.curve else {
        return false;
    };
    let mut success;
    let mut count = c.curve_count;
    let (mut oldx, mut oldy) = (c.cx, c.cy);
    let (mut dx, mut dy) = (c.cdx, c.cdy);
    let (mut newx, mut newy);
    let shift = c.curve_shift;
    loop {
        count -= 1;
        if count > 0 {
            newx = oldx + (dx >> shift);
            dx += c.cddx;
            newy = oldy + (dy >> shift);
            dy += c.cddy;
        } else {
            newx = c.c_last_x;
            newy = c.c_last_y;
        }
        success = line_update(e, oldx, oldy, newx, newy);
        oldx = newx;
        oldy = newy;
        if count == 0 || success {
            break;
        }
    }
    c.cx = newx;
    c.cy = newy;
    c.cdx = dx;
    c.cdy = dy;
    c.curve_count = count;
    e.curve = Some(c);
    success
}

fn diff_to_shift(dx: i32, dy: i32, shift_aa: i32) -> i32 {
    let (dx, dy) = (dx.abs(), dy.abs());
    let mut dist = if dx > dy {
        dx + (dy >> 1)
    } else {
        dy + (dx >> 1)
    };
    dist = (dist + (1 << (2 + shift_aa))) >> (3 + shift_aa);
    (32 - dist.leading_zeros() as i32) >> 1
}

fn cubic_delta_from_line(a: i32, b: i32, c: i32, d: i32) -> i32 {
    let one_third = ((a * 8 - b * 15 + 6 * c + d) * 19) >> 9;
    let two_third = ((a + 6 * b - c * 15 + d * 8) * 19) >> 9;
    one_third.abs().max(two_third.abs())
}

// ---- cubic chopping (tiny-skia `path_geometry.rs`, tiny-skia-path `path_geometry.rs`) ----

/// `chop_cubic_at_y_extrema`: how many chops (0 to 2); the cubics are `dst[3i..3i + 4]`.
#[inline(never)]
pub(crate) fn chop_cubic_at_y_extrema(src: &[Point; 4], dst: &mut [Point; 10]) -> usize {
    let mut roots = [0f32; 3];
    let n = find_cubic_extrema(src[0].y, src[1].y, src[2].y, src[3].y, &mut roots);
    let t = &roots[..n];
    chop_cubic_at(src, t, dst);
    if n > 0 {
        dst[2].y = dst[3].y;
        dst[4].y = dst[3].y;
        if n == 2 {
            dst[5].y = dst[6].y;
            dst[7].y = dst[6].y;
        }
    }
    n
}

/// `chop_quad_at_y_extrema`: 0 or 1 chop; the quads are `dst[2i..2i + 3]`.
pub(crate) fn chop_quad_at_y_extrema(src: &[Point; 3], dst: &mut [Point; 5]) -> usize {
    let a = src[0].y;
    let mut b = src[1].y;
    let c = src[2].y;
    // `is_not_monotonic`.
    let ab = a - b;
    let bc = if ab < 0.0 { -(b - c) } else { b - c };
    if ab == 0.0 || bc < 0.0 {
        if let Some(t) = valid_unit_divide(a - b, a - b - b + c) {
            // `chop_quad_at`.
            let p01 = interp(src[0], src[1], t);
            let p12 = interp(src[1], src[2], t);
            *dst = [src[0], p01, interp(p01, p12, t), p12, src[2]];
            // Flatten the double extremum.
            dst[1].y = dst[2].y;
            dst[3].y = dst[2].y;
            return 1;
        }
        // No unit divide (probably underflow): force it monotonic.
        b = if (a - b).abs() < (b - c).abs() { a } else { c };
    }
    dst[0] = Point::from_xy(src[0].x, a);
    dst[1] = Point::from_xy(src[1].x, b);
    dst[2] = Point::from_xy(src[2].x, c);
    0
}

pub(crate) fn find_cubic_extrema(a: f32, b: f32, c: f32, d: f32, roots: &mut [f32; 3]) -> usize {
    let na = d - a + 3.0 * (b - c);
    let nb = 2.0 * (a - b - b + c);
    let nc = b - a;
    find_unit_quad_roots(na, nb, nc, roots)
}

#[inline(never)]
pub(crate) fn find_unit_quad_roots(a: f32, b: f32, c: f32, roots: &mut [f32; 3]) -> usize {
    if a == 0.0 {
        return match valid_unit_divide(-c, b) {
            Some(r) => {
                roots[0] = r;
                1
            }
            None => 0,
        };
    }
    let mut dr = f64::from(b) * f64::from(b) - 4.0 * f64::from(a) * f64::from(c);
    if dr < 0.0 {
        return 0;
    }
    dr = dr.sqrt();
    let r = dr as f32;
    if !r.is_finite() {
        return 0;
    }
    let q = if b < 0.0 {
        -(b - r) / 2.0
    } else {
        -(b + r) / 2.0
    };
    let mut k = 0;
    if let Some(r) = valid_unit_divide(q, a) {
        roots[k] = r;
        k += 1;
    }
    if let Some(r) = valid_unit_divide(c, q) {
        roots[k] = r;
        k += 1;
    }
    if k == 2 {
        if roots[0] > roots[1] {
            roots.swap(0, 1);
        } else if roots[0] == roots[1] {
            k -= 1;
        }
    }
    k
}

/// A ratio strictly between 0 and 1 (`NormalizedF32Exclusive`), or `None`.
pub(crate) fn valid_unit_divide(mut numer: f32, mut denom: f32) -> Option<f32> {
    if numer < 0.0 {
        numer = -numer;
        denom = -denom;
    }
    if denom == 0.0 || numer == 0.0 || numer >= denom {
        return None;
    }
    let r = numer / denom;
    (r > 0.0 && r < 1.0 && r.is_finite()).then_some(r)
}

#[inline(never)]
pub(crate) fn chop_cubic_at(src: &[Point; 4], t_values: &[f32], dst: &mut [Point; 10]) {
    if t_values.is_empty() {
        dst[..4].copy_from_slice(src);
        return;
    }
    let mut t = t_values[0];
    let mut tmp;
    let mut src = *src;
    let mut off = 0;
    for i in 0..t_values.len() {
        chop_cubic_at2(&src, t, &mut dst[off..]);
        if i == t_values.len() - 1 {
            break;
        }
        off += 3;
        tmp = [dst[off], dst[off + 1], dst[off + 2], dst[off + 3]];
        src = tmp;
        match valid_unit_divide(t_values[i + 1] - t_values[i], 1.0 - t_values[i]) {
            Some(n) => t = n,
            None => {
                dst[off + 4] = src[3];
                dst[off + 5] = src[3];
                dst[off + 6] = src[3];
                break;
            }
        }
    }
}

pub(crate) fn interp(a: Point, b: Point, t: f32) -> Point {
    Point::from_xy(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
}

#[inline(never)]
pub(crate) fn chop_cubic_at2(src: &[Point; 4], t: f32, dst: &mut [Point]) {
    let [p0, p1, p2, p3] = *src;
    let ab = interp(p0, p1, t);
    let bc = interp(p1, p2, t);
    let cd = interp(p2, p3, t);
    let abc = interp(ab, bc, t);
    let bcd = interp(bc, cd, t);
    let abcd = interp(abc, bcd, t);
    dst[0] = p0;
    dst[1] = ab;
    dst[2] = abc;
    dst[3] = abcd;
    dst[4] = bcd;
    dst[5] = cd;
    dst[6] = p3;
}

// ---- the walk (tiny-skia `scan/path.rs`) ----

/// `walk_edges`: `winding_mask` is 1 for even-odd, -1 for non-zero.
/// Steps `e` as the walk would to sub-scanline `to`: `false` when it ends before it.
fn advance(e: &mut Edge, to: i32) -> bool {
    while e.first_y < to {
        if e.last_y < to {
            // The walk reaches the line's last sub-scanline first: the curve's next line, or the
            // edge's end.
            let more = match e.curve {
                Some(Curve {
                    quad: true,
                    curve_count,
                    ..
                }) => curve_count > 0 && quad_update(e),
                Some(Curve { curve_count, .. }) => curve_count < 0 && cubic_update(e),
                None => false,
            };
            if !more {
                return false;
            }
        } else {
            e.x = e.x.wrapping_add(e.dx.wrapping_mul(to - e.first_y));
            e.first_y = to;
        }
    }
    true
}

/// Walks the edges over sub-scanlines `start_y..stop_y`, blitting from `blit_y` on (the rows
/// before it, above a strip's pixmap, are walked as the whole frame walks them, unblitted), at
/// `shift` sub-scanlines up.
#[allow(clippy::too_many_arguments)]
fn walk_edges(
    winding_mask: i32,
    start_y: i32,
    blit_y: i32,
    stop_y: i32,
    shift: i32,
    right_clip: u32,
    edges: &mut [Edge],
    blitter: &mut SuperBlitter,
) {
    let mut curr_y = start_y;
    loop {
        let blit = curr_y >= blit_y;
        let mut w = 0i32;
        let mut left = 0u32;
        let mut prev_x = edges[0].x;
        let mut curr_idx = edges[0].next.unwrap_or(0) as usize;
        while edges[curr_idx].first_y <= curr_y {
            let x = fdot16_round_to_i32(edges[curr_idx].x) as u32;
            if w & winding_mask == 0 {
                left = x;
            }
            w += i32::from(edges[curr_idx].winding);
            if blit && w & winding_mask == 0 && x > left {
                blitter.blit_h(left, (curr_y - shift) as u32, x - left);
            }
            let next_idx = edges[curr_idx].next.unwrap_or(0);
            if edges[curr_idx].last_y == curr_y {
                let more = match edges[curr_idx].curve {
                    Some(Curve {
                        quad: true,
                        curve_count,
                        ..
                    }) => curve_count > 0 && quad_update(&mut edges[curr_idx]),
                    Some(Curve { curve_count, .. }) => {
                        curve_count < 0 && cubic_update(&mut edges[curr_idx])
                    }
                    None => false,
                };
                if more {
                    let new_x = edges[curr_idx].x;
                    if new_x < prev_x {
                        backward_insert_edge_based_on_x(curr_idx, edges);
                    } else {
                        prev_x = new_x;
                    }
                } else {
                    remove_edge(curr_idx, edges);
                }
            } else {
                let new_x = edges[curr_idx].x + edges[curr_idx].dx;
                edges[curr_idx].x = new_x;
                if new_x < prev_x {
                    backward_insert_edge_based_on_x(curr_idx, edges);
                } else {
                    prev_x = new_x;
                }
            }
            curr_idx = next_idx as usize;
        }
        if blit && w & winding_mask != 0 && right_clip > left {
            blitter.blit_h(left, (curr_y - shift) as u32, right_clip - left);
        }
        curr_y += 1;
        if curr_y >= stop_y {
            break;
        }
        insert_new_edges(curr_idx, curr_y, edges);
    }
}

fn remove_edge(curr_idx: usize, edges: &mut [Edge]) {
    let (Some(prev), Some(next)) = (edges[curr_idx].prev, edges[curr_idx].next) else {
        return;
    };
    edges[prev as usize].next = Some(next);
    edges[next as usize].prev = Some(prev);
}

fn backward_insert_edge_based_on_x(curr_idx: usize, edges: &mut [Edge]) {
    let x = edges[curr_idx].x;
    let mut prev_idx = edges[curr_idx].prev.unwrap_or(0) as usize;
    while prev_idx != 0 {
        if edges[prev_idx].x > x {
            prev_idx = edges[prev_idx].prev.unwrap_or(0) as usize;
        } else {
            break;
        }
    }
    let next_idx = edges[prev_idx].next.unwrap_or(0) as usize;
    if next_idx != curr_idx {
        remove_edge(curr_idx, edges);
        insert_edge_after(curr_idx, prev_idx, edges);
    }
}

fn insert_edge_after(curr_idx: usize, after_idx: usize, edges: &mut [Edge]) {
    edges[curr_idx].prev = Some(after_idx as u32);
    edges[curr_idx].next = edges[after_idx].next;
    let after_next_idx = edges[after_idx].next.unwrap_or(0) as usize;
    edges[after_next_idx].prev = Some(curr_idx as u32);
    edges[after_idx].next = Some(curr_idx as u32);
}

fn backward_insert_start(mut prev_idx: usize, x: i32, edges: &[Edge]) -> usize {
    while let Some(prev) = edges[prev_idx].prev {
        prev_idx = prev as usize;
        if edges[prev_idx].x <= x {
            break;
        }
    }
    prev_idx
}

fn insert_new_edges(mut new_idx: usize, curr_y: i32, edges: &mut [Edge]) {
    if edges[new_idx].first_y != curr_y {
        return;
    }
    let prev_idx = edges[new_idx].prev.unwrap_or(0) as usize;
    if edges[prev_idx].x <= edges[new_idx].x {
        return;
    }
    let mut start_idx = backward_insert_start(prev_idx, edges[new_idx].x, edges);
    loop {
        let next_idx = edges[new_idx].next.unwrap_or(0) as usize;
        let mut keep_edge = false;
        loop {
            let after_idx = edges[start_idx].next.unwrap_or(0) as usize;
            if after_idx == new_idx {
                keep_edge = true;
                break;
            }
            if edges[after_idx].x >= edges[new_idx].x {
                break;
            }
            start_idx = after_idx;
        }
        if !keep_edge {
            remove_edge(new_idx, edges);
            insert_edge_after(new_idx, start_idx, edges);
        }
        start_idx = new_idx;
        new_idx = next_idx;
        if edges[new_idx].first_y != curr_y {
            break;
        }
    }
}

// ---- radial gradients (tiny-skia `shaders/radial_gradient.rs`, `shaders/gradient.rs`, the
// lowp pipeline's `seed_shader`, `transform`, `xy_to_radius`, `pad_x1`, `gradient`,
// `evenly_spaced_2_stop_gradient` and `premultiply`) ----

/// The most stops (after tiny-skia adds its dummy first and last) taken here.
pub(crate) const MAX_STOPS: usize = 8;

/// A simple radial gradient (focus on the centre, start radius 0, pad) as tiny-skia's lowp
/// pipeline evaluates it, for one fill: device pixel centre to gradient space, then the colour
/// per interval between stops.
pub(crate) struct Radial {
    /// Device to the unit gradient space (`t = |p|`).
    pub(crate) ts: geom::Transform,
    /// `pad_x1` runs (the stops are evenly spaced).
    pad: bool,
    /// `premultiply` runs (some stop is not opaque).
    pub(crate) premul: bool,
    /// Intervals: `t_values` (the first unused), factors and biases (straight RGBA).
    pub(crate) len: usize,
    pub(crate) t: [f32; MAX_STOPS + 1],
    pub(crate) f: [[f32; 4]; MAX_STOPS + 1],
    pub(crate) b: [[f32; 4]; MAX_STOPS + 1],
}

impl Radial {
    /// tiny-skia's shader for `RadialGradient::new(focus, 0, centre, r, stops, Pad, gt)` drawn
    /// with `device` (the fill's transform), when it is the simple radial this copies: the focus
    /// on the centre, `r` past the degenerate threshold, 2 to [`MAX_STOPS`] stops (positions
    /// 0..1, non-decreasing, as `draw::ts_stops` makes them; colours straight), `gt` and the
    /// combined transform invertible and finite. `None` otherwise (draw with tiny-skia).
    pub(crate) fn new(
        focus: Point,
        centre: Point,
        r: f32,
        gt: geom::Transform,
        stops: &[(f32, geom::Color)],
        device: geom::Transform,
    ) -> Option<Radial> {
        const DEGENERATE: f32 = 1.0 / (1 << 15) as f32;
        if focus != centre || r.is_nan() || r <= DEGENERATE || stops.len() < 2 {
            return None;
        }
        gt.invert()?;
        // `Gradient::new`: dummy first and last stops, positions bounded, uniform spacing.
        let mut st = [(0f32, geom::Color::TRANSPARENT); MAX_STOPS];
        let mut n = 0;
        let mut push = |s: (f32, geom::Color)| {
            let slot = st.get_mut(n)?;
            *slot = s;
            n += 1;
            Some(())
        };
        let dummy_first = stops[0].0 != 0.0;
        let dummy_last = stops[stops.len() - 1].0 != 1.0;
        if dummy_first {
            push((0.0, stops[0].1))?;
        }
        for &s in stops {
            push(s)?;
        }
        if dummy_last {
            push((1.0, stops[stops.len() - 1].1))?;
        }
        let st = &mut st[..n];
        let colors_are_opaque = st.iter().all(|s| s.1.is_opaque());
        let start_index = if dummy_first { 0 } else { 1 };
        let mut prev = 0.0f32;
        let mut uniform = true;
        let uniform_step = st[start_index].0 - prev;
        for (i, s) in st.iter_mut().enumerate().skip(start_index) {
            let curr = if i + 1 == n {
                1.0
            } else {
                1.0f32.min(s.0).max(prev)
            };
            uniform &= (uniform_step - (curr - prev)).abs() <= NEARLY_ZERO;
            s.0 = curr.clamp(0.0, 1.0);
            prev = curr;
        }

        let rgba = |c: geom::Color| [c.red(), c.green(), c.blue(), c.alpha()];
        let mut g = Radial {
            ts: geom::Transform::identity(),
            pad: uniform,
            premul: !colors_are_opaque,
            len: 0,
            t: [0.0; MAX_STOPS + 1],
            f: [[0.0; 4]; MAX_STOPS + 1],
            b: [[0.0; 4]; MAX_STOPS + 1],
        };
        if n == 2 {
            // `EvenlySpaced2StopGradient`: one interval.
            let (c0, c1) = (rgba(st[0].1), rgba(st[1].1));
            g.f[0] = std::array::from_fn(|k| c1[k] - c0[k]);
            g.b[0] = c0;
            g.len = 1;
        } else {
            let first = if st[0].1 != st[1].1 { 0 } else { 1 };
            let last = if st[n - 2].1 != st[n - 1].1 {
                n - 1
            } else {
                n - 2
            };
            let mut t_l = st[first].0;
            let mut c_l = rgba(st[first].1);
            let mut len = 0;
            let mut push_interval = |t: f32, f: [f32; 4], b: [f32; 4]| {
                g.t[len] = t;
                g.f[len] = f;
                g.b[len] = b;
                len += 1;
            };
            push_interval(0.0, [0.0; 4], c_l);
            for i in first..last {
                let t_r = st[i + 1].0;
                let c_r = rgba(st[i + 1].1);
                if t_l < t_r {
                    let f: [f32; 4] = std::array::from_fn(|k| (c_r[k] - c_l[k]) / (t_r - t_l));
                    let b = std::array::from_fn(|k| c_l[k] - f[k] * t_l);
                    push_interval(t_l.clamp(0.0, 1.0), f, b);
                }
                t_l = t_r;
                c_l = c_r;
            }
            push_interval(t_l.clamp(0.0, 1.0), [0.0; 4], c_l);
            g.len = len;
        }

        // `Shader::transform` (the painter's, when the fill has a transform), then
        // `Gradient::push_stages`: the inverse, then `points_to_unit`.
        let gt = if device.is_identity() {
            gt
        } else {
            gt.post_concat(device)
        };
        let inv_r = 1.0 / r;
        let points_to_unit =
            geom::Transform::from_translate(-focus.x, -focus.y).post_scale(inv_r, inv_r);
        let ts = gt.invert()?.post_concat(points_to_unit);
        if !ts.is_finite() {
            return None;
        }
        g.ts = ts;
        Some(g)
    }

    /// Four pixels at full coverage, device pixels `x0` to `x0 + 3` on the row whose centre is
    /// `y`: `blend(p, self.color(x, y), false, 255)` for each, with the radius of all four in
    /// one vector. The same steps as `color` and `blend` in f32 on whole numbers (as
    /// [`fill_cover`]): `x0 + 1.5` is `(x0 + 1) + 0.5` exactly for a pixel index.
    fn over4(&self, q: &mut [[u8; 4]; 4], x0: f32, y: f32) {
        let m = &self.ts;
        let (zero, one) = (F4::splat(0.0), F4::splat(1.0));
        let (k255, half, inv256) = (F4::splat(255.0), F4::splat(0.5), F4::splat(1.0 / 256.0));
        let xs = F4::load(&[x0 + 0.5, x0 + 1.5, x0 + 2.5, x0 + 3.5]);
        let nx = xs.mul(F4::splat(m.sx)).add(F4::splat(y * m.kx + m.tx));
        let ny = xs.mul(F4::splat(m.ky)).add(F4::splat(y * m.sy + m.ty));
        let mut t = nx.mul(nx).add(ny.mul(ny)).sqrt();
        if self.pad {
            t = t.max(zero).min(one);
        }
        let t = t.to_array();
        let out: [F4; 4] = std::array::from_fn(|j| {
            let t = t[j];
            let mut idx = 0;
            for &tt in &self.t[1..self.len] {
                idx += usize::from(t >= tt);
            }
            let mut c = F4::splat(t)
                .mul(F4::load(&self.f[idx]))
                .add(F4::load(&self.b[idx]))
                .max(zero)
                .min(one)
                .mul(k255)
                .add(half)
                .floor();
            let a = c.to_array()[3];
            if self.premul {
                // `div255(c a)` on the colour; alpha's own lane `(256 a + 255) >> 8`.
                c = c
                    .mul(F4::load(&[a, a, a, 256.0]))
                    .add(k255)
                    .mul(inv256)
                    .floor();
            }
            // `source_over_rgba`: `c + div255(d (255 - a))`.
            let d = F4::from_u8(&q[j]).mul(F4::splat(255.0 - a));
            c.add(d.add(k255).mul(inv256).floor())
        });
        // Whole numbers in 0..=255: `pack4` stores what `as u8` would.
        q.as_flattened_mut().copy_from_slice(&F4::pack4(out));
    }

    /// The premultiplied colour (0..255 in 16-bit lanes) at device point (`x`, `y`), a pixel
    /// centre.
    fn color(&self, x: f32, y: f32) -> [u16; 4] {
        let m = &self.ts;
        // `transform` (`mad(x, sx, mad(y, kx, tx))`), `xy_to_radius`, `pad_x1`.
        let nx = x * m.sx + (y * m.kx + m.tx);
        let ny = x * m.ky + (y * m.sy + m.ty);
        let mut t = (nx * nx + ny * ny).sqrt();
        if self.pad {
            t = t.clamp(0.0, 1.0);
        }
        // `gradient`: the interval is how many stops `t` has passed.
        let mut idx = 0;
        for &tt in &self.t[1..self.len] {
            idx += usize::from(t >= tt);
        }
        // `round_f32_to_u16`: colour clamped to 0..1, alpha not (`as` truncates). Alpha is
        // clamped here too, four channels at once: it lies between two stops' alphas, so the
        // clamp can only move it by float rounding, under half a level, which the truncation
        // after `+ 0.5` absorbs (the value stays in 0.5..255.5).
        let v = F4::splat(t)
            .mul(F4::load(&self.f[idx]))
            .add(F4::load(&self.b[idx]))
            .max(F4::splat(0.0))
            .min(F4::splat(1.0))
            .mul(F4::splat(255.0))
            .add(F4::splat(0.5))
            .to_array();
        let mut c = v.map(|v| v as u16);
        let a = c[3];
        if self.premul {
            for v in &mut c[..3] {
                *v = div255(v.wrapping_mul(a));
            }
        }
        c
    }
}

// ---- coverage and blending (`SuperBlitter`, `AlphaRuns`, the lowp pipeline) ----

/// The paint as the blitter uses it.
enum Src<'a> {
    /// The premultiplied colour, 0..255 (`push_uniform_color`), and whether it is opaque (then
    /// tiny-skia draws with source instead of source-over).
    Solid([u16; 4], bool),
    Radial(&'a Radial),
    Gradient(&'a Gradient),
}

/// The rows a [`SuperBlitter`] works in, kept with the edge list ([`Scratch`]).
#[derive(Default)]
struct Rows {
    /// The current row's spans `(x, y, width)` (`x` from `super_left`), in the order they came,
    /// held back until the row is flushed ([`SuperBlitter::flush`]).
    held: Vec<(u32, u32, u32)>,
    /// The pixel ranges full on every sub-scanline of the row, and two to work in.
    full: Vec<(usize, usize)>,
    line: Vec<(usize, usize)>,
    both: Vec<(usize, usize)>,
}

struct SuperBlitter<'a, 'p> {
    pm: &'a mut geom::PixmapMut<'p>,
    src: Src<'a>,
    /// The byte of `pm` where the tile's top left pixel starts (0 unless tiled).
    origin: usize,
    /// Current pixel row, `top - 1` when none.
    curr_iy: i32,
    width: u32,
    left: u32,
    super_left: u32,
    top: i32,
    /// The current row's coverage per pixel from `left` (`AlphaRuns::alpha`, expanded): at
    /// least `width + 1` long, and all 0 between rows.
    runs: &'a mut [u8],
    rows: &'a mut Rows,
    /// Boxes this narrow (the stars) accumulate every span as it comes: holding them costs more
    /// than it saves.
    narrow: bool,
}

impl<'a, 'p> SuperBlitter<'a, 'p> {
    /// path_aa's `SuperBlitter` over the pixel box `ir` (`left`, `top`, `width`, `height`) of
    /// the tile at byte `origin` of `pm`, with `runs` all 0 and at least `width + 1` long.
    fn new(
        pm: &'a mut geom::PixmapMut<'p>,
        src: Src<'a>,
        ir: (u32, u32, u32, u32),
        origin: usize,
        runs: &'a mut [u8],
        rows: &'a mut Rows,
    ) -> Self {
        let (left, top, width, _) = ir;
        // A gradient is shaded at the box's tile-local pixel centres (`left`, the row): on a
        // tiled pixmap `fill_path` gives each tile a paint moved to it, as tiny-skia's
        // `DrawTiler` moves the shader, so those centres are the right ones.
        rows.held.clear();
        SuperBlitter {
            pm,
            src,
            origin,
            curr_iy: top as i32 - 1,
            width,
            left,
            super_left: left << SHIFT,
            top: top as i32,
            runs,
            rows,
            narrow: width <= HOLD_MIN,
        }
    }

    /// `SuperBlitter::blit_h`: a span of sub-scanline `y`, in quarter pixels.
    fn blit_h(&mut self, mut x: u32, y: u32, mut width: u32) {
        let iy = (y >> SHIFT) as i32;
        // tiny-skia's "hack" for spans starting left of the box.
        match x.checked_sub(self.super_left) {
            Some(v) => x = v,
            None => {
                width += x;
                x = 0;
            }
        }
        if iy != self.curr_iy {
            self.flush();
            self.curr_iy = iy;
        }
        if self.narrow {
            add(self.runs, x, y, width, &[]);
        } else {
            self.rows.held.push((x, y, width));
        }
    }

    /// The span's pixels: the first, its partial coverage (`start_alpha`), the number of full
    /// pixels after it, the partial coverage of the one after those (`stop_alpha`), and the full
    /// pixels' coverage (`max_value`).
    fn parts(x: u32, y: u32, width: u32) -> (usize, u8, usize, u8, u8) {
        let start = x;
        let stop = x + width;
        let mut fb = start & MASK;
        let mut fe = stop & MASK;
        let mut n: i32 = (stop as i32 >> SHIFT) - (start as i32 >> SHIFT) - 1;
        if n < 0 {
            fb = fe - fb;
            n = 0;
            fe = 0;
        } else if fb == 0 {
            n += 1;
        } else {
            fb = SCALE - fb;
        }
        let max_value = ((1 << (8 - SHIFT)) - (((y & MASK) + 1) >> SHIFT)) as u8;
        let start_alpha = (fb << (8 - 2 * SHIFT)) as u8;
        let stop_alpha = (fe << (8 - 2 * SHIFT)) as u8;
        (
            (x >> SHIFT) as usize,
            start_alpha,
            n as usize,
            stop_alpha,
            max_value,
        )
    }

    /// Blend the finished row onto the pixmap (`blit_anti_h`) and clear it.
    ///
    /// A pixel full on all four sub-scanlines gets 64 + 64 + 64 + 63 = 255 and nothing else (on
    /// each sub-scanline the spans are disjoint, so only the span covering it adds to it): such
    /// pixels are blended at full coverage, in bulk, without accumulating them. Every other pixel
    /// gets its adds as tiny-skia makes them, in the same order.
    fn flush(&mut self) {
        if self.curr_iy < self.top {
            return;
        }
        let w = self.width as usize;
        let rows = &mut *self.rows;
        // The pixels the row's spans touch: `lo..hi`.
        let (mut lo, mut hi) = (0, w);
        rows.full.clear();
        if !self.narrow {
            (lo, hi) = (w, 0);
            for &(x, _, width) in &rows.held {
                lo = lo.min((x >> SHIFT) as usize);
                hi = hi.max(((x + width) >> SHIFT) as usize + 1);
            }
            hi = hi.min(w);
            lo = lo.min(hi);
            full_ranges(rows, w);
            for &(x, y, width) in &rows.held {
                add(self.runs, x, y, width, &rows.full);
            }
            rows.held.clear();
        }
        let row = self.curr_iy as usize;
        let stride = self.pm.width() as usize * 4;
        let start = self.origin + row * stride + self.left as usize * 4;
        let data = self.pm.data_mut();
        debug_assert!(start + w * 4 <= data.len(), "row {row} past the pixmap");
        if let Some(px) = data.get_mut(start..start + w * 4) {
            let px = px.as_chunks_mut::<4>().0;
            // `lo..hi` pixel by pixel, except the full ranges in bulk.
            let (src, left) = (&self.src, self.left as usize);
            let mut k = lo;
            for &(l, r) in &rows.full {
                partial(src, self.runs, left, &mut px[k..l], k, row);
                bulk(src, left, &mut px[l..r], l, row);
                k = r;
            }
            partial(src, self.runs, left, &mut px[k..hi], k, row);
        }
        // A stop past the box's last pixel (never blended, as in `AlphaRuns`).
        self.runs[w] = 0;
        self.curr_iy = self.top - 1;
    }
}

/// Blend `px`, the pixels from `l` of the box's row `row` (pixmap row), at their coverage in
/// `runs` (from the box's left, `left` in the pixmap), clearing it.
#[inline(always)]
fn partial(src: &Src, runs: &mut [u8], left: usize, px: &mut [[u8; 4]], l: usize, row: usize) {
    let runs = &mut runs[l..l + px.len()];
    match *src {
        Src::Solid(s, opaque) => {
            for (p, a) in px.iter_mut().zip(runs) {
                if *a != 0 {
                    blend(p, s, opaque, *a);
                    *a = 0;
                }
            }
        }
        Src::Radial(g) => {
            let y = row as f32 + 0.5;
            for (k, (p, a)) in (l..).zip(px.iter_mut().zip(runs)) {
                if *a != 0 {
                    let x = (left + k) as f32 + 0.5;
                    blend(p, g.color(x, y), false, *a);
                    *a = 0;
                }
            }
        }
        Src::Gradient(g) => {
            let y = row as f32 + 0.5;
            for (k, (p, a)) in (l..).zip(px.iter_mut().zip(runs)) {
                if *a != 0 {
                    g.blend(p, (left + k) as f32 + 0.5, y, *a);
                    *a = 0;
                }
            }
        }
    }
}

/// Blend `px`, the pixels from `l` of the box's row `row`, at full coverage (their runs were
/// never added to).
fn bulk(src: &Src, left: usize, px: &mut [[u8; 4]], l: usize, row: usize) {
    match *src {
        Src::Solid(s, opaque) => solid_span(px, s, opaque),
        Src::Radial(g) => {
            let y = row as f32 + 0.5;
            // Four pixels at a time (`Radial::over4`), the last few pixel by pixel.
            let (quads, tail) = px.as_chunks_mut::<4>();
            for (k, q) in quads.iter_mut().enumerate() {
                g.over4(q, (left + l + k * 4) as f32, y);
            }
            let t0 = l + quads.len() * 4;
            for (k, p) in (t0..).zip(tail) {
                let x = (left + k) as f32 + 0.5;
                blend(p, g.color(x, y), false, 255);
            }
        }
        Src::Gradient(g) => g.span(px, left + l, row),
    }
}

/// `rows.full`: the pixel ranges (below `w`) that every sub-scanline of the held row covers
/// fully, sorted. None when a sub-scanline has no span, or two spans of one overlap (only
/// tiny-skia's hack for a span left of the box can make that).
fn full_ranges(rows: &mut Rows, w: usize) {
    let Rows {
        held,
        full,
        line,
        both,
    } = rows;
    full.clear();
    // One span on each sub-scanline (a convex shape's row): the overlap of their full pixels.
    if let [a, b, c, d] = held[..]
        && a.1 != b.1
        && b.1 != c.1
        && c.1 != d.1
    {
        let (mut l, mut r) = (0, w);
        for (x, y, width) in [a, b, c, d] {
            let (i, start_alpha, n, _, _) = SuperBlitter::parts(x, y, width);
            let i = i + usize::from(start_alpha != 0);
            l = l.max(i);
            r = r.min(i + n);
        }
        if l < r {
            full.push((l, r));
        }
        return;
    }
    let mut lines = 0;
    let mut k = 0;
    while k < held.len() {
        let y = held[k].1;
        line.clear();
        let mut end = 0;
        while let Some(&(x, sy, width)) = held.get(k)
            && sy == y
        {
            if x < end {
                full.clear();
                return;
            }
            end = x + width;
            let (i, start_alpha, n, _, _) = SuperBlitter::parts(x, y, width);
            let l = i + usize::from(start_alpha != 0);
            let r = (l + n).min(w);
            if l < r {
                line.push((l, r));
            }
            k += 1;
        }
        if lines == 0 {
            std::mem::swap(full, line);
        } else {
            // The intersection of two sorted lists of disjoint ranges.
            both.clear();
            let (mut a, mut b) = (0, 0);
            while a < full.len() && b < line.len() {
                let (l, r) = (full[a].0.max(line[b].0), full[a].1.min(line[b].1));
                if l < r {
                    both.push((l, r));
                }
                if full[a].1 < line[b].1 {
                    a += 1;
                } else {
                    b += 1;
                }
            }
            std::mem::swap(full, both);
        }
        lines += 1;
    }
    if lines < SCALE {
        full.clear();
    }
}

/// `AlphaRuns::add` of a span, except the full pixels in `skip` (sorted, disjoint ranges).
#[inline(never)]
fn add(runs: &mut [u8], x: u32, y: u32, width: u32, skip: &[(usize, usize)]) {
    let (mut i, start_alpha, n, stop_alpha, max_value) = SuperBlitter::parts(x, y, width);
    // Every index below lies in the box (`AlphaRuns` holds its width plus one): the guards keep
    // a release build from panicking, and debug builds check they never act.
    let len = runs.len();
    if start_alpha != 0 {
        debug_assert!(i < len, "start {i} past the runs ({len})");
        if let Some(a) = runs.get_mut(i) {
            let tmp = u16::from(*a) + u16::from(start_alpha);
            *a = (tmp - (tmp >> 8)) as u8;
        }
        i += 1;
    }
    let end = i + n;
    debug_assert!(end <= len, "run {i}..{end} past the runs ({len})");
    let mut sat = |l: usize, r: usize| {
        for a in &mut runs[l.min(len)..r.min(len)] {
            let tmp = u16::from(*a) + u16::from(max_value);
            *a = (tmp - (tmp >> 8)) as u8;
        }
    };
    let mut k = i;
    if !skip.is_empty() {
        let first = skip.partition_point(|&(_, r)| r <= i);
        for &(l, r) in &skip[first..] {
            if l >= end {
                break;
            }
            sat(k, l.max(k));
            k = r.max(k);
        }
    }
    sat(k, end.max(k));
    i = end;
    debug_assert!(stop_alpha == 0 || i < len, "stop {i} past the runs ({len})");
    if stop_alpha != 0
        && let Some(a) = runs.get_mut(i)
    {
        *a = a.wrapping_add(stop_alpha);
    }
}

/// `color` premultiplied and in 0..255, as the pipeline's uniform colour holds it.
fn premultiplied(color: geom::Color) -> [u16; 4] {
    color.premultiply().to_color_u8().map(u16::from)
}

/// One pixel of tiny-skia's solid-colour fill of `s` (premultiplied, 0..255) at coverage `a` (1
/// to 255), source-over, in the lowp pipeline.
pub(crate) fn blend(p: &mut [u8; 4], s: [u16; 4], opaque: bool, a: u8) {
    let d = p.map(u16::from);
    let out: [u16; 4] = if opaque {
        if a == 255 {
            // The memset of an opaque colour.
            s
        } else {
            // Source (an opaque source-over), then `lerp_1_float`.
            let c = coverage(a);
            std::array::from_fn(|i| div255(d[i] * (255 - c) + s[i] * c))
        }
    } else if a == 255 {
        // `source_over_rgba`.
        std::array::from_fn(|i| {
            s[i].wrapping_add(div255(d[i].wrapping_mul(255u16.wrapping_sub(s[3]))))
        })
    } else {
        // `scale_1_float`, then source-over.
        let c = coverage(a);
        let s = s.map(|v| div255(v.wrapping_mul(c)));
        std::array::from_fn(|i| {
            s[i].wrapping_add(div255(d[i].wrapping_mul(255u16.wrapping_sub(s[3]))))
        })
    };
    *p = out.map(|v| v as u8);
}

/// [`blend`] of `s` at full coverage over every pixel of `px`: the opaque colour stored, or
/// source-over `s + div255(d (255 - sa))` per channel, 16 bytes at a time (the compiler makes
/// 16-bit lanes of it), the same integers as [`blend`].
fn solid_span(px: &mut [[u8; 4]], s: [u16; 4], opaque: bool) {
    let s8 = s.map(|v| v as u8);
    if opaque {
        px.fill(s8);
        return;
    }
    let k = 255 - s[3];
    let over = |d: &mut u8, c: u8| *d = c.wrapping_add(div255(u16::from(*d) * k) as u8);
    let s16: [u8; 16] = std::array::from_fn(|i| s8[i % 4]);
    let (quads, rest) = px.as_flattened_mut().as_chunks_mut::<16>();
    for q in quads {
        for (d, &c) in q.iter_mut().zip(&s16) {
            over(d, c);
        }
    }
    for (d, &c) in rest.iter_mut().zip(&s16) {
        over(d, c);
    }
}

/// The lowp pipeline's `div255`, on 16-bit lanes.
pub(crate) fn div255(v: u16) -> u16 {
    v.wrapping_add(255) >> 8
}

/// The coverage as the pipeline sees it: `current_coverage = a / 255` in f32, back to 0..255 by
/// `from_float`.
fn coverage(a: u8) -> u16 {
    COVERAGE[usize::from(a)]
}

/// [`coverage`] for every level, computed as the pipeline computes it.
const COVERAGE: [u16; 256] = {
    let mut t = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = (i as f32 * (1.0 / 255.0) * 255.0 + 0.5) as u16;
        i += 1;
    }
    t
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::Hit;
    use crate::geom::oracle::{Own, OwnMut, Ts};
    use crate::rng::Rng;
    use tiny_skia as ts;

    /// A random premultiplied background, so blending reads real destinations.
    fn background(w: u32, h: u32, rng: &mut Rng) -> ts::Pixmap {
        let mut pm = ts::Pixmap::new(w, h).unwrap();
        for p in pm.data_mut().as_chunks_mut::<4>().0 {
            let a = (rng.next() * 256.0) as u8;
            let c = |r: &mut Rng| (r.next() * (f64::from(a) + 1.0)) as u8;
            *p = [c(rng), c(rng), c(rng), a];
        }
        pm
    }

    /// The ellipse as `draw::fill` builds it for tiny-skia.
    fn ts_path(cx: f32, cy: f32, rx: f32, ry: f32) -> ts::Path {
        let mut pb = crate::geom::PathBuilder::new();
        crate::draw::ellipse(&mut pb, cx, cy, rx, ry);
        pb.finish().unwrap().ts()
    }

    struct Case {
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        ts: ts::Transform,
        color: ts::Color,
    }

    fn random_case(rng: &mut Rng, w: f32, h: f32, max_r: f32, affine: u32) -> Case {
        let r = |rng: &mut Rng, a: f64, b: f64| rng.range(a, b) as f32;
        let rx = r(rng, 0.3, f64::from(max_r));
        let ry = if rng.next() < 0.5 {
            rx
        } else {
            r(rng, 0.3, f64::from(max_r))
        };
        // The centre is near the origin and the transform's translation places it on the
        // pixmap (identity: the centre does).
        let (tx, ty) = (r(rng, 0.0, f64::from(w)), r(rng, 0.0, f64::from(h)));
        let (s1, s2, a) = (
            r(rng, 0.25, 2.0),
            r(rng, 0.25, 2.0),
            r(rng, 0.0, std::f64::consts::TAU),
        );
        let ts = match affine {
            0 => ts::Transform::identity(),
            1 => ts::Transform::from_translate(tx, ty),
            2 => ts::Transform::from_row(s1, 0.0, 0.0, s1, tx, ty),
            3 => ts::Transform::from_row(s1, 0.0, 0.0, s2, tx, ty),
            // A mirror (negative determinant).
            5 => ts::Transform::from_row(-s1, 0.0, 0.0, s2, tx, ty),
            _ => ts::Transform::from_row(
                s1 * a.cos(),
                s1 * a.sin(),
                -s1 * a.sin() + r(rng, -0.3, 0.3),
                s1 * a.cos(),
                tx,
                ty,
            ),
        };
        let (cx, cy) = if affine == 0 {
            (tx, ty)
        } else {
            (r(rng, -2.0, 2.0), r(rng, -2.0, 2.0))
        };
        let alpha = if rng.next() < 0.2 {
            1.0
        } else {
            r(rng, 0.0, 1.0)
        };
        Case {
            cx,
            cy,
            rx,
            ry,
            ts,
            color: ts::Color::from_rgba(
                r(rng, 0.0, 1.0),
                r(rng, 0.0, 1.0),
                r(rng, 0.0, 1.0),
                alpha,
            )
            .unwrap(),
        }
    }

    /// Pixels (and channels) that differ from tiny-skia, and the largest difference, over
    /// `count` random ellipses each drawn on its own random background.
    /// With `gradient`, each ellipse is filled with a random radial gradient instead (2 to 5
    /// stops, offsets inside or at the ends, repeated colours, random alphas; the gradient on the
    /// ellipse's box as SVG's objectBoundingBox makes it, or on user space).
    fn compare(seed: f64, count: usize, max_r: f32, gradient: bool) -> (usize, usize, usize, u8) {
        // Room for the largest ellipses, scaled by up to 2.
        let side = (max_r * 5.0).max(96.0) as u32;
        let (w, h) = (side, side - 16);
        // Radial gradients also meet a mirror (`random_case`'s kind 5).
        let kinds = if gradient { 6 } else { 5 };
        let mut rng = Rng::new(seed);
        let (mut drawn, mut px, mut ch, mut max) = (0, 0, 0, 0u8);
        for i in 0..count {
            let c = random_case(&mut rng, w as f32, h as f32, max_r, i as u32 % kinds);
            let bg = background(w, h, &mut rng);
            let (shader, mine) = if gradient {
                let (shader, g) = random_radial(&mut rng, &c);
                (shader, Paint::Radial(g))
            } else {
                (ts::Shader::SolidColor(c.color), Paint::Solid(c.color.own()))
            };
            let max_side = if gradient {
                MAX_RADIAL_SIDE
            } else {
                MAX_SOLID_SIDE
            };
            let Some(o) =
                Outline::ellipse_within(c.cx, c.cy, c.rx, c.ry, c.ts.own(), w, h, max_side)
            else {
                continue;
            };
            drawn += 1;
            let mut want = bg.clone();
            let paint = ts::Paint {
                shader,
                anti_alias: true,
                ..ts::Paint::default()
            };
            want.fill_path(
                &ts_path(c.cx, c.cy, c.rx, c.ry),
                &paint,
                ts::FillRule::Winding,
                c.ts,
                None,
            );
            let mut got = bg.clone();
            fill(&mut got.own_mut(), &o, &mine);
            for (g, x) in got
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .zip(want.data().as_chunks::<4>().0)
            {
                let d = g.iter().zip(x).map(|(a, b)| a.abs_diff(*b));
                let n = d.clone().filter(|&v| v > 0).count();
                if n > 0 {
                    px += 1;
                    ch += n;
                    max = max.max(d.max().unwrap_or(0));
                }
            }
        }
        (drawn, px, ch, max)
    }

    /// usvg's outline built with the reference arc code (`arc::tests::reference`, the kurbo port
    /// before round 10): the start point and the segments' points, untransformed.
    fn reference_outline(cx: f32, cy: f32, rx: f32, ry: f32) -> (Point, Vec<Seg>) {
        let start = Point::from_xy(cx + rx, cy);
        let mut segs = Vec::new();
        let mut last = start;
        for (x, y) in [(cx, cy + ry), (cx - rx, cy), (cx, cy - ry), (cx + rx, cy)] {
            let curved = crate::arc::tests::reference::to_cubics(
                (f64::from(last.x), f64::from(last.y)),
                (f64::from(x), f64::from(y)),
                (f64::from(rx), f64::from(ry)),
                0.0,
                false,
                true,
                0.1,
                |p1, p2, p| {
                    let pt = |q: (f64, f64)| Point::from_xy(q.0 as f32, q.1 as f32);
                    segs.push(Seg::Cubic(pt(p1), pt(p2), pt(p)));
                },
            );
            if !curved {
                segs.push(Seg::Line(Point::from_xy(x, y)));
            }
            // An arc of non-finite numbers can make no cubics: the last point stays.
            if let Some(&(Seg::Line(p) | Seg::Cubic(_, _, p))) = segs.last() {
                last = p;
            }
        }
        (start, segs)
    }

    /// Points as bits, so NaN and signed zeros compare too.
    fn point_bits(start: Point, segs: &[Seg]) -> Vec<(u32, u32)> {
        let mut v = vec![(start.x.to_bits(), start.y.to_bits())];
        for s in segs {
            match *s {
                Seg::Line(p) => v.push((p.x.to_bits(), p.y.to_bits())),
                Seg::Cubic(a, b, c) => {
                    v.extend([a, b, c].map(|p| (p.x.to_bits(), p.y.to_bits())));
                }
            }
        }
        v
    }

    /// The outlines `Outline::ellipse` and `draw::ellipse` build equal the reference arc code's,
    /// bit for bit: random small and large ellipses under every transform kind, and odd centres
    /// and radii (zero, subnormal, huge; infinite and NaN, which `Outline::ellipse` declines).
    #[test]
    fn outlines_match_the_reference_arcs() {
        let mut rng = Rng::new(12.0);
        // Huge radii are left out: they make millions of cubics (kurbo's error bound).
        let odd = [0.0, -0.0, 1e-40, 1e-3, 1e5, f32::INFINITY, f32::NAN];
        let (mut raster, mut paths) = (0, 0);
        for i in 0..20_000u32 {
            let mut c = random_case(
                &mut rng,
                300.0,
                200.0,
                [6.0, 63.0, 400.0][i as usize % 3],
                i % 5,
            );
            if i % 7 == 0 {
                let mut pick = || odd[(rng.next() * odd.len() as f64) as usize];
                match i % 4 {
                    0 => c.cx = pick(),
                    1 => c.cy = pick(),
                    2 => c.rx = pick(),
                    _ => (c.rx, c.ry) = (pick(), pick()),
                }
            }
            let (start, segs) = reference_outline(c.cx, c.cy, c.rx, c.ry);
            let mut pb = crate::geom::PathBuilder::new();
            crate::draw::ellipse(&mut pb, c.cx, c.cy, c.rx, c.ry);
            if let Some(path) = pb.finish() {
                let got: Vec<(u32, u32)> = path
                    .points()
                    .iter()
                    .map(|p| (p.x.to_bits(), p.y.to_bits()))
                    .collect();
                assert_eq!(got, point_bits(start, &segs), "draw::ellipse {i}");
                paths += 1;
            }
            // `draw::fill`'s guard.
            if !(c.rx > 0.0 && c.ry > 0.0) {
                continue;
            }
            if ![c.cx, c.cy, c.rx, c.ry].iter().all(|v| v.is_finite()) {
                let o = Outline::ellipse(c.cx, c.cy, c.rx, c.ry, c.ts.own(), 300, 200);
                assert!(o.is_none(), "Outline::ellipse {i}");
                continue;
            }
            if let Some(o) = Outline::ellipse(c.cx, c.cy, c.rx, c.ry, c.ts.own(), 300, 200) {
                let mut want = Outline {
                    start,
                    segs: [Seg::Line(start); MAX_SEGS],
                    n_segs: segs.len(),
                    ir: (0, 0, 0, 0),
                    area: 0.0,
                };
                want.segs[..segs.len()].copy_from_slice(&segs);
                want.map(c.ts.own());
                assert_eq!(
                    point_bits(o.start, &o.segs[..o.n_segs]),
                    point_bits(want.start, &want.segs[..want.n_segs]),
                    "Outline::ellipse {i}"
                );
                raster += 1;
            }
        }
        assert!(raster > 5_000 && paths > 15_000, "{raster} {paths}");
    }

    /// The micro-rasteriser draws tiny-skia's bytes: thousands of random small ellipses (radii
    /// 0.3 to the size limit, sub-pixel centres, opacities including opaque, identity,
    /// translate, scale, non-uniform scale, and rotation with skew) on random backgrounds.
    #[test]
    fn matches_tiny_skia_on_random_small_ellipses() {
        let (drawn, px, ch, max) = compare(7.0, 6000, 6.0, false);
        println!("radius to 6: {drawn} drawn, {px} pixels ({ch} channels) differ, max {max}");
        assert!(drawn > 4000, "{drawn}");
        assert_eq!((px, max), (0, 0));
        let (drawn, px, ch, max) = compare(11.0, 1500, MAX_SIDE as f32 / 2.0 - 1.0, false);
        println!("radius to max: {drawn} drawn, {px} pixels ({ch} channels) differ, max {max}");
        assert!(drawn > 50, "{drawn}");
        assert_eq!((px, max), (0, 0));
    }

    /// Fills reuse the thread's edge list ([`Scratch`]): small ellipses drawn
    /// right after rotated, skewed ones with the most edges (and the reverse) still draw
    /// tiny-skia's bytes.
    #[test]
    fn reused_edges_match_tiny_skia() {
        let (w, h) = (300, 284);
        let mut rng = Rng::new(19.0);
        let (mut drawn, mut most) = (0, 0);
        for i in 0..3000 {
            let (max_r, kind) = if i % 2 == 0 { (55.0, 4) } else { (2.5, i % 4) };
            let c = random_case(&mut rng, w as f32, h as f32, max_r, kind);
            let Some(o) =
                Outline::ellipse_within(c.cx, c.cy, c.rx, c.ry, c.ts.own(), w, h, MAX_SIDE)
            else {
                continue;
            };
            most = most.max(o.n_segs);
            let bg = background(w, h, &mut rng);
            let mut want = bg.clone();
            let paint = ts::Paint {
                shader: ts::Shader::SolidColor(c.color),
                anti_alias: true,
                ..ts::Paint::default()
            };
            let path = ts_path(c.cx, c.cy, c.rx, c.ry);
            want.fill_path(&path, &paint, ts::FillRule::Winding, c.ts, None);
            let mut got = bg;
            fill(&mut got.own_mut(), &o, &Paint::Solid(c.color.own()));
            assert!(got.data() == want.data(), "case {i}");
            drawn += 1;
        }
        assert!(drawn > 2000 && most >= 4, "{drawn} {most}");
    }

    /// Large solid ellipses (boxes past [`MAX_SIDE`], up to about 1,000 pixels a side; the
    /// nebula's haze is 100 to 260 on its grid): tiny-skia's bytes, the full-coverage spans in
    /// bulk included, translucent and opaque.
    #[test]
    fn matches_tiny_skia_on_random_large_solid_ellipses() {
        let (drawn, px, ch, max) = compare(17.0, 300, 250.0, false);
        println!("radius to 250: {drawn} drawn, {px} pixels ({ch} channels) differ, max {max}");
        assert!(drawn > 150, "{drawn}");
        assert_eq!((px, max), (0, 0));
    }

    /// The same for radial gradients (the nebula's star glows): tiny-skia's bytes.
    #[test]
    fn matches_tiny_skia_on_random_radial_ellipses() {
        let (drawn, px, ch, max) = compare(13.0, 4000, 127.0, true);
        println!("radial: {drawn} drawn, {px} pixels ({ch} channels) differ, max {max}");
        assert!(drawn > 500, "{drawn}");
        assert_eq!((px, max), (0, 0));
        // Large ones, past the old 256-pixel limit (the nebula's core at full resolution).
        let (drawn, px, ch, max) = compare(43.0, 200, 600.0, true);
        println!("large radial: {drawn} drawn, {px} pixels ({ch} channels) differ, max {max}");
        assert!(drawn > 100, "{drawn}");
        assert_eq!((px, max), (0, 0));
    }

    /// A random radial gradient for `c` as tiny-skia's shader and as [`Radial`].
    fn random_radial(rng: &mut Rng, c: &Case) -> (ts::Shader<'static>, Radial) {
        // 2 to `MAX_STOPS` stops, as many as the guard takes.
        let n = 2 + (rng.next() * (MAX_STOPS - 1) as f64) as usize;
        let mut offsets: Vec<f32> = (0..n).map(|_| rng.next() as f32).collect();
        offsets.sort_by(f32::total_cmp);
        if rng.next() < 0.5 {
            offsets[0] = 0.0;
        }
        if rng.next() < 0.5 {
            offsets[n - 1] = 1.0;
        }
        // The guard counts tiny-skia's dummy end stops too: with more than it holds, the ends
        // sit on 0 and 1 (no dummies).
        let dummies = usize::from(offsets[0] != 0.0) + usize::from(offsets[n - 1] != 1.0);
        if n + dummies > MAX_STOPS {
            offsets[0] = 0.0;
            offsets[n - 1] = 1.0;
        }
        let mut colors: Vec<ts::Color> = (0..n)
            .map(|_| {
                let v = |r: &mut Rng| r.next() as f32;
                let a = if rng.next() < 0.2 { 1.0 } else { v(rng) };
                ts::Color::from_rgba(v(rng), v(rng), v(rng), a).unwrap()
            })
            .collect();
        if rng.next() < 0.3 {
            colors[1] = colors[0];
        }
        let stops: Vec<(f32, ts::Color)> = offsets.iter().copied().zip(colors).collect();
        let (gt, centre, r) = if rng.next() < 0.7 {
            // objectBoundingBox: the unit square on the ellipse's box.
            (
                ts::Transform::from_row(2.0 * c.rx, 0.0, 0.0, 2.0 * c.ry, c.cx - c.rx, c.cy - c.ry),
                ts::Point::from_xy(0.5, 0.5),
                0.5,
            )
        } else {
            (
                ts::Transform::identity(),
                ts::Point::from_xy(c.cx, c.cy),
                c.rx.max(c.ry) * rng.range(0.5, 1.5) as f32,
            )
        };
        let shader = ts::RadialGradient::new(
            centre,
            0.0,
            centre,
            r,
            stops
                .iter()
                .map(|&(o, c)| ts::GradientStop::new(o, c))
                .collect(),
            ts::SpreadMode::Pad,
            gt,
        )
        .unwrap();
        let own: Vec<_> = stops.iter().map(|&(o, c)| (o, c.own())).collect();
        let g = Radial::new(centre.own(), centre.own(), r, gt.own(), &own, c.ts.own()).unwrap();
        (shader, g)
    }

    /// A rect that covers the whole pixmap, filled with a simple radial gradient (the nebula's
    /// sky on the coarse cells): tiny-skia's bytes, for rects exactly on the pixmap's edges and
    /// past them, scaled and translated (the cells' half scale among them), gradients on the
    /// rect's box and in user space, on random backgrounds.
    #[test]
    fn covering_radial_matches_tiny_skia() {
        let mut rng = Rng::new(17.0);
        let mut checked = 0;
        for i in 0..400 {
            let w = 1 + (rng.next() * 300.0) as u32;
            let h = 1 + (rng.next() * 200.0) as u32;
            let (sx, sy) = match i % 4 {
                0 => (1.0, 1.0),
                1 => (0.5, 0.5),
                2 => (rng.range(0.25, 2.0) as f32, rng.range(0.25, 2.0) as f32),
                _ => {
                    let s = rng.range(0.25, 2.0) as f32;
                    (s, s)
                }
            };
            let (tx, ty) = (rng.range(-20.0, 20.0) as f32, rng.range(-20.0, 20.0) as f32);
            let ts = ts::Transform::from_row(sx, 0.0, 0.0, sy, tx, ty);
            // The user rect mapping onto the pixmap, grown by a margin (none half the time).
            let grow = |r: &mut Rng| {
                if r.next() < 0.5 {
                    0.0
                } else {
                    r.range(0.0, 30.0) as f32
                }
            };
            let (l, t, r, b) = (
                grow(&mut rng),
                grow(&mut rng),
                grow(&mut rng),
                grow(&mut rng),
            );
            let x0 = (-l - tx) / sx;
            let y0 = (-t - ty) / sy;
            let x1 = (w as f32 + r - tx) / sx;
            let y1 = (h as f32 + b - ty) / sy;
            let (rw, rh) = (x1 - x0, y1 - y0);
            let Some(rect) = ts::Rect::from_xywh(x0, y0, rw, rh) else {
                continue;
            };
            if !covers(rect.own(), ts.own(), w, h) {
                continue;
            }
            let c = Case {
                cx: x0 + rw / 2.0,
                cy: y0 + rh / 2.0,
                rx: rw / 2.0,
                ry: rh / 2.0,
                ts,
                color: ts::Color::BLACK,
            };
            let (shader, g) = if i % 2 == 0 {
                // Two stops at 0 and 1 (the sky's case, four pixels at a time).
                let v = |r: &mut Rng| r.next() as f32;
                let mut col = || {
                    let a = if rng.next() < 0.3 { 1.0 } else { v(&mut rng) };
                    ts::Color::from_rgba(v(&mut rng), v(&mut rng), v(&mut rng), a).unwrap()
                };
                let stops = [(0.0, col()), (1.0, col())];
                let centre = ts::Point::from_xy(c.cx + rw * 0.2, c.cy - rh * 0.1);
                let r = rw.max(rh) * 0.8;
                let shader = ts::RadialGradient::new(
                    centre,
                    0.0,
                    centre,
                    r,
                    stops
                        .iter()
                        .map(|&(o, c)| ts::GradientStop::new(o, c))
                        .collect(),
                    ts::SpreadMode::Pad,
                    ts::Transform::identity(),
                )
                .unwrap();
                let own: Vec<_> = stops.iter().map(|&(o, c)| (o, c.own())).collect();
                let g = Radial::new(
                    centre.own(),
                    centre.own(),
                    r,
                    crate::geom::Transform::identity(),
                    &own,
                    ts.own(),
                );
                assert_eq!(g.as_ref().map(|g| g.len), Some(1));
                (shader, g.unwrap())
            } else {
                random_radial(&mut rng, &c)
            };
            let bg = background(w, h, &mut rng);
            let mut want = bg.clone();
            let paint = ts::Paint {
                shader,
                anti_alias: true,
                ..ts::Paint::default()
            };
            want.fill_path(
                &ts::PathBuilder::from_rect(rect),
                &paint,
                ts::FillRule::Winding,
                ts,
                None,
            );
            let mut got = bg.clone();
            fill_cover(&mut got.own_mut(), &g, None);
            assert!(
                got.data() == want.data(),
                "case {i}: {w}x{h} {ts:?} {rect:?}"
            );
            // Over an opaque colour that fills the pixmap: drawn without reading it, the same
            // bytes as filling it first (the sky over the nebula's background).
            let u =
                ts::Color::from_rgba(rng.next() as f32, rng.next() as f32, rng.next() as f32, 1.0)
                    .unwrap();
            let mut want = bg.clone();
            want.fill(u);
            want.fill_path(
                &ts::PathBuilder::from_rect(rect),
                &paint,
                ts::FillRule::Winding,
                ts,
                None,
            );
            let mut got = bg.clone();
            let u = u.premultiply().to_color_u8();
            let u = [u.red(), u.green(), u.blue(), u.alpha()];
            fill_cover(&mut got.own_mut(), &g, Some(u));
            assert!(got.data() == want.data(), "case {i} over {u:?}");
            checked += 1;
        }
        assert!(checked > 300, "{checked}");
        // Not covering: a rect a pixel short of an edge, or a rotated one.
        let id = ts::Transform::identity();
        let rect = |x, y, w, h| ts::Rect::from_xywh(x, y, w, h).unwrap();
        assert!(covers((rect(0.0, 0.0, 40.0, 30.0)).own(), id.own(), 40, 30));
        assert!(!covers(
            (rect(0.0, 0.0, 39.5, 30.0)).own(),
            id.own(),
            40,
            30
        ));
        assert!(!covers(
            (rect(0.25, 0.0, 40.0, 30.0)).own(),
            id.own(),
            40,
            30
        ));
        assert!(!covers(
            (rect(-9.0, -9.0, 60.0, 50.0)).own(),
            ts::Transform::from_rotate(1.0).own(),
            40,
            30
        ));
        assert!(!covers(
            (rect(0.0, 0.0, 9000.0, 30.0)).own(),
            id.own(),
            9000,
            30
        ));
    }

    /// Outside its case it declines: a box past the pixmap edge, past [`MAX_SIDE`], or on a
    /// pixmap tiny-skia would tile.
    #[test]
    fn declines_what_it_does_not_copy() {
        let id = ts::Transform::identity();
        assert!(Outline::ellipse(10.0, 10.0, 3.0, 3.0, id.own(), 40, 40).is_some());
        assert!(Outline::ellipse(1.0, 10.0, 3.0, 3.0, id.own(), 40, 40).is_none());
        assert!(Outline::ellipse(38.0, 10.0, 3.0, 3.0, id.own(), 40, 40).is_none());
        assert!(Outline::ellipse(100.0, 100.0, 63.0, 3.0, id.own(), 400, 400).is_some());
        assert!(Outline::ellipse(100.0, 100.0, 65.0, 3.0, id.own(), 400, 400).is_none());
        assert!(Outline::ellipse(10.0, 10.0, 3.0, 3.0, id.own(), 9000, 40).is_none());
        // A solid colour's limit is the pixmap.
        let solid = |cx, rx, w| {
            Outline::ellipse_within(cx, 100.0, rx, 3.0, id.own(), w, 400, MAX_SOLID_SIDE)
        };
        assert!(solid(1000.0, 999.0, 2000).is_some());
        assert!(solid(1000.0, 1001.0, 2000).is_none());
        assert!(solid(100.0, 3.0, 9000).is_none());
        // A simple radial's limit is `MAX_RADIAL_SIDE`, the pixmap too.
        let radial = |rx| {
            Outline::ellipse_within(200.0, 200.0, rx, 3.0, id.own(), 400, 400, MAX_RADIAL_SIDE)
        };
        assert!(radial(199.0).is_some());
        assert!(radial(201.0).is_none());
    }

    /// Fixed large and edge cases against tiny-skia, solid colours at alpha 0.5, 1 and 0.013 on
    /// random backgrounds: an ellipse spanning an 8191-pixel pixmap edge to edge (its box ends
    /// on the pixmap's right and bottom), a rotated 8180-pixel one, mirrors in x and in y, a
    /// skewed one on 2000x2000, a 0.3-pixel one, and boxes one pixel inside each edge at
    /// fractional offsets. A box that rounds out to 2001 on a 2000-wide pixmap is declined, and
    /// `draw::fill` then draws tiny-skia's bytes.
    #[test]
    fn matches_tiny_skia_on_fixed_large_and_edge_ellipses() {
        let mut rng = Rng::new(23.0);
        let alphas = [0.5, 1.0, 0.013];
        let mut check = |cx: f32, cy: f32, rx: f32, ry: f32, ts: ts::Transform, w: u32, h: u32| {
            let o = Outline::ellipse_within(cx, cy, rx, ry, ts.own(), w, h, MAX_SOLID_SIDE);
            let o = o.unwrap_or_else(|| panic!("declined {cx} {cy} {rx} {ry} {ts:?} {w}x{h}"));
            for a in alphas {
                let color = ts::Color::from_rgba(0.8, 0.3, 0.6, a).unwrap();
                let bg = background(w, h, &mut rng);
                let mut want = bg.clone();
                let paint = ts::Paint {
                    shader: ts::Shader::SolidColor(color),
                    anti_alias: true,
                    ..ts::Paint::default()
                };
                let path = ts_path(cx, cy, rx, ry);
                want.fill_path(&path, &paint, ts::FillRule::Winding, ts, None);
                let mut got = bg.clone();
                fill(&mut got.own_mut(), &o, &Paint::Solid(color.own()));
                assert!(
                    got.data() == want.data(),
                    "{cx} {cy} {rx} {ry} {ts:?} {w}x{h} alpha {a}"
                );
            }
            o.ir
        };
        let id = ts::Transform::identity();
        // Edge to edge on 8191 (tiny-skia's largest untiled side): the box is the whole pixmap.
        let ir = check(4095.5, 20.0, 4095.5, 19.5, id, 8191, 40);
        assert_eq!((ir.0 + ir.2, ir.1 + ir.3), (8191, 40));
        // Rotated, about 8180 pixels long and a few dozen tall.
        let a = 0.003f32;
        let rot = ts::Transform::from_row(a.cos(), a.sin(), -a.sin(), a.cos(), 4095.5, 32.0);
        let ir = check(0.0, 0.0, 4090.0, 3.5, rot, 8191, 64);
        assert!(ir.2 > 8170, "{ir:?}");
        // Mirrors in one axis.
        let fx = ts::Transform::from_row(-1.0, 0.0, 0.0, 1.0, 300.0, 0.0);
        check(120.3, 40.2, 110.0, 30.7, fx, 300, 80);
        let fy = ts::Transform::from_row(1.0, 0.0, 0.0, -1.0, 0.0, 80.0);
        check(150.6, 39.9, 140.2, 35.1, fy, 300, 80);
        // Skewed, on 2000x2000.
        let skew = ts::Transform::from_row(1.0, 0.3, 0.3, 1.0, 1000.0, 1000.0);
        let ir = check(0.0, 0.0, 850.0, 850.0, skew, 2000, 2000);
        assert!(ir.2 > 1700 && ir.3 > 1700, "{ir:?}");
        // Sub-pixel.
        check(10.37, 6.61, 0.3, 0.3, id, 20, 12);
        // One pixel inside each edge, at fractional offsets.
        let (w, h) = (240u32, 60u32);
        for f in [0.0f32, 0.25, 0.5, 0.999] {
            let (rx, ry) = (100.0, 20.0);
            check(1.0 + f + rx, 30.0, rx, ry, id, w, h); // left
            check(120.0, 1.0 + f + ry, rx, ry, id, w, h); // top
            check(w as f32 - 1.0 - f - rx, 30.0, rx, ry, id, w, h); // right
            check(120.0, h as f32 - 1.0 - f - ry, rx, ry, id, w, h); // bottom
        }
        // The box rounds out to 2001 on a 2000-wide pixmap: declined, tiny-skia draws it.
        let (cx, rx) = (1000.5, 1000.2);
        assert!(
            Outline::ellipse_within(cx, 10.0, rx, 8.0, id.own(), 2000, 20, MAX_SOLID_SIDE)
                .is_none()
        );
        for a in alphas {
            let color = [0.8, 0.3, 0.6, a];
            let bg = background(2000, 20, &mut rng);
            let mut want = bg.clone();
            let paint = ts::Paint {
                shader: ts::Shader::SolidColor(ts::Color::from_rgba(0.8, 0.3, 0.6, a).unwrap()),
                anti_alias: true,
                ..ts::Paint::default()
            };
            want.fill_path(
                &ts_path(cx, 10.0, rx, 8.0),
                &paint,
                ts::FillRule::Winding,
                id,
                None,
            );
            let mut got = bg.clone();
            let shape = crate::cmd::Shape::Ellipse {
                cx,
                cy: 10.0,
                rx,
                ry: 8.0,
            };
            let opts = crate::cmd::DrawOpts::default();
            let solid = crate::cmd::Paint::Solid(color);
            crate::draw::fill(&mut got.own_mut(), &shape, &solid, &opts, id.own());
            assert!(got.data() == want.data(), "fallback alpha {a}");
        }
    }

    /// One row of spans `(x, y, width)` (quarter pixels from the box's left; `y` the
    /// sub-scanline) accumulated as tiny-skia's `AlphaRuns::add` does, in order, then blended
    /// pixel by pixel: the reference for [`SuperBlitter`]'s held spans and full pixels.
    fn reference_row(px: &mut [[u8; 4]], spans: &[(u32, u32, u32)], s: [u16; 4], opaque: bool) {
        let mut runs = vec![0u8; px.len() + 1];
        for &(x, y, width) in spans {
            let (start, stop) = (x, x + width);
            let (mut fb, mut fe) = (start & MASK, stop & MASK);
            let mut n = (stop as i32 >> SHIFT) - (start as i32 >> SHIFT) - 1;
            if n < 0 {
                fb = fe - fb;
                n = 0;
                fe = 0;
            } else if fb == 0 {
                n += 1;
            } else {
                fb = SCALE - fb;
            }
            let max_value = (64 - (((y & MASK) + 1) >> SHIFT)) as u16;
            let mut i = (x >> SHIFT) as usize;
            let sat = |a: &mut u8, v: u16| {
                let t = u16::from(*a) + v;
                *a = (t - (t >> 8)) as u8;
            };
            if fb != 0 {
                sat(&mut runs[i], (fb << 4) as u16);
                i += 1;
            }
            for a in &mut runs[i..i + n as usize] {
                sat(a, max_value);
            }
            i += n as usize;
            if fe != 0 {
                runs[i] = runs[i].wrapping_add((fe << 4) as u8);
            }
        }
        for (p, &a) in px.iter_mut().zip(&runs) {
            if a != 0 {
                blend(p, s, opaque, a);
            }
        }
    }

    /// [`SuperBlitter`] against [`reference_row`] on random rows: 0 to 3 spans per sub-scanline
    /// (left to right, some touching, so adds overflow and saturate, a few overlapping, as
    /// tiny-skia's hack for a span left of the box can make them), sub-scanlines left out, spans
    /// within one pixel, full rows with one or several spans a sub-scanline; translucent and
    /// opaque colours.
    #[test]
    fn held_spans_match_the_runs() {
        let mut rng = Rng::new(5.0);
        let (w, h) = (40u32, 6u32);
        let (mut rows, mut full_rows) = (0, 0);
        for case in 0..3000 {
            let mut bg = background(w, h, &mut rng);
            let mut want = bg.clone();
            let a = if case % 3 == 0 {
                1.0
            } else {
                rng.next() as f32
            };
            let c = ts::Color::from_rgba(0.9, 0.4, 0.2, a).unwrap();
            let (s, opaque) = (premultiplied(c.own()), c.is_opaque());
            let mut spans = Vec::new();
            for y in 0..(h << SHIFT) {
                // Mostly one span (the held case), sometimes none or several.
                let k = match rng.next() {
                    v if v < 0.6 => 1,
                    v if v < 0.7 => 0,
                    v if v < 0.9 => 2,
                    _ => 3,
                };
                let mut x = (rng.next() * 40.0) as u32;
                for _ in 0..k {
                    let width =
                        1 + (rng.next() * if rng.next() < 0.3 { 4.0 } else { 120.0 }) as u32;
                    if x + width > w << SHIFT {
                        break;
                    }
                    spans.push((x, y, width));
                    // The next span starts where this one ends, or later; rarely before.
                    x += width + (rng.next() * 3.0) as u32 * (rng.next() * 6.0) as u32;
                    if rng.next() < 0.03 {
                        x = x.saturating_sub(1 + (rng.next() * 12.0) as u32);
                    }
                }
            }
            for iy in 0..h {
                let row: Vec<_> = spans
                    .iter()
                    .copied()
                    .filter(|s| s.1 >> SHIFT == iy)
                    .collect();
                let px = &mut want.data_mut()[(iy * w * 4) as usize..((iy + 1) * w * 4) as usize];
                reference_row(px.as_chunks_mut::<4>().0, &row, s, opaque);
                rows += 1;
                full_rows +=
                    usize::from(row.len() == 4 && row.windows(2).all(|p| p[0].1 != p[1].1));
            }
            let mut pm = bg.own_mut();
            let (mut runs, mut rows) = ([0; MAX_SIDE as usize + 1], Rows::default());
            let ir = (0, 0, w, h);
            let mut b =
                SuperBlitter::new(&mut pm, Src::Solid(s, opaque), ir, 0, &mut runs, &mut rows);
            assert!(!b.narrow);
            for &(x, y, width) in &spans {
                b.blit_h(x, y, width);
            }
            b.flush();
            assert_eq!(bg.data(), want.data(), "case {case}");
        }
        assert!(full_rows > 1000 && rows > 10_000, "{full_rows} {rows}");
    }

    /// A centre that is not finite, or axis ends that overflow, give no outline (and no panic):
    /// `f32::max` and `min` skip NaN, so the size check alone lets a NaN end through, and its
    /// arcs make no cubics. The decoder rejects non-finite numbers, so render never gets here.
    #[test]
    fn declines_non_finite_ends() {
        let id = ts::Transform::identity();
        let skew = ts::Transform::from_row(1.0, 0.0, 0.0, 1.0, 5.0, 5.0);
        let (nan, inf) = (f32::NAN, f32::INFINITY);
        for (cx, cy, rx, ry, t) in [
            (nan, 10.0, 3.0, 3.0, id),
            (10.0, nan, 3.0, 3.0, id),
            (nan, nan, 3.0, 3.0, id),
            (inf, 10.0, 3.0, 3.0, id),
            (10.0, -inf, 3.0, 3.0, id),
            (nan, 10.0, 3.0, 3.0, skew),
            // Finite, but `cy + ry` overflows: the end is infinite, and `inf * 0` makes its x NaN.
            (10.0, 3e38, 3.0, 3e38, skew),
        ] {
            assert!(
                Outline::ellipse(cx, cy, rx, ry, t.own(), 40, 40).is_none(),
                "{cx} {cy} {rx} {ry}"
            );
        }
        // Through the fill: no panic, nothing drawn.
        let mut pm = ts::Pixmap::new(40, 40).unwrap();
        let shape = crate::cmd::Shape::Ellipse {
            cx: nan,
            cy: 10.0,
            rx: 3.0,
            ry: 3.0,
        };
        let paint = crate::cmd::Paint::Solid([1.0, 1.0, 1.0, 1.0]);
        crate::draw::fill(
            &mut pm.own_mut(),
            &shape,
            &paint,
            &crate::cmd::DrawOpts::default(),
            id.own(),
        );
        assert!(pm.data().iter().all(|&v| v == 0));
    }
    /// The kinds of path [`random_path`] makes.
    const KINDS: [&str; 7] = [
        "rect",
        "rounded rect",
        "polygon",
        "quads",
        "cubics",
        "mixed",
        "ellipse",
    ];

    /// A random user-space path of kind `kind` (an index into [`KINDS`]) about `size` units
    /// across: rects and rounded rects as `draw::path` builds them, self-intersecting polygons
    /// in one to three contours (open or closed), quad and cubic contours with control points
    /// past the ends, a mix with lines, and ellipses as usvg makes them.
    fn random_path(rng: &mut Rng, kind: usize, size: f32) -> Option<ts::Path> {
        let r = |rng: &mut Rng, a: f32, b: f32| rng.range(f64::from(a), f64::from(b)) as f32;
        let pt = |rng: &mut Rng| (r(rng, 0.0, size), r(rng, 0.0, size));
        let shape = match kind {
            0 | 1 => {
                let (w, h) = (r(rng, 0.05, 1.0) * size, r(rng, 0.05, 1.0) * size);
                let rx = if kind == 0 {
                    0.0
                } else {
                    r(rng, 0.0, 0.6) * w.min(h)
                };
                crate::cmd::Shape::Rect {
                    x: r(rng, -3.0, 3.0),
                    y: r(rng, -3.0, 3.0),
                    w,
                    h,
                    rx,
                }
            }
            6 => crate::cmd::Shape::Ellipse {
                cx: size / 2.0,
                cy: size / 2.0,
                rx: r(rng, 0.05, 0.5) * size,
                ry: r(rng, 0.05, 0.5) * size,
            },
            _ => {
                let mut pb = ts::PathBuilder::new();
                let contours = 1 + (rng.next() * 3.0) as usize;
                for _ in 0..contours {
                    let (x, y) = pt(rng);
                    pb.move_to(x, y);
                    let n = 1 + (rng.next() * 12.0) as usize;
                    for _ in 0..n {
                        let seg = match kind {
                            2 => 0,
                            3 => 1,
                            4 => 2,
                            _ => (rng.next() * 3.0) as usize,
                        };
                        let (x, y) = pt(rng);
                        // Control points up to half the size past the box.
                        let ctl =
                            |rng: &mut Rng| (r(rng, -0.5, 1.5) * size, r(rng, -0.5, 1.5) * size);
                        match seg {
                            0 => pb.line_to(x, y),
                            1 => {
                                let (x1, y1) = ctl(rng);
                                pb.quad_to(x1, y1, x, y);
                            }
                            _ => {
                                let ((x1, y1), (x2, y2)) = (ctl(rng), ctl(rng));
                                pb.cubic_to(x1, y1, x2, y2, x, y);
                            }
                        }
                    }
                    if rng.next() < 0.7 {
                        pb.close();
                    }
                }
                return pb.finish();
            }
        };
        crate::draw::path(&shape).map(|p| p.ts())
    }

    /// A random transform: identity, translate, scale, non-uniform scale, a mirror, or a
    /// rotation with skew (its translation is set later).
    fn random_transform(rng: &mut Rng) -> ts::Transform {
        let r = |rng: &mut Rng, a: f64, b: f64| rng.range(a, b) as f32;
        let (s1, s2, a) = (
            r(rng, 0.5, 1.5),
            r(rng, 0.5, 1.5),
            r(rng, 0.0, std::f64::consts::TAU),
        );
        match (rng.next() * 6.0) as u32 {
            0 | 1 => ts::Transform::identity(),
            2 => ts::Transform::from_row(s1, 0.0, 0.0, s1, 0.0, 0.0),
            3 => ts::Transform::from_row(s1, 0.0, 0.0, s2, 0.0, 0.0),
            4 => ts::Transform::from_row(-s1, 0.0, 0.0, s2, 0.0, 0.0),
            _ => ts::Transform::from_row(
                s1 * a.cos(),
                s1 * a.sin(),
                -s1 * a.sin() + r(rng, -0.3, 0.3),
                s1 * a.cos(),
                0.0,
                0.0,
            ),
        }
    }

    /// Counts from [`compare_paths`]: drawn here, and per kind drawn here.
    #[derive(Default, Debug)]
    struct PathCounts {
        drawn: usize,
        even_odd: usize,
        radial: usize,
        opaque: usize,
        large: usize,
        kinds: [usize; KINDS.len()],
    }

    /// `count` random paths ([`random_path`]) of sizes from 1 to `max_size` device pixels
    /// (log-uniform), each under a random transform, placed inside a pixmap a few pixels larger
    /// (sometimes exactly on its edges, sometimes across one), on a random background, filled
    /// with a random solid colour (translucent or opaque) or simple radial gradient, under a
    /// random fill rule: [`fill_path`] draws tiny-skia's `fill_path` bytes whenever it draws,
    /// and `draw::fill` does too.
    fn compare_paths(seed: f64, count: usize, max_size: f32) -> PathCounts {
        let mut rng = Rng::new(seed);
        let mut n = PathCounts::default();
        for i in 0..count {
            let size = (rng.next() as f32 * max_size.ln()).exp();
            let kind = i % KINDS.len();
            let Some(path) = random_path(&mut rng, kind, size) else {
                continue;
            };
            let mut ts = random_transform(&mut rng);
            let Some(b) = path.clone().transform(ts).map(|p| p.bounds()) else {
                continue;
            };
            // Place the box at a fractional offset from the pixmap's top left: inside it by
            // 0 to 3 pixels, flush with it, or across its edge.
            let pick = |rng: &mut Rng| match rng.next() {
                v if v < 0.15 => 0.0,
                v if v < 0.2 => -rng.range(0.1, 2.0) as f32,
                _ => rng.range(0.0, 3.0) as f32,
            };
            let (ox, oy) = (pick(&mut rng), pick(&mut rng));
            ts.tx = ox - b.left();
            ts.ty = oy - b.top();
            let (far_x, far_y) = (pick(&mut rng), pick(&mut rng));
            let w = ((b.width() + ox + far_x).ceil() as u32).clamp(1, 8191);
            let h = ((b.height() + oy + far_y).ceil() as u32).clamp(1, 8191);
            let even_odd = rng.next() < 0.5;
            let rule = if even_odd {
                ts::FillRule::EvenOdd
            } else {
                ts::FillRule::Winding
            };
            let bg = background(w, h, &mut rng);
            let (shader, mine) = if rng.next() < 0.3 {
                let ub = path.bounds();
                let c = Case {
                    cx: ub.left() + ub.width() / 2.0,
                    cy: ub.top() + ub.height() / 2.0,
                    rx: ub.width() / 2.0,
                    ry: ub.height() / 2.0,
                    ts,
                    color: ts::Color::BLACK,
                };
                let (shader, g) = random_radial(&mut rng, &c);
                (shader, Paint::Radial(g))
            } else {
                let v = |r: &mut Rng| r.next() as f32;
                let a = if rng.next() < 0.3 { 1.0 } else { v(&mut rng) };
                let c = ts::Color::from_rgba(v(&mut rng), v(&mut rng), v(&mut rng), a).unwrap();
                (ts::Shader::SolidColor(c), Paint::Solid(c.own()))
            };
            let opaque = matches!(&mine, Paint::Solid(c) if c.is_opaque());
            let radial = matches!(mine, Paint::Radial(_));
            let paint = ts::Paint {
                shader,
                anti_alias: true,
                ..ts::Paint::default()
            };
            let mut want = bg.clone();
            want.fill_path(&path, &paint, rule, ts, None);
            let device = path.clone().transform(ts).unwrap();
            let mut got = bg.clone();
            fill_path(
                &mut got.own_mut(),
                &(&device).own(),
                even_odd,
                &mine,
                &mut |_| None,
            );
            {
                if got.data() != want.data() {
                    let diff = got
                        .data()
                        .iter()
                        .zip(want.data())
                        .filter(|(a, b)| a != b)
                        .count();
                    panic!(
                        "case {i} ({}, {w}x{h}, even-odd {even_odd}, radial {radial}): \
                         {diff} bytes differ; {ts:?} {b:?}",
                        KINDS[kind]
                    );
                }
                n.drawn += 1;
                n.kinds[kind] += 1;
                n.even_odd += usize::from(even_odd);
                n.radial += usize::from(radial);
                n.opaque += usize::from(opaque);
                n.large += usize::from(w.max(h) > 1000);
            }
        }
        n
    }

    /// The general fill draws tiny-skia's bytes on thousands of random small and medium paths
    /// (up to 300 pixels across): every kind, both fill rules, solid and radial paints. Since
    /// round 16 (track S3) it declines none of them: those across the edge are clipped.
    #[test]
    fn matches_tiny_skia_on_random_paths() {
        let n = compare_paths(31.0, 6000, 300.0);
        println!("paths to 300 px: {n:?}");
        assert!(n.drawn > 5900, "{n:?}");
        assert!(n.kinds.iter().all(|&k| k > 400), "{n:?}");
        assert!(
            n.even_odd > 1500 && n.radial > 800 && n.opaque > 800,
            "{n:?}"
        );
    }

    /// The same up to 4,000 pixels across.
    #[test]
    fn matches_tiny_skia_on_random_large_paths() {
        let n = compare_paths(37.0, 200, 4000.0);
        println!("paths to 4000 px: {n:?}");
        assert!(n.drawn > 120 && n.large > 15, "{n:?}");
    }

    /// Where a box goes on one axis, against a pixmap side, in [`compare_clipped`].
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Side {
        /// Inside (when it fits).
        In,
        /// Across the low edge (left or top).
        Low,
        /// Across the high edge (right or bottom).
        High,
        /// Across both: the path is scaled up to be longer than the side.
        Both,
        /// Wholly before the low edge, sometimes touching it.
        OutLow,
        /// Wholly past the high edge, sometimes touching it.
        OutHigh,
    }

    const SIDES: [Side; 6] = [
        Side::In,
        Side::Low,
        Side::High,
        Side::Both,
        Side::OutLow,
        Side::OutHigh,
    ];

    /// The box's low end for a box `len` long on a side `side` long, placed `how`; a quarter of
    /// the time on a whole or half pixel.
    fn place(rng: &mut Rng, how: Side, len: f32, side: f32) -> f32 {
        let r = |rng: &mut Rng, a: f32, b: f32| rng.range(f64::from(a), f64::from(b)) as f32;
        let o = match how {
            Side::In => r(rng, 0.0, (side - len).max(0.0)),
            Side::Low => -r(rng, 0.02, 0.98) * len,
            Side::High => side - r(rng, 0.02, 0.98) * len,
            Side::Both => -r(rng, 0.0, (len - side).max(0.0)),
            Side::OutLow if rng.next() < 0.3 => -len,
            Side::OutLow => -len - r(rng, 0.0, 6.0),
            Side::OutHigh if rng.next() < 0.3 => side,
            Side::OutHigh => side + r(rng, 0.0, 6.0),
        };
        if rng.next() < 0.25 {
            (o * 2.0).round() / 2.0
        } else {
            o
        }
    }

    /// Counts from [`compare_clipped`]: cases per placement (`[x side][y side]`), per kind, and
    /// the clipper's rarer steps reached ([`crate::clip::Hit`]).
    #[derive(Default, Debug)]
    struct ClipCounts {
        drawn: usize,
        places: [[usize; 6]; 6],
        kinds: [usize; KINDS.len()],
        radial: usize,
        even_odd: usize,
        /// Cases that drew on the pixmap (not just its background back).
        changed: usize,
        hits: [u32; crate::clip::Hit::COUNT],
    }

    /// `count` random paths ([`random_path`], log-uniform from 1 to `max_size` device pixels,
    /// under a random transform) on random pixmaps 1 to 200 pixels a side, each placed against
    /// both axes by a random [`Side`] (so across every edge and corner, over the whole pixmap, or
    /// wholly off one side), filled with a random solid or simple radial paint under a random
    /// rule: [`fill_path`] takes every one and draws tiny-skia's `fill_path` bytes.
    fn compare_clipped(seed: f64, count: usize, max_size: f32) -> ClipCounts {
        let mut rng = Rng::new(seed);
        let mut n = ClipCounts::default();
        crate::clip::hits::take();
        for i in 0..count {
            let kind = i % KINDS.len();
            let size = (rng.next() as f32 * max_size.ln()).exp();
            let Some(path) = random_path(&mut rng, kind, size) else {
                continue;
            };
            let side = |rng: &mut Rng| (rng.next() * 200f64.ln()).exp().round() as u32;
            let (w, h) = (side(&mut rng), side(&mut rng));
            let (sx, sy) = (
                SIDES[(rng.next() * 6.0) as usize],
                SIDES[(rng.next() * 6.0) as usize],
            );
            let mut ts = random_transform(&mut rng);
            let Some(mut b) = path.clone().transform(ts).map(|p| p.bounds()) else {
                continue;
            };
            // Across both edges of a side: scaled up past the pixmap.
            let need = |len: f32, s: u32, how| {
                if how == Side::Both {
                    (s as f32 + 2.0) / len.max(1e-3)
                } else {
                    1.0
                }
            };
            let k = need(b.width(), w, sx).max(need(b.height(), h, sy));
            if k > 1.0 {
                ts = ts.post_scale(k, k);
                let Some(nb) = path.clone().transform(ts).map(|p| p.bounds()) else {
                    continue;
                };
                b = nb;
            }
            let ox = place(&mut rng, sx, b.width(), w as f32);
            let oy = place(&mut rng, sy, b.height(), h as f32);
            ts.tx += ox - b.left();
            ts.ty += oy - b.top();
            let even_odd = rng.next() < 0.5;
            let rule = if even_odd {
                ts::FillRule::EvenOdd
            } else {
                ts::FillRule::Winding
            };
            let bg = background(w, h, &mut rng);
            let (shader, mine) = if rng.next() < 0.3 {
                let ub = path.bounds();
                let c = Case {
                    cx: ub.left() + ub.width() / 2.0,
                    cy: ub.top() + ub.height() / 2.0,
                    rx: ub.width() / 2.0,
                    ry: ub.height() / 2.0,
                    ts,
                    color: ts::Color::BLACK,
                };
                let (shader, g) = random_radial(&mut rng, &c);
                (shader, Paint::Radial(g))
            } else {
                let v = |r: &mut Rng| r.next() as f32;
                let a = if rng.next() < 0.3 { 1.0 } else { v(&mut rng) };
                let c = ts::Color::from_rgba(v(&mut rng), v(&mut rng), v(&mut rng), a).unwrap();
                (ts::Shader::SolidColor(c), Paint::Solid(c.own()))
            };
            let paint = ts::Paint {
                shader,
                anti_alias: true,
                ..ts::Paint::default()
            };
            let mut want = bg.clone();
            want.fill_path(&path, &paint, rule, ts, None);
            let Some(device) = path.clone().transform(ts) else {
                continue;
            };
            let mut got = bg.clone();
            fill_path(
                &mut got.own_mut(),
                &(&device).own(),
                even_odd,
                &mine,
                &mut |_| None,
            );
            let db = device.bounds();
            if got.data() != want.data() {
                let diff = (got.data().iter().zip(want.data())).filter(|(a, b)| a != b);
                panic!(
                    "case {i} ({}, {w}x{h}, {sx:?} {sy:?}, even-odd {even_odd}, radial {}): \
                     {} bytes differ; {ts:?} {db:?}",
                    KINDS[kind],
                    matches!(mine, Paint::Radial(_)),
                    diff.count()
                );
            }
            n.drawn += 1;
            n.places[sx as usize][sy as usize] += 1;
            n.kinds[kind] += 1;
            n.radial += usize::from(matches!(mine, Paint::Radial(_)));
            n.even_odd += usize::from(even_odd);
            n.changed += usize::from(got.data() != bg.data());
        }
        n.hits = crate::clip::hits::take();
        n
    }

    /// Paths across every edge and corner of the pixmap, over all of it and wholly off each
    /// side, up to 600 pixels across: the clipped fill draws tiny-skia's bytes on every one, and
    /// the clipper's rarer steps all occur.
    #[test]
    fn matches_tiny_skia_on_paths_across_every_edge() {
        let n = compare_clipped(61.0, 12_000, 600.0);
        println!("clipped paths to 600 px: {n:?}");
        assert!(n.drawn > 11_900 && n.changed > 3000, "{n:?}");
        // Every placement pair (each edge, each corner, over, off) with cases.
        assert!(n.places.iter().flatten().all(|&k| k > 150), "{n:?}");
        assert!(n.kinds.iter().all(|&k| k > 1500), "{n:?}");
        assert!(n.radial > 3000 && n.even_odd > 5000, "{n:?}");
        // Every counted step but the cubic past 2^22 (the next test's).
        let rare = [
            Hit::CubicRechop,
            Hit::ClosestT,
            Hit::SearchRoots,
            Hit::QuadNoRoot,
        ];
        for (k, &v) in n.hits.iter().enumerate() {
            if k != Hit::TooBig as usize && !rare.iter().any(|&r| r as usize == k) {
                assert!(v > 500, "step {k}: {n:?}");
            }
        }
    }

    /// The same for huge paths, up to 1.5e7 pixels across (within [`FAR`]): curves chopped at the
    /// pixmap far from their ends, cubics reaching past 2^22 pixels (clipped as the line between
    /// their ends), and the clipper's numeric fallbacks.
    #[test]
    fn matches_tiny_skia_on_huge_clipped_paths() {
        let n = compare_clipped(67.0, 4000, 1.5e7);
        println!("clipped paths to 1.5e7 px: {n:?}");
        assert!(n.drawn > 3950, "{n:?}");
        assert!(n.hits[Hit::TooBig as usize] > 100, "{n:?}");
        assert!(n.hits[Hit::SearchRoots as usize] > 0, "{n:?}");
    }

    /// A few fixed cases at the clip's limits against tiny-skia: lines and curves ending
    /// exactly on each edge, vertical and horizontal edges on the sides, a sliver one hair
    /// inside and outside each edge, and a path whose clipped part is all on one side (its
    /// edges cancel there).
    #[test]
    fn matches_tiny_skia_at_the_clip_edges() {
        let mut rng = Rng::new(71.0);
        crate::clip::hits::take();
        let (w, h) = (50u32, 40u32);
        let (wf, hf) = (w as f32, h as f32);
        let e = f32::EPSILON * 64.0;
        let mut paths: Vec<ts::Path> = Vec::new();
        let mut poly = |pts: &[(f32, f32)]| {
            let mut pb = ts::PathBuilder::new();
            pb.move_to(pts[0].0, pts[0].1);
            for &(x, y) in &pts[1..] {
                pb.line_to(x, y);
            }
            pb.close();
            paths.extend(pb.finish());
        };
        for d in [0.0, e, -e, 0.5, -0.5] {
            poly(&[(d, 5.0), (20.0, 10.0), (d, 30.0)]);
            poly(&[(wf - d, 5.0), (30.0, 10.0), (wf - d, 30.0)]);
            poly(&[(5.0, d), (20.0, 20.0), (40.0, d)]);
            poly(&[(5.0, hf - d), (20.0, 20.0), (40.0, hf - d)]);
            poly(&[
                (-10.0 + d, -10.0),
                (wf + 10.0, -10.0 + d),
                (wf + 10.0, hf + 10.0),
            ]);
            // Vertical edges on the sides.
            poly(&[(d, -5.0), (10.0, -5.0), (10.0, hf + 5.0), (d, hf + 5.0)]);
            poly(&[
                (wf + d, -5.0),
                (wf - 10.0, -5.0),
                (wf - 10.0, hf + 5.0),
                (wf + d, hf),
            ]);
        }
        // Wholly left of the pixmap, across its rows: the side lines cancel.
        poly(&[(-30.0, -5.0), (-2.0, 20.0), (-30.0, 50.0)]);
        // Wholly right, the same.
        poly(&[(80.0, -5.0), (52.0, 20.0), (80.0, 50.0)]);
        // Quads ending a denormal or an ulp outside a side, where the chop at it finds no root
        // in 0..1 and the quad is clamped to the side (or dropped past the side line) instead.
        let tiny = f32::from_bits(1);
        for (a, b, c) in [
            ((-tiny, 3.0), (50.0, 10.0), (60.0, 30.0)),
            ((wf.next_up(), 3.0), (0.0, 10.0), (-10.0, 30.0)),
            ((3.0, -tiny), (10.0, 50.0), (30.0, 60.0)),
            ((3.0, hf.next_up()), (10.0, 0.0), (30.0, -10.0)),
            ((-tiny, -tiny), (30.0, 5.0), (wf.next_up(), hf.next_up())),
        ] {
            let mut pb = ts::PathBuilder::new();
            pb.move_to(a.0, a.1);
            pb.quad_to(b.0, b.1, c.0, c.1);
            pb.line_to(25.0, 35.0);
            pb.close();
            paths.extend(pb.finish());
        }
        for (x0, y0, x1, y1) in [(-20.0, 20.0, 70.0, 20.0), (25.0, -30.0, 25.0, 70.0)] {
            let mut pb = ts::PathBuilder::new();
            pb.move_to(x0, y0);
            pb.cubic_to(x0 + 80.0, y0 + 90.0, x1 - 90.0, y1 - 80.0, x1, y1);
            pb.quad_to(x1 + 40.0, y1 - 40.0, x0, y0 + 11.0);
            pb.close();
            paths.extend(pb.finish());
        }
        for (i, path) in paths.iter().enumerate() {
            for (even_odd, a) in [(false, 0.6), (true, 1.0)] {
                let c = ts::Color::from_rgba(0.1, 0.7, 0.4, a).unwrap();
                let bg = background(w, h, &mut rng);
                let mut want = bg.clone();
                let paint = ts::Paint {
                    shader: ts::Shader::SolidColor(c),
                    anti_alias: true,
                    ..ts::Paint::default()
                };
                let rule = [ts::FillRule::Winding, ts::FillRule::EvenOdd][usize::from(even_odd)];
                want.fill_path(path, &paint, rule, ts::Transform::identity(), None);
                let mut got = bg.clone();
                fill_path(
                    &mut got.own_mut(),
                    &path.own(),
                    even_odd,
                    &Paint::Solid(c.own()),
                    &mut |_| None,
                );
                assert!(got.data() == want.data(), "path {i}, even-odd {even_odd}");
            }
        }
        let hits = crate::clip::hits::take();
        assert!(hits[Hit::QuadNoRoot as usize] > 0, "{hits:?}");
    }

    /// On pixmaps tiny-skia tiles (8192 pixels or more a side), solid fills are drawn tile by
    /// tile with tiny-skia's bytes: paths across the seams between tiles (8191 pixels apart), the
    /// pixmap's edges, inside one tile, and over several, on wide, tall and three-tile pixmaps.
    /// Gradients there, moved per tile, are `draw::tests::tiled_gradients_match_tiny_skia`'s.
    #[test]
    fn matches_tiny_skia_on_tiled_pixmaps() {
        let mut rng = Rng::new(73.0);
        let mut seams = 0;
        for (w, h, count) in [
            (8200u32, 24u32, 120),
            (24, 8200, 120),
            (16_400, 12, 60),
            (12, 16_390, 60),
        ] {
            let bg = background(w, h, &mut rng);
            let long = w.max(h) as f32;
            for i in 0..count {
                let kind = i % KINDS.len();
                let size = (rng.next() as f32 * 9000f32.ln()).exp();
                let Some(path) = random_path(&mut rng, kind, size) else {
                    continue;
                };
                let mut ts = random_transform(&mut rng);
                let b = path.clone().transform(ts).unwrap().bounds();
                // Along the long side: across a seam (or a pixmap end), or anywhere on it.
                let (len, cross) = if w > h {
                    (b.width(), b.height())
                } else {
                    (b.height(), b.width())
                };
                let seam = (1 + (rng.next() * f64::from(w.max(h) / MAX_PIXMAP)) as u32)
                    .min(w.max(h) / MAX_PIXMAP)
                    * MAX_PIXMAP;
                let at = match i % 4 {
                    0 | 1 => seam as f32 - rng.range(0.02, 0.98) as f32 * len,
                    2 => long - rng.range(0.0, 1.0) as f32 * len,
                    _ => rng.range(-0.5, 1.0) as f32 * long,
                };
                let across = rng.range(-1.0, 1.0) as f32 * cross;
                let (ox, oy) = if w > h { (at, across) } else { (across, at) };
                ts.tx = ox - b.left();
                ts.ty = oy - b.top();
                let device = path.clone().transform(ts).unwrap();
                let db = device.bounds();
                let (lo, hi) = if w > h {
                    (db.left(), db.right())
                } else {
                    (db.top(), db.bottom())
                };
                seams += usize::from((1..=2).any(|k| {
                    let s = (k * MAX_PIXMAP) as f32;
                    lo < s && hi > s
                }));
                let even_odd = rng.next() < 0.5;
                let rule = [ts::FillRule::Winding, ts::FillRule::EvenOdd][usize::from(even_odd)];
                let a = if rng.next() < 0.3 {
                    1.0
                } else {
                    rng.next() as f32
                };
                let c = ts::Color::from_rgba(0.9, rng.next() as f32, 0.3, a).unwrap();
                let paint = ts::Paint {
                    shader: ts::Shader::SolidColor(c),
                    anti_alias: true,
                    ..ts::Paint::default()
                };
                let mut want = bg.clone();
                want.fill_path(&path, &paint, rule, ts, None);
                let mut got = bg.clone();
                fill_path(
                    &mut got.own_mut(),
                    &(&device).own(),
                    even_odd,
                    &Paint::Solid(c.own()),
                    &mut |_| None,
                );
                assert!(
                    got.data() == want.data(),
                    "{w}x{h} case {i} ({}): {ts:?} {db:?}",
                    KINDS[kind]
                );
            }
        }
        assert!(seams > 120, "{seams}");
    }

    /// A path reaching past [`TOO_BIG`] draws nothing, as in tiny-skia (`is_too_big_for_math`);
    /// a near one is drawn with tiny-skia's bytes. (Between the two, a path on the pixmap wraps
    /// tiny-skia's rows, and `draw::in_range` declines it first.)
    #[test]
    fn too_big_for_math_draws_nothing() {
        let c = ts::Color::from_rgba8(10, 200, 30, 255);
        let paint = ts::Paint {
            shader: ts::Shader::SolidColor(c),
            anti_alias: true,
            ..ts::Paint::default()
        };
        let rect = |r: f32| {
            let mut pb = ts::PathBuilder::new();
            pb.move_to(2.0, -r);
            pb.line_to(8.0, 15.0);
            pb.line_to(2.0, 15.0);
            pb.close();
            pb.finish().unwrap()
        };
        for (r, drawn) in [(TOO_BIG.next_up(), false), (1e38, false), (100.0, true)] {
            let mut got = ts::Pixmap::new(20, 20).unwrap();
            fill_path(
                &mut got.own_mut(),
                &rect(r).own(),
                false,
                &Paint::Solid(c.own()),
                &mut |_| None,
            );
            let mut want = ts::Pixmap::new(20, 20).unwrap();
            let rule = ts::FillRule::Winding;
            want.fill_path(&rect(r), &paint, rule, ts::Transform::identity(), None);
            assert!(got.data() == want.data(), "{r}");
            assert_eq!(got.data().iter().any(|&v| v != 0), drawn, "{r}");
        }
    }

    /// `draw::fill` routes paths, rects and rounded rects here or to tiny-skia, and both give
    /// tiny-skia's bytes: shapes as the decoder hands them over (with a paint, an opacity and
    /// a transform), inside the pixmap, across its edge, and covering it.
    #[test]
    fn draw_fill_matches_tiny_skia() {
        use crate::cmd::{DrawOpts, FillRule as Rule, Segment, Shape, Spread, Stop};
        let mut rng = Rng::new(41.0);
        let (w, h) = (160u32, 120u32);
        for i in 0..3000 {
            let r = |rng: &mut Rng, a: f32, b: f32| rng.range(f64::from(a), f64::from(b)) as f32;
            let shape = match i % 4 {
                0 | 1 => Shape::Rect {
                    x: r(&mut rng, -40.0, 150.0),
                    y: r(&mut rng, -40.0, 110.0),
                    w: r(&mut rng, 0.0, 200.0),
                    h: r(&mut rng, 0.0, 160.0),
                    rx: if i % 4 == 0 {
                        0.0
                    } else {
                        r(&mut rng, -2.0, 30.0)
                    },
                },
                _ => {
                    let mut segments = Vec::new();
                    let mut p = || (r(&mut rng, -20.0, 180.0), r(&mut rng, -20.0, 140.0));
                    let (x, y) = p();
                    segments.push(Segment::MoveTo(x, y));
                    for k in 0..6 {
                        let (x, y) = p();
                        segments.push(match k % 3 {
                            0 => Segment::LineTo(x, y),
                            1 => {
                                let (x1, y1) = p();
                                Segment::QuadTo(x1, y1, x, y)
                            }
                            _ => {
                                let ((x1, y1), (x2, y2)) = (p(), p());
                                Segment::CubicTo(x1, y1, x2, y2, x, y)
                            }
                        });
                    }
                    segments.push(Segment::Close);
                    Shape::Path {
                        segments,
                        fill_rule: if i % 4 == 2 {
                            Rule::EvenOdd
                        } else {
                            Rule::NonZero
                        },
                    }
                }
            };
            let paint = if rng.next() < 0.3 {
                let stop = |rng: &mut Rng, o: f32| Stop {
                    offset: o,
                    color: [rng.next() as f32, 0.5, rng.next() as f32, rng.next() as f32],
                };
                crate::cmd::Paint::Radial {
                    cx: 80.0,
                    cy: 60.0,
                    r: r(&mut rng, 5.0, 120.0),
                    fx: 80.0,
                    fy: 60.0,
                    spread: Spread::Pad,
                    transform: None,
                    stops: vec![stop(&mut rng, 0.0), stop(&mut rng, 1.0)],
                }
            } else {
                let a = if rng.next() < 0.3 {
                    1.0
                } else {
                    rng.next() as f32
                };
                crate::cmd::Paint::Solid([0.2, rng.next() as f32, 0.9, a])
            };
            let opts = DrawOpts {
                opacity: if rng.next() < 0.7 {
                    1.0
                } else {
                    rng.next() as f32
                },
                ..DrawOpts::default()
            };
            let base = match i % 3 {
                0 => ts::Transform::identity(),
                1 => ts::Transform::from_row(0.5, 0.0, 0.0, 0.5, 0.25, 0.0),
                _ => ts::Transform::from_row(0.9, 0.2, -0.1, 0.8, 10.0, 5.0),
            };
            let bg = background(w, h, &mut rng);
            let mut got = bg.clone();
            crate::draw::fill(&mut got.own_mut(), &shape, &paint, &opts, base.own());
            // tiny-skia's own fill of the same path and paint.
            let mut want = bg.clone();
            if let (Some(path), Some(p)) = (
                crate::draw::path(&shape),
                crate::draw::tests::ts_paint(&paint, opts.opacity),
            ) {
                let rule = match &shape {
                    Shape::Path {
                        fill_rule: Rule::EvenOdd,
                        ..
                    } => ts::FillRule::EvenOdd,
                    _ => ts::FillRule::Winding,
                };
                want.fill_path(&path.ts(), &p, rule, base, None);
            }
            assert!(got.data() == want.data(), "case {i}: {shape:?} {paint:?}");
        }
    }
    /// A path with tens of thousands of edges draws tiny-skia's bytes, and the thread keeps at
    /// most [`KEEP`] entries of each scratch list afterwards.
    #[test]
    fn huge_paths_leave_little_behind() {
        let mut pb = ts::PathBuilder::new();
        let mut rng = Rng::new(53.0);
        pb.move_to(100.0, 100.0);
        for _ in 0..30_000 {
            pb.line_to(rng.range(1.0, 299.0) as f32, rng.range(1.0, 199.0) as f32);
        }
        let path = pb.finish().unwrap();
        let color = ts::Color::from_rgba(0.3, 0.6, 0.9, 0.7).unwrap();
        let bg = background(300, 200, &mut rng);
        let mut want = bg.clone();
        let paint = ts::Paint {
            shader: ts::Shader::SolidColor(color),
            anti_alias: true,
            ..ts::Paint::default()
        };
        let id = ts::Transform::identity();
        want.fill_path(&path, &paint, ts::FillRule::EvenOdd, id, None);
        let mut got = bg;
        fill_path(
            &mut got.own_mut(),
            &(&path).own(),
            true,
            &Paint::Solid(color.own()),
            &mut |_| None,
        );
        assert!(got.data() == want.data());
        SCRATCH.with_borrow(|s| {
            let caps = [s.edges.capacity(), s.order.capacity(), s.tmp.capacity()];
            assert!(caps.iter().all(|&c| c <= KEEP), "{caps:?}");
        });
    }

    /// Stroke outlines (wider than a pixel) are filled here too: `draw::stroke` gives tiny-skia's
    /// `stroke_path` bytes for random rects, rounded rects, ellipses and paths, widths 0.3 to
    /// 24, every cap and join, some dashed, under scale, rotation and skew, inside the pixmap
    /// and across its edge.
    #[test]
    fn draw_stroke_matches_tiny_skia() {
        use crate::cmd::{DrawOpts, LineCap, LineJoin, Segment, Shape, StrokeStyle};
        let mut rng = Rng::new(47.0);
        let (w, h) = (200u32, 150u32);
        let mut outlines = 0;
        for i in 0..1500 {
            let r = |rng: &mut Rng, a: f32, b: f32| rng.range(f64::from(a), f64::from(b)) as f32;
            let shape = match i % 4 {
                0 => Shape::Rect {
                    x: r(&mut rng, -20.0, 150.0),
                    y: r(&mut rng, -20.0, 110.0),
                    w: r(&mut rng, 1.0, 120.0),
                    h: r(&mut rng, 1.0, 90.0),
                    rx: if rng.next() < 0.5 {
                        0.0
                    } else {
                        r(&mut rng, 0.0, 20.0)
                    },
                },
                1 => Shape::Ellipse {
                    cx: r(&mut rng, 0.0, 200.0),
                    cy: r(&mut rng, 0.0, 150.0),
                    rx: r(&mut rng, 1.0, 80.0),
                    ry: r(&mut rng, 1.0, 60.0),
                },
                _ => {
                    let mut p = || (r(&mut rng, -10.0, 210.0), r(&mut rng, -10.0, 160.0));
                    let (x, y) = p();
                    let mut segments = vec![Segment::MoveTo(x, y)];
                    for k in 0..5 {
                        let (x, y) = p();
                        segments.push(match k % 3 {
                            0 => Segment::LineTo(x, y),
                            1 => {
                                let (x1, y1) = p();
                                Segment::QuadTo(x1, y1, x, y)
                            }
                            _ => {
                                let ((x1, y1), (x2, y2)) = (p(), p());
                                Segment::CubicTo(x1, y1, x2, y2, x, y)
                            }
                        });
                    }
                    if i % 4 == 2 {
                        segments.push(Segment::Close);
                    }
                    Shape::Path {
                        segments,
                        fill_rule: Default::default(),
                    }
                }
            };
            let cap = [LineCap::Butt, LineCap::Round, LineCap::Square][i % 3];
            let join = [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel][(i / 3) % 3];
            let dash = if rng.next() < 0.2 {
                vec![r(&mut rng, 1.0, 20.0), r(&mut rng, 1.0, 20.0)]
            } else {
                Vec::new()
            };
            let style = StrokeStyle {
                width: (rng.next() as f32 * 80.0f32.ln()).exp() * 0.3,
                dash_offset: r(&mut rng, 0.0, 10.0),
                dash,
                cap,
                join,
            };
            let a = if rng.next() < 0.3 {
                1.0
            } else {
                rng.next() as f32
            };
            let paint = crate::cmd::Paint::Solid([0.9, rng.next() as f32, 0.2, a]);
            let opts = DrawOpts::default();
            let base = match i % 3 {
                0 => ts::Transform::identity(),
                1 => ts::Transform::from_row(0.7, 0.0, 0.0, 1.3, 3.5, -2.0),
                _ => ts::Transform::from_row(0.9, 0.3, -0.2, 0.8, 20.0, 5.0),
            };
            let bg = background(w, h, &mut rng);
            let mut got = bg.clone();
            crate::draw::stroke(
                &mut got.own_mut(),
                &shape,
                &paint,
                &style,
                &opts,
                base.own(),
            );
            let mut want = bg.clone();
            let stroke = ts::Stroke {
                width: style.width,
                miter_limit: 4.0,
                line_cap: match cap {
                    LineCap::Butt => ts::LineCap::Butt,
                    LineCap::Round => ts::LineCap::Round,
                    LineCap::Square => ts::LineCap::Square,
                },
                line_join: match join {
                    LineJoin::Miter => ts::LineJoin::Miter,
                    LineJoin::Round => ts::LineJoin::Round,
                    LineJoin::Bevel => ts::LineJoin::Bevel,
                },
                dash: ts::StrokeDash::new(style.dash.clone(), style.dash_offset),
            };
            if let (Some(path), Some(p)) = (
                crate::draw::path(&shape),
                crate::draw::tests::ts_paint(&paint, opts.opacity),
            ) {
                want.stroke_path(&path.ts(), &p, &stroke, base, None);
            }
            assert!(got.data() == want.data(), "case {i}: {shape:?} {style:?}");
            outlines += usize::from(style.width > 1.5);
        }
        assert!(outlines > 800, "{outlines}");
    }
}

/// Measurement for the round 7 decision (cubic outline or exact circle): an exact circle through
/// the same sampling, with each sub-scanline's x extent `cx +- sqrt(r^2 - dy^2)` taken at the
/// sub-scanline's centre and rounded to quarter pixels.
#[cfg(test)]
mod exact_circle {
    use super::*;
    use crate::geom::oracle::{Own, OwnMut, Ts};
    use crate::rng::Rng;
    use tiny_skia as ts;

    fn fill_exact_circle(pm: &mut geom::PixmapMut, cx: f32, cy: f32, r: f32, color: ts::Color) {
        let color = color.own();
        let o = Outline::ellipse(
            cx,
            cy,
            r,
            r,
            geom::Transform::identity(),
            pm.width(),
            pm.height(),
        )
        .unwrap_or_else(|| panic!("{cx} {cy} {r} {}x{}", pm.width(), pm.height()));
        let (_, top, _, height) = o.ir;
        let src = Src::Solid(premultiplied(color), color.is_opaque());
        let (mut runs, mut rows) = ([0; MAX_SIDE as usize + 1], Rows::default());
        let mut b = SuperBlitter::new(pm, src, o.ir, 0, &mut runs, &mut rows);
        for y in (top << SHIFT)..((top + height) << SHIFT) {
            let dy = (y as f32 + 0.5) / SCALE as f32 - cy;
            if dy.abs() >= r {
                continue;
            }
            let half = (r * r - dy * dy).sqrt();
            let xl = ((cx - half) * SCALE as f32).round() as u32;
            let xr = ((cx + half) * SCALE as f32).round() as u32;
            if xr > xl {
                b.blit_h(xl, y, xr - xl);
            }
        }
        b.flush();
    }

    /// The exact circle misses tiny-skia's bytes on edge pixels, where the cubic outline (in the
    /// module) matches every byte: so the module follows the cubics.
    #[test]
    fn exact_circle_differs_from_tiny_skia() {
        let (w, h) = (64u32, 64u32);
        let mut rng = Rng::new(5.0);
        let (mut px, mut over4, mut max, mut drawn, mut edge) = (0usize, 0usize, 0u8, 0usize, 0);
        for _ in 0..3000 {
            let (cx, cy) = (rng.range(12.0, 52.0) as f32, rng.range(12.0, 52.0) as f32);
            let r = rng.range(0.3, 5.0) as f32;
            let a = rng.range(0.2, 1.0) as f32;
            let color = ts::Color::from_rgba(1.0, 0.96, 0.91, a).unwrap();
            let bg = ts::Pixmap::new(w, h).unwrap();
            let mut want = bg.clone();
            let mut pb = geom::PathBuilder::new();
            crate::draw::ellipse(&mut pb, cx, cy, r, r);
            let paint = ts::Paint {
                shader: ts::Shader::SolidColor(color),
                anti_alias: true,
                ..ts::Paint::default()
            };
            want.fill_path(
                &pb.finish().unwrap().ts(),
                &paint,
                ts::FillRule::Winding,
                ts::Transform::identity(),
                None,
            );
            let mut got = bg.clone();
            fill_exact_circle(&mut got.own_mut(), cx, cy, r, color);
            drawn += 1;
            for (g, x) in got
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .zip(want.data().as_chunks::<4>().0)
            {
                edge += usize::from(x[3] != 0 && x[3] != (a * 255.0 + 0.5) as u8);
                let d = g
                    .iter()
                    .zip(x)
                    .map(|(p, q)| p.abs_diff(*q))
                    .max()
                    .unwrap_or(0);
                px += usize::from(d > 0);
                over4 += usize::from(d > 4);
                max = max.max(d);
            }
        }
        println!(
            "exact circle: {drawn} circles, {edge} partly covered pixels in tiny-skia's, \
             {px} pixels differ, {over4} by more than 4, max {max}"
        );
        assert!(px > 0);
    }
}
