//! Pigment's own geometry, colour and pixel-buffer types: the parts of tiny-skia 0.12 and
//! tiny-skia-path 0.12 the renderer uses, copied with their float operations in the same order
//! (a transform's concatenation and inverse, a path's bounds, a rect's checks and rounding), so
//! every byte drawn with them is the byte tiny-skia's types gave. tiny-skia stays as the tests'
//! oracle only; nothing here depends on it.
//!
//! Adapted from tiny-skia-path 0.12.0 (`lib.rs`, `transform.rs`, `rect.rs`, `path.rs`,
//! `path_builder.rs`, `floating_point.rs`, `scalar.rs`, `stroker.rs`) and tiny-skia 0.12.0
//! (`color.rs`, `pixmap.rs`), https://github.com/linebender/tiny-skia, under this notice:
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

use std::fmt;

/// A point, or a vector.
#[derive(Copy, Clone, PartialEq, Default, Debug)]
pub(crate) struct Point {
    pub(crate) x: f32,
    pub(crate) y: f32,
}

impl Point {
    pub(crate) const fn from_xy(x: f32, y: f32) -> Self {
        Point { x, y }
    }

    pub(crate) const fn zero() -> Self {
        Point { x: 0.0, y: 0.0 }
    }

    pub(crate) fn is_zero(&self) -> bool {
        self.x == 0.0 && self.y == 0.0
    }

    pub(crate) fn dot(&self, o: Point) -> f32 {
        self.x * o.x + self.y * o.y
    }

    pub(crate) fn scale(&mut self, s: f32) {
        self.x *= s;
        self.y *= s;
    }

    /// The length, in f64 when the f32 square overflows.
    pub(crate) fn length(&self) -> f32 {
        let mag2 = self.x * self.x + self.y * self.y;
        if mag2.is_finite() {
            mag2.sqrt()
        } else {
            let (xx, yy) = (f64::from(self.x), f64::from(self.y));
            (xx * xx + yy * yy).sqrt() as f32
        }
    }
}

impl std::ops::Add for Point {
    type Output = Point;
    fn add(self, o: Point) -> Point {
        Point::from_xy(self.x + o.x, self.y + o.y)
    }
}

impl std::ops::Sub for Point {
    type Output = Point;
    fn sub(self, o: Point) -> Point {
        Point::from_xy(self.x - o.x, self.y - o.y)
    }
}

impl std::ops::Neg for Point {
    type Output = Point;
    fn neg(self) -> Point {
        Point::from_xy(-self.x, -self.y)
    }
}

/// An affine transform: `x' = sx x + kx y + tx`, `y' = ky x + sy y + ty`.
#[derive(Copy, Clone, PartialEq, Debug)]
pub(crate) struct Transform {
    pub(crate) sx: f32,
    pub(crate) kx: f32,
    pub(crate) ky: f32,
    pub(crate) sy: f32,
    pub(crate) tx: f32,
    pub(crate) ty: f32,
}

impl Default for Transform {
    fn default() -> Self {
        Transform::from_row(1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
    }
}

impl Transform {
    pub(crate) fn identity() -> Self {
        Transform::default()
    }

    /// In SVG's order: `a b c d e f`.
    pub(crate) const fn from_row(sx: f32, ky: f32, kx: f32, sy: f32, tx: f32, ty: f32) -> Self {
        Transform {
            sx,
            kx,
            ky,
            sy,
            tx,
            ty,
        }
    }

    pub(crate) const fn from_translate(tx: f32, ty: f32) -> Self {
        Transform::from_row(1.0, 0.0, 0.0, 1.0, tx, ty)
    }

    pub(crate) const fn from_scale(sx: f32, sy: f32) -> Self {
        Transform::from_row(sx, 0.0, 0.0, sy, 0.0, 0.0)
    }

    pub(crate) fn is_finite(&self) -> bool {
        self.sx.is_finite()
            && self.ky.is_finite()
            && self.kx.is_finite()
            && self.sy.is_finite()
            && self.tx.is_finite()
            && self.ty.is_finite()
    }

    pub(crate) fn is_identity(&self) -> bool {
        *self == Transform::default()
    }

    pub(crate) fn is_translate(&self) -> bool {
        !self.has_scale() && !self.has_skew() && self.has_translate()
    }

    pub(crate) fn is_scale_translate(&self) -> bool {
        (self.has_scale() || self.has_translate()) && !self.has_skew()
    }

    pub(crate) fn has_scale(&self) -> bool {
        self.sx != 1.0 || self.sy != 1.0
    }

    pub(crate) fn has_skew(&self) -> bool {
        self.kx != 0.0 || self.ky != 0.0
    }

    pub(crate) fn has_translate(&self) -> bool {
        self.tx != 0.0 || self.ty != 0.0
    }

    pub(crate) fn get_scale(&self) -> (f32, f32) {
        let x_scale = (self.sx * self.sx + self.kx * self.kx).sqrt();
        let y_scale = (self.ky * self.ky + self.sy * self.sy).sqrt();
        (x_scale, y_scale)
    }

    #[must_use]
    pub(crate) fn pre_scale(&self, sx: f32, sy: f32) -> Self {
        self.pre_concat(Transform::from_scale(sx, sy))
    }

    #[must_use]
    pub(crate) fn post_scale(&self, sx: f32, sy: f32) -> Self {
        self.post_concat(Transform::from_scale(sx, sy))
    }

    #[must_use]
    pub(crate) fn post_translate(&self, tx: f32, ty: f32) -> Self {
        self.post_concat(Transform::from_translate(tx, ty))
    }

    /// `self * other`: `other` applies first.
    #[must_use]
    pub(crate) fn pre_concat(&self, other: Self) -> Self {
        concat(*self, other)
    }

    /// `other * self`: `self` applies first.
    #[must_use]
    pub(crate) fn post_concat(&self, other: Self) -> Self {
        concat(other, *self)
    }

    pub(crate) fn map_points(&self, points: &mut [Point]) {
        if points.is_empty() || self.is_identity() {
        } else if self.is_translate() {
            for p in points {
                p.x += self.tx;
                p.y += self.ty;
            }
        } else if self.is_scale_translate() {
            for p in points {
                p.x = p.x * self.sx + self.tx;
                p.y = p.y * self.sy + self.ty;
            }
        } else {
            for p in points {
                let x = p.x * self.sx + p.y * self.kx + self.tx;
                let y = p.x * self.ky + p.y * self.sy + self.ty;
                p.x = x;
                p.y = y;
            }
        }
    }

    /// The inverse, or `None` when the determinant is nearly zero or (for a general matrix) the
    /// inverse is not finite. A scale and translate is inverted without either test.
    pub(crate) fn invert(&self) -> Option<Self> {
        if self.is_identity() {
            return Some(*self);
        }
        if self.is_scale_translate() {
            if self.has_scale() {
                let inv_x = 1.0 / self.sx;
                let inv_y = 1.0 / self.sy;
                Some(Transform::from_row(
                    inv_x,
                    0.0,
                    0.0,
                    inv_y,
                    -self.tx * inv_x,
                    -self.ty * inv_y,
                ))
            } else {
                Some(Transform::from_translate(-self.tx, -self.ty))
            }
        } else {
            let det = dcross(
                f64::from(self.sx),
                f64::from(self.sy),
                f64::from(self.kx),
                f64::from(self.ky),
            );
            let tolerance = NEARLY_ZERO * NEARLY_ZERO * NEARLY_ZERO;
            if (det as f32).abs() <= tolerance {
                return None;
            }
            let inv_det = 1.0 / det;
            let inv = Transform::from_row(
                (f64::from(self.sy) * inv_det) as f32,
                (f64::from(-self.ky) * inv_det) as f32,
                (f64::from(-self.kx) * inv_det) as f32,
                (f64::from(self.sx) * inv_det) as f32,
                dcross_dscale(self.kx, self.ty, self.sy, self.tx, inv_det),
                dcross_dscale(self.ky, self.tx, self.sx, self.ty, inv_det),
            );
            inv.is_finite().then_some(inv)
        }
    }

    /// The stroker's `compute_resolution_scale`: the larger length of the transform's two
    /// columns, or 1 when that is not finite and positive.
    pub(crate) fn resolution_scale(&self) -> f32 {
        let sx = Point::from_xy(self.sx, self.kx).length();
        let sy = Point::from_xy(self.ky, self.sy).length();
        if sx.is_finite() && sy.is_finite() {
            let scale = sx.max(sy);
            if scale > 0.0 {
                return scale;
            }
        }
        1.0
    }
}

/// tiny-skia's `SCALAR_NEARLY_ZERO`.
pub(crate) const NEARLY_ZERO: f32 = 1.0 / (1 << 12) as f32;

fn dcross(a: f64, b: f64, c: f64, d: f64) -> f64 {
    a * b - c * d
}

fn dcross_dscale(a: f32, b: f32, c: f32, d: f32, scale: f64) -> f32 {
    (dcross(f64::from(a), f64::from(b), f64::from(c), f64::from(d)) * scale) as f32
}

fn concat(a: Transform, b: Transform) -> Transform {
    if a.is_identity() {
        b
    } else if b.is_identity() {
        a
    } else if !a.has_skew() && !b.has_skew() {
        Transform::from_row(
            a.sx * b.sx,
            0.0,
            0.0,
            a.sy * b.sy,
            a.sx * b.tx + a.tx,
            a.sy * b.ty + a.ty,
        )
    } else {
        Transform::from_row(
            mul_add_mul(a.sx, b.sx, a.kx, b.ky),
            mul_add_mul(a.ky, b.sx, a.sy, b.ky),
            mul_add_mul(a.sx, b.kx, a.kx, b.sy),
            mul_add_mul(a.ky, b.kx, a.sy, b.sy),
            mul_add_mul(a.sx, b.tx, a.kx, b.ty) + a.tx,
            mul_add_mul(a.ky, b.tx, a.sy, b.ty) + a.ty,
        )
    }
}

fn mul_add_mul(a: f32, b: f32, c: f32, d: f32) -> f32 {
    (f64::from(a) * f64::from(b) + f64::from(c) * f64::from(d)) as f32
}

/// A rect with finite edges, `left <= right` and `top <= bottom`, whose width and height fit
/// in an f32.
#[derive(Copy, Clone, PartialEq, Debug)]
pub(crate) struct Rect {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Rect {
    pub(crate) fn from_ltrb(left: f32, top: f32, right: f32, bottom: f32) -> Option<Self> {
        let finite = left.is_finite() && top.is_finite() && right.is_finite() && bottom.is_finite();
        if finite && left <= right && top <= bottom {
            // Width and height must not overflow.
            checked_f32_sub(right, left)?;
            checked_f32_sub(bottom, top)?;
            Some(Rect {
                left,
                top,
                right,
                bottom,
            })
        } else {
            None
        }
    }

    pub(crate) fn from_xywh(x: f32, y: f32, w: f32, h: f32) -> Option<Self> {
        Rect::from_ltrb(x, y, w + x, h + y)
    }

    /// The box of `points`, or `None` when there are none or it is not a valid rect. As
    /// tiny-skia: pairs of points after the first one or two are tested for finiteness (an
    /// infinity among the first reaches the edges and is rejected there).
    pub(crate) fn from_points(points: &[Point]) -> Option<Self> {
        let (mut min, mut max, mut offset);
        match points.len() {
            0 => return None,
            1 => {
                let Point { x, y } = points[0];
                return Rect::from_xywh(x, y, 0.0, 0.0);
            }
            2 => {
                let (Point { x: x0, y: y0 }, Point { x: x1, y: y1 }) = (points[0], points[1]);
                // Not min/max, which would drop a NaN.
                let (l, r) = if x0 < x1 { (x0, x1) } else { (x1, x0) };
                let (t, b) = if y0 < y1 { (y0, y1) } else { (y1, y0) };
                return Rect::from_ltrb(l, t, r, b);
            }
            n if n & 1 != 0 => {
                let p = points[0];
                min = [p.x, p.y, p.x, p.y];
                max = min;
                offset = 1;
            }
            _ => {
                let (p0, p1) = (points[0], points[1]);
                min = [p0.x, p0.y, p1.x, p1.y];
                max = min;
                offset = 2;
            }
        }
        let mut accum = [0f32; 4];
        while offset != points.len() {
            let (p0, p1) = (points[offset], points[offset + 1]);
            let xy = [p0.x, p0.y, p1.x, p1.y];
            for i in 0..4 {
                accum[i] *= xy[i];
                min[i] = min[i].min(xy[i]);
                max[i] = max[i].max(xy[i]);
            }
            offset += 2;
        }
        if accum.iter().all(|&a| a * 0.0 == 0.0) {
            Rect::from_ltrb(
                min[0].min(min[2]),
                min[1].min(min[3]),
                max[0].max(max[2]),
                max[1].max(max[3]),
            )
        } else {
            None
        }
    }

    pub(crate) fn left(&self) -> f32 {
        self.left
    }

    pub(crate) fn top(&self) -> f32 {
        self.top
    }

    pub(crate) fn right(&self) -> f32 {
        self.right
    }

    pub(crate) fn bottom(&self) -> f32 {
        self.bottom
    }

    pub(crate) fn x(&self) -> f32 {
        self.left
    }

    pub(crate) fn y(&self) -> f32 {
        self.top
    }

    pub(crate) fn width(&self) -> f32 {
        self.right - self.left
    }

    pub(crate) fn height(&self) -> f32 {
        self.bottom - self.top
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.left == self.right || self.top == self.bottom
    }

    /// Rounded out to whole pixels in `i32` (saturating), at least one pixel a side; `None`
    /// when the right or bottom edge overflows.
    pub(crate) fn round_out(&self) -> Option<IntRect> {
        let left = saturate_i32(self.left.floor());
        let top = saturate_i32(self.top.floor());
        let right = saturate_i32(self.right.ceil());
        let bottom = saturate_i32(self.bottom.ceil());
        IntRect::from_xywh(
            left,
            top,
            1.max(right.saturating_sub(left)) as u32,
            1.max(bottom.saturating_sub(top)) as u32,
        )
    }

    /// The union, or `None` when it would not be a valid rect. An empty rect adds nothing.
    pub(crate) fn join(&self, other: &Self) -> Option<Self> {
        if other.is_empty() {
            return Some(*self);
        }
        if self.is_empty() {
            return Some(*other);
        }
        Rect::from_ltrb(
            self.left.min(other.left),
            self.top.min(other.top),
            self.right.max(other.right),
            self.bottom.max(other.bottom),
        )
    }

    pub(crate) fn outset(&self, dx: f32, dy: f32) -> Option<Self> {
        let (dx, dy) = (-dx, -dy);
        Rect::from_ltrb(
            self.left + dx,
            self.top + dy,
            self.right - dx,
            self.bottom - dy,
        )
    }

    /// The box of the rect's corners under `ts` (two corners without a skew, four with one).
    pub(crate) fn transform(&self, ts: Transform) -> Option<Self> {
        if ts.is_identity() {
            Some(*self)
        } else if ts.has_skew() {
            let mut pts = [
                Point::from_xy(self.left, self.top),
                Point::from_xy(self.right, self.top),
                Point::from_xy(self.left, self.bottom),
                Point::from_xy(self.right, self.bottom),
            ];
            ts.map_points(&mut pts);
            Rect::from_points(&pts)
        } else {
            let mut pts = [
                Point::from_xy(self.left, self.top),
                Point::from_xy(self.right, self.bottom),
            ];
            ts.map_points(&mut pts);
            Rect::from_points(&pts)
        }
    }
}

fn checked_f32_sub(a: f32, b: f32) -> Option<f32> {
    let n = f64::from(a) - f64::from(b);
    (n > f64::from(f32::MIN) && n < f64::from(f32::MAX)).then_some(n as f32)
}

/// The largest `i32` an `f32` holds exactly.
const MAX_I32_IN_F32: f32 = 2_147_483_520.0;

/// tiny-skia's `saturate_from`: clamped to ±[`MAX_I32_IN_F32`] (a NaN to the maximum).
fn saturate_i32(x: f32) -> i32 {
    let x = if x < MAX_I32_IN_F32 {
        x
    } else {
        MAX_I32_IN_F32
    };
    let x = if x > -MAX_I32_IN_F32 {
        x
    } else {
        -MAX_I32_IN_F32
    };
    x as i32
}

/// A rect of whole pixels with a positive width and height whose right and bottom edges fit
/// in `i32`.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) struct IntRect {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

impl IntRect {
    pub(crate) fn from_xywh(x: i32, y: i32, width: u32, height: u32) -> Option<Self> {
        x.checked_add(i32::try_from(width).ok()?)?;
        y.checked_add(i32::try_from(height).ok()?)?;
        (width > 0 && height > 0).then_some(IntRect {
            x,
            y,
            width,
            height,
        })
    }

    pub(crate) fn from_ltrb(left: i32, top: i32, right: i32, bottom: i32) -> Option<Self> {
        let width = u32::try_from(right.checked_sub(left)?).ok()?;
        let height = u32::try_from(bottom.checked_sub(top)?).ok()?;
        IntRect::from_xywh(left, top, width, height)
    }

    pub(crate) fn x(&self) -> i32 {
        self.x
    }

    pub(crate) fn y(&self) -> i32 {
        self.y
    }

    pub(crate) fn left(&self) -> i32 {
        self.x
    }

    pub(crate) fn top(&self) -> i32 {
        self.y
    }

    pub(crate) fn width(&self) -> u32 {
        self.width
    }

    pub(crate) fn height(&self) -> u32 {
        self.height
    }

    pub(crate) fn right(&self) -> i32 {
        self.x + self.width as i32
    }

    pub(crate) fn bottom(&self) -> i32 {
        self.y + self.height as i32
    }

    pub(crate) fn inset(&self, dx: i32, dy: i32) -> Option<Self> {
        IntRect::from_ltrb(
            self.left() + dx,
            self.top() + dy,
            self.right() - dx,
            self.bottom() - dy,
        )
    }

    pub(crate) fn make_outset(&self, dx: i32, dy: i32) -> Option<Self> {
        IntRect::from_ltrb(
            self.left().saturating_sub(dx),
            self.top().saturating_sub(dy),
            self.right().saturating_add(dx),
            self.bottom().saturating_add(dy),
        )
    }

    pub(crate) fn to_rect(self) -> Rect {
        // Valid by construction: its edges are whole numbers, its sides positive.
        Rect {
            left: self.x as f32,
            top: self.y as f32,
            right: self.x as f32 + self.width as f32,
            bottom: self.y as f32 + self.height as f32,
        }
    }

    pub(crate) fn contains(&self, other: &Self) -> bool {
        self.x <= other.x
            && self.y <= other.y
            && self.right() >= other.right()
            && self.bottom() >= other.bottom()
    }

    pub(crate) fn intersect(&self, other: &Self) -> Option<Self> {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        let w = u32::try_from(right.checked_sub(left)?).ok()?;
        let h = u32::try_from(bottom.checked_sub(top)?).ok()?;
        IntRect::from_xywh(left, top, w, h)
    }
}

/// A path verb: each takes 1, 1, 2, 3 or 0 points.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum PathVerb {
    Move,
    Line,
    Quad,
    Cubic,
    Close,
}

/// A path: at least two verbs, starting with a move, with finite points and their box.
#[derive(Clone, PartialEq)]
pub(crate) struct Path {
    verbs: Vec<PathVerb>,
    points: Vec<Point>,
    bounds: Rect,
}

impl Path {
    pub(crate) fn bounds(&self) -> Rect {
        self.bounds
    }

    pub(crate) fn points(&self) -> &[Point] {
        &self.points
    }

    /// The path mapped by `ts`, or `None` when a point is no longer finite.
    pub(crate) fn transform(mut self, ts: Transform) -> Option<Self> {
        if ts.is_identity() {
            return Some(self);
        }
        ts.map_points(&mut self.points);
        self.bounds = Rect::from_points(&self.points)?;
        Some(self)
    }

    pub(crate) fn segments(&self) -> PathSegments<'_> {
        PathSegments {
            path: self,
            verb: 0,
            point: 0,
        }
    }
}

impl fmt::Debug for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Path")
            .field("verbs", &self.verbs)
            .field("points", &self.points)
            .field("bounds", &self.bounds)
            .finish()
    }
}

#[derive(Copy, Clone, PartialEq, Debug)]
pub(crate) enum PathSegment {
    MoveTo(Point),
    LineTo(Point),
    QuadTo(Point, Point),
    CubicTo(Point, Point, Point),
    Close,
}

/// A path's segments in order (no auto-close).
pub(crate) struct PathSegments<'a> {
    path: &'a Path,
    verb: usize,
    point: usize,
}

impl Iterator for PathSegments<'_> {
    type Item = PathSegment;

    fn next(&mut self) -> Option<PathSegment> {
        let verb = *self.path.verbs.get(self.verb)?;
        self.verb += 1;
        let p = &self.path.points;
        Some(match verb {
            PathVerb::Move => {
                self.point += 1;
                PathSegment::MoveTo(p[self.point - 1])
            }
            PathVerb::Line => {
                self.point += 1;
                PathSegment::LineTo(p[self.point - 1])
            }
            PathVerb::Quad => {
                self.point += 2;
                PathSegment::QuadTo(p[self.point - 2], p[self.point - 1])
            }
            PathVerb::Cubic => {
                self.point += 3;
                PathSegment::CubicTo(p[self.point - 3], p[self.point - 2], p[self.point - 1])
            }
            PathVerb::Close => PathSegment::Close,
        })
    }
}

/// Builds a [`Path`] as tiny-skia's `PathBuilder` does: a move after a move replaces it, a
/// segment after a close (or first) starts with a move to the last contour's start (or the
/// origin), and a close after a close is dropped.
#[derive(Clone, Default, Debug)]
pub(crate) struct PathBuilder {
    verbs: Vec<PathVerb>,
    points: Vec<Point>,
    last_move_to_index: usize,
    move_to_required: bool,
}

impl PathBuilder {
    pub(crate) fn new() -> Self {
        PathBuilder::with_capacity(0, 0)
    }

    pub(crate) fn with_capacity(verbs: usize, points: usize) -> Self {
        PathBuilder {
            verbs: Vec::with_capacity(verbs),
            points: Vec::with_capacity(points),
            last_move_to_index: 0,
            move_to_required: true,
        }
    }

    /// A closed rect path, clockwise from the top left, with the rect as its box.
    pub(crate) fn from_rect(rect: Rect) -> Path {
        Path {
            bounds: rect,
            verbs: vec![
                PathVerb::Move,
                PathVerb::Line,
                PathVerb::Line,
                PathVerb::Line,
                PathVerb::Close,
            ],
            points: vec![
                Point::from_xy(rect.left(), rect.top()),
                Point::from_xy(rect.right(), rect.top()),
                Point::from_xy(rect.right(), rect.bottom()),
                Point::from_xy(rect.left(), rect.bottom()),
            ],
        }
    }

    pub(crate) fn move_to(&mut self, x: f32, y: f32) {
        if let Some(PathVerb::Move) = self.verbs.last() {
            let last = self.points.len() - 1;
            self.points[last] = Point::from_xy(x, y);
        } else {
            self.last_move_to_index = self.points.len();
            self.move_to_required = false;
            self.verbs.push(PathVerb::Move);
            self.points.push(Point::from_xy(x, y));
        }
    }

    fn inject_move_to_if_needed(&mut self) {
        if self.move_to_required {
            match self.points.get(self.last_move_to_index).copied() {
                Some(p) => self.move_to(p.x, p.y),
                None => self.move_to(0.0, 0.0),
            }
        }
    }

    pub(crate) fn line_to(&mut self, x: f32, y: f32) {
        self.inject_move_to_if_needed();
        self.verbs.push(PathVerb::Line);
        self.points.push(Point::from_xy(x, y));
    }

    pub(crate) fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.inject_move_to_if_needed();
        self.verbs.push(PathVerb::Quad);
        self.points.push(Point::from_xy(x1, y1));
        self.points.push(Point::from_xy(x, y));
    }

    pub(crate) fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.inject_move_to_if_needed();
        self.verbs.push(PathVerb::Cubic);
        self.points.push(Point::from_xy(x1, y1));
        self.points.push(Point::from_xy(x2, y2));
        self.points.push(Point::from_xy(x, y));
    }

    pub(crate) fn close(&mut self) {
        if self.verbs.last().is_some_and(|&v| v != PathVerb::Close) {
            self.verbs.push(PathVerb::Close);
        }
        self.move_to_required = true;
    }

    pub(crate) fn last_point(&self) -> Option<Point> {
        self.points.last().copied()
    }

    pub(crate) fn push_rect(&mut self, rect: Rect) {
        self.move_to(rect.left(), rect.top());
        self.line_to(rect.right(), rect.top());
        self.line_to(rect.right(), rect.bottom());
        self.line_to(rect.left(), rect.bottom());
        self.close();
    }

    /// The path, or `None` with fewer than two verbs or points with no valid box.
    pub(crate) fn finish(self) -> Option<Path> {
        if self.verbs.len() <= 1 {
            return None;
        }
        let bounds = Rect::from_points(&self.points)?;
        Some(Path {
            bounds,
            verbs: self.verbs,
            points: self.points,
        })
    }
}

/// A straight-alpha colour, each channel in 0..1.
#[derive(Copy, Clone, PartialEq, Debug)]
pub(crate) struct Color {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

/// tiny-skia's `NormalizedF32::new_clamped`: a value not finite is 0.
fn clamped(v: f32) -> f32 {
    if v.is_finite() {
        1f32.min(v).max(0.0)
    } else {
        0.0
    }
}

impl Color {
    pub(crate) const TRANSPARENT: Color = Color {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };

    /// `None` unless every channel is finite and in 0..1.
    pub(crate) fn from_rgba(r: f32, g: f32, b: f32, a: f32) -> Option<Self> {
        let ok = |v: f32| v.is_finite() && (0.0..=1.0).contains(&v);
        (ok(r) && ok(g) && ok(b) && ok(a)).then_some(Color { r, g, b, a })
    }

    pub(crate) fn red(&self) -> f32 {
        self.r
    }

    pub(crate) fn green(&self) -> f32 {
        self.g
    }

    pub(crate) fn blue(&self) -> f32 {
        self.b
    }

    pub(crate) fn alpha(&self) -> f32 {
        self.a
    }

    /// Alpha times `opacity` (clamped to 0..1, a NaN to 1).
    pub(crate) fn apply_opacity(&mut self, opacity: f32) {
        self.a = clamped(self.a * 1f32.min(opacity).max(0.0));
    }

    pub(crate) fn is_opaque(&self) -> bool {
        self.a == 1.0
    }

    /// Premultiplied, each colour channel clamped to 0..1.
    pub(crate) fn premultiply(&self) -> PremultipliedColor {
        if self.is_opaque() {
            PremultipliedColor(*self)
        } else {
            PremultipliedColor(Color {
                r: clamped(self.r * self.a),
                g: clamped(self.g * self.a),
                b: clamped(self.b * self.a),
                a: self.a,
            })
        }
    }

    /// Each channel times 255, plus a half, truncated.
    pub(crate) fn to_color_u8(self) -> [u8; 4] {
        to_u8(&self)
    }
}

fn to_u8(c: &Color) -> [u8; 4] {
    [
        (c.r * 255.0 + 0.5) as u8,
        (c.g * 255.0 + 0.5) as u8,
        (c.b * 255.0 + 0.5) as u8,
        (c.a * 255.0 + 0.5) as u8,
    ]
}

/// A premultiplied colour, each channel in 0..1.
#[derive(Copy, Clone, PartialEq, Debug)]
pub(crate) struct PremultipliedColor(Color);

impl PremultipliedColor {
    /// Each channel times 255, plus a half, truncated.
    pub(crate) fn to_color_u8(self) -> [u8; 4] {
        to_u8(&self.0)
    }
}

/// A premultiplied 8-bit pixel back to straight alpha: each colour channel divided by alpha in
/// f64, rounded half up; an opaque pixel as it is.
pub(crate) fn demultiply(p: [u8; 4]) -> [u8; 4] {
    let alpha = p[3];
    if alpha == 255 {
        p
    } else {
        let a = f64::from(alpha) / 255.0;
        let c = |v: u8| (f64::from(v) / a + 0.5) as u8;
        [c(p[0]), c(p[1]), c(p[2]), alpha]
    }
}

/// The bytes a `width` x `height` RGBA8 pixmap holds, or `None` when either is 0, a row's bytes
/// overflow `i32`, or the total overflows `usize`.
fn data_len(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    let row = i32::try_from(width).ok()?.checked_mul(4)? as usize;
    let h = ((height - 1) as usize).checked_mul(row)?;
    h.checked_add((width as usize).checked_mul(4)?)
}

/// An owned premultiplied RGBA8 pixel buffer, row major.
#[derive(Clone, PartialEq)]
pub(crate) struct Pixmap {
    data: Vec<u8>,
    width: u32,
    height: u32,
}

impl fmt::Debug for Pixmap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Pixmap({}x{})", self.width, self.height)
    }
}

impl Pixmap {
    /// A transparent pixmap, or `None` for a size [`data_len`] rejects.
    pub(crate) fn new(width: u32, height: u32) -> Option<Self> {
        let len = data_len(width, height)?;
        Some(Pixmap {
            data: vec![0; len],
            width,
            height,
        })
    }

    /// `data` as a pixmap, or `None` unless it is exactly the size's bytes.
    pub(crate) fn from_vec(data: Vec<u8>, width: u32, height: u32) -> Option<Self> {
        (data.len() == data_len(width, height)?).then_some(Pixmap {
            data,
            width,
            height,
        })
    }

    pub(crate) fn width(&self) -> u32 {
        self.width
    }

    pub(crate) fn height(&self) -> u32 {
        self.height
    }

    pub(crate) fn data(&self) -> &[u8] {
        &self.data
    }

    pub(crate) fn data_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }

    pub(crate) fn take(self) -> Vec<u8> {
        self.data
    }

    pub(crate) fn as_ref(&self) -> PixmapRef<'_> {
        PixmapRef {
            data: &self.data,
            width: self.width,
            height: self.height,
        }
    }

    pub(crate) fn as_mut(&mut self) -> PixmapMut<'_> {
        PixmapMut {
            data: &mut self.data,
            width: self.width,
            height: self.height,
        }
    }
}

/// A borrowed premultiplied RGBA8 pixel buffer.
#[derive(Copy, Clone)]
pub(crate) struct PixmapRef<'a> {
    data: &'a [u8],
    width: u32,
    height: u32,
}

impl<'a> PixmapRef<'a> {
    /// `None` for a size [`data_len`] rejects or fewer bytes than it holds.
    pub(crate) fn from_bytes(data: &'a [u8], width: u32, height: u32) -> Option<Self> {
        (data.len() >= data_len(width, height)?).then_some(PixmapRef {
            data,
            width,
            height,
        })
    }

    pub(crate) fn width(&self) -> u32 {
        self.width
    }

    pub(crate) fn height(&self) -> u32 {
        self.height
    }

    pub(crate) fn data(&self) -> &'a [u8] {
        self.data
    }
}

/// A mutably borrowed premultiplied RGBA8 pixel buffer.
pub(crate) struct PixmapMut<'a> {
    data: &'a mut [u8],
    width: u32,
    height: u32,
}

impl<'a> PixmapMut<'a> {
    /// `None` for a size [`data_len`] rejects or fewer bytes than it holds.
    pub(crate) fn from_bytes(data: &'a mut [u8], width: u32, height: u32) -> Option<Self> {
        (data.len() >= data_len(width, height)?).then_some(PixmapMut {
            data,
            width,
            height,
        })
    }

    pub(crate) fn width(&self) -> u32 {
        self.width
    }

    pub(crate) fn height(&self) -> u32 {
        self.height
    }

    pub(crate) fn data_mut(&mut self) -> &mut [u8] {
        self.data
    }
}

/// Conversions between these types and tiny-skia's, for the tests' oracle only.
#[cfg(test)]
pub(crate) mod oracle {
    use super::*;

    /// A tiny-skia value as Pigment's own.
    pub(crate) trait Own {
        type T;
        fn own(self) -> Self::T;
    }

    /// One of Pigment's values as tiny-skia's.
    pub(crate) trait Ts {
        type T;
        fn ts(self) -> Self::T;
    }

    /// A tiny-skia pixmap's pixels, borrowed as Pigment's.
    pub(crate) trait OwnMut {
        fn own_mut(&mut self) -> PixmapMut<'_>;
    }

    impl OwnMut for tiny_skia::Pixmap {
        fn own_mut(&mut self) -> PixmapMut<'_> {
            let (w, h) = (self.width(), self.height());
            PixmapMut::from_bytes(self.data_mut(), w, h).unwrap()
        }
    }

    impl Own for tiny_skia::Transform {
        type T = Transform;
        fn own(self) -> Transform {
            Transform::from_row(self.sx, self.ky, self.kx, self.sy, self.tx, self.ty)
        }
    }

    impl Ts for Transform {
        type T = tiny_skia::Transform;
        fn ts(self) -> tiny_skia::Transform {
            tiny_skia::Transform::from_row(self.sx, self.ky, self.kx, self.sy, self.tx, self.ty)
        }
    }

    impl Ts for Point {
        type T = tiny_skia::Point;
        fn ts(self) -> tiny_skia::Point {
            tiny_skia::Point::from_xy(self.x, self.y)
        }
    }

    impl<'a> Own for tiny_skia::PixmapRef<'a> {
        type T = PixmapRef<'a>;
        fn own(self) -> PixmapRef<'a> {
            PixmapRef::from_bytes(self.data(), self.width(), self.height()).unwrap()
        }
    }

    impl Own for tiny_skia::Pixmap {
        type T = Pixmap;
        fn own(self) -> Pixmap {
            let (w, h) = (self.width(), self.height());
            Pixmap::from_vec(self.take(), w, h).unwrap()
        }
    }

    impl OwnMut for tiny_skia::PixmapMut<'_> {
        fn own_mut(&mut self) -> PixmapMut<'_> {
            let (w, h) = (self.width(), self.height());
            PixmapMut::from_bytes(self.data_mut(), w, h).unwrap()
        }
    }

    impl Own for tiny_skia::Point {
        type T = Point;
        fn own(self) -> Point {
            Point::from_xy(self.x, self.y)
        }
    }

    impl Own for tiny_skia::Rect {
        type T = Rect;
        fn own(self) -> Rect {
            Rect::from_ltrb(self.left(), self.top(), self.right(), self.bottom()).unwrap()
        }
    }

    impl Ts for Rect {
        type T = tiny_skia::Rect;
        fn ts(self) -> tiny_skia::Rect {
            tiny_skia::Rect::from_ltrb(self.left, self.top, self.right, self.bottom).unwrap()
        }
    }

    impl Own for tiny_skia::Color {
        type T = Color;
        fn own(self) -> Color {
            Color::from_rgba(self.red(), self.green(), self.blue(), self.alpha()).unwrap()
        }
    }

    impl Ts for Color {
        type T = tiny_skia::Color;
        fn ts(self) -> tiny_skia::Color {
            tiny_skia::Color::from_rgba(self.r, self.g, self.b, self.a).unwrap()
        }
    }

    impl Own for &tiny_skia::Path {
        type T = Path;
        /// The same verbs and points; the box is the same computation.
        fn own(self) -> Path {
            use tiny_skia::PathSegment as S;
            let verbs = self
                .segments()
                .map(|s| match s {
                    S::MoveTo(_) => PathVerb::Move,
                    S::LineTo(_) => PathVerb::Line,
                    S::QuadTo(..) => PathVerb::Quad,
                    S::CubicTo(..) => PathVerb::Cubic,
                    S::Close => PathVerb::Close,
                })
                .collect();
            let points: Vec<Point> = self.points().iter().map(|p| p.own()).collect();
            let bounds = Rect::from_points(&points).unwrap();
            assert_eq!(bounds.ts(), self.bounds());
            Path {
                verbs,
                points,
                bounds,
            }
        }
    }

    impl Own for tiny_skia::Path {
        type T = Path;
        fn own(self) -> Path {
            (&self).own()
        }
    }

    impl Ts for &Path {
        type T = tiny_skia::Path;
        fn ts(self) -> tiny_skia::Path {
            let mut pb = tiny_skia::PathBuilder::new();
            for s in self.segments() {
                match s {
                    PathSegment::MoveTo(p) => pb.move_to(p.x, p.y),
                    PathSegment::LineTo(p) => pb.line_to(p.x, p.y),
                    PathSegment::QuadTo(p1, p) => pb.quad_to(p1.x, p1.y, p.x, p.y),
                    PathSegment::CubicTo(p1, p2, p) => {
                        pb.cubic_to(p1.x, p1.y, p2.x, p2.y, p.x, p.y)
                    }
                    PathSegment::Close => pb.close(),
                }
            }
            let path = pb.finish().unwrap();
            assert_eq!(path.points().len(), self.points.len());
            path
        }
    }

    impl Ts for Path {
        type T = tiny_skia::Path;
        fn ts(self) -> tiny_skia::Path {
            (&self).ts()
        }
    }

    impl Ts for Pixmap {
        type T = tiny_skia::Pixmap;
        fn ts(self) -> tiny_skia::Pixmap {
            let size = tiny_skia::IntSize::from_wh(self.width, self.height).unwrap();
            tiny_skia::Pixmap::from_vec(self.data, size).unwrap()
        }
    }
}

/// Randomised checks against tiny-skia-path (through `tiny_skia`'s re-exports): every result
/// bit for bit, NaN, infinities, signed zeros, huge and tiny values and near-singular matrices
/// included.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;
    use tiny_skia as ts;

    const CASES: usize = 20_000;

    /// A float from a mix of the ordinary and the awkward.
    fn f(rng: &mut Rng) -> f32 {
        match (rng.next() * 12.0) as u32 {
            0 => rng.pick(&[
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                0.0,
                -0.0,
                f32::MAX,
                f32::MIN,
                f32::MIN_POSITIVE,
                1.0,
                -1.0,
                NEARLY_ZERO,
                2_147_483_520.0,
                2_147_483_648.0,
            ]),
            1 => rng.range(-1e38, 1e38) as f32,
            2 => rng.range(-1e-6, 1e-6) as f32,
            3 => rng.range(-3e9, 3e9) as f32,
            4 => (rng.range(-100.0, 100.0) as f32).round(),
            5 => rng.range(-1e-30, 1e-30) as f32,
            _ => rng.range(-1000.0, 1000.0) as f32,
        }
    }

    /// A transform: identity, translate, scale-translate, general or near-singular.
    fn transform(rng: &mut Rng) -> Transform {
        match (rng.next() * 6.0) as u32 {
            0 => Transform::identity(),
            1 => Transform::from_translate(f(rng), f(rng)),
            2 => Transform::from_row(f(rng), 0.0, 0.0, f(rng), f(rng), f(rng)),
            3 => {
                // Rows nearly parallel: a determinant near the tolerance.
                let (a, b) = (f(rng), f(rng));
                let k = rng.range(0.5, 2.0) as f32;
                let e = rng.pick(&[0.0, 1e-7, 1e-4, 1e-2, NEARLY_ZERO * NEARLY_ZERO]);
                Transform::from_row(a, k * a + e, b, k * b, f(rng), f(rng))
            }
            _ => Transform::from_row(f(rng), f(rng), f(rng), f(rng), f(rng), f(rng)),
        }
    }

    fn bits(t: Transform) -> [u32; 6] {
        [t.sx, t.ky, t.kx, t.sy, t.tx, t.ty].map(f32::to_bits)
    }

    fn ts_bits(t: ts::Transform) -> [u32; 6] {
        [t.sx, t.ky, t.kx, t.sy, t.tx, t.ty].map(f32::to_bits)
    }

    fn to_ts(t: Transform) -> ts::Transform {
        ts::Transform::from_row(t.sx, t.ky, t.kx, t.sy, t.tx, t.ty)
    }

    fn rect_bits(r: Option<Rect>) -> Option<[u32; 4]> {
        r.map(|r| [r.left, r.top, r.right, r.bottom].map(f32::to_bits))
    }

    fn ts_rect_bits(r: Option<ts::Rect>) -> Option<[u32; 4]> {
        r.map(|r| [r.left(), r.top(), r.right(), r.bottom()].map(f32::to_bits))
    }

    #[test]
    fn transforms_match_tiny_skia() {
        // `invert`'s tolerance at its boundary: determinants of exactly `NEARLY_ZERO^3` and its
        // neighbours (a skew of 1 against a zero takes the general branch).
        let tol = NEARLY_ZERO * NEARLY_ZERO * NEARLY_ZERO;
        for det in [
            tol,
            tol.next_up(),
            tol.next_down(),
            -tol,
            -tol.next_up(),
            0.0,
            -0.0,
        ] {
            for t in [
                Transform::from_row(det, 0.0, 1.0, 1.0, 3.0, -2.0),
                Transform::from_row(1.0, 1.0, 0.0, det, 0.5, 7.0),
            ] {
                assert_eq!(
                    t.invert().map(bits),
                    to_ts(t).invert().map(ts_bits),
                    "{t:?}"
                );
            }
        }
        let mut rng = Rng::new(0.61);
        let mut inverted = 0;
        for i in 0..CASES {
            let (a, b) = (transform(&mut rng), transform(&mut rng));
            let (ta, tb) = (to_ts(a), to_ts(b));
            let inv = a.invert();
            inverted += usize::from(inv.is_some());
            assert_eq!(inv.map(bits), ta.invert().map(ts_bits), "invert {i}: {a:?}");
            assert_eq!(
                bits(a.pre_concat(b)),
                ts_bits(ta.pre_concat(tb)),
                "pre_concat {i}"
            );
            assert_eq!(
                bits(a.post_concat(b)),
                ts_bits(ta.post_concat(tb)),
                "post_concat {i}"
            );
            let (x, y) = (f(&mut rng), f(&mut rng));
            assert_eq!(
                bits(a.pre_scale(x, y)),
                ts_bits(ta.pre_scale(x, y)),
                "pre_scale {i}"
            );
            assert_eq!(
                bits(a.post_translate(x, y)),
                ts_bits(ta.post_translate(x, y)),
                "post_translate {i}"
            );
            let mut pts: Vec<Point> = (0..5)
                .map(|_| Point::from_xy(f(&mut rng), f(&mut rng)))
                .collect();
            let mut want: Vec<ts::Point> =
                pts.iter().map(|p| ts::Point::from_xy(p.x, p.y)).collect();
            a.map_points(&mut pts);
            ta.map_points(&mut want);
            let got: Vec<_> = pts.iter().map(|p| (p.x.to_bits(), p.y.to_bits())).collect();
            let want: Vec<_> = want
                .iter()
                .map(|p| (p.x.to_bits(), p.y.to_bits()))
                .collect();
            assert_eq!(got, want, "map_points {i}");
            let s = (a.sx, a.kx, a.ky, a.sy);
            let res = a.resolution_scale();
            let want = ts::PathStroker::compute_resolution_scale(&ta);
            assert_eq!(res.to_bits(), want.to_bits(), "resolution scale {i}: {s:?}");
        }
        // Both outcomes are exercised.
        assert!(inverted > CASES / 4 && inverted < CASES, "{inverted}");
    }

    #[test]
    fn rects_match_tiny_skia() {
        let mut rng = Rng::new(0.29);
        let mut valid = 0;
        for i in 0..CASES {
            let (l, t, r, b) = (f(&mut rng), f(&mut rng), f(&mut rng), f(&mut rng));
            // Ordered edges half the time, so most cases get past the order check.
            let (l, r, t, b) = if rng.next() < 0.5 {
                (l.min(r), l.max(r), t.min(b), t.max(b))
            } else {
                (l, r, t, b)
            };
            let got = Rect::from_ltrb(l, t, r, b);
            let want = ts::Rect::from_ltrb(l, t, r, b);
            assert_eq!(rect_bits(got), ts_rect_bits(want), "from_ltrb {i}");
            assert_eq!(
                rect_bits(Rect::from_xywh(l, t, r, b)),
                ts_rect_bits(ts::Rect::from_xywh(l, t, r, b)),
                "from_xywh {i}"
            );
            let n = (rng.next() * 8.0) as usize;
            let pts: Vec<Point> = (0..n)
                .map(|_| Point::from_xy(f(&mut rng), f(&mut rng)))
                .collect();
            let ts_pts: Vec<ts::Point> = pts.iter().map(|p| ts::Point::from_xy(p.x, p.y)).collect();
            assert_eq!(
                rect_bits(Rect::from_points(&pts)),
                ts_rect_bits(ts::Rect::from_points(&ts_pts)),
                "from_points {i}: {pts:?}"
            );
            let (Some(got), Some(want)) = (got, want) else {
                continue;
            };
            valid += 1;
            let ir = |r: Option<IntRect>| r.map(|r| (r.x(), r.y(), r.width(), r.height()));
            let ts_ir = |r: Option<ts::IntRect>| r.map(|r| (r.x(), r.y(), r.width(), r.height()));
            assert_eq!(
                ir(got.round_out()),
                ts_ir(want.round_out()),
                "round_out {i}"
            );
            let ts = transform(&mut rng);
            assert_eq!(
                rect_bits(got.transform(ts)),
                ts_rect_bits(want.transform(to_ts(ts))),
                "transform {i}"
            );
            let (dx, dy) = (f(&mut rng), f(&mut rng));
            assert_eq!(
                rect_bits(got.outset(dx, dy)),
                ts_rect_bits(want.outset(dx, dy)),
                "outset {i}"
            );
            let o = (f(&mut rng), f(&mut rng), f(&mut rng), f(&mut rng));
            let (l2, r2, t2, b2) = (o.0.min(o.1), o.0.max(o.1), o.2.min(o.3), o.2.max(o.3));
            if let (Some(a), Some(b)) = (
                Rect::from_ltrb(l2, t2, r2, b2),
                ts::Rect::from_ltrb(l2, t2, r2, b2),
            ) {
                assert_eq!(
                    rect_bits(got.join(&a)),
                    ts_rect_bits(want.join(&b)),
                    "join {i}"
                );
            }
        }
        assert!(valid > CASES / 4, "{valid}");
    }

    #[test]
    fn path_builders_match_tiny_skia() {
        let mut rng = Rng::new(0.83);
        let mut paths = 0;
        for i in 0..CASES {
            let mut pb = PathBuilder::new();
            let mut want = ts::PathBuilder::new();
            for _ in 0..(rng.next() * 9.0) as usize {
                let p: [f32; 6] = std::array::from_fn(|_| f(&mut rng));
                match (rng.next() * 7.0) as u32 {
                    0 => {
                        pb.move_to(p[0], p[1]);
                        want.move_to(p[0], p[1]);
                    }
                    1 | 2 => {
                        pb.line_to(p[0], p[1]);
                        want.line_to(p[0], p[1]);
                    }
                    3 => {
                        pb.quad_to(p[0], p[1], p[2], p[3]);
                        want.quad_to(p[0], p[1], p[2], p[3]);
                    }
                    4 => {
                        pb.cubic_to(p[0], p[1], p[2], p[3], p[4], p[5]);
                        want.cubic_to(p[0], p[1], p[2], p[3], p[4], p[5]);
                    }
                    5 => {
                        pb.close();
                        want.close();
                    }
                    _ => {
                        if let Some(r) = Rect::from_xywh(p[0], p[1], p[2].abs(), p[3].abs()) {
                            pb.push_rect(r);
                            want.push_rect(
                                ts::Rect::from_ltrb(r.left, r.top, r.right, r.bottom).unwrap(),
                            );
                        }
                    }
                }
                let lp = |p: Option<Point>| p.map(|p| (p.x.to_bits(), p.y.to_bits()));
                let ts_lp = |p: Option<ts::Point>| p.map(|p| (p.x.to_bits(), p.y.to_bits()));
                assert_eq!(
                    lp(pb.last_point()),
                    ts_lp(want.last_point()),
                    "last_point {i}"
                );
            }
            let (got, want) = (pb.finish(), want.finish());
            assert_eq!(got.is_some(), want.is_some(), "finish {i}");
            let (Some(got), Some(want)) = (got, want) else {
                continue;
            };
            paths += 1;
            same_path(&got, &want, i);
            let t = transform(&mut rng);
            let (got, want) = (got.transform(t), want.transform(to_ts(t)));
            assert_eq!(got.is_some(), want.is_some(), "transform {i}");
            if let (Some(got), Some(want)) = (got, want) {
                same_path(&got, &want, i);
            }
        }
        assert!(paths > CASES / 4, "{paths}");
    }

    /// The same segments, point bits and bounds bits.
    fn same_path(got: &Path, want: &ts::Path, i: usize) {
        let segs: Vec<String> = got.segments().map(|s| format!("{s:?}")).collect();
        let ts_segs: Vec<String> = want
            .segments()
            .map(|s| {
                let p = |p: ts::Point| Point::from_xy(p.x, p.y);
                format!(
                    "{:?}",
                    match s {
                        ts::PathSegment::MoveTo(a) => PathSegment::MoveTo(p(a)),
                        ts::PathSegment::LineTo(a) => PathSegment::LineTo(p(a)),
                        ts::PathSegment::QuadTo(a, b) => PathSegment::QuadTo(p(a), p(b)),
                        ts::PathSegment::CubicTo(a, b, c) => {
                            PathSegment::CubicTo(p(a), p(b), p(c))
                        }
                        ts::PathSegment::Close => PathSegment::Close,
                    }
                )
            })
            .collect();
        assert_eq!(segs, ts_segs, "segments {i}");
        let pts: Vec<_> = got
            .points()
            .iter()
            .map(|p| (p.x.to_bits(), p.y.to_bits()))
            .collect();
        let ts_pts: Vec<_> = want
            .points()
            .iter()
            .map(|p| (p.x.to_bits(), p.y.to_bits()))
            .collect();
        assert_eq!(pts, ts_pts, "points {i}");
        assert_eq!(
            rect_bits(Some(got.bounds())),
            ts_rect_bits(Some(want.bounds())),
            "bounds {i}"
        );
    }
}
