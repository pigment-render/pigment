//! Pigment's own stroker: tiny-skia-path 0.12's `PathStroker`, copied so a stroke's outline has
//! the same points, in the same order, bit for bit. `crate::draw::stroke` fills the outline as
//! before, so the bytes are tiny-skia's.
//!
//! The steps are tiny-skia's (Skia's `SkStroke`): each contour is walked with auto-close; lines
//! are offset by the radius along their normal; quads and cubics are offset by fitting quads to
//! the offset curve, splitting until the fit is within `1 / (4 * res_scale)` (cubics first at
//! their inflections); segments are joined (miter up to the miter limit, round, bevel) and open
//! contours capped (butt, round, square); a cubic's cusp gets a circle. Round pieces are conics,
//! turned into quads as tiny-skia's `PathBuilder` does. Every float operation keeps tiny-skia's
//! order (no fused multiply-add), so the points are equal, not just close.
//!
//! What differs is only around the copy: the outline is built in a plain [`Builder`] (tiny-skia's
//! `PathBuilder` semantics, which [`Builder::finish`] replays into a `geom::Path`), MiterClip
//! is left out (Pigment never asks for it), and a curve whose maximum curvature is a NaN (an
//! overflow, where tiny-skia's `unwrap` panics) is offset as a line. [`outline`] also skips a
//! stroke whose outline could not change a pixel: before stroking ([`Reach`]), or as soon as the
//! stroker emits a point that shows it ([`Watch`]).
//!
//! Adapted from tiny-skia-path 0.12.0 (`stroker.rs`, `path_builder.rs`, `path.rs`,
//! `path_geometry.rs`, `lib.rs`), <https://github.com/linebender/tiny-skia>, under this notice:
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

use crate::cmd::{LineCap, LineJoin};

/// tiny-skia's `SCALAR_NEARLY_ZERO`.
pub(crate) const NEARLY_ZERO: f32 = 1.0 / (1 << 12) as f32;
/// tiny-skia's `SCALAR_ROOT_2_OVER_2` (0.707106781, the same f32).
const ROOT_2_OVER_2: f32 = core::f32::consts::FRAC_1_SQRT_2;
/// tiny-skia's `FLOAT_PI` (3.14159265, the same f32).
const FLOAT_PI: f32 = core::f32::consts::PI;

// ---------------------------------------------------------------------------------------------
// Points (tiny-skia-path's `Point` methods, in its float order).

fn pt(x: f32, y: f32) -> Point {
    Point::from_xy(x, y)
}

fn add(a: Point, b: Point) -> Point {
    pt(a.x + b.x, a.y + b.y)
}

fn sub(a: Point, b: Point) -> Point {
    pt(a.x - b.x, a.y - b.y)
}

fn neg(a: Point) -> Point {
    pt(-a.x, -a.y)
}

fn mul(a: Point, b: Point) -> Point {
    pt(a.x * b.x, a.y * b.y)
}

fn scaled(a: Point, s: f32) -> Point {
    pt(a.x * s, a.y * s)
}

fn splat(v: f32) -> Point {
    pt(v, v)
}

fn dot(a: Point, b: Point) -> f32 {
    a.x * b.x + a.y * b.y
}

fn cross(a: Point, b: Point) -> f32 {
    a.x * b.y - a.y * b.x
}

fn length_sqd(a: Point) -> f32 {
    dot(a, a)
}

fn distance_to_sqd(a: Point, b: Point) -> f32 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    dx * dx + dy * dy
}

/// `Point::is_finite`: the product of the coordinates is finite (so a huge pair counts as not).
pub(crate) fn finite(a: Point) -> bool {
    (a.x * a.y).is_finite()
}

fn can_normalize(a: Point) -> bool {
    a.x.is_finite() && a.y.is_finite() && (a.x != 0.0 || a.y != 0.0)
}

fn is_zero(a: Point) -> bool {
    a.x == 0.0 && a.y == 0.0
}

fn rotate_cw(a: Point) -> Point {
    pt(-a.y, a.x)
}

fn rotate_ccw(a: Point) -> Point {
    pt(a.y, -a.x)
}

fn equals_within_tolerance(a: Point, b: Point, tolerance: f32) -> bool {
    (a.x - b.x).abs() <= tolerance && (a.y - b.y).abs() <= tolerance
}

/// `set_point_length`: `(x, y)` scaled to `len`, or `None` (tiny-skia then holds `(0, 0)`).
pub(crate) fn with_length(x: f32, y: f32, len: f32) -> Option<Point> {
    let (xx, yy) = (f64::from(x), f64::from(y));
    let dscale = f64::from(len) / (xx * xx + yy * yy).sqrt();
    let (x, y) = (x * dscale as f32, y * dscale as f32);
    if !x.is_finite() || !y.is_finite() || (x == 0.0 && y == 0.0) {
        return None;
    }
    Some(pt(x, y))
}

/// `Point::set_length` in place: `(0, 0)` and `false` when it cannot.
fn set_length(a: &mut Point, len: f32) -> bool {
    match with_length(a.x, a.y, len) {
        Some(p) => {
            *a = p;
            true
        }
        None => {
            *a = Point::zero();
            false
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Curve geometry (tiny-skia-path's `path_geometry`). `t` values are plain `f32`s in 0..=1.

/// `NormalizedF32::new_clamped`.
fn clamped(n: f32) -> f32 {
    if n.is_finite() {
        1f32.min(n).max(0.0)
    } else {
        0.0
    }
}

/// `NormalizedF32Exclusive::new_bounded`.
pub(crate) fn bounded(n: f32) -> f32 {
    (1.0 - f32::EPSILON).min(n).max(f32::EPSILON)
}

fn interp(a: Point, b: Point, t: Point) -> Point {
    add(a, mul(sub(b, a), t))
}

fn times_2(a: Point) -> Point {
    add(a, a)
}

pub(crate) fn eval_quad_at(src: &[Point], t: f32) -> Point {
    let c = src[0];
    let b = times_2(sub(src[1], c));
    let a = add(sub(src[2], times_2(src[1])), c);
    let t = splat(t);
    add(mul(add(mul(a, t), b), t), c)
}

fn eval_quad_tangent_at(src: &[Point; 3], t: f32) -> Point {
    if (t == 0.0 && src[0] == src[1]) || (t == 1.0 && src[1] == src[2]) {
        return sub(src[2], src[0]);
    }
    let b = sub(src[1], src[0]);
    let a = sub(sub(src[2], src[1]), b);
    let t = add(mul(a, splat(t)), b);
    add(t, t)
}

pub(crate) fn eval_cubic_pos_at(src: &[Point], t: f32) -> Point {
    let (p0, p1, p2, p3) = (src[0], src[1], src[2], src[3]);
    let three = splat(3.0);
    let a = sub(add(p3, mul(three, sub(p1, p2))), p0);
    let b = mul(three, add(sub(p2, times_2(p1)), p0));
    let c = mul(three, sub(p1, p0));
    let t = splat(t);
    add(mul(add(mul(add(mul(a, t), b), t), c), t), p0)
}

fn eval_cubic_derivative(src: &[Point; 4], t: f32) -> Point {
    let (p0, p1, p2, p3) = (src[0], src[1], src[2], src[3]);
    let a = sub(add(p3, mul(splat(3.0), sub(p1, p2))), p0);
    let b = times_2(add(sub(p2, times_2(p1)), p0));
    let c = sub(p1, p0);
    let t = splat(t);
    add(mul(add(mul(a, t), b), t), c)
}

fn eval_cubic_tangent_at(src: &[Point; 4], t: f32) -> Point {
    if (t == 0.0 && src[0] == src[1]) || (t == 1.0 && src[2] == src[3]) {
        let mut tangent = if t == 0.0 {
            sub(src[2], src[0])
        } else {
            sub(src[3], src[1])
        };
        if tangent.x == 0.0 && tangent.y == 0.0 {
            tangent = sub(src[3], src[0]);
        }
        tangent
    } else {
        eval_cubic_derivative(src, t)
    }
}

pub(crate) fn chop_cubic_at2(src: &[Point], t: f32, dst: &mut [Point; 7]) {
    let (p0, p1, p2, p3) = (src[0], src[1], src[2], src[3]);
    let tt = splat(t);
    let ab = interp(p0, p1, tt);
    let bc = interp(p1, p2, tt);
    let cd = interp(p2, p3, tt);
    let abc = interp(ab, bc, tt);
    let bcd = interp(bc, cd, tt);
    let abcd = interp(abc, bcd, tt);
    *dst = [p0, ab, abc, abcd, bcd, cd, p3];
}

/// `valid_unit_divide`: `numer / denom` when it is strictly inside 0..1.
fn valid_unit_divide(mut numer: f32, mut denom: f32) -> Option<f32> {
    if numer < 0.0 {
        numer = -numer;
        denom = -denom;
    }
    if denom == 0.0 || numer == 0.0 || numer >= denom {
        return None;
    }
    let r = numer / denom;
    (r > 0.0 && r < 1.0).then_some(r)
}

/// `find_unit_quad_roots`: the roots of `a t^2 + b t + c` strictly inside 0..1, ascending.
fn find_unit_quad_roots(a: f32, b: f32, c: f32, roots: &mut [f32; 3]) -> usize {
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
    let mut n = 0;
    if let Some(r) = valid_unit_divide(q, a) {
        roots[n] = r;
        n += 1;
    }
    if let Some(r) = valid_unit_divide(c, q) {
        roots[n] = r;
        n += 1;
    }
    if n == 2 {
        if roots[0] > roots[1] {
            roots.swap(0, 1);
        } else if roots[0] == roots[1] {
            n -= 1;
        }
    }
    n
}

fn find_quad_max_curvature(src: &[Point; 3]) -> f32 {
    let ax = src[1].x - src[0].x;
    let ay = src[1].y - src[0].y;
    let bx = src[0].x - src[1].x - src[1].x + src[2].x;
    let by = src[0].y - src[1].y - src[1].y + src[2].y;
    let mut numer = -(ax * bx + ay * by);
    let mut denom = bx * bx + by * by;
    if denom < 0.0 {
        numer = -numer;
        denom = -denom;
    }
    if numer <= 0.0 {
        return 0.0;
    }
    if numer >= denom {
        return 1.0;
    }
    // tiny-skia unwraps `NormalizedF32::new` here, which panics on a NaN (a NaN numerator from
    // an overflow); 0 reduces the same contour to a line instead.
    let t = numer / denom;
    if t.is_nan() { 0.0 } else { t }
}

fn formulate_f1_dot_f2(src: [f32; 4]) -> [f32; 4] {
    let a = src[1] - src[0];
    let b = src[2] - 2.0 * src[1] + src[0];
    let c = src[3] + 3.0 * (src[1] - src[2]) - src[0];
    [c * c, 3.0 * b * c, 2.0 * b * b + c * a, a * b]
}

fn solve_cubic_poly(coeff: &[f32; 4], t: &mut [f32; 3]) -> usize {
    if coeff[0].abs() <= NEARLY_ZERO {
        let mut roots = [0.5; 3];
        let n = find_unit_quad_roots(coeff[1], coeff[2], coeff[3], &mut roots);
        t[..n].copy_from_slice(&roots[..n]);
        return n;
    }
    let inva = 1.0 / coeff[0];
    let a = coeff[1] * inva;
    let b = coeff[2] * inva;
    let c = coeff[3] * inva;
    let q = (a * a - b * 3.0) / 9.0;
    let r = (2.0 * a * a * a - 9.0 * a * b + 27.0 * c) / 54.0;
    let q3 = q * q * q;
    let r2_minus_q3 = r * r - q3;
    let adiv3 = a / 3.0;
    if r2_minus_q3 < 0.0 {
        let theta = 1f32.min(r / q3.sqrt()).max(-1.0).acos();
        let neg2_root_q = -2.0 * q.sqrt();
        t[0] = clamped(neg2_root_q * (theta / 3.0).cos() - adiv3);
        t[1] = clamped(neg2_root_q * ((theta + 2.0 * FLOAT_PI) / 3.0).cos() - adiv3);
        t[2] = clamped(neg2_root_q * ((theta - 2.0 * FLOAT_PI) / 3.0).cos() - adiv3);
        // `sort_array3`, then `collapse_duplicates3`.
        if t[0] > t[1] {
            t.swap(0, 1);
        }
        if t[1] > t[2] {
            t.swap(1, 2);
        }
        if t[0] > t[1] {
            t.swap(0, 1);
        }
        let mut n = 3;
        if t[1] == t[2] {
            n = 2;
        }
        if t[0] == t[1] {
            n = 1;
        }
        n
    } else {
        let mut a = r.abs() + r2_minus_q3.sqrt();
        a = a.powf(0.3333333);
        if r > 0.0 {
            a = -a;
        }
        if a != 0.0 {
            a += q / a;
        }
        t[0] = clamped(a - adiv3);
        1
    }
}

pub(crate) fn find_cubic_max_curvature(src: &[Point; 4], t: &mut [f32; 3]) -> usize {
    let mut cx = formulate_f1_dot_f2([src[0].x, src[1].x, src[2].x, src[3].x]);
    let cy = formulate_f1_dot_f2([src[0].y, src[1].y, src[2].y, src[3].y]);
    for i in 0..4 {
        cx[i] += cy[i];
    }
    solve_cubic_poly(&cx, t)
}

fn find_cubic_inflections(src: &[Point; 4], t: &mut [f32; 3]) -> usize {
    let ax = src[1].x - src[0].x;
    let ay = src[1].y - src[0].y;
    let bx = src[2].x - 2.0 * src[1].x + src[0].x;
    let by = src[2].y - 2.0 * src[1].y + src[0].y;
    let cx = src[3].x + 3.0 * (src[1].x - src[2].x) - src[0].x;
    let cy = src[3].y + 3.0 * (src[1].y - src[2].y) - src[0].y;
    find_unit_quad_roots(bx * cy - by * cx, ax * cy - ay * cx, ax * by - ay * bx, t)
}

fn find_cubic_cusp(src: &[Point; 4]) -> Option<f32> {
    if src[0] == src[1] || src[2] == src[3] {
        return None;
    }
    let on_same_side = |test: usize, line: usize| {
        let origin = src[line];
        let l = sub(src[line + 1], origin);
        let c0 = cross(l, sub(src[test], origin));
        let c1 = cross(l, sub(src[test + 1], origin));
        c0 * c1 >= 0.0
    };
    if on_same_side(0, 2) || on_same_side(2, 0) {
        return None;
    }
    let mut t = [0.0; 3];
    let n = find_cubic_max_curvature(src, &mut t);
    for &test_t in &t[..n] {
        if 0.0 >= test_t || test_t >= 1.0 {
            continue;
        }
        let d = length_sqd(eval_cubic_derivative(src, test_t));
        let precision = (distance_to_sqd(src[1], src[0])
            + distance_to_sqd(src[2], src[1])
            + distance_to_sqd(src[3], src[2]))
            * 1e-8;
        if d < precision {
            return Some(bounded(test_t));
        }
    }
    None
}

/// A conic: tiny-skia keeps none in a path, but round caps, joins and circles are built from
/// them and turned into quads.
#[derive(Copy, Clone, Default)]
struct Conic {
    points: [Point; 3],
    weight: f32,
}

impl Conic {
    fn compute_quad_pow2(&self, tolerance: f32) -> Option<u8> {
        if self.points.iter().any(|&p| !finite(p)) {
            return None;
        }
        let a = self.weight - 1.0;
        let k = a / (4.0 * (2.0 + a));
        let [p0, p1, p2] = self.points;
        let x = k * (p0.x - 2.0 * p1.x + p2.x);
        let y = k * (p0.y - 2.0 * p1.y + p2.y);
        let mut error = (x * x + y * y).sqrt();
        let mut pow2 = 0;
        for _ in 0..4 {
            if error <= tolerance {
                break;
            }
            error *= 0.25;
            pow2 += 1;
        }
        Some(pow2.max(1))
    }

    fn chop(&self) -> (Conic, Conic) {
        let scale = splat(1.0 / (1.0 + self.weight));
        let new_w = (0.5 + self.weight * 0.5).sqrt();
        let [p0, p1, p2] = self.points;
        let wp1 = mul(splat(self.weight), p1);
        let mut m = mul(mul(add(add(p0, times_2(wp1)), p2), scale), splat(0.5));
        if !finite(m) {
            let w_d = f64::from(self.weight);
            let w_2 = w_d * 2.0;
            let scale_half = 1.0 / (1.0 + w_d) * 0.5;
            m.x = ((f64::from(p0.x) + w_2 * f64::from(p1.x) + f64::from(p2.x)) * scale_half) as f32;
            m.y = ((f64::from(p0.y) + w_2 * f64::from(p1.y) + f64::from(p2.y)) * scale_half) as f32;
        }
        (
            Conic {
                points: [p0, mul(add(p0, wp1), scale), m],
                weight: new_w,
            },
            Conic {
                points: [m, mul(add(wp1, p2), scale), p2],
                weight: new_w,
            },
        )
    }

    /// `subdivide`: writes the quads' points after the first into `out` from `at`, returns the
    /// next free index.
    fn subdivide(&self, out: &mut [Point; 64], at: usize, level: u8) -> usize {
        if level == 0 {
            out[at] = self.points[1];
            out[at + 1] = self.points[2];
            return at + 2;
        }
        let (mut a, mut b) = self.chop();
        let between = |a: f32, b: f32, c: f32| (a - b) * (c - b) <= 0.0;
        let start_y = self.points[0].y;
        let end_y = self.points[2].y;
        if between(start_y, self.points[1].y, end_y) {
            let mid_y = a.points[2].y;
            if !between(start_y, mid_y, end_y) {
                let closer_y = if (mid_y - start_y).abs() < (mid_y - end_y).abs() {
                    start_y
                } else {
                    end_y
                };
                a.points[2].y = closer_y;
                b.points[0].y = closer_y;
            }
            if !between(start_y, a.points[1].y, a.points[2].y) {
                a.points[1].y = start_y;
            }
            if !between(b.points[0].y, b.points[1].y, end_y) {
                b.points[1].y = end_y;
            }
        }
        let at = a.subdivide(out, at, level - 1);
        b.subdivide(out, at, level - 1)
    }

    /// `AutoConicToQuads::compute`: the quads' points (`out[0]` the start, then a control point
    /// and an end per quad) and their count.
    fn quads(&self, out: &mut [Point; 64]) -> Option<usize> {
        let pow2 = self.compute_quad_pow2(0.25)?;
        out[0] = self.points[0];
        self.subdivide(out, 1, pow2);
        let quads = 1usize << pow2;
        let count = 2 * quads + 1;
        if out[..count].iter().any(|&p| !finite(p)) {
            for p in &mut out[1..count - 1] {
                *p = self.points[1];
            }
        }
        Some(quads)
    }

    /// `Conic::build_unit_arc`: the conics of the unit arc from `start` to `stop` (unit
    /// vectors), clockwise or not, mapped by `ts`.
    fn build_unit_arc(
        start: Point,
        stop: Point,
        cw: bool,
        ts: geom::Transform,
        dst: &mut [Conic; 5],
    ) -> usize {
        let x = dot(start, stop);
        let mut y = cross(start, stop);
        let abs_y = y.abs();
        if abs_y <= NEARLY_ZERO && x > 0.0 && ((y >= 0.0 && cw) || (y <= 0.0 && !cw)) {
            return 0;
        }
        if !cw {
            y = -y;
        }
        let mut quadrant = 0;
        if y == 0.0 {
            quadrant = 2;
        } else if x == 0.0 {
            quadrant = if y > 0.0 { 1 } else { 3 };
        } else {
            if y < 0.0 {
                quadrant += 2;
            }
            if (x < 0.0) != (y < 0.0) {
                quadrant += 1;
            }
        }
        const QUADRANT: [Point; 8] = [
            Point { x: 1.0, y: 0.0 },
            Point { x: 1.0, y: 1.0 },
            Point { x: 0.0, y: 1.0 },
            Point { x: -1.0, y: 1.0 },
            Point { x: -1.0, y: 0.0 },
            Point { x: -1.0, y: -1.0 },
            Point { x: 0.0, y: -1.0 },
            Point { x: 1.0, y: -1.0 },
        ];
        let mut count = quadrant;
        for (i, c) in dst.iter_mut().enumerate().take(count) {
            *c = Conic {
                points: [QUADRANT[i * 2], QUADRANT[i * 2 + 1], QUADRANT[i * 2 + 2]],
                weight: ROOT_2_OVER_2,
            };
        }
        let final_pt = pt(x, y);
        let last_q = QUADRANT[quadrant * 2];
        let d = dot(last_q, final_pt);
        if d < 1.0 {
            let mut off_curve = pt(last_q.x + x, last_q.y + y);
            let cos_theta_over_2 = ((1.0 + d) / 2.0).sqrt();
            set_length(&mut off_curve, 1.0 / cos_theta_over_2);
            if can_normalize(sub(last_q, off_curve)) {
                dst[count] = Conic {
                    points: [last_q, off_curve, final_pt],
                    weight: cos_theta_over_2,
                };
                count += 1;
            }
        }
        // `Transform::from_sin_cos(start.y, start.x)`.
        let mut m = geom::Transform::from_row(start.x, start.y, -start.y, start.x, 0.0, 0.0);
        if !cw {
            m = m.pre_scale(1.0, -1.0);
        }
        m = m.post_concat(ts);
        for c in dst.iter_mut().take(count) {
            m.map_points(&mut c.points);
        }
        count
    }
}

// ---------------------------------------------------------------------------------------------
// Paths.

/// A path verb (tiny-skia-path's `PathVerb`, which `tiny_skia` does not export).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum Verb {
    Move,
    Line,
    Quad,
    Cubic,
    Close,
}

/// `path`'s verbs, in `out`.
pub(crate) fn verbs_of(path: &geom::Path, out: &mut Vec<Verb>) {
    out.clear();
    out.extend(path.segments().map(|s| match s {
        geom::PathSegment::MoveTo(_) => Verb::Move,
        geom::PathSegment::LineTo(_) => Verb::Line,
        geom::PathSegment::QuadTo(..) => Verb::Quad,
        geom::PathSegment::CubicTo(..) => Verb::Cubic,
        geom::PathSegment::Close => Verb::Close,
    }));
}

/// A path being built, with tiny-skia-path's `PathBuilder` rules: a move after a move replaces
/// it, a segment after a close (or on an empty path) starts with a move to the last contour's
/// start, a repeated close is dropped, and conics become quads.
#[derive(Clone)]
pub(crate) struct Builder {
    pub(crate) verbs: Vec<Verb>,
    pub(crate) points: Vec<Point>,
    last_move_to_index: usize,
    move_to_required: bool,
}

impl Default for Builder {
    fn default() -> Self {
        Builder {
            verbs: Vec::new(),
            points: Vec::new(),
            last_move_to_index: 0,
            move_to_required: true,
        }
    }
}

impl Builder {
    pub(crate) fn clear(&mut self) {
        self.verbs.clear();
        self.points.clear();
        self.last_move_to_index = 0;
        self.move_to_required = true;
    }

    fn is_empty(&self) -> bool {
        self.verbs.is_empty()
    }

    pub(crate) fn move_to(&mut self, p: Point) {
        if let Some(Verb::Move) = self.verbs.last() {
            let last = self.points.len() - 1;
            self.points[last] = p;
        } else {
            self.last_move_to_index = self.points.len();
            self.move_to_required = false;
            self.verbs.push(Verb::Move);
            self.points.push(p);
        }
    }

    fn inject_move_to_if_needed(&mut self) {
        if self.move_to_required {
            match self.points.get(self.last_move_to_index).copied() {
                Some(p) => self.move_to(p),
                None => self.move_to(Point::zero()),
            }
        }
    }

    pub(crate) fn line_to(&mut self, p: Point) {
        self.inject_move_to_if_needed();
        self.verbs.push(Verb::Line);
        self.points.push(p);
    }

    pub(crate) fn quad_to(&mut self, p1: Point, p: Point) {
        self.inject_move_to_if_needed();
        self.verbs.push(Verb::Quad);
        self.points.push(p1);
        self.points.push(p);
    }

    pub(crate) fn cubic_to(&mut self, p1: Point, p2: Point, p: Point) {
        self.inject_move_to_if_needed();
        self.verbs.push(Verb::Cubic);
        self.points.push(p1);
        self.points.push(p2);
        self.points.push(p);
    }

    fn conic_to(&mut self, p1: Point, p: Point, weight: f32) {
        // Not above zero, or NaN.
        if weight.partial_cmp(&0.0) != Some(core::cmp::Ordering::Greater) {
            self.line_to(p);
        } else if !weight.is_finite() {
            self.line_to(p1);
            self.line_to(p);
        } else if weight == 1.0 {
            self.quad_to(p1, p);
        } else {
            self.inject_move_to_if_needed();
            let last = self.points[self.points.len() - 1];
            let mut quads = [Point::zero(); 64];
            let conic = Conic {
                points: [last, p1, p],
                weight,
            };
            if let Some(n) = conic.quads(&mut quads) {
                for i in 0..n {
                    self.quad_to(quads[1 + 2 * i], quads[2 + 2 * i]);
                }
            }
        }
    }

    pub(crate) fn close(&mut self) {
        if !self.verbs.is_empty() && self.verbs.last() != Some(&Verb::Close) {
            self.verbs.push(Verb::Close);
        }
        self.move_to_required = true;
    }

    pub(crate) fn last_point(&self) -> Option<Point> {
        self.points.last().copied()
    }

    fn set_last_point(&mut self, p: Point) {
        match self.points.last_mut() {
            Some(last) => *last = p,
            None => self.move_to(p),
        }
    }

    fn is_zero_length_since_point(&self, start: usize) -> bool {
        let count = self.points.len() - start;
        if count < 2 {
            return true;
        }
        let first = self.points[start];
        self.points[start + 1..].iter().all(|&p| p == first)
    }

    /// `push_circle`: tiny-skia's oval of the square around `(x, y)`, clockwise from the right.
    fn push_circle(&mut self, x: f32, y: f32, r: f32) {
        let Some(oval) = geom::Rect::from_xywh(x - r, y - r, r + r, r + r) else {
            return;
        };
        let cx = oval.left() * 0.5 + oval.right() * 0.5;
        let cy = oval.top() * 0.5 + oval.bottom() * 0.5;
        let ends = [
            pt(cx, oval.bottom()),
            pt(oval.left(), cy),
            pt(cx, oval.top()),
            pt(oval.right(), cy),
        ];
        let corners = [
            pt(oval.right(), oval.bottom()),
            pt(oval.left(), oval.bottom()),
            pt(oval.left(), oval.top()),
            pt(oval.right(), oval.top()),
        ];
        self.move_to(ends[3]);
        for (c, e) in corners.into_iter().zip(ends) {
            self.conic_to(c, e, ROOT_2_OVER_2);
        }
        self.close();
    }

    fn push_builder(&mut self, other: &Builder) {
        if other.is_empty() {
            return;
        }
        if self.last_move_to_index != 0 {
            self.last_move_to_index = self.points.len() + other.last_move_to_index;
        }
        self.verbs.extend_from_slice(&other.verbs);
        self.points.extend_from_slice(&other.points);
    }

    /// `reverse_path_to`: `other`'s last contour backwards, without its last point.
    fn reverse_path_to(&mut self, other: &Builder) {
        if other.is_empty() {
            return;
        }
        let mut i = other.points.len() - 1;
        for verb in other.verbs.iter().rev() {
            match verb {
                Verb::Move => break,
                Verb::Line => {
                    i -= 1;
                    self.line_to(other.points[i]);
                }
                Verb::Quad => {
                    let p1 = other.points[i - 1];
                    let p2 = other.points[i - 2];
                    i -= 2;
                    self.quad_to(p1, p2);
                }
                Verb::Cubic => {
                    let p1 = other.points[i - 1];
                    let p2 = other.points[i - 2];
                    let p3 = other.points[i - 3];
                    i -= 3;
                    self.cubic_to(p1, p2, p3);
                }
                Verb::Close => {}
            }
        }
    }

    /// The path, as `PathBuilder::finish` makes it: `None` when it has at most a move, or its
    /// bounds are not finite. Its verbs and points are already in tiny-skia's normal form (each
    /// drawing verb after a close follows a move, no move follows a move, no close follows a
    /// close), so replaying them through tiny-skia's builder copies them unchanged.
    pub(crate) fn finish(&self) -> Option<geom::Path> {
        if self.verbs.len() <= 1 {
            return None;
        }
        let mut pb = geom::PathBuilder::with_capacity(self.verbs.len(), self.points.len());
        let mut i = 0;
        for v in &self.verbs {
            let p = &self.points;
            match v {
                Verb::Move => {
                    pb.move_to(p[i].x, p[i].y);
                    i += 1;
                }
                Verb::Line => {
                    pb.line_to(p[i].x, p[i].y);
                    i += 1;
                }
                Verb::Quad => {
                    pb.quad_to(p[i].x, p[i].y, p[i + 1].x, p[i + 1].y);
                    i += 2;
                }
                Verb::Cubic => {
                    let (a, b, c) = (p[i], p[i + 1], p[i + 2]);
                    pb.cubic_to(a.x, a.y, b.x, b.y, c.x, c.y);
                    i += 3;
                }
                Verb::Close => pb.close(),
            }
        }
        pb.finish()
    }
}

/// A path's verbs and points: a [`Builder`]'s, or a `geom::Path`'s points with its verbs
/// from [`verbs_of`].
#[derive(Copy, Clone)]
pub(crate) struct Verbs<'a> {
    pub(crate) verbs: &'a [Verb],
    pub(crate) points: &'a [Point],
}

impl<'a> From<&'a Builder> for Verbs<'a> {
    fn from(b: &'a Builder) -> Self {
        Verbs {
            verbs: &b.verbs,
            points: &b.points,
        }
    }
}

#[derive(Copy, Clone, PartialEq, Debug)]
pub(crate) enum Seg {
    Move(Point),
    Line(Point),
    Quad(Point, Point),
    Cubic(Point, Point, Point),
    Close,
}

/// tiny-skia-path's `PathSegmentsIter`, with its auto-close (a close after a contour that does
/// not end at its start comes first as a line to it).
#[derive(Clone)]
pub(crate) struct Segs<'a> {
    path: Verbs<'a>,
    verb: usize,
    point: usize,
    auto_close: bool,
    pub(crate) last_move_to: Point,
    pub(crate) last_point: Point,
}

impl<'a> Segs<'a> {
    pub(crate) fn new(path: Verbs<'a>, auto_close: bool) -> Self {
        Segs {
            path,
            verb: 0,
            point: 0,
            auto_close,
            last_move_to: Point::zero(),
            last_point: Point::zero(),
        }
    }

    /// `has_valid_tangent`, as tiny-skia writes it: it compares each segment's end with the
    /// iterator's last point after the step, so a line never counts.
    fn has_valid_tangent(&self) -> bool {
        let mut it = self.clone();
        while let Some(s) = it.next() {
            match s {
                Seg::Move(_) | Seg::Close => return false,
                Seg::Line(p) => {
                    if it.last_point == p {
                        continue;
                    }
                    return true;
                }
                Seg::Quad(p1, p2) => {
                    if it.last_point == p1 && it.last_point == p2 {
                        continue;
                    }
                    return true;
                }
                Seg::Cubic(p1, p2, p3) => {
                    if it.last_point == p1 && it.last_point == p2 && it.last_point == p3 {
                        continue;
                    }
                    return true;
                }
            }
        }
        false
    }
}

impl Iterator for Segs<'_> {
    type Item = Seg;

    fn next(&mut self) -> Option<Seg> {
        let verb = *self.path.verbs.get(self.verb)?;
        self.verb += 1;
        let p = self.path.points;
        Some(match verb {
            Verb::Move => {
                self.point += 1;
                self.last_move_to = p[self.point - 1];
                self.last_point = self.last_move_to;
                Seg::Move(self.last_move_to)
            }
            Verb::Line => {
                self.point += 1;
                self.last_point = p[self.point - 1];
                Seg::Line(self.last_point)
            }
            Verb::Quad => {
                self.point += 2;
                self.last_point = p[self.point - 1];
                Seg::Quad(p[self.point - 2], self.last_point)
            }
            Verb::Cubic => {
                self.point += 3;
                self.last_point = p[self.point - 1];
                Seg::Cubic(p[self.point - 3], p[self.point - 2], self.last_point)
            }
            Verb::Close => {
                let seg = if self.auto_close && self.last_point != self.last_move_to {
                    self.verb -= 1;
                    Seg::Line(self.last_move_to)
                } else {
                    Seg::Close
                };
                self.last_point = self.last_move_to;
                seg
            }
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Culling and the entry point.

/// The largest user-space coordinate and radius [`reach`] reasons about. A fitted quad's
/// control point is at most 2^25 radii from its start (`intersect_ray` needs `numer_a - 1` to
/// differ from `numer_a`), so with these its distance `L` to either end stays under 5.5e12, and
/// `sharp_angle`'s products (up to `L^3`, twice) stay finite: every quad the stroker emits then
/// has its control point within the circle on its ends' chord, up to rounding.
const OUTSIDE_MAX: f64 = 5e11;
const OUTSIDE_RADIUS: f64 = 5e4;

/// Where the outline of `path` stroked with `style` (dashed or not) can reach on a `w` x `h`
/// pixmap under `ts`.
///
/// Each segment's outline is held in its points' box grown by the reach of joins and caps (the
/// miter limit, or 1.5, times the radius) and, for a curve, of the fitted quads (3 radii plus
/// the box's width and height, at least its diagonal: a quad's control point passes
/// `sharp_angle`, so it lies within the circle on its offset ends' chord). A contour's box is
/// mapped to the device in f64, with a relative margin for f32 rounding and 2 pixels. A path
/// whose points or radius pass [`OUTSIDE_MAX`] or [`OUTSIDE_RADIUS`], or whose miter limit is
/// not finite, is not judged: it reaches everywhere.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Reach {
    /// Every contour's box lies wholly to one side of the pixmap. Each contour of the outline
    /// is closed and lies in its box: off the pixmap above or below, tiny-skia's clipper drops
    /// its edges; left or right, it projects them to vertical lines on the pixmap's edge whose
    /// windings cancel at every row (a point on that edge is outside the contour's box), so
    /// every span they bound is empty. tiny-skia's fill then draws nothing, so neither the
    /// dash nor the outline needs making.
    pub(crate) outside: bool,
    /// The lowest device row the outline can reach (`-inf` when not judged).
    pub(crate) top: f64,
}

pub(crate) fn reach(path: Verbs, style: &Style, ts: &geom::Transform, w: u32, h: u32) -> Reach {
    let mut all = true;
    let mut top = f64::INFINITY;
    let judged = contours(path, style, ts, w, h, &mut |_, miss, y0| {
        all &= miss;
        top = top.min(y0);
    });
    if judged {
        Reach { outside: all, top }
    } else {
        Reach {
            outside: false,
            top: f64::NEG_INFINITY,
        }
    }
}

/// Each contour of `path` as [`reach`] judges it: `each(contour, misses, top)` with the
/// contour's verbs and points (from its move), whether its outline misses the pixmap, and the
/// lowest device row it can reach. False when the path is not judged (see [`reach`]).
fn contours(
    path: Verbs,
    style: &Style,
    ts: &geom::Transform,
    w: u32,
    h: u32,
    each: &mut dyn FnMut(Verbs, bool, f64),
) -> bool {
    let r = f64::from(style.width) * 0.5;
    // Where the bound holds (a NaN fails too). A NaN limit would slip past `max` below.
    let ok = |v: f32| f64::from(v).abs() <= OUTSIDE_MAX;
    if !(path.points.iter().all(|p| ok(p.x) && ok(p.y))
        && r <= OUTSIDE_RADIUS
        && style.miter_limit.is_finite())
    {
        return false;
    }
    let join = r * f64::from(style.miter_limit).max(1.5);
    let m = [ts.sx, ts.ky, ts.kx, ts.sy, ts.tx, ts.ty].map(f64::from);
    let (w, h) = (f64::from(w), f64::from(h));
    // The device box of a user box, with margins; whether it misses the pixmap.
    let misses = |b: [f64; 4]| {
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for (x, y) in [(b[0], b[1]), (b[2], b[1]), (b[0], b[3]), (b[2], b[3])] {
            let (dx, dy) = (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
            x0 = x0.min(dx);
            x1 = x1.max(dx);
            y0 = y0.min(dy);
            y1 = y1.max(dy);
        }
        let big = b.iter().fold(0f64, |a, v| a.max(v.abs()));
        let mx = 1e-5 * (big * (m[0].abs() + m[2].abs()) + m[4].abs()) + 2.0;
        let my = 1e-5 * (big * (m[1].abs() + m[3].abs()) + m[5].abs()) + 2.0;
        (
            x1 + mx < 0.0 || x0 - mx > w || y1 + my < 0.0 || y0 - my > h,
            y0 - my,
        )
    };
    let grow = |pts: &[Point], reach: f64, contour: &mut Option<[f64; 4]>| {
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for p in pts {
            let (x, y) = (f64::from(p.x), f64::from(p.y));
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        }
        let reach = if pts.len() > 2 {
            // The diagonal, or more.
            reach.max(3.0 * r + (b[2] - b[0]) + (b[3] - b[1]))
        } else {
            reach
        };
        let e = reach * 1.01 + 1e-5 * b.iter().fold(0f64, |a, v| a.max(v.abs()));
        let b = [b[0] - e, b[1] - e, b[2] + e, b[3] + e];
        let c = contour.get_or_insert(b);
        *c = [
            c[0].min(b[0]),
            c[1].min(b[1]),
            c[2].max(b[2]),
            c[3].max(b[3]),
        ];
    };
    let mut contour: Option<[f64; 4]> = None;
    // The current contour's first verb and point.
    let (mut v0, mut i0) = (0, 0);
    let mut emit = |contour: &mut Option<[f64; 4]>, v1: usize, i1: usize, v0: usize, i0: usize| {
        if let Some(b) = contour.take() {
            let (miss, y0) = misses(b);
            let part = Verbs {
                verbs: &path.verbs[v0..v1],
                points: &path.points[i0..i1],
            };
            each(part, miss, y0);
        }
    };
    let (mut start, mut last) = (Point::zero(), Point::zero());
    let mut i = 0;
    for (k, &v) in path.verbs.iter().enumerate() {
        let p = path.points;
        match v {
            Verb::Move => {
                emit(&mut contour, k, i, v0, i0);
                (v0, i0) = (k, i);
                start = p[i];
                last = start;
                grow(&[start], join, &mut contour);
                i += 1;
            }
            Verb::Line => {
                grow(&[last, p[i]], join, &mut contour);
                last = p[i];
                i += 1;
            }
            Verb::Quad => {
                grow(&[last, p[i], p[i + 1]], join, &mut contour);
                last = p[i + 1];
                i += 2;
            }
            Verb::Cubic => {
                grow(&[last, p[i], p[i + 1], p[i + 2]], join, &mut contour);
                last = p[i + 2];
                i += 3;
            }
            Verb::Close => {
                grow(&[last, start], join, &mut contour);
                last = start;
            }
        }
    }
    emit(&mut contour, path.verbs.len(), i, v0, i0);
    true
}

/// The contours of `path` (stroked with `style` under `ts`) whose outline can reach a `w` x `h`
/// pixmap, into `verbs` and `points`, for a strip render: each contour is stroked on its own
/// (the stroker starts afresh at each move), and one that misses the pixmap adds no edge on its
/// rows, so the strip's rows are drawn from the rest. With it, the path's [`Reach`] (one pass
/// for both). `cut` is false when every contour stays; then `verbs` and `points` are left as they
/// were. `None` when the path is not judged.
fn cut_contours(
    path: Verbs,
    style: &Style,
    ts: &geom::Transform,
    w: u32,
    h: u32,
    verbs: &mut Vec<Verb>,
    points: &mut Vec<Point>,
) -> Option<(bool, Reach)> {
    let (mut all, mut top) = (true, f64::INFINITY);
    let (mut kept, mut cut) = ((Vec::new(), Vec::new()), false);
    let judged = contours(path, style, ts, w, h, &mut |c, miss, y0| {
        all &= miss;
        top = top.min(y0);
        if miss {
            cut = true;
        } else {
            kept.0.extend_from_slice(c.verbs);
            kept.1.extend_from_slice(c.points);
        }
    });
    if !judged {
        return None;
    }
    if cut {
        (*verbs, *points) = kept;
    }
    Some((cut, Reach { outside: all, top }))
}

/// The outline tiny-skia's `stroke_path` fills for `path` stroked with `style` and `dash` at
/// `res_scale` (`Path::dash`, then `Path::stroke`), or `None` when it fills nothing or the fill
/// could not change a pixel of a `w` x `h` pixmap under `ts` (see [`Reach`] and
/// [`Stroker::check`]).
#[allow(clippy::too_many_arguments)]
pub(crate) fn outline(
    path: &geom::Path,
    dash: Option<&crate::dash::Dash>,
    style: &Style,
    ts: geom::Transform,
    res_scale: f32,
    w: u32,
    h: u32,
    strip: bool,
) -> Option<geom::Path> {
    // Fresh, as tiny-skia's `Path::stroke` makes its stroker.
    let (mut stroker, verbs) = (Stroker::default(), &mut Vec::new());
    verbs_of(path, verbs);
    let whole = Verbs {
        verbs,
        points: path.points(),
    };
    // A strip's rows: only the contours that reach them are stroked (`cut_contours`); for a
    // dashed path, the dashes' contours.
    #[cfg(test)]
    let strip = strip && tests::CULL.get();
    let (cut_verbs, cut_points) = (&mut Vec::new(), &mut Vec::new());
    let (reach, cut) = match strip && dash.is_none() {
        true => cut_contours(whole, style, &ts, w, h, cut_verbs, cut_points).map_or(
            (
                Reach {
                    outside: false,
                    top: f64::NEG_INFINITY,
                },
                false,
            ),
            |(cut, r)| (r, cut),
        ),
        false => (reach(whole, style, &ts, w, h), false),
    };
    #[cfg(test)]
    let reach = if tests::CULL.get() {
        reach
    } else {
        Reach {
            outside: false,
            top: f64::NEG_INFINITY,
        }
    };
    if reach.outside {
        #[cfg(test)]
        tests::CULLED.with(|c| c.set([c.get()[0] + 1, c.get()[1]]));
        return None;
    }
    let dashed;
    let path = match dash {
        Some(d) => {
            dashed = crate::dash::dash(whole, d, res_scale)?;
            let path = Verbs::from(&dashed);
            match strip
                && cut_contours(path, style, &ts, w, h, cut_verbs, cut_points)
                    .is_some_and(|(cut, _)| cut)
            {
                true => Verbs {
                    verbs: cut_verbs,
                    points: cut_points,
                },
                false => path,
            }
        }
        None if cut => Verbs {
            verbs: cut_verbs,
            points: cut_points,
        },
        None => whole,
    };
    if path.verbs.is_empty() {
        return None;
    }
    let watch = Some(Watch::new(ts, h, reach.top));
    #[cfg(test)]
    let watch = watch.filter(|_| tests::CULL.get());
    stroker.set_watch(watch);
    let drawn = stroker.stroke(path, style, res_scale);
    #[cfg(test)]
    if !drawn && stroker.far {
        tests::CULLED.with(|c| c.set([c.get()[0], c.get()[1] + 1]));
    }
    if drawn {
        stroker.outline().finish()
    } else {
        None
    }
}

// ---------------------------------------------------------------------------------------------
// The stroker.

/// tiny-skia's recursion limits: cubics before their tangents meet, cubics after, quads.
const LIMIT_CUBIC: [i32; 2] = [5 * 3, 26 * 3];
const LIMIT_QUAD: i32 = 11 * 3;

#[derive(Copy, Clone, PartialEq, PartialOrd)]
enum Reduction {
    Point,
    Line,
    Quad,
    Degenerate,
    Degenerate2,
    Degenerate3,
}

#[derive(Copy, Clone, PartialEq)]
enum Fit {
    Split,
    Degenerate,
    Quad,
}

#[derive(Copy, Clone, PartialEq)]
enum Join {
    Miter,
    Round,
    Bevel,
}

/// The state of one quad of the offset curve under construction (`QuadConstruct`).
#[derive(Copy, Clone, Default)]
struct QuadConstruct {
    quad: [Point; 3],
    tangent_start: Point,
    tangent_end: Point,
    start_t: f32,
    mid_t: f32,
    end_t: f32,
    start_set: bool,
    end_set: bool,
    opposite_tangents: bool,
}

impl QuadConstruct {
    fn init(&mut self, start: f32, end: f32) -> bool {
        self.start_t = start;
        self.mid_t = clamped((start + end) * 0.5);
        self.end_t = end;
        self.start_set = false;
        self.end_set = false;
        self.start_t < self.mid_t && self.mid_t < self.end_t
    }

    fn init_with_start(&mut self, parent: &Self) -> bool {
        if !self.init(parent.start_t, parent.mid_t) {
            return false;
        }
        self.quad[0] = parent.quad[0];
        self.tangent_start = parent.tangent_start;
        self.start_set = true;
        true
    }

    fn init_with_end(&mut self, parent: &Self) -> bool {
        if !self.init(parent.mid_t, parent.end_t) {
            return false;
        }
        self.quad[2] = parent.quad[2];
        self.tangent_end = parent.tangent_end;
        self.end_set = true;
        true
    }
}

/// A stroke's parameters: half the width, the miter limit, the cap and the join.
#[derive(Copy, Clone)]
pub(crate) struct Style {
    pub(crate) width: f32,
    pub(crate) miter_limit: f32,
    pub(crate) cap: LineCap,
    pub(crate) join: LineJoin,
}

/// tiny-skia's `PathStroker`.
pub(crate) struct Stroker {
    radius: f32,
    inv_miter_limit: f32,
    res_scale: f32,
    inv_res_scale: f32,
    inv_res_scale_squared: f32,
    first_normal: Point,
    prev_normal: Point,
    first_unit_normal: Point,
    prev_unit_normal: Point,
    first_pt: Point,
    prev_pt: Point,
    first_outer_pt: Point,
    first_outer_pt_index_in_contour: usize,
    segment_count: i32,
    prev_is_line: bool,
    cap: LineCap,
    join: Join,
    inner: Builder,
    outer: Builder,
    cusper: Builder,
    outer_stroke: bool,
    recursion_depth: i32,
    found_tangents: bool,
    join_completed: bool,
    /// When set, emitted points are checked as they come ([`Watch`]).
    watch: Option<Watch>,
    /// A watched point showed the fill draws nothing: the stroke stops.
    far: bool,
}

/// The device side of a stroke: its transform, the rows past which a point means the fill
/// draws nothing, and how many points of the outer and inner builders have been checked.
#[derive(Copy, Clone)]
pub(crate) struct Watch {
    ts: geom::Transform,
    above: f32,
    below: f32,
    outer: usize,
    inner: usize,
}

impl Watch {
    /// For a pixmap `height` rows high, and an outline that reaches no higher than row `top`.
    ///
    /// tiny-skia rounds the fill's box out to `i32` with saturation, at -2147483520 and
    /// 2147483520, and numbers its supersampled rows by shifting those left by 2, which wraps
    /// (per tile: each tile moves the box up by its offset, under the pixmap's height).
    ///
    /// A box whose top is at or above row -[`FAR_ROW`] has its first row wrap to 512 where the
    /// true first walked row is 0: `crate::draw`'s `in_range` declines it on any tile it
    /// reaches, or the tile's walk ends first, or the box misses every tile, so nothing is
    /// drawn.
    ///
    /// A box whose bottom is at or below row [`FAR_ROW`] (plus the height) has its bottom
    /// saturate; with its top below row -2^29 + 2 (plus the height) the shifted bottom wraps
    /// negative on every tile (the height saturates to `i32::MAX` for a top under -127, which
    /// puts the bottom at `i32::MAX` plus the top), and tiny-skia ends the fill before its walk.
    /// So that rule holds only when `top` (from [`reach`]) is known to stay below that row.
    pub(crate) fn new(ts: geom::Transform, height: u32, top: f64) -> Self {
        let h = f64::from(height);
        Watch {
            ts,
            above: -FAR_ROW,
            below: if top - h > -5.3e8 {
                FAR_ROW + height as f32
            } else {
                f32::INFINITY
            },
            outer: 0,
            inner: 0,
        }
    }
}

/// How many new points the stroker emits between checks.
const WATCH_EVERY: usize = 1024;

/// A device row past which a point of the outline means its fill draws nothing (see
/// [`Watch::new`]): past where tiny-skia saturates the box's edges.
pub(crate) const FAR_ROW: f32 = 2.2e9;

impl Default for Stroker {
    fn default() -> Self {
        Stroker {
            radius: 0.0,
            inv_miter_limit: 0.0,
            res_scale: 1.0,
            inv_res_scale: 1.0,
            inv_res_scale_squared: 1.0,
            first_normal: Point::zero(),
            prev_normal: Point::zero(),
            first_unit_normal: Point::zero(),
            prev_unit_normal: Point::zero(),
            first_pt: Point::zero(),
            prev_pt: Point::zero(),
            first_outer_pt: Point::zero(),
            first_outer_pt_index_in_contour: 0,
            segment_count: -1,
            prev_is_line: false,
            cap: LineCap::Butt,
            join: Join::Miter,
            inner: Builder::default(),
            outer: Builder::default(),
            cusper: Builder::default(),
            outer_stroke: true,
            recursion_depth: 0,
            found_tangents: false,
            join_completed: false,
            watch: None,
            far: false,
        }
    }
}

impl Stroker {
    /// The outline of `path` stroked with `style` (`Path::stroke`), in `self.outer`: `false`
    /// when the width is not positive and finite (tiny-skia then strokes nothing).
    pub(crate) fn stroke(&mut self, path: Verbs, style: &Style, res_scale: f32) -> bool {
        if !(style.width.is_finite() && style.width > 0.0) {
            return false;
        }
        let mut join = match style.join {
            LineJoin::Miter => Join::Miter,
            LineJoin::Round => Join::Round,
            LineJoin::Bevel => Join::Bevel,
        };
        let mut inv_miter_limit = 0.0;
        if join == Join::Miter {
            if style.miter_limit <= 1.0 {
                join = Join::Bevel;
            } else {
                inv_miter_limit = 1.0 / style.miter_limit;
            }
        }
        self.res_scale = res_scale;
        // The '4' matches the fill scan converter's error term.
        self.inv_res_scale = 1.0 / (res_scale * 4.0);
        self.inv_res_scale_squared = self.inv_res_scale * self.inv_res_scale;
        self.radius = style.width * 0.5;
        self.inv_miter_limit = inv_miter_limit;
        self.first_normal = Point::zero();
        self.prev_normal = Point::zero();
        self.first_unit_normal = Point::zero();
        self.prev_unit_normal = Point::zero();
        self.first_pt = Point::zero();
        self.prev_pt = Point::zero();
        self.first_outer_pt = Point::zero();
        self.first_outer_pt_index_in_contour = 0;
        self.segment_count = -1;
        self.prev_is_line = false;
        self.cap = style.cap;
        self.join = join;
        // As tiny-skia sizes them: 1x for the inner (one contour), 3x for the outline.
        self.inner.clear();
        self.inner.verbs.reserve(path.verbs.len());
        self.inner.points.reserve(path.points.len());
        self.outer.clear();
        self.outer.verbs.reserve(path.verbs.len() * 3);
        self.outer.points.reserve(path.points.len() * 3);
        self.cusper.clear();
        self.outer_stroke = true;
        self.recursion_depth = 0;
        self.found_tangents = false;
        self.join_completed = false;
        self.far = false;
        if let Some(w) = &mut self.watch {
            w.outer = 0;
            w.inner = 0;
        }

        let mut last_is_line = false;
        let mut iter = Segs::new(path, true);
        while let Some(seg) = iter.next() {
            self.check();
            if self.far {
                return false;
            }
            match seg {
                Seg::Move(p) => self.move_to(p),
                Seg::Line(p) => {
                    self.line_to(p, Some(&iter));
                    last_is_line = true;
                }
                Seg::Quad(p1, p2) => {
                    self.quad_to(p1, p2);
                    last_is_line = false;
                }
                Seg::Cubic(p1, p2, p3) => {
                    self.cubic_to(p1, p2, p3);
                    last_is_line = false;
                }
                Seg::Close => {
                    if self.cap != LineCap::Butt {
                        // A move then a close is a zero-length line, which square and round
                        // caps draw; so is a move then zero-length segments.
                        if self.segment_count == 0 {
                            self.line_to(self.first_pt, None);
                            last_is_line = true;
                            continue;
                        }
                        if self.is_current_contour_empty() {
                            last_is_line = true;
                            continue;
                        }
                    }
                    self.finish_contour(true, last_is_line);
                }
            }
        }
        self.finish_contour(false, last_is_line);
        self.check();
        !self.far
    }

    /// Checks the points emitted since the last check, except each builder's last (a join or
    /// cap may still move it; every other point stays in the outline, the inner ones reversed
    /// onto it): a point mapped off the f32 range (the transform of the outline fails) or past
    /// [`FAR_ROW`] above or below means the fill draws nothing, so the stroke can stop. tiny-skia
    /// would finish it and draw the same nothing.
    fn check(&mut self) {
        let Some(w) = &mut self.watch else {
            return;
        };
        let (ts, above, below) = (w.ts, w.above, w.below);
        // `outer`: whether these points are the outline's from its start, whose first two
        // `Rect::from_points` leaves out of its finiteness test.
        let scan = |pts: &[Point], from: &mut usize, outer: bool| {
            let end = pts.len().saturating_sub(1);
            let mut far = false;
            let mut buf = [Point::zero(); 64];
            while *from < end {
                let n = (end - *from).min(buf.len());
                buf[..n].copy_from_slice(&pts[*from..*from + n]);
                // As `Path::transform` maps them.
                ts.map_points(&mut buf[..n]);
                for (k, p) in buf[..n].iter().enumerate() {
                    // A point past the f32 range fails the outline's bounds (an infinity also
                    // the box's): the transform, or the builder, returns `None`.
                    let kept = (outer && *from + k < 2) || (p.x.is_finite() && p.y.is_finite());
                    far |= !kept || p.y <= above || p.y >= below;
                }
                *from += n;
            }
            far
        };
        // The inner builder is cleared per contour: its count restarts.
        if w.inner > self.inner.points.len() {
            w.inner = 0;
        }
        let far = scan(&self.outer.points, &mut w.outer, true)
            | scan(&self.inner.points, &mut w.inner, false);
        self.far |= far;
    }

    /// [`Stroker::check`] once enough points have come.
    fn tick(&mut self) {
        if let Some(w) = &self.watch
            && self.outer.points.len() + self.inner.points.len() >= w.outer + w.inner + WATCH_EVERY
        {
            self.check();
        }
    }

    /// Watch the next strokes' points on the device (`None`: don't).
    pub(crate) fn set_watch(&mut self, watch: Option<Watch>) {
        self.watch = watch;
    }

    /// The outline left by the last [`Stroker::stroke`].
    pub(crate) fn outline(&self) -> &Builder {
        &self.outer
    }

    fn move_to(&mut self, p: Point) {
        if self.segment_count > 0 {
            self.finish_contour(false, false);
        }
        self.segment_count = 0;
        self.first_pt = p;
        self.prev_pt = p;
        self.join_completed = false;
    }

    fn line_to(&mut self, p: Point, iter: Option<&Segs>) {
        let teeny = equals_within_tolerance(self.prev_pt, p, NEARLY_ZERO * self.inv_res_scale);
        if self.cap == LineCap::Butt && teeny {
            return;
        }
        if teeny && (self.join_completed || iter.is_some_and(|i| i.has_valid_tangent())) {
            return;
        }
        let Some((normal, unit_normal)) = self.pre_join_to(p, true) else {
            return;
        };
        self.outer.line_to(add(p, normal));
        self.inner.line_to(sub(p, normal));
        self.post_join_to(p, normal, unit_normal);
    }

    /// A line to `p` under round joins (a curve folded back onto itself).
    fn line_to_round(&mut self, p: Point) {
        let saved = self.join;
        self.join = Join::Round;
        self.line_to(p, None);
        self.join = saved;
    }

    fn quad_to(&mut self, p1: Point, p2: Point) {
        let quad = [self.prev_pt, p1, p2];
        let (reduction, kind) = check_quad_linear(&quad);
        if kind == Reduction::Point || kind == Reduction::Line {
            self.line_to(p2, None);
            return;
        }
        if kind == Reduction::Degenerate {
            self.line_to(reduction, None);
            self.line_to_round(p2);
            return;
        }
        let Some((normal_ab, unit_ab)) = self.pre_join_to(p1, false) else {
            self.line_to(p2, None);
            return;
        };
        let mut q = QuadConstruct::default();
        self.init_quad(true, 0.0, 1.0, &mut q);
        self.quad_stroke(&quad, &mut q);
        self.init_quad(false, 0.0, 1.0, &mut q);
        self.quad_stroke(&quad, &mut q);
        let (normal_bc, unit_bc) =
            normals(quad[1], quad[2], self.res_scale, self.radius).unwrap_or((normal_ab, unit_ab));
        self.post_join_to(p2, normal_bc, unit_bc);
    }

    fn cubic_to(&mut self, p1: Point, p2: Point, p3: Point) {
        let cubic = [self.prev_pt, p1, p2, p3];
        let mut reduction = [Point::zero(); 3];
        let mut tangent_pt = Point::zero();
        let kind = check_cubic_linear(&cubic, &mut reduction, &mut tangent_pt);
        if kind == Reduction::Point || kind == Reduction::Line {
            self.line_to(p3, None);
            return;
        }
        if Reduction::Degenerate <= kind && kind <= Reduction::Degenerate3 {
            self.line_to(reduction[0], None);
            let saved = self.join;
            self.join = Join::Round;
            if Reduction::Degenerate2 <= kind {
                self.line_to(reduction[1], None);
            }
            if Reduction::Degenerate3 == kind {
                self.line_to(reduction[2], None);
            }
            self.line_to(p3, None);
            self.join = saved;
            return;
        }
        let Some((normal_ab, unit_ab)) = self.pre_join_to(tangent_pt, false) else {
            self.line_to(p3, None);
            return;
        };
        let mut t = [0.5; 3];
        let n = find_cubic_inflections(&cubic, &mut t);
        let mut last_t = 0.0;
        for next_t in t[..n].iter().copied().chain([1.0]) {
            let mut q = QuadConstruct::default();
            self.init_quad(true, last_t, next_t, &mut q);
            self.cubic_stroke(&cubic, &mut q);
            self.init_quad(false, last_t, next_t, &mut q);
            self.cubic_stroke(&cubic, &mut q);
            last_t = next_t;
        }
        if let Some(cusp) = find_cubic_cusp(&cubic) {
            let at = eval_cubic_pos_at(&cubic, cusp);
            self.cusper.push_circle(at.x, at.y, self.radius);
        }
        // The join is emitted even if one stroke succeeded and the other failed, so an inner
        // stroke with a partial path is not reversed into another move.
        let (normal_cd, unit_cd) = self.cubic_end_normal(&cubic, normal_ab, unit_ab);
        self.post_join_to(p3, normal_cd, unit_cd);
    }

    fn builder(&mut self) -> &mut Builder {
        if self.outer_stroke {
            &mut self.outer
        } else {
            &mut self.inner
        }
    }

    fn cubic_stroke(&mut self, cubic: &[Point; 4], q: &mut QuadConstruct) -> bool {
        self.tick();
        if self.far {
            return false;
        }
        if !self.found_tangents {
            let fit = self.tangents_meet(cubic, q);
            if fit != Fit::Quad {
                let ok = points_within_dist(q.quad[0], q.quad[2], self.inv_res_scale);
                if (fit == Fit::Degenerate || ok) && self.cubic_mid_on_line(cubic, q) {
                    self.add_degenerate_line(q);
                    return true;
                }
            } else {
                self.found_tangents = true;
            }
        }
        if self.found_tangents {
            let fit = self.compare_quad_cubic(cubic, q);
            if fit == Fit::Quad {
                let s = q.quad;
                self.builder().quad_to(s[1], s[2]);
                return true;
            }
            if fit == Fit::Degenerate && !q.opposite_tangents {
                self.add_degenerate_line(q);
                return true;
            }
        }
        // tiny-skia tests `x` twice here.
        if !q.quad[2].x.is_finite() {
            return false;
        }
        self.recursion_depth += 1;
        if self.recursion_depth > LIMIT_CUBIC[self.found_tangents as usize] {
            return false;
        }
        let mut half = QuadConstruct::default();
        if !half.init_with_start(q) {
            self.add_degenerate_line(q);
            self.recursion_depth -= 1;
            return true;
        }
        if !self.cubic_stroke(cubic, &mut half) {
            return false;
        }
        if !half.init_with_end(q) {
            self.add_degenerate_line(q);
            self.recursion_depth -= 1;
            return true;
        }
        if !self.cubic_stroke(cubic, &mut half) {
            return false;
        }
        self.recursion_depth -= 1;
        true
    }

    fn cubic_mid_on_line(&self, cubic: &[Point; 4], q: &QuadConstruct) -> bool {
        let (_, mid, _) = self.cubic_perp_ray(cubic, q.mid_t);
        pt_to_line(mid, q.quad[0], q.quad[2]) < self.inv_res_scale_squared
    }

    /// The point on `cubic` at `t`, its offset point and the offset's tangent point.
    fn cubic_perp_ray(&self, cubic: &[Point; 4], t: f32) -> (Point, Point, Point) {
        let t_pt = eval_cubic_pos_at(cubic, t);
        let mut dxy = eval_cubic_tangent_at(cubic, t);
        let mut chopped = [Point::zero(); 7];
        if dxy.x == 0.0 && dxy.y == 0.0 {
            let mut from_chopped = false;
            if t.abs() <= NEARLY_ZERO {
                dxy = sub(cubic[2], cubic[0]);
            } else if (1.0 - t).abs() <= NEARLY_ZERO {
                dxy = sub(cubic[3], cubic[1]);
            } else {
                // An inflection on the cusp: subdivide to find the tangent there.
                chop_cubic_at2(cubic, t, &mut chopped);
                dxy = sub(chopped[3], chopped[2]);
                if dxy.x == 0.0 && dxy.y == 0.0 {
                    dxy = sub(chopped[3], chopped[1]);
                    from_chopped = true;
                }
            }
            if dxy.x == 0.0 && dxy.y == 0.0 {
                dxy = if from_chopped {
                    sub(chopped[3], chopped[0])
                } else {
                    sub(cubic[3], cubic[0])
                };
            }
        }
        let (on, tangent) = self.ray_points(t_pt, dxy);
        (t_pt, on, tangent)
    }

    fn cubic_end_normal(
        &self,
        cubic: &[Point; 4],
        normal_ab: Point,
        unit_ab: Point,
    ) -> (Point, Point) {
        let mut ab = sub(cubic[1], cubic[0]);
        let mut cd = sub(cubic[3], cubic[2]);
        let mut degenerate_ab = !can_normalize(ab);
        let mut degenerate_cd = !can_normalize(cd);
        if degenerate_ab && degenerate_cd {
            return (normal_ab, unit_ab);
        }
        if degenerate_ab {
            ab = sub(cubic[2], cubic[0]);
            degenerate_ab = !can_normalize(ab);
        }
        if degenerate_cd {
            cd = sub(cubic[3], cubic[1]);
            degenerate_cd = !can_normalize(cd);
        }
        if degenerate_ab || degenerate_cd {
            return (normal_ab, unit_ab);
        }
        // tiny-skia asserts this cannot fail; a `(0, 0)` normal is what it would hold.
        match with_length(cd.x, cd.y, 1.0) {
            Some(u) => {
                let u = rotate_ccw(u);
                (scaled(u, self.radius), u)
            }
            None => (Point::zero(), Point::zero()),
        }
    }

    fn compare_quad_cubic(&self, cubic: &[Point; 4], q: &mut QuadConstruct) -> Fit {
        self.cubic_quad_ends(cubic, q);
        let fit = self.intersect_ray(true, q);
        if fit != Fit::Quad {
            return fit;
        }
        let (ray1, ray0, _) = self.cubic_perp_ray(cubic, q.mid_t);
        self.stroke_close_enough(&q.quad.clone(), [ray0, ray1], q)
    }

    fn cubic_quad_ends(&self, cubic: &[Point; 4], q: &mut QuadConstruct) {
        if !q.start_set {
            let (_, on, tangent) = self.cubic_perp_ray(cubic, q.start_t);
            q.quad[0] = on;
            q.tangent_start = tangent;
            q.start_set = true;
        }
        if !q.end_set {
            let (_, on, tangent) = self.cubic_perp_ray(cubic, q.end_t);
            q.quad[2] = on;
            q.tangent_end = tangent;
            q.end_set = true;
        }
    }

    fn finish_contour(&mut self, close: bool, curr_is_line: bool) {
        if self.segment_count > 0 {
            if close {
                self.join(
                    self.prev_unit_normal,
                    self.prev_pt,
                    self.first_unit_normal,
                    curr_is_line,
                );
                self.outer.close();
                // The inner side as its own contour.
                let p = self.inner.last_point().unwrap_or_default();
                self.outer.move_to(p);
                self.outer.reverse_path_to(&self.inner);
                self.outer.close();
            } else {
                // Cap the end, then the start.
                let p = self.inner.last_point().unwrap_or_default();
                cap(
                    self.cap,
                    self.prev_pt,
                    self.prev_normal,
                    p,
                    curr_is_line,
                    &mut self.outer,
                );
                self.outer.reverse_path_to(&self.inner);
                cap(
                    self.cap,
                    self.first_pt,
                    neg(self.first_normal),
                    self.first_outer_pt,
                    self.prev_is_line,
                    &mut self.outer,
                );
                self.outer.close();
            }
            if !self.cusper.is_empty() {
                self.outer.push_builder(&self.cusper);
                self.cusper.clear();
            }
        }
        self.inner.clear();
        if let Some(w) = &mut self.watch {
            w.inner = 0;
        }
        self.segment_count = -1;
        self.first_outer_pt_index_in_contour = self.outer.points.len();
    }

    /// `pre_join_to`: the normal and unit normal towards `p`, after joining or starting the
    /// contour; `None` when the segment has no direction and the cap is butt.
    fn pre_join_to(&mut self, p: Point, curr_is_line: bool) -> Option<(Point, Point)> {
        let prev = self.prev_pt;
        let (normal, unit_normal) = match normals(prev, p, self.res_scale, self.radius) {
            Some(n) => n,
            None => {
                if self.cap == LineCap::Butt {
                    return None;
                }
                // Square and round caps draw a zero-length segment upright.
                (pt(self.radius, 0.0), pt(1.0, 0.0))
            }
        };
        if self.segment_count == 0 {
            self.first_normal = normal;
            self.first_unit_normal = unit_normal;
            self.first_outer_pt = pt(prev.x + normal.x, prev.y + normal.y);
            self.outer.move_to(self.first_outer_pt);
            self.inner.move_to(pt(prev.x - normal.x, prev.y - normal.y));
        } else {
            self.join(self.prev_unit_normal, prev, unit_normal, curr_is_line);
        }
        self.prev_is_line = curr_is_line;
        Some((normal, unit_normal))
    }

    fn post_join_to(&mut self, p: Point, normal: Point, unit_normal: Point) {
        self.join_completed = true;
        self.prev_pt = p;
        self.prev_unit_normal = unit_normal;
        self.prev_normal = normal;
        self.segment_count += 1;
    }

    fn init_quad(&mut self, outer: bool, start: f32, end: f32, q: &mut QuadConstruct) {
        self.outer_stroke = outer;
        self.found_tangents = false;
        q.init(start, end);
    }

    fn quad_stroke(&mut self, quad: &[Point; 3], q: &mut QuadConstruct) -> bool {
        self.tick();
        if self.far {
            return false;
        }
        let fit = self.compare_quad_quad(quad, q);
        if fit == Fit::Quad {
            let (p1, p2) = (q.quad[1], q.quad[2]);
            self.builder().quad_to(p1, p2);
            return true;
        }
        if fit == Fit::Degenerate {
            self.add_degenerate_line(q);
            return true;
        }
        self.recursion_depth += 1;
        if self.recursion_depth > LIMIT_QUAD {
            return false;
        }
        let mut half = QuadConstruct::default();
        half.init_with_start(q);
        if !self.quad_stroke(quad, &mut half) {
            return false;
        }
        half.init_with_end(q);
        if !self.quad_stroke(quad, &mut half) {
            return false;
        }
        self.recursion_depth -= 1;
        true
    }

    fn compare_quad_quad(&self, quad: &[Point; 3], q: &mut QuadConstruct) -> Fit {
        if !q.start_set {
            let (_, on, tangent) = self.quad_perp_ray(quad, q.start_t);
            q.quad[0] = on;
            q.tangent_start = tangent;
            q.start_set = true;
        }
        if !q.end_set {
            let (_, on, tangent) = self.quad_perp_ray(quad, q.end_t);
            q.quad[2] = on;
            q.tangent_end = tangent;
            q.end_set = true;
        }
        let fit = self.intersect_ray(true, q);
        if fit != Fit::Quad {
            return fit;
        }
        let (ray1, ray0, _) = self.quad_perp_ray(quad, q.mid_t);
        self.stroke_close_enough(&q.quad.clone(), [ray0, ray1], q)
    }

    /// `set_ray_points`: the offset point of `tp` along the derivative `dxy` (scaled to the
    /// radius) and its tangent point.
    fn ray_points(&self, tp: Point, mut dxy: Point) -> (Point, Point) {
        if !set_length(&mut dxy, self.radius) {
            dxy = pt(self.radius, 0.0);
        }
        // Opposite ways for the outer and inner sides.
        let axis_flip = if self.outer_stroke { 1.0 } else { -1.0 };
        let on = pt(tp.x + axis_flip * dxy.y, tp.y - axis_flip * dxy.x);
        (on, pt(on.x + dxy.x, on.y + dxy.y))
    }

    fn quad_perp_ray(&self, quad: &[Point; 3], t: f32) -> (Point, Point, Point) {
        let tp = eval_quad_at(quad, t);
        let mut dxy = eval_quad_tangent_at(quad, t);
        if is_zero(dxy) {
            dxy = sub(quad[2], quad[0]);
        }
        let (on, tangent) = self.ray_points(tp, dxy);
        (tp, on, tangent)
    }

    fn add_degenerate_line(&mut self, q: &QuadConstruct) {
        let p = q.quad[2];
        self.builder().line_to(p);
    }

    fn stroke_close_enough(&self, stroke: &[Point; 3], ray: [Point; 2], q: &QuadConstruct) -> Fit {
        let stroke_mid = eval_quad_at(stroke, 0.5);
        // The distance from the curve to the quad's midpoint, against the radius.
        if points_within_dist(ray[0], stroke_mid, self.inv_res_scale) {
            return if sharp_angle(&q.quad) {
                Fit::Split
            } else {
                Fit::Quad
            };
        }
        // A quick reject on the quad's bounds.
        if !pt_in_quad_bounds(stroke, ray[0], self.inv_res_scale) {
            return Fit::Split;
        }
        // The distance from the curve's ray to the quad.
        let mut roots = [0.5; 3];
        if intersect_quad_ray(&ray, stroke, &mut roots) != 1 {
            return Fit::Split;
        }
        let quad_pt = eval_quad_at(stroke, roots[0]);
        let error = self.inv_res_scale * (1.0 - (roots[0] - 0.5).abs() * 2.0);
        if points_within_dist(ray[0], quad_pt, error) {
            return if sharp_angle(&q.quad) {
                Fit::Split
            } else {
                Fit::Quad
            };
        }
        Fit::Split
    }

    /// `intersect_ray`: whether the offset tangents meet in a quad's control point (stored when
    /// `ctrl`), make a line, or call for a split.
    fn intersect_ray(&self, ctrl: bool, q: &mut QuadConstruct) -> Fit {
        let start = q.quad[0];
        let end = q.quad[2];
        let a_len = sub(q.tangent_start, start);
        let b_len = sub(q.tangent_end, end);
        // The slopes match when this is zero.
        let denom = cross(a_len, b_len);
        if denom == 0.0 || !denom.is_finite() {
            q.opposite_tangents = dot(a_len, b_len) < 0.0;
            return Fit::Degenerate;
        }
        q.opposite_tangents = false;
        let ab0 = sub(start, end);
        let mut numer_a = cross(b_len, ab0);
        let numer_b = cross(a_len, ab0);
        if (numer_a >= 0.0) == (numer_b >= 0.0) {
            // The control point would be outside the ends: a line is good enough when the ends
            // are close to each other's tangent lines.
            let dist1 = pt_to_line(start, end, q.tangent_end);
            let dist2 = pt_to_line(end, start, q.tangent_start);
            if dist1.max(dist2) <= self.inv_res_scale_squared {
                return Fit::Degenerate;
            }
            return Fit::Split;
        }
        // A denominator teeny next to the numerator loses the offset by one.
        numer_a /= denom;
        let valid_divide = numer_a > numer_a - 1.0;
        if valid_divide {
            if ctrl {
                // The tangents' intersection need not be on the tangent segment.
                q.quad[1].x = start.x * (1.0 - numer_a) + q.tangent_start.x * numer_a;
                q.quad[1].y = start.y * (1.0 - numer_a) + q.tangent_start.y * numer_a;
            }
            return Fit::Quad;
        }
        q.opposite_tangents = dot(a_len, b_len) < 0.0;
        // Parallel lines: a straight line is good enough.
        Fit::Degenerate
    }

    fn tangents_meet(&self, cubic: &[Point; 4], q: &mut QuadConstruct) -> Fit {
        self.cubic_quad_ends(cubic, q);
        self.intersect_ray(false, q)
    }

    fn is_current_contour_empty(&self) -> bool {
        self.inner.is_zero_length_since_point(0)
            && self
                .outer
                .is_zero_length_since_point(self.first_outer_pt_index_in_contour)
    }

    /// The joiner for `self.join` (miter, round or bevel), from `before` to `after` (unit
    /// normals) around `pivot`.
    fn join(&mut self, before: Point, pivot: Point, after: Point, curr_is_line: bool) {
        let (radius, inv_miter_limit, prev_is_line) =
            (self.radius, self.inv_miter_limit, self.prev_is_line);
        let (mut outer, mut inner) = (&mut self.outer, &mut self.inner);
        match self.join {
            Join::Bevel => {
                let clockwise = is_clockwise(before, after);
                let mut after = scaled(after, radius);
                if !clockwise {
                    core::mem::swap(&mut outer, &mut inner);
                    after = neg(after);
                }
                outer.line_to(add(pivot, after));
                inner_join(pivot, after, inner);
            }
            Join::Round => {
                let dot_prod = dot(before, after);
                if angle_type(dot_prod) == Angle::NearlyLine {
                    return;
                }
                let (mut before, mut after) = (before, after);
                let mut cw = true;
                if !is_clockwise(before, after) {
                    core::mem::swap(&mut outer, &mut inner);
                    before = neg(before);
                    after = neg(after);
                    cw = false;
                }
                let ts = geom::Transform::from_row(radius, 0.0, 0.0, radius, pivot.x, pivot.y);
                let mut conics = [Conic::default(); 5];
                let n = Conic::build_unit_arc(before, after, cw, ts, &mut conics);
                if n > 0 {
                    for c in &conics[..n] {
                        outer.conic_to(c.points[1], c.points[2], c.weight);
                    }
                    inner_join(pivot, scaled(after, radius), inner);
                }
            }
            Join::Miter => miter_join(
                before,
                pivot,
                after,
                radius,
                inv_miter_limit,
                prev_is_line,
                curr_is_line,
                outer,
                inner,
            ),
        }
    }
}

/// tiny-skia's capper for `cap` at `pivot` with `normal`, ending at `stop`. `other` (whether
/// the cap follows a line) lets a square cap move the last point instead of adding one.
fn cap(cap: LineCap, pivot: Point, normal: Point, stop: Point, other: bool, path: &mut Builder) {
    match cap {
        LineCap::Butt => path.line_to(stop),
        LineCap::Round => {
            let parallel = rotate_cw(normal);
            let projected_center = add(pivot, parallel);
            path.conic_to(
                add(projected_center, normal),
                projected_center,
                ROOT_2_OVER_2,
            );
            path.conic_to(sub(projected_center, normal), stop, ROOT_2_OVER_2);
        }
        LineCap::Square => {
            let parallel = rotate_cw(normal);
            if other {
                path.set_last_point(pt(
                    pivot.x + normal.x + parallel.x,
                    pivot.y + normal.y + parallel.y,
                ));
                path.line_to(pt(
                    pivot.x - normal.x + parallel.x,
                    pivot.y - normal.y + parallel.y,
                ));
            } else {
                path.line_to(pt(
                    pivot.x + normal.x + parallel.x,
                    pivot.y + normal.y + parallel.y,
                ));
                path.line_to(pt(
                    pivot.x - normal.x + parallel.x,
                    pivot.y - normal.y + parallel.y,
                ));
                path.line_to(stop);
            }
        }
    }
}

fn is_clockwise(before: Point, after: Point) -> bool {
    before.x * after.y > before.y * after.x
}

#[derive(Copy, Clone, PartialEq)]
enum Angle {
    Nearly180,
    Sharp,
    Shallow,
    NearlyLine,
}

fn angle_type(dot: f32) -> Angle {
    if dot >= 0.0 {
        if (1.0 - dot).abs() <= NEARLY_ZERO {
            Angle::NearlyLine
        } else {
            Angle::Shallow
        }
    } else if (1.0 + dot).abs() <= NEARLY_ZERO {
        Angle::Nearly180
    } else {
        Angle::Sharp
    }
}

/// `handle_inner_join`: through the pivot, which hides the diagonal a radius larger than the
/// segments would show.
fn inner_join(pivot: Point, after: Point, inner: &mut Builder) {
    inner.line_to(pivot);
    inner.line_to(pt(pivot.x - after.x, pivot.y - after.y));
}

#[allow(clippy::too_many_arguments)]
fn miter_join<'a>(
    before: Point,
    pivot: Point,
    after: Point,
    radius: f32,
    inv_miter_limit: f32,
    prev_is_line: bool,
    curr_is_line: bool,
    mut outer: &'a mut Builder,
    mut inner: &'a mut Builder,
) {
    // Normals, not tangents: the dot's sign is opposite.
    let dot_prod = dot(before, after);
    let angle = angle_type(dot_prod);
    let (mut before, mut after) = (before, after);
    if angle == Angle::NearlyLine {
        return;
    }
    // `do_blunt_or_clipped`, without the clip.
    let blunt = |after: Point, outer: &mut Builder, inner: &mut Builder| {
        let after = scaled(after, radius);
        outer.line_to(add(pivot, after));
        inner_join(pivot, after, inner);
    };
    if angle == Angle::Nearly180 {
        blunt(after, outer, inner);
        return;
    }
    let ccw = !is_clockwise(before, after);
    if ccw {
        core::mem::swap(&mut outer, &mut inner);
        before = neg(before);
        after = neg(after);
    }
    let do_miter = |mid: Point, after: Point, outer: &mut Builder, inner: &mut Builder| {
        let after = scaled(after, radius);
        let m = pt(pivot.x + mid.x, pivot.y + mid.y);
        if prev_is_line {
            outer.set_last_point(m);
        } else {
            outer.line_to(m);
        }
        if !curr_is_line {
            outer.line_to(add(pivot, after));
        }
        inner_join(pivot, after, inner);
    };
    // An upright right angle (a stroked rect's corner), without square roots.
    if dot_prod == 0.0 && inv_miter_limit <= ROOT_2_OVER_2 {
        let mid = scaled(add(before, after), radius);
        do_miter(mid, after, outer, inner);
        return;
    }
    // The most accurate way to form the mid vector.
    let mut mid = if angle == Angle::Sharp {
        let m = pt(after.y - before.y, before.x - after.x);
        if ccw { neg(m) } else { m }
    } else {
        pt(before.x + after.x, before.y + after.y)
    };
    // midLength = radius / sinHalfAngle; past the miter limit the join is blunt.
    let sin_half_angle = ((1.0 + dot_prod) * 0.5).sqrt();
    if sin_half_angle < inv_miter_limit {
        blunt(after, outer, inner);
        return;
    }
    set_length(&mut mid, radius / sin_half_angle);
    do_miter(mid, after, outer, inner);
}

/// `set_normal_unit_normal`: the normal (radius long) and unit normal of the segment from
/// `before` to `after`, measured at `scale`.
fn normals(before: Point, after: Point, scale: f32, radius: f32) -> Option<(Point, Point)> {
    let u = with_length(
        (after.x - before.x) * scale,
        (after.y - before.y) * scale,
        1.0,
    )?;
    let u = rotate_ccw(u);
    Some((scaled(u, radius), u))
}

fn check_quad_linear(quad: &[Point; 3]) -> (Point, Reduction) {
    let degenerate_ab = !can_normalize(sub(quad[1], quad[0]));
    let degenerate_bc = !can_normalize(sub(quad[2], quad[1]));
    if degenerate_ab & degenerate_bc {
        return (Point::zero(), Reduction::Point);
    }
    if degenerate_ab | degenerate_bc {
        return (Point::zero(), Reduction::Line);
    }
    if !quad_in_line(quad) {
        return (Point::zero(), Reduction::Quad);
    }
    let t = find_quad_max_curvature(quad);
    if t == 0.0 || t == 1.0 {
        return (Point::zero(), Reduction::Line);
    }
    (eval_quad_at(quad, t), Reduction::Degenerate)
}

/// Whether the quad's middle point is close to the line through its outermost two.
fn quad_in_line(quad: &[Point; 3]) -> bool {
    let mut pt_max = -1.0;
    let mut outer1 = 0;
    let mut outer2 = 0;
    for index in 0..2 {
        for inner in index + 1..3 {
            let d = sub(quad[inner], quad[index]);
            let test_max = d.x.abs().max(d.y.abs());
            if pt_max < test_max {
                outer1 = index;
                outer2 = inner;
                pt_max = test_max;
            }
        }
    }
    let mid = outer1 ^ outer2 ^ 3;
    const CURVATURE_SLOP: f32 = 0.000005;
    let line_slop = pt_max * pt_max * CURVATURE_SLOP;
    pt_to_line(quad[mid], quad[outer1], quad[outer2]) <= line_slop
}

/// The squared distance from `p` to the segment from `start` to `end` (to `start` when the
/// foot of the perpendicular is off it).
fn pt_to_line(p: Point, start: Point, end: Point) -> f32 {
    let dxy = sub(end, start);
    let ab0 = sub(p, start);
    let numer = dot(dxy, ab0);
    let denom = dot(dxy, dxy);
    let t = numer / denom;
    if (0.0..=1.0).contains(&t) {
        let hit = pt(
            start.x * (1.0 - t) + end.x * t,
            start.y * (1.0 - t) + end.y * t,
        );
        distance_to_sqd(hit, p)
    } else {
        distance_to_sqd(p, start)
    }
}

/// The t values on `quad` where the line through `line` crosses it.
fn intersect_quad_ray(line: &[Point; 2], quad: &[Point; 3], roots: &mut [f32; 3]) -> usize {
    let v = sub(line[1], line[0]);
    let mut r = [0.0f32; 3];
    for n in 0..3 {
        r[n] = (quad[n].y - line[0].y) * v.x - (quad[n].x - line[0].x) * v.y;
    }
    let mut a = r[2];
    let mut b = r[1];
    let c = r[0];
    a += c - 2.0 * b;
    b -= c;
    find_unit_quad_roots(a, 2.0 * b, c, roots)
}

fn points_within_dist(near: Point, far: Point, limit: f32) -> bool {
    distance_to_sqd(near, far) <= limit * limit
}

/// Whether the quad's control angle is acute (it must then be split). A quad accepted into an
/// outline has passed this, so its control point is within the circle on its ends' chord
/// (Thales), unless the scaling below fails (`smaller` zero or `larger` too long to square).
fn sharp_angle(quad: &[Point; 3]) -> bool {
    let mut smaller = sub(quad[1], quad[0]);
    let mut larger = sub(quad[1], quad[2]);
    let smaller_len = length_sqd(smaller);
    let mut larger_len = length_sqd(larger);
    if smaller_len > larger_len {
        core::mem::swap(&mut smaller, &mut larger);
        larger_len = smaller_len;
    }
    if !set_length(&mut smaller, larger_len) {
        return false;
    }
    dot(smaller, larger) > 0.0
}

/// A quick reject: whether `p` is within `inv_res_scale` of the quad's control box.
fn pt_in_quad_bounds(quad: &[Point; 3], p: Point, inv_res_scale: f32) -> bool {
    let x_min = quad[0].x.min(quad[1].x).min(quad[2].x);
    if p.x + inv_res_scale < x_min {
        return false;
    }
    let x_max = quad[0].x.max(quad[1].x).max(quad[2].x);
    if p.x - inv_res_scale > x_max {
        return false;
    }
    let y_min = quad[0].y.min(quad[1].y).min(quad[2].y);
    if p.y + inv_res_scale < y_min {
        return false;
    }
    let y_max = quad[0].y.max(quad[1].y).max(quad[2].y);
    if p.y - inv_res_scale > y_max {
        return false;
    }
    true
}

fn check_cubic_linear(
    cubic: &[Point; 4],
    reduction: &mut [Point; 3],
    tangent_pt: &mut Point,
) -> Reduction {
    let degenerate_ab = !can_normalize(sub(cubic[1], cubic[0]));
    let degenerate_bc = !can_normalize(sub(cubic[2], cubic[1]));
    let degenerate_cd = !can_normalize(sub(cubic[3], cubic[2]));
    if degenerate_ab & degenerate_bc & degenerate_cd {
        return Reduction::Point;
    }
    if degenerate_ab as i32 + degenerate_bc as i32 + degenerate_cd as i32 == 2 {
        return Reduction::Line;
    }
    if !cubic_in_line(cubic) {
        *tangent_pt = if degenerate_ab { cubic[2] } else { cubic[1] };
        return Reduction::Quad;
    }
    let mut t = [0.0; 3];
    let n = find_cubic_max_curvature(cubic, &mut t);
    let mut count = 0;
    // Only the t values that do not land on an end.
    for &t in &t[..n] {
        if 0.0 >= t || t >= 1.0 {
            continue;
        }
        reduction[count] = eval_cubic_pos_at(cubic, t);
        if reduction[count] != cubic[0] && reduction[count] != cubic[3] {
            count += 1;
        }
    }
    match count {
        0 => Reduction::Line,
        1 => Reduction::Degenerate,
        2 => Reduction::Degenerate2,
        _ => Reduction::Degenerate3,
    }
}

/// Whether the cubic's inner points are close to the line through its outermost two.
fn cubic_in_line(cubic: &[Point; 4]) -> bool {
    let mut pt_max = -1.0;
    let mut outer1 = 0;
    let mut outer2 = 0;
    for index in 0..3 {
        for inner in index + 1..4 {
            let d = sub(cubic[inner], cubic[index]);
            let test_max = d.x.abs().max(d.y.abs());
            if pt_max < test_max {
                outer1 = index;
                outer2 = inner;
                pt_max = test_max;
            }
        }
    }
    let mid1 = (1 + (2 >> outer2)) >> outer1;
    let mid2 = outer1 ^ outer2 ^ mid1;
    let line_slop = pt_max * pt_max * 0.00001;
    pt_to_line(cubic[mid1], cubic[outer1], cubic[outer2]) <= line_slop
        && pt_to_line(cubic[mid2], cubic[outer1], cubic[outer2]) <= line_slop
}

/// tiny-skia's stroke as [`Style`] (the oracle's parameters).
#[cfg(test)]
impl From<&tiny_skia::Stroke> for Style {
    fn from(s: &tiny_skia::Stroke) -> Self {
        Style {
            width: s.width,
            miter_limit: s.miter_limit,
            cap: match s.line_cap {
                tiny_skia::LineCap::Butt => LineCap::Butt,
                tiny_skia::LineCap::Round => LineCap::Round,
                tiny_skia::LineCap::Square => LineCap::Square,
            },
            join: match s.line_join {
                tiny_skia::LineJoin::Miter => LineJoin::Miter,
                // Pigment never asks for a clipped miter; `Stroker` draws it as a miter.
                tiny_skia::LineJoin::MiterClip => LineJoin::Miter,
                tiny_skia::LineJoin::Round => LineJoin::Round,
                tiny_skia::LineJoin::Bevel => LineJoin::Bevel,
            },
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::geom::oracle::Own;
    use crate::rng::Rng;
    use core::cell::Cell;
    use tiny_skia as ts;

    thread_local! {
        /// Whether [`outline`] culls (off: it strokes every path, as tiny-skia does).
        pub(crate) static CULL: Cell<bool> = const { Cell::new(true) };
        /// How many strokes [`outline`] skipped as outside, and stopped as far.
        pub(crate) static CULLED: Cell<[u32; 2]> = const { Cell::new([0; 2]) };
    }

    /// A random path for the oracles: 1 to 4 contours of lines, quads and cubics, open or
    /// closed, mixing ordinary points with repeats (zero-length segments), near-collinear and
    /// folded-back curves, cusps, tiny steps and far or huge coordinates.
    pub(crate) fn random_path(rng: &mut Rng) -> Option<ts::Path> {
        let r = |rng: &mut Rng, a: f64, b: f64| rng.range(a, b) as f32;
        let scale = match rng.next() {
            x if x < 0.6 => 100.0,
            x if x < 0.75 => 2.0,
            x if x < 0.85 => 1e4,
            x if x < 0.92 => 0.01,
            _ => 1e7,
        };
        let mut pb = ts::PathBuilder::new();
        let contours = 1 + (rng.next() * 4.0) as usize;
        for _ in 0..contours {
            let mut last = pt(r(rng, -1.0, 2.0) * scale, r(rng, -1.0, 2.0) * scale);
            pb.move_to(last.x, last.y);
            let n = (rng.next() * 7.0) as usize;
            for _ in 0..n {
                let p = |rng: &mut Rng, last: Point| match rng.next() {
                    x if x < 0.1 => last,
                    x if x < 0.2 => pt(last.x + r(rng, -1e-3, 1e-3), last.y + r(rng, -1e-3, 1e-3)),
                    x if x < 0.3 => pt(last.x + r(rng, -1.0, 1.0), last.y),
                    _ => pt(r(rng, -1.0, 2.0) * scale, r(rng, -1.0, 2.0) * scale),
                };
                let end = p(rng, last);
                match rng.next() {
                    x if x < 0.35 => pb.line_to(end.x, end.y),
                    x if x < 0.6 => {
                        let c = if rng.next() < 0.2 {
                            // On the chord, inside or past the ends (a fold).
                            let t = r(rng, -1.0, 2.0);
                            pt(last.x + (end.x - last.x) * t, last.y + (end.y - last.y) * t)
                        } else {
                            p(rng, last)
                        };
                        pb.quad_to(c.x, c.y, end.x, end.y);
                    }
                    _ => {
                        let (c1, c2) = match rng.next() {
                            x if x < 0.15 => {
                                // Collinear controls, past the ends too.
                                let (t1, t2) = (r(rng, -1.0, 2.0), r(rng, -1.0, 2.0));
                                let at = |t: f32| {
                                    pt(last.x + (end.x - last.x) * t, last.y + (end.y - last.y) * t)
                                };
                                (at(t1), at(t2))
                            }
                            // A cusp: controls crossed over.
                            x if x < 0.3 => (end, last),
                            _ => (p(rng, last), p(rng, last)),
                        };
                        pb.cubic_to(c1.x, c1.y, c2.x, c2.y, end.x, end.y);
                    }
                }
                last = end;
            }
            if rng.next() < 0.4 {
                pb.close();
            }
        }
        pb.finish()
    }

    pub(crate) fn random_style(rng: &mut Rng) -> Style {
        let width = match rng.next() {
            x if x < 0.85 => (rng.range(-7.0, 7.0)).exp() as f32,
            x if x < 0.9 => 1e-6,
            x if x < 0.95 => 1e9,
            _ => rng.range(0.5, 3.0) as f32,
        };
        Style {
            width,
            miter_limit: if rng.next() < 0.8 {
                4.0
            } else {
                rng.range(0.5, 10.0) as f32
            },
            cap: [LineCap::Butt, LineCap::Round, LineCap::Square][(rng.next() * 3.0) as usize],
            join: [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel][(rng.next() * 3.0) as usize],
        }
    }

    pub(crate) fn ts_stroke(style: &Style) -> ts::Stroke {
        ts::Stroke {
            width: style.width,
            miter_limit: style.miter_limit,
            line_cap: match style.cap {
                LineCap::Butt => ts::LineCap::Butt,
                LineCap::Round => ts::LineCap::Round,
                LineCap::Square => ts::LineCap::Square,
            },
            line_join: match style.join {
                LineJoin::Miter => ts::LineJoin::Miter,
                LineJoin::Round => ts::LineJoin::Round,
                LineJoin::Bevel => ts::LineJoin::Bevel,
            },
            dash: None,
        }
    }

    /// A path's verbs and point bits, tiny-skia's or Pigment's.
    pub(crate) trait Bits {
        fn bits(&self) -> (Vec<Verb>, Vec<(u32, u32)>);
    }

    impl Bits for ts::Path {
        fn bits(&self) -> (Vec<Verb>, Vec<(u32, u32)>) {
            let v = self.segments().map(|s| match s {
                ts::PathSegment::MoveTo(_) => Verb::Move,
                ts::PathSegment::LineTo(_) => Verb::Line,
                ts::PathSegment::QuadTo(..) => Verb::Quad,
                ts::PathSegment::CubicTo(..) => Verb::Cubic,
                ts::PathSegment::Close => Verb::Close,
            });
            let pts = self.points().iter().map(|p| (p.x.to_bits(), p.y.to_bits()));
            (v.collect(), pts.collect())
        }
    }

    impl Bits for geom::Path {
        fn bits(&self) -> (Vec<Verb>, Vec<(u32, u32)>) {
            let mut v = Vec::new();
            verbs_of(self, &mut v);
            let pts = self.points().iter().map(|p| (p.x.to_bits(), p.y.to_bits()));
            (v, pts.collect())
        }
    }

    /// The verbs and point bits of a path, for exact comparison (NaN included).
    pub(crate) fn bits<P: Bits>(p: &P) -> (Vec<Verb>, Vec<(u32, u32)>) {
        p.bits()
    }

    /// Strokes `cases` random paths with random styles (`extreme`: widths up to 1e9 and
    /// resolution scales up to 1e5, which make millions of points) and checks each outline
    /// against tiny-skia's `Path::stroke`; returns how many were drawn.
    fn check_outlines(seed: f64, cases: u32, extreme: bool) -> u32 {
        let mut rng = Rng::new(seed);
        let mut stroker = Stroker::default();
        let mut verbs = Vec::new();
        let mut drawn = 0;
        for i in 0..cases {
            let Some(path) = random_path(&mut rng) else {
                continue;
            };
            let mut style = random_style(&mut rng);
            if !extreme && style.width > 1e4 {
                style.width = 37.5;
            }
            let res_scale = match rng.next() {
                x if x < 0.5 => 1.0,
                x if x < 0.9 || !extreme => rng.range(-4.6, 4.6).exp() as f32,
                _ => [1e3f32, 1e5, 0.01][(rng.next() * 3.0) as usize],
            };
            let want = path.stroke(&ts_stroke(&style), res_scale);
            verbs_of(&(&path).own(), &mut verbs);
            let got = stroker
                .stroke(
                    Verbs {
                        verbs: &verbs,
                        points: &path.points().iter().map(|p| p.own()).collect::<Vec<_>>(),
                    },
                    &style,
                    res_scale,
                )
                .then(|| stroker.outline().finish())
                .flatten();
            assert_eq!(
                want.as_ref().map(bits),
                got.as_ref().map(bits),
                "case {i}: {path:?} width {} cap {:?} join {:?} limit {} res {res_scale}",
                style.width,
                style.cap,
                style.join,
                style.miter_limit
            );
            drawn += u32::from(want.is_some());
        }
        drawn
    }

    /// The stroker's outline equals tiny-skia's `Path::stroke`, verb for verb and bit for bit:
    /// random paths (see [`random_path`]) under every cap and join, miter limits around 1, widths
    /// from 1e-6 to 1e4 and resolution scales from 0.01 to 100. One stroker strokes them all,
    /// so [`Stroker::stroke`] must reset every field tiny-skia's fresh stroker starts from.
    #[test]
    fn outlines_match_tiny_skia() {
        let drawn = check_outlines(5.0, 8_000, false);
        assert!(drawn > 6_000, "{drawn}");
    }

    /// The same at widths up to 1e9 and resolution scales up to 1e5 (outlines of millions of
    /// points: about 2 minutes in release).
    #[test]
    #[ignore]
    fn outlines_match_tiny_skia_at_extremes() {
        check_outlines(6.0, 20_000, true);
    }
}

#[cfg(test)]
mod cull_tests {
    use super::tests::{CULL, CULLED, random_path};
    use crate::cmd::{DrawOpts, LineCap, LineJoin, Paint, Segment, Shape, StrokeStyle};
    use crate::geom::oracle::{Own, OwnMut, Ts};
    use crate::rng::Rng;
    use tiny_skia as ts;

    fn shape(path: &ts::Path) -> Shape {
        let segments = path
            .segments()
            .map(|s| match s {
                ts::PathSegment::MoveTo(p) => Segment::MoveTo(p.x, p.y),
                ts::PathSegment::LineTo(p) => Segment::LineTo(p.x, p.y),
                ts::PathSegment::QuadTo(a, p) => Segment::QuadTo(a.x, a.y, p.x, p.y),
                ts::PathSegment::CubicTo(a, b, p) => Segment::CubicTo(a.x, a.y, b.x, b.y, p.x, p.y),
                ts::PathSegment::Close => Segment::Close,
            })
            .collect();
        Shape::Path {
            segments,
            fill_rule: Default::default(),
        }
    }

    /// Strokes with culling on and off (tiny-skia's work, all of it) give the same bytes:
    /// random paths moved near, across and far off small pixmaps by random transforms (scales
    /// from 1e-3 to 1e9, shears, rotations, offsets out to 1e12), dashed or not, under every cap
    /// and join. Both rules fire often.
    #[test]
    fn culling_keeps_bytes() {
        let mut rng = Rng::new(9.0);
        CULLED.set([0; 2]);
        let mut drawn = 0;
        for i in 0..1_500 {
            let Some(path) = random_path(&mut rng) else {
                continue;
            };
            let r = |rng: &mut Rng, a: f64, b: f64| rng.range(a, b) as f32;
            let scale =
                10f32.powf(r(&mut rng, -3.0, 9.0)) * if rng.next() < 0.5 { 1.0 } else { -1.0 };
            let (sx, ky, kx, sy) = match i % 3 {
                0 => (scale, 0.0, 0.0, scale * r(&mut rng, 0.2, 2.0)),
                1 => {
                    let a = r(&mut rng, 0.0, 6.3);
                    (
                        scale * a.cos(),
                        scale * a.sin(),
                        -scale * a.sin(),
                        scale * a.cos(),
                    )
                }
                _ => (
                    scale,
                    scale * r(&mut rng, -1.0, 1.0),
                    scale * r(&mut rng, -1.0, 1.0),
                    scale,
                ),
            };
            let off = |rng: &mut Rng| match rng.next() {
                x if x < 0.4 => r(rng, -50.0, 150.0),
                x if x < 0.7 => r(rng, -1.0, 1.0) * 10f32.powf(r(rng, 2.0, 12.0)),
                _ => -scale * r(rng, -2.0, 2.0) * 100.0,
            };
            let base = ts::Transform::from_row(sx, ky, kx, sy, off(&mut rng), off(&mut rng));
            let width = (rng.range(-3.0, 6.0)).exp() as f32 / scale.abs().sqrt().max(1.0);
            let style = StrokeStyle {
                width,
                dash_offset: r(&mut rng, 0.0, 10.0),
                dash: if rng.next() < 0.25 {
                    let d = width.max(1.0) * r(&mut rng, 1.0, 8.0);
                    vec![d, d * r(&mut rng, 0.5, 2.0)]
                } else {
                    Vec::new()
                },
                cap: [LineCap::Butt, LineCap::Round, LineCap::Square][i % 3],
                join: [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel][(i / 3) % 3],
            };
            let paint = Paint::Solid([0.2, 0.6, 0.9, 0.8]);
            let shape = shape(&path);
            let (w, h) = (64, 48);
            let mut bg = ts::Pixmap::new(w, h).unwrap();
            bg.fill(ts::Color::from_rgba8(30, 40, 50, 200));
            let run = |cull: bool| {
                let mut p = bg.clone();
                CULL.set(cull);
                crate::draw::stroke(
                    &mut p.own_mut(),
                    &shape,
                    &paint,
                    &style,
                    &DrawOpts::default(),
                    base.own(),
                );
                CULL.set(true);
                p
            };
            let (want, got) = (run(false), run(true));
            assert!(
                want.data() == got.data(),
                "case {i}: {path:?} under {base:?}, width {width}"
            );
            drawn += u32::from(want.data() != bg.data());
        }
        let [outside, far] = CULLED.get();
        assert!(
            drawn > 60 && outside > 300 && far > 100,
            "{drawn} {outside} {far}"
        );
    }

    /// The far-row rules at their edges: strokes from rows near -2^29, -2^31 and beyond, down
    /// to rows near 2^31 and beyond, on pixmaps up to a tile and past it. Same bytes with
    /// culling on and off; ten draw (the rows within reach), and the far rules fire.
    #[test]
    fn far_rows_keep_bytes() {
        let rows = [
            -1e3f32, -1e8, -5.0e8, -5.29e8, -5.3e8, -5.37e8, -5.4e8, -1e9, -2.147e9, -2.2e9,
            -2.3e9, -1e12,
        ];
        let bottoms = [1e3f32, 1e9, 2.147e9, 2.2e9, 2.21e9, 2.3e9, 4.3e9, 1e12];
        CULLED.set([0; 2]);
        let mut drawn = 0;
        for (i, &top) in rows.iter().enumerate() {
            for (j, &bottom) in bottoms.iter().enumerate() {
                for (w, h) in [(40, 30), (30, 8200)] {
                    // A line, or a bent path whose far points come last.
                    let segments = if (i + j) % 2 == 0 {
                        vec![Segment::MoveTo(20.0, top), Segment::LineTo(25.0, bottom)]
                    } else {
                        vec![
                            Segment::MoveTo(10.0, 10.0),
                            Segment::QuadTo(30.0, 15.0, 20.0, 20.0),
                            Segment::LineTo(25.0, bottom),
                            Segment::MoveTo(15.0, 5.0),
                            Segment::LineTo(18.0, top),
                        ]
                    };
                    let shape = Shape::Path {
                        segments,
                        fill_rule: Default::default(),
                    };
                    let style = StrokeStyle {
                        width: 6.0,
                        dash_offset: 0.0,
                        dash: Vec::new(),
                        cap: LineCap::Square,
                        join: LineJoin::Miter,
                    };
                    let paint = Paint::Solid([0.9, 0.3, 0.1, 1.0]);
                    let mut bg = ts::Pixmap::new(w, h).unwrap();
                    bg.fill(ts::Color::from_rgba8(30, 40, 50, 200));
                    let run = |cull: bool| {
                        let mut p = bg.clone();
                        CULL.set(cull);
                        crate::draw::stroke(
                            &mut p.own_mut(),
                            &shape,
                            &paint,
                            &style,
                            &DrawOpts::default(),
                            ts::Transform::identity().own(),
                        );
                        CULL.set(true);
                        p
                    };
                    let (want, got) = (run(false), run(true));
                    assert!(want.data() == got.data(), "{top} {bottom} {w}x{h}");
                    drawn += u32::from(want.data() != bg.data());
                }
            }
        }
        let [_, far] = CULLED.get();
        assert!(drawn >= 8 && far > 30, "{drawn} {far}");
    }

    /// A non-finite miter limit is not judged (`f64::max` would drop a NaN and bound the
    /// joins by 1.5 radii); the same stroke with a finite limit is culled.
    #[test]
    fn non_finite_miter_limit_is_not_culled() {
        use super::{LineCap, LineJoin, Style, Verb, Verbs, reach};
        let points = [
            crate::geom::Point::from_xy(10.0, -500.0),
            crate::geom::Point::from_xy(30.0, -400.0),
        ];
        let path = Verbs {
            verbs: &[Verb::Move, Verb::Line],
            points: &points,
        };
        let style = |miter_limit| Style {
            width: 4.0,
            miter_limit,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
        };
        let id = ts::Transform::identity();
        assert!(reach(path, &style(4.0), &id.own(), 40, 30).outside);
        for limit in [f32::NAN, f32::INFINITY] {
            assert!(!reach(path, &style(limit), &id.own(), 40, 30).outside);
        }
    }

    /// Strokes with gradient paints (linear and two-point conical, every spread, with and
    /// without a gradient transform) give tiny-skia's `stroke_path` bytes, with culling on and
    /// off: the outline reaches the own gradient fill as any other path does.
    #[test]
    fn gradient_strokes_match_tiny_skia() {
        use crate::cmd::{Spread, Stop};
        let mut rng = Rng::new(31.0);
        let (w, h) = (90u32, 70u32);
        let mut drawn = 0;
        for i in 0..600 {
            let Some(path) = random_path(&mut rng) else {
                continue;
            };
            let r = |rng: &mut Rng, a: f64, b: f64| rng.range(a, b) as f32;
            let s = r(&mut rng, 0.2, 1.0) * if i % 7 == 0 { 40.0 } else { 1.0 };
            let base = ts::Transform::from_row(
                s,
                r(&mut rng, -0.2, 0.2) * s,
                r(&mut rng, -0.2, 0.2) * s,
                s,
                r(&mut rng, -20.0, 40.0),
                r(&mut rng, -20.0, 40.0),
            );
            let stops = (0..2 + i % 3)
                .map(|k| Stop {
                    offset: k as f32 / (1 + i % 3) as f32,
                    color: [
                        rng.next() as f32,
                        rng.next() as f32,
                        0.5,
                        r(&mut rng, 0.3, 1.0),
                    ],
                })
                .collect();
            let spread = [Spread::Pad, Spread::Reflect, Spread::Repeat][i % 3];
            let transform = (i % 4 == 0).then_some([1.2, 0.1, -0.3, 0.9, 5.0, -3.0]);
            let paint = if i % 2 == 0 {
                Paint::Linear {
                    x1: r(&mut rng, -50.0, 150.0),
                    y1: r(&mut rng, -50.0, 150.0),
                    x2: r(&mut rng, -50.0, 150.0),
                    y2: r(&mut rng, -50.0, 150.0),
                    spread,
                    transform,
                    stops,
                }
            } else {
                Paint::Radial {
                    cx: r(&mut rng, 0.0, 90.0),
                    cy: r(&mut rng, 0.0, 70.0),
                    r: r(&mut rng, 5.0, 80.0),
                    fx: r(&mut rng, 0.0, 90.0),
                    fy: r(&mut rng, 0.0, 70.0),
                    spread,
                    transform,
                    stops,
                }
            };
            let style = StrokeStyle {
                width: r(&mut rng, 1.5, 30.0),
                dash_offset: r(&mut rng, 0.0, 5.0),
                dash: if i % 5 == 0 {
                    vec![r(&mut rng, 2.0, 15.0), r(&mut rng, 2.0, 15.0)]
                } else {
                    Vec::new()
                },
                cap: [LineCap::Butt, LineCap::Round, LineCap::Square][i % 3],
                join: [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel][(i / 3) % 3],
            };
            let shape = shape(&path);
            let mut bg = ts::Pixmap::new(w, h).unwrap();
            bg.fill(ts::Color::from_rgba8(30, 40, 50, 200));
            let mut want = bg.clone();
            let stroke = ts::Stroke {
                width: style.width,
                miter_limit: 4.0,
                line_cap: [ts::LineCap::Butt, ts::LineCap::Round, ts::LineCap::Square][i % 3],
                line_join: [
                    ts::LineJoin::Miter,
                    ts::LineJoin::Round,
                    ts::LineJoin::Bevel,
                ][(i / 3) % 3],
                dash: ts::StrokeDash::new(style.dash.clone(), style.dash_offset),
            };
            if let (Some(p), Some(tp)) = (
                crate::draw::path(&shape),
                crate::draw::tests::ts_paint(&paint, 1.0),
            ) {
                want.stroke_path(&p.ts(), &tp, &stroke, base, None);
            }
            for cull in [true, false] {
                let mut got = bg.clone();
                CULL.set(cull);
                crate::draw::stroke(
                    &mut got.own_mut(),
                    &shape,
                    &paint,
                    &style,
                    &DrawOpts::default(),
                    base.own(),
                );
                CULL.set(true);
                assert!(
                    got.data() == want.data(),
                    "case {i} cull {cull}: {path:?} {paint:?}"
                );
            }
            drawn += u32::from(want.data() != bg.data());
        }
        assert!(drawn > 150, "{drawn}");
    }
}
