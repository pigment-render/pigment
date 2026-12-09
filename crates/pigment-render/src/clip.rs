//! tiny-skia 0.12's edge clipper, copied so Pigment's own fill (`crate::raster::fill_path`)
//! draws the same bytes for a path that crosses the pixmap's (or a tile's) edge.
//!
//! tiny-skia clips each edge of such a path to the clip rect before building its fixed-point
//! edges: a part above or below the rect is dropped, a part left or right of it becomes a
//! vertical line on the rect's side (so the winding inside stays the same), and the rest is kept.
//! Quads and cubics are first chopped where they turn in y and in x, so each piece is monotonic,
//! then chopped where they cross the rect's sides: a quad by solving its quadratic in f32, a
//! cubic in f64 (`path64`: Skia's path-ops root finder, with a binary search when the roots
//! miss, and a halving search in f32 when that finds none). The float steps are tiny-skia's, in
//! its order, so every clipped point is bit for bit the one it builds edges from.
//!
//! tiny-skia never culls right of the rect (`can_cull_to_the_right` is always `false` in its
//! edge builder), so that branch is left out.
//!
//! Adapted from tiny-skia 0.12.0 (`edge_clipper.rs`, `line_clipper.rs`, `path_geometry.rs`,
//! `path64/*.rs`) and tiny-skia-path 0.12.0 (`path_geometry.rs`, `scalar.rs`,
//! `floating_point.rs`), https://github.com/linebender/tiny-skia, under the notice in
//! `crate::raster`, with these copyrights:
//!
//! Copyright 2006, 2009 The Android Open Source Project.
//! Copyright 2011, 2012 Google Inc.
//! Copyright 2020 Yevhenii Reizner.

use tiny_skia as ts;
use ts::Point;

use crate::raster::{
    NEARLY_ZERO, chop_cubic_at, chop_cubic_at_y_extrema, chop_cubic_at2, chop_quad_at_y_extrema,
    find_cubic_extrema, find_unit_quad_roots, interp, valid_unit_divide,
};

/// Counts of the clipper's rarer steps, per thread, for the oracle tests to show they reach
/// them: see [`Hit`].
#[cfg(test)]
pub(crate) mod hits {
    use std::cell::Cell;

    thread_local! {
        static N: Cell<[u32; super::Hit::COUNT]> = const { Cell::new([0; super::Hit::COUNT]) };
    }

    pub(crate) fn add(k: super::Hit) {
        N.with(|n| {
            let mut v = n.get();
            v[k as usize] += 1;
            n.set(v);
        });
    }

    /// The counts since the last call, which clears them.
    pub(crate) fn take() -> [u32; super::Hit::COUNT] {
        N.with(|n| n.replace([0; super::Hit::COUNT]))
    }
}

/// The steps [`hits`] counts.
#[cfg(test)]
#[derive(Clone, Copy, Debug)]
pub(crate) enum Hit {
    /// A line moved onto the left or right side whole.
    LineSide,
    /// A line split into two or three at the sides.
    LineSplit,
    /// A quad chopped at the left or right side.
    QuadChopX,
    /// A quad chopped at the top or bottom.
    QuadChopY,
    /// A quad whose chop found no root (clamped instead).
    QuadNoRoot,
    /// A cubic chopped at the left or right side.
    CubicChopX,
    /// A cubic chopped at the top or bottom.
    CubicChopY,
    /// A cubic chopped twice at the top (the first chop left it above).
    CubicRechop,
    /// The f64 roots missed, and the binary search ran.
    SearchRoots,
    /// No f64 root: the halving search in f32 chose the chop.
    ClosestT,
    /// A cubic past 2^22 pixels, clipped as a line.
    TooBig,
    /// A piece wholly left or right moved onto the side (quad or cubic).
    CurveSide,
}

#[cfg(test)]
impl Hit {
    pub(crate) const COUNT: usize = 12;
}

/// Count step `k` in test builds; nothing otherwise.
macro_rules! hit {
    ($k:ident) => {
        #[cfg(test)]
        hits::add(Hit::$k);
    };
}

/// One edge of a path (`PathEdge`): a line, quad or cubic from its first point.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Piece {
    Line(Point, Point),
    Quad([Point; 3]),
    Cubic([Point; 4]),
}

/// The clip rect, in pixels: `left`, `top`, `right`, `bottom`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Clip {
    pub(crate) left: f32,
    pub(crate) top: f32,
    pub(crate) right: f32,
    pub(crate) bottom: f32,
}

/// `EdgeClipper`: `edge` clipped to `clip`, each resulting piece passed to `out` in tiny-skia's
/// order (nothing for an edge wholly above or below). Out of line, with `out` dynamic, so the
/// clipper is one copy in the WASM.
#[inline(never)]
pub(crate) fn clip_edge(edge: Piece, clip: &Clip, out: &mut dyn FnMut(Piece)) {
    match edge {
        Piece::Line(p0, p1) => clip_line(p0, p1, clip, out),
        Piece::Quad(p) => clip_quad(&p, clip, out),
        Piece::Cubic(p) => clip_cubic(&p, clip, out),
    }
}

// ---- lines (`line_clipper::clip`) ----

/// `EdgeClipper::clip_line`: the line chopped in y to the rect, then into up to three lines,
/// those left or right of it moved onto its side.
fn clip_line(p0: Point, p1: Point, clip: &Clip, out: &mut dyn FnMut(Piece)) {
    let src = [p0, p1];
    let (i0, i1) = if src[0].y < src[1].y { (0, 1) } else { (1, 0) };
    // Wholly above or below.
    if src[i1].y <= clip.top || src[i0].y >= clip.bottom {
        return;
    }
    let mut tmp = src;
    if src[i0].y < clip.top {
        tmp[i0] = Point::from_xy(sect_with_horizontal(&src, clip.top), clip.top);
    }
    if tmp[i1].y > clip.bottom {
        tmp[i1] = Point::from_xy(sect_with_horizontal(&src, clip.bottom), clip.bottom);
    }
    // Up to three segments, wholly inside the rect in x, left to right.
    let (i0, i1, mut reverse) = if src[0].x < src[1].x {
        (0, 1, false)
    } else {
        (1, 0, true)
    };
    let mut res = [Point::zero(); 4];
    let lines;
    if tmp[i1].x <= clip.left {
        hit!(LineSide);
        // Wholly left.
        tmp[0].x = clip.left;
        tmp[1].x = clip.left;
        reverse = false;
        res[..2].copy_from_slice(&tmp);
        lines = 1;
    } else if tmp[i0].x >= clip.right {
        hit!(LineSide);
        // Wholly right (never culled).
        tmp[0].x = clip.right;
        tmp[1].x = clip.right;
        reverse = false;
        res[..2].copy_from_slice(&tmp);
        lines = 1;
    } else {
        let mut k = 0;
        if tmp[i0].x < clip.left {
            res[k] = Point::from_xy(clip.left, tmp[i0].y);
            k += 1;
            res[k] = Point::from_xy(clip.left, sect_clamp_with_vertical(&tmp, clip.left));
        } else {
            res[k] = tmp[i0];
        }
        k += 1;
        if tmp[i1].x > clip.right {
            res[k] = Point::from_xy(clip.right, sect_clamp_with_vertical(&tmp, clip.right));
            k += 1;
            res[k] = Point::from_xy(clip.right, tmp[i1].y);
        } else {
            res[k] = tmp[i1];
        }
        lines = k;
        if lines > 1 {
            hit!(LineSplit);
        }
    }
    // Reversed to keep the winding.
    let pts = &mut res[..=lines];
    if reverse {
        pts.reverse();
    }
    for w in pts.windows(2) {
        out(Piece::Line(w[0], w[1]));
    }
}

/// The x where the line `src` meets the horizontal at `y`, within its ends.
#[inline(never)]
fn sect_with_horizontal(src: &[Point; 2], y: f32) -> f32 {
    let dy = src[1].y - src[0].y;
    if dy.abs() <= NEARLY_ZERO {
        (src[0].x + src[1].x) * 0.5
    } else {
        // In f64, so the result stays within the ends.
        let (x0, y0) = (f64::from(src[0].x), f64::from(src[0].y));
        let (x1, y1) = (f64::from(src[1].x), f64::from(src[1].y));
        let r = x0 + (f64::from(y) - y0) * (x1 - x0) / (y1 - y0);
        pin_unsorted_f64(r, x0, x1) as f32
    }
}

/// The y where the line `src` meets the vertical at `x`, clamped to its ends.
#[inline(never)]
fn sect_clamp_with_vertical(src: &[Point; 2], x: f32) -> f32 {
    let dx = src[1].x - src[0].x;
    let y = if dx.abs() <= NEARLY_ZERO {
        (src[0].y + src[1].y) * 0.5
    } else {
        let (x0, y0) = (f64::from(src[0].x), f64::from(src[0].y));
        let (x1, y1) = (f64::from(src[1].x), f64::from(src[1].y));
        (y0 + (f64::from(x) - x0) * (y1 - y0) / (x1 - x0)) as f32
    };
    let (lo, hi) = if src[1].y < src[0].y {
        (src[1].y, src[0].y)
    } else {
        (src[0].y, src[1].y)
    };
    if y < lo {
        lo
    } else if y > hi {
        hi
    } else {
        y
    }
}

fn pin_unsorted_f64(v: f64, a: f64, b: f64) -> f64 {
    let (lo, hi) = if b < a { (b, a) } else { (a, b) };
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

// ---- quads ----

/// `EdgeClipper::clip_quad`: chopped monotonic in y, then in x, each piece clipped.
fn clip_quad(p: &[Point; 3], clip: &Clip, out: &mut dyn FnMut(Piece)) {
    let Some((_, top, _, bottom)) = bounds(p) else {
        return;
    };
    if top >= clip.bottom || bottom <= clip.top {
        return;
    }
    let mut mono_y = [Point::zero(); 5];
    let ny = chop_quad_at_y_extrema(p, &mut mono_y);
    for y in 0..=ny {
        let yp = [mono_y[y * 2], mono_y[y * 2 + 1], mono_y[y * 2 + 2]];
        let mut mono_x = [Point::zero(); 5];
        let nx = chop_quad_at_x_extrema(&yp, &mut mono_x);
        for x in 0..=nx {
            clip_mono_quad(
                &[mono_x[x * 2], mono_x[x * 2 + 1], mono_x[x * 2 + 2]],
                clip,
                out,
            );
        }
    }
}

/// `clip_mono_quad`: `src` is monotonic in x and y.
fn clip_mono_quad(src: &[Point; 3], clip: &Clip, out: &mut dyn FnMut(Piece)) {
    let mut pts = [Point::zero(); 3];
    let mut reverse = sort_increasing_y(src, &mut pts);
    if pts[2].y <= clip.top || pts[0].y >= clip.bottom {
        return;
    }
    chop_quad_in_y(clip, &mut pts);
    if pts[0].x > pts[2].x {
        pts.swap(0, 2);
        reverse = !reverse;
    }
    if pts[2].x <= clip.left {
        hit!(CurveSide);
        vline(clip.left, pts[0].y, pts[2].y, reverse, out);
        return;
    }
    if pts[0].x >= clip.right {
        hit!(CurveSide);
        vline(clip.right, pts[0].y, pts[2].y, reverse, out);
        return;
    }
    let mut tmp = [Point::zero(); 5];
    if pts[0].x < clip.left {
        match chop_mono_quad_at(pts[0].x, pts[1].x, pts[2].x, clip.left) {
            Some(t) => {
                hit!(QuadChopX);
                chop_quad_at(&pts, t, &mut tmp);
                vline(clip.left, tmp[0].y, tmp[2].y, reverse, out);
                // Clamped: the chop's numerics are inexact.
                tmp[2].x = clip.left;
                tmp[3].x = tmp[3].x.max(clip.left);
                pts[0] = tmp[2];
                pts[1] = tmp[3];
            }
            None => {
                hit!(QuadNoRoot);
                vline(clip.left, pts[0].y, pts[2].y, reverse, out);
                return;
            }
        }
    }
    if pts[2].x > clip.right {
        match chop_mono_quad_at(pts[0].x, pts[1].x, pts[2].x, clip.right) {
            Some(t) => {
                hit!(QuadChopX);
                chop_quad_at(&pts, t, &mut tmp);
                tmp[1].x = tmp[1].x.min(clip.right);
                tmp[2].x = clip.right;
                quad(&[tmp[0], tmp[1], tmp[2]], reverse, out);
                vline(clip.right, tmp[2].y, tmp[4].y, reverse, out);
            }
            None => {
                hit!(QuadNoRoot);
                pts[1].x = pts[1].x.min(clip.right);
                pts[2].x = pts[2].x.min(clip.right);
                quad(&pts, reverse, out);
            }
        }
    } else {
        quad(&pts, reverse, out);
    }
}

#[inline(never)]
fn quad(p: &[Point; 3], reverse: bool, out: &mut dyn FnMut(Piece)) {
    out(Piece::Quad(if reverse { [p[2], p[1], p[0]] } else { *p }));
}

#[inline(never)]
fn vline(x: f32, y0: f32, y1: f32, reverse: bool, out: &mut dyn FnMut(Piece)) {
    let (y0, y1) = if reverse { (y1, y0) } else { (y0, y1) };
    out(Piece::Line(Point::from_xy(x, y0), Point::from_xy(x, y1)));
}

/// `chop_quad_in_y`: `pts` (increasing in y) chopped, or clamped, to the rect's rows.
fn chop_quad_in_y(clip: &Clip, pts: &mut [Point; 3]) {
    let mut tmp = [Point::zero(); 5];
    if pts[0].y < clip.top {
        if let Some(t) = chop_mono_quad_at(pts[0].y, pts[1].y, pts[2].y, clip.top) {
            hit!(QuadChopY);
            // The second quad.
            chop_quad_at(pts, t, &mut tmp);
            tmp[2].y = clip.top;
            tmp[3].y = tmp[3].y.max(clip.top);
            pts[0] = tmp[2];
            pts[1] = tmp[3];
        } else {
            hit!(QuadNoRoot);
            for p in pts.iter_mut() {
                if p.y < clip.top {
                    p.y = clip.top;
                }
            }
        }
    }
    if pts[2].y > clip.bottom {
        if let Some(t) = chop_mono_quad_at(pts[0].y, pts[1].y, pts[2].y, clip.bottom) {
            hit!(QuadChopY);
            chop_quad_at(pts, t, &mut tmp);
            tmp[1].y = tmp[1].y.min(clip.bottom);
            tmp[2].y = clip.bottom;
            pts[1] = tmp[1];
            pts[2] = tmp[2];
        } else {
            hit!(QuadNoRoot);
            for p in pts.iter_mut() {
                if p.y > clip.bottom {
                    p.y = clip.bottom;
                }
            }
        }
    }
}

/// `chop_mono_quad_at`: the `t` where the monotonic quad `c0, c1, c2` reaches `target`.
#[inline(never)]
fn chop_mono_quad_at(c0: f32, c1: f32, c2: f32, target: f32) -> Option<f32> {
    let a = c0 - c1 - c1 + c2;
    let b = 2.0 * (c1 - c0);
    let c = c0 - target;
    let mut roots = [0f32; 3];
    (find_unit_quad_roots(a, b, c, &mut roots) != 0).then_some(roots[0])
}

/// `chop_quad_at`.
fn chop_quad_at(src: &[Point; 3], t: f32, dst: &mut [Point; 5]) {
    let p01 = interp(src[0], src[1], t);
    let p12 = interp(src[1], src[2], t);
    *dst = [src[0], p01, interp(p01, p12, t), p12, src[2]];
}

/// `chop_quad_at_x_extrema`: 0 or 1 chop; the quads are `dst[2i..2i + 3]`.
fn chop_quad_at_x_extrema(src: &[Point; 3], dst: &mut [Point; 5]) -> usize {
    let a = src[0].x;
    let mut b = src[1].x;
    let c = src[2].x;
    // `is_not_monotonic`.
    let ab = a - b;
    let bc = if ab < 0.0 { -(b - c) } else { b - c };
    if ab == 0.0 || bc < 0.0 {
        if let Some(t) = valid_unit_divide(a - b, a - b - b + c) {
            chop_quad_at(src, t, dst);
            // Flatten the double extremum.
            dst[1].x = dst[2].x;
            dst[3].x = dst[2].x;
            return 1;
        }
        // No unit divide (probably underflow): force it monotonic.
        b = if (a - b).abs() < (b - c).abs() { a } else { c };
    }
    dst[0] = Point::from_xy(a, src[0].y);
    dst[1] = Point::from_xy(b, src[1].y);
    dst[2] = Point::from_xy(c, src[2].y);
    0
}

// ---- cubics ----

/// `EdgeClipper::clip_cubic`: chopped monotonic in y, then in x, each piece clipped. A cubic
/// reaching past 2^22 pixels is clipped as the line between its ends.
fn clip_cubic(p: &[Point; 4], clip: &Clip, out: &mut dyn FnMut(Piece)) {
    let Some((l, t, r, b)) = bounds(p) else {
        return;
    };
    if !(b > clip.top && t < clip.bottom) {
        return;
    }
    // `too_big_for_reliable_float_math`.
    let limit = (1 << 22) as f32;
    if l < -limit || t < -limit || r > limit || b > limit {
        hit!(TooBig);
        clip_line(p[0], p[3], clip, out);
        return;
    }
    let mut mono_y = [Point::zero(); 10];
    let ny = chop_cubic_at_y_extrema(p, &mut mono_y);
    for y in 0..=ny {
        let yp = [
            mono_y[y * 3],
            mono_y[y * 3 + 1],
            mono_y[y * 3 + 2],
            mono_y[y * 3 + 3],
        ];
        let mut mono_x = [Point::zero(); 10];
        let nx = chop_cubic_at_x_extrema(&yp, &mut mono_x);
        for x in 0..=nx {
            let xp = [
                mono_x[x * 3],
                mono_x[x * 3 + 1],
                mono_x[x * 3 + 2],
                mono_x[x * 3 + 3],
            ];
            clip_mono_cubic(&xp, clip, out);
        }
    }
}

/// `clip_mono_cubic`: `src` is monotonic in x and y.
fn clip_mono_cubic(src: &[Point; 4], clip: &Clip, out: &mut dyn FnMut(Piece)) {
    let mut pts = [Point::zero(); 4];
    let mut reverse = sort_increasing_y(src, &mut pts);
    if pts[3].y <= clip.top || pts[0].y >= clip.bottom {
        return;
    }
    chop_cubic_in_y(clip, &mut pts);
    if pts[0].x > pts[3].x {
        pts.swap(0, 3);
        pts.swap(1, 2);
        reverse = !reverse;
    }
    if pts[3].x <= clip.left {
        hit!(CurveSide);
        vline(clip.left, pts[0].y, pts[3].y, reverse, out);
        return;
    }
    if pts[0].x >= clip.right {
        hit!(CurveSide);
        vline(clip.right, pts[0].y, pts[3].y, reverse, out);
        return;
    }
    if pts[0].x < clip.left {
        hit!(CubicChopX);
        let mut tmp = [Point::zero(); 7];
        chop_mono_cubic_at(&pts, clip.left, true, &mut tmp);
        vline(clip.left, tmp[0].y, tmp[3].y, reverse, out);
        // Forced right of the side: the chop's numerics are inexact.
        tmp[3].x = clip.left;
        tmp[4].x = tmp[4].x.max(clip.left);
        pts[0] = tmp[3];
        pts[1] = tmp[4];
        pts[2] = tmp[5];
    }
    if pts[3].x > clip.right {
        hit!(CubicChopX);
        let mut tmp = [Point::zero(); 7];
        chop_mono_cubic_at(&pts, clip.right, true, &mut tmp);
        tmp[3].x = clip.right;
        tmp[2].x = tmp[2].x.min(clip.right);
        cubic(&[tmp[0], tmp[1], tmp[2], tmp[3]], reverse, out);
        vline(clip.right, tmp[3].y, tmp[6].y, reverse, out);
    } else {
        cubic(&pts, reverse, out);
    }
}

#[inline(never)]
fn cubic(p: &[Point; 4], reverse: bool, out: &mut dyn FnMut(Piece)) {
    out(Piece::Cubic(if reverse {
        [p[3], p[2], p[1], p[0]]
    } else {
        *p
    }))
}

/// `chop_cubic_in_y`: `pts` (increasing in y) chopped to the rect's rows, the ends forced onto
/// them.
fn chop_cubic_in_y(clip: &Clip, pts: &mut [Point; 4]) {
    if pts[0].y < clip.top {
        hit!(CubicChopY);
        let mut tmp = [Point::zero(); 7];
        chop_mono_cubic_at(pts, clip.top, false, &mut tmp);
        // A poor chop leaves the lower cubic partly above: chop that again.
        if tmp[3].y < clip.top && tmp[4].y < clip.top && tmp[5].y < clip.top {
            hit!(CubicRechop);
            let again = [tmp[3], tmp[4], tmp[5], tmp[6]];
            chop_mono_cubic_at(&again, clip.top, false, &mut tmp);
        }
        tmp[3].y = clip.top;
        tmp[4].y = tmp[4].y.max(clip.top);
        pts[0] = tmp[3];
        pts[1] = tmp[4];
        pts[2] = tmp[5];
    }
    if pts[3].y > clip.bottom {
        hit!(CubicChopY);
        let mut tmp = [Point::zero(); 7];
        chop_mono_cubic_at(pts, clip.bottom, false, &mut tmp);
        tmp[3].y = clip.bottom;
        tmp[2].y = tmp[2].y.min(clip.bottom);
        pts[1] = tmp[1];
        pts[2] = tmp[2];
        pts[3] = tmp[3];
    }
}

/// `chop_mono_cubic_at_x` (`vertical`) or `_y`: chopped where it meets the line at `v`, found
/// in f64, or failing that at the `t` [`mono_cubic_closest_t`] finds.
#[inline(never)]
fn chop_mono_cubic_at(src: &[Point; 4], v: f32, vertical: bool, dst: &mut [Point; 7]) {
    if dchop_at_intercept(src, v, vertical, dst) {
        return;
    }
    hit!(ClosestT);
    let c = |p: &Point| if vertical { p.x } else { p.y };
    chop_cubic_at2(src, mono_cubic_closest_t(src.each_ref().map(c), v), dst);
}

/// `mono_cubic_closest_t`: a halving search for the `t` where the monotonic cubic with
/// coordinates `src` comes within a quarter of `x`.
fn mono_cubic_closest_t(src: [f32; 4], mut x: f32) -> f32 {
    let mut t = 0.5f32;
    let mut best_t = t;
    let mut step = 0.25f32;
    let d = src[0];
    let a = src[3] + 3.0 * (src[1] - src[2]) - d;
    let b = 3.0 * (src[2] - src[1] - src[1] + d);
    let c = 3.0 * (src[1] - d);
    x -= d;
    let mut closest = f32::MAX;
    loop {
        let loc = ((a * t + b) * t + c) * t;
        let dist = (loc - x).abs();
        if closest > dist {
            closest = dist;
            best_t = t;
        }
        let last_t = t;
        t += if loc < x { step } else { -step };
        step *= 0.5;
        if !(closest > 0.25 && last_t != t) {
            break;
        }
    }
    best_t
}

/// `chop_cubic_at_x_extrema`: 0 to 2 chops; the cubics are `dst[3i..3i + 4]`.
fn chop_cubic_at_x_extrema(src: &[Point; 4], dst: &mut [Point; 10]) -> usize {
    let mut roots = [0f32; 3];
    let n = find_cubic_extrema(src[0].x, src[1].x, src[2].x, src[3].x, &mut roots);
    chop_cubic_at(src, &roots[..n], dst);
    if n > 0 {
        dst[2].x = dst[3].x;
        dst[4].x = dst[3].x;
        if n == 2 {
            dst[5].x = dst[6].x;
            dst[7].x = dst[6].x;
        }
    }
    n
}

/// `sort_increasing_y`: `src` (monotonic in y) into `dst` with y increasing; `true` when that
/// reversed it.
fn sort_increasing_y<const N: usize>(src: &[Point; N], dst: &mut [Point; N]) -> bool {
    if src[0].y > src[N - 1].y {
        for (d, s) in dst.iter_mut().zip(src.iter().rev()) {
            *d = *s;
        }
        true
    } else {
        *dst = *src;
        false
    }
}

/// `Rect::from_points` of finite points, as `(left, top, right, bottom)`: `None` when a side is
/// not finite or the width or height overflows.
fn bounds(p: &[Point]) -> Option<(f32, f32, f32, f32)> {
    let (mut l, mut t, mut r, mut b) = (p[0].x, p[0].y, p[0].x, p[0].y);
    for q in &p[1..] {
        l = l.min(q.x);
        t = t.min(q.y);
        r = r.max(q.x);
        b = b.max(q.y);
    }
    let ok = [l, t, r, b, r - l, b - t].iter().all(|v| v.is_finite());
    ok.then_some((l, t, r, b))
}

// ---- the cubic's intercept in f64 (`path64`, from Skia's path ops) ----

/// `cubic_dchop_at_intercept`: `src` chopped at its first root on the vertical (`vertical`) or
/// horizontal line at `v`, found in f64: `false` when there is none.
fn dchop_at_intercept(src: &[Point; 4], v: f32, vertical: bool, dst: &mut [Point; 7]) -> bool {
    let c = Cubic64(src.map(|p| [f64::from(p.x), f64::from(p.y)]));
    let mut roots = [0.0; 3];
    let n = c.intersect(f64::from(v), usize::from(!vertical), &mut roots);
    if n == 0 {
        return false;
    }
    let pair = c.chop_at(roots[0]);
    for (d, p) in dst.iter_mut().zip(pair) {
        *d = Point::from_xy(p[0] as f32, p[1] as f32);
    }
    true
}

/// A cubic in f64: its points as `[x, y]`.
struct Cubic64([[f64; 2]; 4]);

/// `f64::EPSILON` and the f32 epsilons path ops compare with.
const EPS: f64 = f64::EPSILON;
const FLT_EPSILON_HALF: f64 = (f32::EPSILON / 2.0) as f64;
const FLT_EPSILON_CUBED: f64 = (f32::EPSILON * f32::EPSILON * f32::EPSILON) as f64;
const FLT_EPSILON_INVERSE: f64 = 1.0 / f32::EPSILON as f64;

fn approximately_zero(v: f64) -> bool {
    v.abs() < EPS
}

fn approximately_zero_or_more(v: f64) -> bool {
    v > -EPS
}

fn approximately_one_or_less(v: f64) -> bool {
    v < 1.0 + EPS
}

fn approximately_equal(a: f64, b: f64) -> bool {
    approximately_zero(a - b)
}

/// `approximately_equal_half`: one-sided, as tiny-skia has it.
fn approximately_equal_half(a: f64, b: f64) -> bool {
    a - b < FLT_EPSILON_HALF
}

fn approximately_zero_when_compared_to(v: f64, other: f64) -> bool {
    v == 0.0 || v.abs() < (other * f64::from(f32::EPSILON)).abs()
}

/// `(a <= v <= b) || (a >= v >= b)`.
fn between(v: f64, a: f64, b: f64) -> bool {
    (a - v) * (b - v) <= 0.0
}

/// `Scalar64::almost_dequal_ulps`.
fn almost_dequal_ulps(a: f64, b: f64) -> bool {
    let max = f64::from(f32::MAX);
    if a.abs() < max && b.abs() < max {
        almost_dequal_ulps_f32(a as f32, b as f32)
    } else {
        (a - b).abs() / a.abs().max(b.abs()) < f64::from(f32::EPSILON * 16.0)
    }
}

/// tiny-skia-path's `almost_dequal_ulps` for f32: within 16 units in the last place. Its adds
/// wrap, as in a release build of it.
fn almost_dequal_ulps_f32(a: f32, b: f32) -> bool {
    let bits = |v: f32| {
        let x = v.to_bits() as i32;
        if x < 0 { -(x & 0x7FFF_FFFF) } else { x }
    };
    let (a, b) = (bits(a), bits(b));
    a < b.wrapping_add(16) && b < a.wrapping_add(16)
}

/// `quad64::push_valid_ts`: the real roots in `s[..n]` near 0..1, clamped to it, without
/// near-duplicates, into `t`.
fn push_valid_ts(s: &[f64], n: usize, t: &mut [f64]) -> usize {
    let mut found = 0;
    'outer: for &v in &s[..n] {
        if approximately_zero_or_more(v) && approximately_one_or_less(v) {
            let v = 1.0f64.min(v).max(0.0);
            for &u in &t[..found] {
                if approximately_equal(u, v) {
                    continue 'outer;
                }
            }
            t[found] = v;
            found += 1;
        }
    }
    found
}

/// `quad64::roots_valid_t`.
fn quad_roots_valid_t(a: f64, b: f64, c: f64, t: &mut [f64]) -> usize {
    let mut s = [0.0; 3];
    let n = quad_roots_real(a, b, c, &mut s);
    push_valid_ts(&s, n, t)
}

/// `quad64::roots_real`: the real roots of `a t^2 + b t + c`, any `t`.
fn quad_roots_real(a: f64, b: f64, c: f64, s: &mut [f64; 3]) -> usize {
    let handle_zero = |s: &mut [f64; 3]| {
        if approximately_zero(b) {
            s[0] = 0.0;
            usize::from(c == 0.0)
        } else {
            s[0] = -c / b;
            1
        }
    };
    if a == 0.0 {
        return handle_zero(s);
    }
    let p = b / (2.0 * a);
    let q = c / a;
    if approximately_zero(a) && (p.abs() > FLT_EPSILON_INVERSE || q.abs() > FLT_EPSILON_INVERSE) {
        return handle_zero(s);
    }
    let p2 = p * p;
    if !almost_dequal_ulps(p2, q) && p2 < q {
        return 0;
    }
    let mut sqrt_d = 0.0;
    if p2 > q {
        sqrt_d = (p2 - q).sqrt();
    }
    s[0] = sqrt_d - p;
    s[1] = -sqrt_d - p;
    1 + usize::from(!almost_dequal_ulps(s[0], s[1]))
}

/// `cubic64::coefficients` of one axis: `A t^3 + B t^2 + C t + D`.
fn coefficients(v: [f64; 4]) -> (f64, f64, f64, f64) {
    let mut a = v[3];
    let mut b = v[2] * 3.0;
    let mut c = v[1] * 3.0;
    let d = v[0];
    a -= d - c + b;
    b += 3.0 * d - 2.0 * c;
    c -= 3.0 * d;
    (a, b, c, d)
}

/// `cubic64::roots_valid_t`.
fn cubic_roots_valid_t(a: f64, b: f64, c: f64, d: f64, t: &mut [f64; 3]) -> usize {
    let mut s = [0.0; 3];
    let n = cubic_roots_real(a, b, c, d, &mut s);
    let mut found = push_valid_ts(&s, n, t);
    'outer: for &v in &s[..n] {
        let snap = if !approximately_one_or_less(v) && between(v, 1.0, 1.00005) {
            1.0
        } else if !approximately_zero_or_more(v) && between(v, -0.00005, 0.0) {
            0.0
        } else {
            continue;
        };
        for &u in &t[..found] {
            if approximately_equal(u, snap) {
                continue 'outer;
            }
        }
        // tiny-skia indexes past its three roots here (a panic); never reached.
        if let Some(slot) = t.get_mut(found) {
            *slot = snap;
            found += 1;
        }
    }
    found
}

/// `cubic64::roots_real`: the real roots of `a t^3 + b t^2 + c t + d`, any `t`.
fn cubic_roots_real(a: f64, b: f64, c: f64, d: f64, s: &mut [f64; 3]) -> usize {
    if approximately_zero(a)
        && approximately_zero_when_compared_to(a, b)
        && approximately_zero_when_compared_to(a, c)
        && approximately_zero_when_compared_to(a, d)
    {
        // Just a quadratic.
        return quad_roots_real(b, c, d, s);
    }
    if approximately_zero_when_compared_to(d, a)
        && approximately_zero_when_compared_to(d, b)
        && approximately_zero_when_compared_to(d, c)
    {
        // 0 is a root.
        let mut n = quad_roots_real(a, b, c, s);
        if s[..n].iter().any(|&v| approximately_zero(v)) {
            return n;
        }
        s[n] = 0.0;
        n += 1;
        return n;
    }
    if approximately_zero(a + b + c + d) {
        // 1 is a root.
        let mut n = quad_roots_real(a, a + b, -d, s);
        if s[..n].iter().any(|&v| almost_dequal_ulps(v, 1.0)) {
            return n;
        }
        s[n] = 1.0;
        n += 1;
        return n;
    }
    let inv_a = 1.0 / a;
    let (a, b, c) = (b * inv_a, c * inv_a, d * inv_a);
    let a2 = a * a;
    let q = (a2 - b * 3.0) / 9.0;
    let r = (2.0 * a2 * a - 9.0 * a * b + 27.0 * c) / 54.0;
    let r2 = r * r;
    let q3 = q * q * q;
    let r2_minus_q3 = r2 - q3;
    let adiv3 = a / 3.0;
    let mut k = 0;
    if r2_minus_q3 < 0.0 {
        // Three real roots. The ratio can land a hair outside -1..1.
        let theta = 1.0f64.min(r / q3.sqrt()).max(-1.0).acos();
        let neg2_root_q = -2.0 * q.sqrt();
        let pi = std::f64::consts::PI;
        let mut rr = neg2_root_q * (theta / 3.0).cos() - adiv3;
        s[k] = rr;
        k += 1;
        rr = neg2_root_q * ((theta + 2.0 * pi) / 3.0).cos() - adiv3;
        if !almost_dequal_ulps(s[0], rr) {
            s[k] = rr;
            k += 1;
        }
        rr = neg2_root_q * ((theta - 2.0 * pi) / 3.0).cos() - adiv3;
        if !almost_dequal_ulps(s[0], rr) && (k == 1 || !almost_dequal_ulps(s[1], rr)) {
            s[k] = rr;
            k += 1;
        }
    } else {
        // One real root.
        let sqrt_r2_minus_q3 = r2_minus_q3.sqrt();
        let mut a = cube_root(r.abs() + sqrt_r2_minus_q3);
        if r > 0.0 {
            a = -a;
        }
        if a != 0.0 {
            a += q / a;
        }
        let mut r2 = a - adiv3;
        s[k] = r2;
        k += 1;
        if almost_dequal_ulps(r2, q3) {
            r2 = -a / 2.0 - adiv3;
            if !almost_dequal_ulps(s[0], r2) {
                s[k] = r2;
                k += 1;
            }
        }
    }
    k
}

/// path ops' `cube_root`: Kahan's bit estimate, then three Halley steps.
fn cube_root(x: f64) -> f64 {
    if x.abs() < FLT_EPSILON_CUBED {
        return 0.0;
    }
    let d = x.abs();
    let hi = (d.to_bits() >> 32) as u32;
    let mut a = f64::from_bits(u64::from(hi / 3 + 715_094_163) << 32);
    for _ in 0..3 {
        let a3 = a * a * a;
        a = a * (a3 + d + d) / (a3 + a3 + d);
    }
    if x < 0.0 { -a } else { a }
}

/// `cubic64::find_extrema` of one axis: the `t` where it turns, into `t`.
fn find_extrema(v: [f64; 4], t: &mut [f64]) -> usize {
    let (a, b, c, d) = (v[0], v[1], v[2], v[3]);
    let a2 = d - a + 3.0 * (b - c);
    let b2 = 2.0 * (a - b - b + c);
    let c2 = b - a;
    quad_roots_valid_t(a2, b2, c2, t)
}

impl Cubic64 {
    /// One axis's coordinates (`0` x, `1` y).
    fn axis(&self, k: usize) -> [f64; 4] {
        self.0.map(|p| p[k])
    }

    /// `horizontal_intersect` (`axis` 1) or `vertical_intersect` (`axis` 0): the `t` where the
    /// cubic meets the line at `v`, the first in `roots[0]`.
    fn intersect(&self, v: f64, axis: usize, roots: &mut [f64; 3]) -> usize {
        let (a, b, c, mut d) = coefficients(self.axis(axis));
        d -= v;
        let mut n = cubic_roots_valid_t(a, b, c, d, roots);
        for i in 0..n {
            let p = self.point_at_t(roots[i]);
            if !approximately_equal(p[axis], v) {
                hit!(SearchRoots);
                let mut ets = [0.0; 6];
                let extrema = find_extrema(self.axis(axis), &mut ets);
                n = self.search_roots(extrema, v, axis, &mut ets, roots);
                break;
            }
        }
        n
    }

    #[inline(never)]
    fn point_at_t(&self, t: f64) -> [f64; 2] {
        let p = &self.0;
        if t == 0.0 {
            return p[0];
        }
        if t == 1.0 {
            return p[3];
        }
        let one_t = 1.0 - t;
        let one_t2 = one_t * one_t;
        let a = one_t2 * one_t;
        let b = 3.0 * one_t2 * t;
        let t2 = t * t;
        let c = 3.0 * one_t * t2;
        let d = t2 * t;
        std::array::from_fn(|k| a * p[0][k] + b * p[1][k] + c * p[2][k] + d * p[3][k])
    }

    /// `search_roots`: a binary search for the intercept between each pair of the extrema,
    /// inflections, 0 and 1 (sorted, the last left out as tiny-skia leaves it).
    fn search_roots(
        &self,
        mut extrema: usize,
        v: f64,
        axis: usize,
        ets: &mut [f64; 6],
        roots: &mut [f64; 3],
    ) -> usize {
        extrema += self.find_inflections(&mut ets[extrema..]);
        ets[extrema] = 0.0;
        extrema += 1;
        ets[extrema] = 1.0;
        // A stable sort (`sort_by` on `<` and `>`) of the first `extrema`.
        let s = &mut ets[..extrema];
        for i in 1..s.len() {
            let mut j = i;
            while j > 0 && s[j - 1] > s[j] {
                s.swap(j - 1, j);
                j -= 1;
            }
        }
        let mut found = 0;
        let mut i = 0;
        while i < extrema {
            let min = ets[i];
            i += 1;
            let max = ets[i];
            if min == max {
                continue;
            }
            let t = self.binary_search(min, max, v, axis);
            if t >= 0.0 {
                if found >= 3 {
                    return 0;
                }
                roots[found] = t;
                found += 1;
            }
        }
        found
    }

    fn find_inflections(&self, t: &mut [f64]) -> usize {
        let p = &self.0;
        let ax = p[1][0] - p[0][0];
        let ay = p[1][1] - p[0][1];
        let bx = p[2][0] - 2.0 * p[1][0] + p[0][0];
        let by = p[2][1] - 2.0 * p[1][1] + p[0][1];
        let cx = p[3][0] + 3.0 * (p[1][0] - p[2][0]) - p[0][0];
        let cy = p[3][1] + 3.0 * (p[1][1] - p[2][1]) - p[0][1];
        quad_roots_valid_t(bx * cy - by * cx, ax * cy - ay * cx, ax * by - ay * bx, t)
    }

    /// `binary_search`: the `t` in `min..max` where the axis reaches `v`, or -1.
    fn binary_search(&self, min: f64, max: f64, v: f64, axis: usize) -> f64 {
        let mut t = (min + max) / 2.0;
        let mut step = (t - min) / 2.0;
        let mut at = self.point_at_t(t);
        let mut pos = at[axis];
        let mut dist = pos - v;
        let same = |a: [f64; 2], b: [f64; 2]| {
            approximately_equal_half(a[0], b[0]) && approximately_equal_half(a[1], b[1])
        };
        loop {
            let prior_t = min.max(t - step);
            let less = self.point_at_t(prior_t);
            if same(less, at) {
                return -1.0;
            }
            let less_dist = less[axis] - v;
            let last_step = step;
            step /= 2.0;
            let ok = if dist > 0.0 {
                dist > less_dist
            } else {
                dist < less_dist
            };
            if ok {
                t = prior_t;
            } else {
                let next_t = t + last_step;
                if next_t > max {
                    return -1.0;
                }
                let more = self.point_at_t(next_t);
                if same(more, at) {
                    return -1.0;
                }
                let more_dist = more[axis] - v;
                let ok = if dist > 0.0 {
                    dist <= more_dist
                } else {
                    dist >= more_dist
                };
                if ok {
                    continue;
                }
                t = next_t;
            }
            at = self.point_at_t(t);
            pos = at[axis];
            dist = pos - v;
            if approximately_equal(pos, v) {
                break;
            }
        }
        t
    }

    /// `chop_at`: the two halves at `t`, sharing the middle point.
    fn chop_at(&self, t: f64) -> [[f64; 2]; 7] {
        let p = &self.0;
        let mut dst = [[0.0; 2]; 7];
        for k in 0..2 {
            let [a, b, c, d] = [p[0][k], p[1][k], p[2][k], p[3][k]];
            let v = if t == 0.5 {
                [
                    a,
                    (a + b) / 2.0,
                    (a + 2.0 * b + c) / 4.0,
                    (a + 3.0 * (b + c) + d) / 8.0,
                    (b + 2.0 * c + d) / 4.0,
                    (c + d) / 2.0,
                    d,
                ]
            } else {
                let lerp = |u: f64, w: f64| u + (w - u) * t;
                let ab = lerp(a, b);
                let bc = lerp(b, c);
                let cd = lerp(c, d);
                let abc = lerp(ab, bc);
                let bcd = lerp(bc, cd);
                [a, ab, abc, lerp(abc, bcd), bcd, cd, d]
            };
            for (o, v) in dst.iter_mut().zip(v) {
                o[k] = v;
            }
        }
        dst
    }
}
