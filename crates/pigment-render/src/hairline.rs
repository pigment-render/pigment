//! Pigment's own anti-aliased hairlines: tiny-skia 0.12's `scan::hairline_aa::stroke_path`
//! (with the parts of `scan/hairline.rs` it runs, `line_clipper::intersect` and the
//! `RasterPipelineBlitter` calls it makes), copied so a stroke of at most a pixel draws the same
//! bytes. `crate::draw::stroke` routes every hairline here, with Pigment's own paints.
//!
//! The steps are tiny-skia's (Skia's `SkScan_Antihair`): each segment, its ends moved out half a
//! pixel for a round or square cap, is flattened (quads into `2^level` lines, cubics into up to
//! 512, each chopped at its curvature maxima unless its controls lie between its ends), each
//! line clipped to the 32767-pixel fixed-point range and to the tile (outset by a pixel), split
//! while longer than 511 pixels, and walked in 26.6 fixed point along its major axis. Each step
//! covers the two pixels across the line by the fraction of the line's centre in them, and the
//! end steps by the fraction of the pixel the line covers along it. A line near the tile's edge
//! draws through a clip (`RectClipBlitter`).
//!
//! The pixels are blended as `RasterPipelineBlitter` blends them: a run (`blit_anti_h`) at
//! `scale_1_float` coverage, a column or a pair (`blit_v`, `blit_anti_h2`, `blit_anti_v2`) as a
//! mask (`scale_u8`), with the same lowp or highp arithmetic per paint (`crate::raster::blend`,
//! `crate::gradient::Gradient::blend` and `blend_mask`). Overlapping blits compound in order, as
//! they do in tiny-skia. Fixed-point arithmetic wraps where tiny-skia's release build does, so
//! nothing here panics in a debug build either.
//!
//! Adapted from tiny-skia 0.12.0 (`scan/hairline_aa.rs`, `scan/hairline.rs`, `line_clipper.rs`,
//! `fixed_point.rs`, `path_geometry.rs`, `pipeline/blitter.rs`) and tiny-skia-path 0.12.0
//! (`path_geometry.rs`, `f32x2_t.rs`, `floating_point.rs`), <https://github.com/linebender/tiny-skia>,
//! under this notice:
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
use geom::{IntRect, Point, Rect};

use crate::cmd::LineCap;
use crate::gradient::Gradient;
use crate::raster::{blend, chop_cubic_at2, valid_unit_divide};
use crate::stroke::{Verb, bounded, find_cubic_max_curvature, finite, verbs_of, with_length};

/// What a hairline paints with (a `crate::raster::Paint` other than its simple radial).
pub(crate) enum Shade<'a> {
    /// The premultiplied colour, 0..255, and whether it is opaque (tiny-skia then draws with
    /// source instead of source-over).
    Solid([u16; 4], bool),
    Gradient(&'a Gradient),
}

impl Shade<'_> {
    pub(crate) fn solid(c: geom::Color) -> Self {
        Shade::Solid(c.premultiply().to_color_u8().map(u16::from), c.is_opaque())
    }
}

/// Draw `path` (device space, moved so the tile's top left is its origin) as an anti-aliased
/// hairline with `cap` onto the tile `(x, y, width, height)` of `px`, a pixmap `stride` pixels
/// wide: tiny-skia's `stroke_hairline` with a `RasterPipelineBlitter` of `shade` on the
/// sub-pixmap of that tile.
pub(crate) fn stroke(
    px: &mut [[u8; 4]],
    stride: u32,
    tile: (u32, u32, u32, u32),
    path: &geom::Path,
    cap: LineCap,
    shade: &Shade,
) {
    let (tx, ty, tw, th) = tile;
    // A strip's pixmap (`crate::raster::Uncut`, untiled): the path is moved down into the rows
    // of the taller box the pixmap stands for and clipped and drawn there, as in the whole
    // frame, and only the pixmap's rows are written.
    let uncut = ((tx, ty) == (0, 0))
        .then(|| crate::raster::Uncut::get(th))
        .flatten();
    let (shift, box_h) = uncut.unwrap_or((0, th));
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
    let Some(clip) = IntRect::from_xywh(0, 0, tw, box_h) else {
        return;
    };
    let mut b = Blit {
        px,
        stride: u64::from(stride),
        origin: u64::from(ty) * u64::from(stride) + u64::from(tx),
        shade,
        clip: None,
        shift,
        rows: if uncut.is_some() { th } else { u32::MAX },
    };
    let mut verbs = Vec::new();
    verbs_of(path, &mut verbs);
    stroke_path(path, &verbs, cap, clip, &mut b);
}

// ---- `scan/hairline.rs`: segments, caps and curves ----

/// `stroke_path_impl` with `anti_hair_line_rgn` as the line procedure.
fn stroke_path(path: &geom::Path, verbs: &[Verb], cap: LineCap, clip: IntRect, b: &mut Blit) {
    let butt = matches!(cap, LineCap::Butt);
    let cap_out = if butt { 1.0 } else { 2.0 };
    let Some(ib) = path
        .bounds()
        .outset(cap_out, cap_out)
        .and_then(|r| r.round_out())
    else {
        return;
    };
    if clip.intersect(&ib).is_none() {
        return;
    }
    // Per-segment culling: `inset` to skip the clip, `outset` to skip the segment.
    let mut culls = None;
    if !clip.contains(&ib) {
        let (Some(outset), Some(inset)) = (clip.make_outset(1, 1), clip.inset(1, 1)) else {
            return;
        };
        culls = Some((inset.to_rect(), outset.to_rect()));
    }
    // A strip's pixmap (`Blit::rows` set): a segment whose points (capped) lie wholly two rows
    // or more above or below its rows paints none of them (an anti-aliased hairline reaches a
    // pixel past its segment), so it is not drawn.
    let rows =
        (b.rows != u32::MAX).then(|| (b.shift as f32 - 2.0, (b.shift + b.rows) as f32 + 2.0));
    let off = |q: &[Point]| {
        rows.is_some_and(|(lo, hi)| q.iter().all(|p| p.y < lo) || q.iter().all(|p| p.y > hi))
    };
    let pts = path.points();
    let (mut i, mut prev_verb) = (0, Verb::Move);
    let (mut first_pt, mut last_pt) = (Point::zero(), Point::zero());
    for (k, &verb) in verbs.iter().enumerate() {
        let next_verb = verbs.get(k + 1).copied();
        let last_pt2;
        match verb {
            Verb::Move => {
                first_pt = pts[i];
                last_pt = first_pt;
                last_pt2 = first_pt;
                i += 1;
            }
            Verb::Line => {
                let mut points = [last_pt, pts[i]];
                if !butt {
                    extend_pts(cap, prev_verb, next_verb, &mut points);
                }
                if !off(&points) {
                    anti_hair_line_rgn(&points, Some(clip), b);
                }
                last_pt = pts[i];
                last_pt2 = points[0];
                i += 1;
            }
            Verb::Quad => {
                let mut points = [last_pt, pts[i], pts[i + 1]];
                if !butt {
                    extend_pts(cap, prev_verb, next_verb, &mut points);
                }
                if !off(&points) {
                    hair_quad(&points, clip, culls, quad_level(&points), b);
                }
                last_pt = pts[i + 1];
                last_pt2 = points[0];
                i += 2;
            }
            Verb::Cubic => {
                let mut points = [last_pt, pts[i], pts[i + 1], pts[i + 2]];
                if !butt {
                    extend_pts(cap, prev_verb, next_verb, &mut points);
                }
                if !off(&points) {
                    hair_cubic(&points, clip, culls, b);
                }
                last_pt = pts[i + 2];
                last_pt2 = points[0];
                i += 3;
            }
            Verb::Close => {
                let mut points = [last_pt, first_pt];
                if !butt && prev_verb == Verb::Move {
                    // A moveTo and close capped, as SVG expects of a degenerate segment.
                    extend_pts(cap, prev_verb, next_verb, &mut points);
                }
                if !off(&points) {
                    anti_hair_line_rgn(&points, Some(clip), b);
                }
                last_pt2 = points[0];
            }
        }
        if !butt {
            if prev_verb == Verb::Move && matches!(verb, Verb::Line | Verb::Quad | Verb::Cubic) {
                // The cap moved the contour's first point: close to it instead.
                first_pt = last_pt2;
            }
            prev_verb = verb;
        }
    }
}

/// `extend_pts`: a round or square cap as the segment's ends moved out along their tangents
/// (by half a pixel, or the round cap's area, `pi / 8`).
fn extend_pts(cap: LineCap, prev_verb: Verb, next_verb: Option<Verb>, points: &mut [Point]) {
    const FLOAT_PI: f32 = core::f32::consts::PI;
    let n = points.len();
    let cap_outset = if matches!(cap, LineCap::Square) {
        0.5
    } else {
        FLOAT_PI / 8.0
    };
    let unit = |t: Point| with_length(t.x, t.y, 1.0).unwrap_or(Point::zero());
    if prev_verb == Verb::Move {
        let first = points[0];
        let (mut offset, mut controls) = (0, n - 1);
        let mut tangent;
        loop {
            offset += 1;
            tangent = first - points[offset];
            if !tangent.is_zero() {
                break;
            }
            controls -= 1;
            if controls == 0 {
                break;
            }
        }
        if tangent.is_zero() {
            tangent = Point::from_xy(1.0, 0.0);
            controls = n - 1;
        } else {
            tangent = unit(tangent);
        }
        offset = 0;
        loop {
            points[offset].x += tangent.x * cap_outset;
            points[offset].y += tangent.y * cap_outset;
            offset += 1;
            controls += 1;
            if controls >= n {
                break;
            }
        }
    }
    if matches!(next_verb, Some(Verb::Move) | Some(Verb::Close) | None) {
        let last = points[n - 1];
        let (mut offset, mut controls) = (n - 1, n - 1);
        let mut tangent;
        loop {
            offset -= 1;
            tangent = last - points[offset];
            if !tangent.is_zero() {
                break;
            }
            controls -= 1;
            if controls == 0 {
                break;
            }
        }
        if tangent.is_zero() {
            tangent = Point::from_xy(-1.0, 0.0);
            controls = n - 1;
        } else {
            tangent = unit(tangent);
        }
        offset = n - 1;
        loop {
            points[offset].x += tangent.x * cap_outset;
            points[offset].y += tangent.y * cap_outset;
            offset = offset.wrapping_sub(1);
            controls += 1;
            if controls >= n {
                break;
            }
        }
    }
}

/// Whether a curve with control-point box `bounds` is skipped (`None`), or drawn with or
/// without the clip, from the per-segment culls (`hair_quad`'s and `hair_cubic`'s test).
fn cull(clip: IntRect, culls: Option<(Rect, Rect)>, pts: &[Point]) -> Option<Option<IntRect>> {
    let Some((inset, outset)) = culls else {
        return Some(Some(clip));
    };
    // `compute_nocheck_*_bounds`: f32x2 `min` and `max` (a NaN on the right is dropped).
    let (mut lo, mut hi) = (pts[0], pts[0]);
    for p in &pts[1..] {
        lo = Point::from_xy(pmin(lo.x, p.x), pmin(lo.y, p.y));
        hi = Point::from_xy(pmax(hi.x, p.x), pmax(hi.y, p.y));
    }
    let bounds = Rect::from_ltrb(lo.x, lo.y, hi.x, hi.y)?;
    let overlap = outset.left() < bounds.right()
        && bounds.left() < outset.right()
        && outset.top() < bounds.bottom()
        && bounds.top() < outset.bottom();
    if !overlap {
        return None;
    }
    let contained = bounds.right() <= inset.right()
        && bounds.left() >= inset.left()
        && bounds.bottom() <= inset.bottom()
        && bounds.top() >= inset.top();
    Some((!contained).then_some(clip))
}

fn pmax(a: f32, b: f32) -> f32 {
    if a < b { b } else { a }
}

fn pmin(a: f32, b: f32) -> f32 {
    if b < a { b } else { a }
}

/// `hair_quad` and `hair_quad2`: the quad as `2^level` lines, evaluated in f32x2 order.
fn hair_quad(p: &[Point; 3], clip: IntRect, culls: Option<(Rect, Rect)>, level: u8, b: &mut Blit) {
    let Some(clip) = cull(clip, culls, p) else {
        return;
    };
    // `QuadCoeff::from_points`.
    let c = p[0];
    let bb = (p[1] - c) + (p[1] - c);
    let a = (p[2] - (p[1] + p[1])) + c;
    let lines = 1usize << level;
    let mut tmp = [Point::zero(); (1 << MAX_QUAD_LEVEL) + 1];
    tmp[0] = p[0];
    let mut t = 0.0f32;
    let dt = 1.0 / lines as f32;
    for q in tmp.iter_mut().take(lines).skip(1) {
        t += dt;
        *q = Point::from_xy((a.x * t + bb.x) * t + c.x, (a.y * t + bb.y) * t + c.y);
    }
    tmp[lines] = p[2];
    anti_hair_line_rgn(&tmp[..=lines], clip, b);
}

const MAX_QUAD_LEVEL: u8 = 5;
const MAX_CUBIC_LEVEL: u8 = 9;

/// `compute_quad_level`: enough halvings to bring the control point within a pixel of the
/// chord.
fn quad_level(p: &[Point; 3]) -> u8 {
    let dx = ((p[0].x + p[2].x) * 0.5 - p[1].x).abs();
    let dy = ((p[0].y + p[2].y) * 0.5 - p[1].y).abs();
    let idx = saturate(dx.ceil()) as u32;
    let idy = saturate(dy.ceil()) as u32;
    let d = if idx > idy {
        idx + (idy >> 1)
    } else {
        idy + (idx >> 1)
    };
    let level = (33 - d.leading_zeros()) >> 1;
    level.min(u32::from(MAX_QUAD_LEVEL)) as u8
}

/// `i32::saturate_from`: NaN becomes the largest `i32` an `f32` holds.
fn saturate(x: f32) -> i32 {
    const MAX: f32 = 2_147_483_520.0;
    let x = if x < MAX { x } else { MAX };
    let x = if x > -MAX { x } else { -MAX };
    x as i32
}

/// `hair_cubic`: the cubic, chopped at its curvature maxima unless its controls lie between
/// its ends.
fn hair_cubic(p: &[Point; 4], clip: IntRect, culls: Option<(Rect, Rect)>, b: &mut Blit) {
    let Some(clip) = cull(clip, culls, p) else {
        return;
    };
    let lt_90 = |p0: Point, pivot: Point, p2: Point| (p0 - pivot).dot(p2 - pivot) >= 0.0;
    if lt_90(p[1], p[0], p[3])
        && lt_90(p[2], p[0], p[3])
        && lt_90(p[1], p[3], p[0])
        && lt_90(p[2], p[3], p[0])
    {
        hair_cubic2(p, clip, b);
        return;
    }
    // `chop_cubic_at_max_curvature`.
    let mut roots = [0.0; 3];
    let n = find_cubic_max_curvature(p, &mut roots);
    let mut t = [0.0f32; 3];
    let mut count = 0;
    for &r in &roots[..n] {
        if 0.0 < r && r < 1.0 {
            t[count] = bounded(r);
            count += 1;
        }
    }
    let mut tmp = [Point::zero(); 13];
    if count == 0 {
        tmp[..4].copy_from_slice(p);
    } else {
        // `chop_cubic_at`.
        let (mut src, mut tt, mut off) = (*p, t[0], 0);
        for k in 0..count {
            chop_cubic_at2(&src, tt, &mut tmp[off..]);
            if k == count - 1 {
                break;
            }
            off += 3;
            src = [tmp[off], tmp[off + 1], tmp[off + 2], tmp[off + 3]];
            match valid_unit_divide(t[k + 1] - t[k], 1.0 - t[k]) {
                Some(v) => tt = v,
                None => {
                    // A degenerate cubic of the last point.
                    tmp[off + 4] = src[3];
                    tmp[off + 5] = src[3];
                    tmp[off + 6] = src[3];
                    break;
                }
            }
        }
    }
    for k in 0..=count {
        let q = [tmp[k * 3], tmp[k * 3 + 1], tmp[k * 3 + 2], tmp[k * 3 + 3]];
        hair_cubic2(&q, clip, b);
    }
}

/// `hair_cubic2`: the cubic as `compute_cubic_segments` lines, evaluated in f32x2 order; none
/// when a point is not finite (`Point::is_finite`: its coordinates' product).
fn hair_cubic2(p: &[Point; 4], clip: Option<IntRect>, b: &mut Blit) {
    let lines = cubic_segments(p);
    if lines == 1 {
        anti_hair_line_rgn(&[p[0], p[3]], clip, b);
        return;
    }
    // `CubicCoeff::from_points`.
    let three = |v: Point| Point::from_xy(3.0 * v.x, 3.0 * v.y);
    let a = (p[3] + three(p[1] - p[2])) - p[0];
    let bb = three((p[2] - (p[1] + p[1])) + p[0]);
    let c = three(p[1] - p[0]);
    let d = p[0];
    let mut tmp = [Point::zero(); (1 << MAX_CUBIC_LEVEL) + 1];
    tmp[0] = p[0];
    let dt = 1.0 / lines as f32;
    let mut t = 0.0f32;
    for q in tmp.iter_mut().take(lines).skip(1) {
        t += dt;
        *q = Point::from_xy(
            ((a.x * t + bb.x) * t + c.x) * t + d.x,
            ((a.y * t + bb.y) * t + c.y) * t + d.y,
        );
    }
    if tmp[..lines].iter().all(|&q| finite(q)) {
        tmp[lines] = p[3];
        anti_hair_line_rgn(&tmp[..=lines], clip, b);
    }
}

/// `compute_cubic_segments`: a power of two, up to 512, from how far the controls lie from
/// the chord's thirds.
fn cubic_segments(p: &[Point; 4]) -> usize {
    let (third, two_thirds) = (1.0f32 / 3.0, 2.0f32 / 3.0);
    let at = |a: Point, b: Point| {
        Point::from_xy(
            third * a.x + two_thirds * b.x,
            third * a.y + two_thirds * b.y,
        )
    };
    let p13 = at(p[3], p[0]);
    let p23 = at(p[0], p[3]);
    let (d1, d2) = (p[1] - p13, p[2] - p23);
    let m = Point::from_xy(pmax(d1.x.abs(), d2.x.abs()), pmax(d1.y.abs(), d2.y.abs()));
    let diff = pmax(m.x, m.y);
    let mut tol = 1.0f32 / 8.0;
    for i in 0..MAX_CUBIC_LEVEL {
        if diff < tol {
            return 1 << i;
        }
        tol *= 4.0;
    }
    1 << MAX_CUBIC_LEVEL
}

// ---- `scan/hairline_aa.rs`: lines ----

/// `anti_hair_line_rgn`: each line of `points` clipped to the fixed-point range and to `clip`
/// (outset by a pixel), then drawn with a clip only where it crosses `clip`'s edge.
fn anti_hair_line_rgn(points: &[Point], clip: Option<IntRect>, b: &mut Blit) {
    const MAX: f32 = 32767.0;
    let fixed_bounds = Rect::from_ltrb(-MAX, -MAX, MAX, MAX).unwrap();
    let clip_bounds = clip.and_then(|c| c.to_rect().outset(1.0, 1.0));
    for w in points.windows(2) {
        let mut pts = [Point::zero(); 2];
        if !intersect(&[w[0], w[1]], &fixed_bounds, &mut pts) {
            continue;
        }
        if let Some(cb) = clip_bounds {
            let tmp = pts;
            if !intersect(&tmp, &cb, &mut pts) {
                continue;
            }
        }
        let [x0, y0, x1, y1] = [pts[0].x, pts[0].y, pts[1].x, pts[1].y].map(fdot6);
        if let Some(clip) = clip {
            let (left, top) = (x0.min(x1), y0.min(y1));
            let (right, bottom) = (x0.max(x1), y0.max(y1));
            let Some(ir) = IntRect::from_ltrb(
                (left >> 6) - 1,
                (top >> 6) - 1,
                ((right + 63) >> 6) + 1,
                ((bottom + 63) >> 6) + 1,
            ) else {
                return;
            };
            if clip.intersect(&ir).is_none() {
                continue;
            }
            if !clip.contains(&ir) {
                if let Some(sub) = ir.intersect(&clip) {
                    do_anti_hairline(x0, y0, x1, y1, Some(sub), b);
                }
                continue;
            }
        }
        do_anti_hairline(x0, y0, x1, y1, None, b);
    }
}

/// `fdot6::from_f32`.
fn fdot6(n: f32) -> i32 {
    (n * 64.0) as i32
}

/// `line_clipper::intersect`: the part of the line `src` in `clip`, in `dst`; `false` when there
/// is none.
fn intersect(src: &[Point; 2], clip: &Rect, dst: &mut [Point; 2]) -> bool {
    let bounds = Rect::from_ltrb(
        src[0].x.min(src[1].x),
        src[0].y.min(src[1].y),
        src[0].x.max(src[1].x),
        src[0].y.max(src[1].y),
    );
    if let Some(b) = bounds {
        if clip.left() <= b.left()
            && clip.top() <= b.top()
            && clip.right() >= b.right()
            && clip.bottom() >= b.bottom()
        {
            *dst = *src;
            return true;
        }
        // No overlap; coincident edges only when the line lies along them.
        let nested_lt = |a: f32, b: f32, dim: f32| a <= b && (a < b || dim > 0.0);
        if nested_lt(b.right(), clip.left(), b.width())
            || nested_lt(clip.right(), b.left(), b.width())
            || nested_lt(b.bottom(), clip.top(), b.height())
            || nested_lt(clip.bottom(), b.top(), b.height())
        {
            return false;
        }
    }
    let (i0, i1) = if src[0].y < src[1].y { (0, 1) } else { (1, 0) };
    let mut tmp = *src;
    if tmp[i0].y < clip.top() {
        tmp[i0] = Point::from_xy(sect_with_horizontal(src, clip.top()), clip.top());
    }
    if tmp[i1].y > clip.bottom() {
        tmp[i1] = Point::from_xy(sect_with_horizontal(src, clip.bottom()), clip.bottom());
    }
    let (i0, i1) = if tmp[0].x < tmp[1].x { (0, 1) } else { (1, 0) };
    // Rejected in x, unless vertical and on the clip.
    if (tmp[i1].x <= clip.left() || tmp[i0].x >= clip.right())
        && (tmp[0].x != tmp[1].x || tmp[0].x < clip.left() || tmp[0].x > clip.right())
    {
        return false;
    }
    if tmp[i0].x < clip.left() {
        tmp[i0] = Point::from_xy(clip.left(), sect_with_vertical(src, clip.left()));
    }
    if tmp[i1].x > clip.right() {
        tmp[i1] = Point::from_xy(clip.right(), sect_with_vertical(src, clip.right()));
    }
    *dst = tmp;
    true
}

/// The x where the line `src` meets the horizontal at `y`, within its ends.
fn sect_with_horizontal(src: &[Point; 2], y: f32) -> f32 {
    let dy = src[1].y - src[0].y;
    if dy.abs() <= crate::stroke::NEARLY_ZERO {
        (src[0].x + src[1].x) * 0.5
    } else {
        // In f64, so the result stays within the ends.
        let (x0, y0) = (f64::from(src[0].x), f64::from(src[0].y));
        let (x1, y1) = (f64::from(src[1].x), f64::from(src[1].y));
        let r = x0 + (f64::from(y) - y0) * (x1 - x0) / (y1 - y0);
        let (lo, hi) = if x1 < x0 { (x1, x0) } else { (x0, x1) };
        (if r < lo {
            lo
        } else if r > hi {
            hi
        } else {
            r
        }) as f32
    }
}

/// The y where the line `src` meets the vertical at `x` (not clamped).
fn sect_with_vertical(src: &[Point; 2], x: f32) -> f32 {
    let dx = src[1].x - src[0].x;
    if dx.abs() <= crate::stroke::NEARLY_ZERO {
        (src[0].y + src[1].y) * 0.5
    } else {
        let (x0, y0) = (f64::from(src[0].x), f64::from(src[0].y));
        let (x1, y1) = (f64::from(src[1].x), f64::from(src[1].y));
        (y0 + (f64::from(x) - x0) * (y1 - y0) / (x1 - x0)) as f32
    }
}

/// The four ways a line is drawn (`HLineAntiHairBlitter` and the rest).
#[derive(Copy, Clone)]
enum Kind {
    HLine,
    Horish,
    VLine,
    Vertish,
}

const ONE: i32 = 1 << 16;
const HALF: i32 = ONE / 2;

/// `left_shift`: a shift in `u32`, as tiny-skia shifts.
fn left_shift(v: i32, s: u32) -> i32 {
    ((v as u32) << s) as i32
}

/// `do_anti_hairline`: the line from `(x0, y0)` to `(x1, y1)` (26.6 fixed point), through the
/// clip `clip_opt`.
fn do_anti_hairline(
    mut x0: i32,
    mut y0: i32,
    mut x1: i32,
    mut y1: i32,
    mut clip_opt: Option<IntRect>,
    b: &mut Blit,
) {
    // The integer NaN (`i32::MIN`, from a huge float) cannot be negated: not drawn.
    if [x0, y0, x1, y1].contains(&i32::MIN) {
        return;
    }
    if x1.wrapping_sub(x0).wrapping_abs() > 511 << 6
        || y1.wrapping_sub(y0).wrapping_abs() > 511 << 6
    {
        // Halved, each end shifted separately (less precise, but cannot overflow).
        let hx = (x0 >> 1).wrapping_add(x1 >> 1);
        let hy = (y0 >> 1).wrapping_add(y1 >> 1);
        do_anti_hairline(x0, y0, hx, hy, clip_opt, b);
        do_anti_hairline(hx, hy, x1, y1, clip_opt, b);
        return;
    }
    let mut scale_start;
    let mut scale_stop;
    let mut istart;
    let mut istop;
    let mut fstart;
    let slope;
    let kind;
    let horizontal = x1.wrapping_sub(x0).wrapping_abs() > y1.wrapping_sub(y0).wrapping_abs();
    // The major axis as (a, b), the minor as (c, d): x then y when mostly horizontal.
    let (a0, c0, a1, c1) = if horizontal {
        (&mut x0, &mut y0, &mut x1, &mut y1)
    } else {
        (&mut y0, &mut x0, &mut y1, &mut x1)
    };
    if *a0 > *a1 {
        // Along the major axis.
        core::mem::swap(a0, a1);
        core::mem::swap(c0, c1);
    }
    let (a0, c0, a1, c1) = (*a0, *c0, *a1, *c1);
    istart = a0 >> 6;
    istop = a1.wrapping_add(63) >> 6;
    fstart = left_shift(c0, 10);
    if c0 == c1 {
        if !horizontal && a0 == a1 {
            // Zero length.
            return;
        }
        slope = 0;
        kind = if horizontal { Kind::HLine } else { Kind::VLine };
    } else {
        // `fdot16::fast_div`.
        slope = left_shift(c1.wrapping_sub(c0), 16).wrapping_div(a1.wrapping_sub(a0));
        fstart = fstart.wrapping_add(slope.wrapping_mul(32 - (a0 & 63)).wrapping_add(32) >> 6);
        kind = if horizontal {
            Kind::Horish
        } else {
            Kind::Vertish
        };
    }
    if istop.wrapping_sub(istart) == 1 {
        // Within a single pixel.
        scale_start = a1.wrapping_sub(a0);
        scale_stop = 0;
    } else {
        scale_start = 64 - (a0 & 63);
        scale_stop = a1 & 63;
    }
    if let Some(clip) = clip_opt {
        let (lo, hi, side_lo, side_hi) = if horizontal {
            (clip.left(), clip.right(), clip.top(), clip.bottom())
        } else {
            (clip.top(), clip.bottom(), clip.left(), clip.right())
        };
        if istart >= hi || istop <= lo {
            return;
        }
        if istart < lo {
            fstart = fstart.wrapping_add(slope.wrapping_mul(lo.wrapping_sub(istart)));
            istart = lo;
            scale_start = 64;
            if istop.wrapping_sub(istart) == 1 {
                // `contribution_64`: the fraction, 64 for a whole pixel.
                scale_start = (a1.wrapping_sub(1) & 63) + 1;
                scale_stop = 0;
            }
        }
        if istop > hi {
            istop = hi;
            // Not the last pixel.
            scale_stop = 0;
        }
        if istart == istop {
            return;
        }
        // Whether the minor extent lies within the clip.
        let span = istop
            .wrapping_sub(istart)
            .wrapping_sub(1)
            .wrapping_mul(slope);
        let floor = |v: i32| v >> 16;
        let ceil = |v: i32| v.wrapping_add(ONE - 1) >> 16;
        let (mut low, mut high) = if slope >= 0 {
            (
                floor(fstart.wrapping_sub(HALF)),
                ceil(fstart.wrapping_add(span).wrapping_add(HALF)),
            )
        } else {
            (
                floor(fstart.wrapping_add(span).wrapping_sub(HALF)),
                ceil(fstart.wrapping_add(HALF)),
            )
        };
        low = low.wrapping_sub(1);
        high = high.wrapping_add(1);
        if low >= side_hi || high <= side_lo {
            return;
        }
        if side_lo <= low && side_hi >= high {
            clip_opt = None;
        }
    }
    b.clip = clip_opt.map(|c| {
        let [l, t, r, bt] = [c.left(), c.top(), c.right(), c.bottom()].map(|v| v as u32);
        (l, t, r, bt)
    });
    let mut istart = istart as u32;
    let istop = istop as u32;
    fstart = draw_cap(kind, b, istart, fstart, slope, scale_start);
    istart = istart.wrapping_add(1);
    let full_spans = istop
        .wrapping_sub(istart)
        .wrapping_sub(u32::from(scale_stop > 0));
    if full_spans > 0 {
        fstart = draw_line(
            kind,
            b,
            istart,
            istart.wrapping_add(full_spans),
            fstart,
            slope,
        );
    }
    if scale_stop > 0 {
        draw_cap(kind, b, istop.wrapping_sub(1), fstart, slope, scale_stop);
    }
}

/// `fdot6::small_scale`: `value * dot6 / 64`.
fn small_scale(value: u8, dot6: i32) -> u8 {
    ((i32::from(value) * dot6) >> 6) as u8
}

/// The position along the minor axis as a pixel and the alpha of the pixel past it (`fy >> 16`
/// and `i32_to_alpha(fy >> 8)`), with `f` already moved by half a pixel and clamped at 0.
fn split(f: i32) -> (u32, u8) {
    ((f >> 16) as u32, (f >> 8) as u8)
}

/// `draw_cap` of the line kind: the end pixel `x` (along the major axis) at `mod64`
/// sixty-fourths of full coverage. Returns the next minor position.
fn draw_cap(kind: Kind, b: &mut Blit, x: u32, f: i32, slope: i32, mod64: i32) -> i32 {
    let f = f.wrapping_add(HALF).max(0);
    let (m, a) = split(f);
    match kind {
        Kind::HLine => {
            let ma = small_scale(a, mod64);
            if ma != 0 {
                b.hline(x, Some(m), 1, ma);
            }
            let ma = small_scale(255 - a, mod64);
            if ma != 0 {
                b.hline(x, m.checked_sub(1), 1, ma);
            }
            f.wrapping_sub(HALF)
        }
        Kind::Horish => {
            let (a0, a1) = (small_scale(255 - a, mod64), small_scale(a, mod64));
            b.v2(x, m.max(1) - 1, a0, a1);
            f.wrapping_add(slope).wrapping_sub(HALF)
        }
        Kind::VLine => {
            let ma = small_scale(a, mod64);
            if ma != 0 {
                b.vline(m, x, 1, ma);
            }
            let ma = small_scale(255 - a, mod64);
            if ma != 0 {
                b.vline(m.max(1) - 1, x, 1, ma);
            }
            f.wrapping_sub(HALF)
        }
        Kind::Vertish => {
            let (a0, a1) = (small_scale(255 - a, mod64), small_scale(a, mod64));
            b.h2(m.max(1) - 1, x, a0, a1);
            f.wrapping_add(slope).wrapping_sub(HALF)
        }
    }
}

/// `draw_line` of the line kind: the pixels from `x` to `stop` (along the major axis) at full
/// coverage. Returns the next minor position.
fn draw_line(kind: Kind, b: &mut Blit, mut x: u32, stop: u32, f: i32, slope: i32) -> i32 {
    match kind {
        Kind::HLine | Kind::VLine => {
            let count = stop.wrapping_sub(x);
            if count == 0 {
                return f;
            }
            let f = f.wrapping_add(HALF).max(0);
            let (m, a) = split(f);
            if let Kind::HLine = kind {
                if a != 0 {
                    b.hline(x, Some(m), count, a);
                }
                if 255 - a != 0 {
                    b.hline(x, m.checked_sub(1), count, 255 - a);
                }
            } else {
                if a != 0 {
                    b.vline(m, x, count, a);
                }
                if 255 - a != 0 {
                    b.vline(m.max(1) - 1, x, count, 255 - a);
                }
            }
            f.wrapping_sub(HALF)
        }
        Kind::Horish | Kind::Vertish => {
            let mut f = f.wrapping_add(HALF);
            loop {
                f = f.max(0);
                let (m, a) = split(f);
                if let Kind::Horish = kind {
                    b.v2(x, m.max(1) - 1, 255 - a, a);
                } else {
                    b.h2(m.max(1) - 1, x, 255 - a, a);
                }
                f = f.wrapping_add(slope);
                x = x.wrapping_add(1);
                if x >= stop {
                    break;
                }
            }
            f.wrapping_sub(HALF)
        }
    }
}

// ---- the blitter: `RectClipBlitter` over `RasterPipelineBlitter` ----

/// The tile a hairline draws on, its paint, and the clip of the line being drawn.
struct Blit<'a, 'p> {
    px: &'p mut [[u8; 4]],
    stride: u64,
    /// The tile's top left pixel's index.
    origin: u64,
    shade: &'a Shade<'a>,
    /// `RectClipBlitter`'s rect (left, top, right, bottom), when the line crosses it.
    clip: Option<(u32, u32, u32, u32)>,
    /// A strip's rows (see `stroke`): row `y` drawn is the pixmap's row `y - shift`, written
    /// when that is one of its `rows`.
    shift: u32,
    rows: u32,
}

impl Blit<'_, '_> {
    /// The pixel `(x, y)` of the tile, as the pipeline addresses it (row by row of the
    /// pixmap); `None` past the pixmap's end.
    fn at(&mut self, x: u32, y: u32) -> Option<&mut [u8; 4]> {
        let i = self.origin + u64::from(y) * self.stride + u64::from(x);
        self.px.get_mut(usize::try_from(i).ok()?)
    }

    /// `blit_anti_h` (or, at 255, `blit_h`) of one pixel: `scale_1_float` coverage.
    fn anti(&mut self, x: u32, y: u32, a: u8) {
        if a == 0 {
            return;
        }
        let y = y.wrapping_sub(self.shift);
        if y >= self.rows {
            return;
        }
        let shade = self.shade;
        let Some(p) = self.at(x, y) else {
            return;
        };
        match *shade {
            Shade::Solid(s, opaque) => blend(p, s, opaque, a),
            Shade::Gradient(g) => g.blend(p, x as f32 + 0.5, y as f32 + 0.5, a),
        }
    }

    /// `blit_mask` of one pixel: `scale_u8` coverage.
    fn mask(&mut self, x: u32, y: u32, a: u8) {
        let y = y.wrapping_sub(self.shift);
        if y >= self.rows {
            return;
        }
        let shade = self.shade;
        let Some(p) = self.at(x, y) else {
            return;
        };
        match *shade {
            Shade::Solid(s, opaque) => {
                if a != 0 {
                    blend(p, s, opaque, a);
                }
            }
            Shade::Gradient(g) => g.blend_mask(p, x as f32 + 0.5, y as f32 + 0.5, a),
        }
    }

    /// `call_hline_blitter`: `count` pixels from `x` on row `y` (none for `None`) at `a`, as
    /// runs of at most 100, each a `blit_anti_h` (clipped).
    fn hline(&mut self, mut x: u32, y: Option<u32>, mut count: u32, a: u8) {
        let Some(y) = y else {
            return;
        };
        loop {
            let n = count.min(100);
            self.run(x, y, n, a);
            x = x.wrapping_add(n);
            if n >= count {
                break;
            }
            count -= n;
        }
    }

    /// `blit_anti_h` of one run of `n` pixels at `a`, through the clip.
    fn run(&mut self, x: u32, y: u32, n: u32, a: u8) {
        let (mut x0, mut x1) = (x, x.wrapping_add(n));
        if let Some((l, t, r, b)) = self.clip {
            if y.wrapping_sub(t) >= b - t || x >= r || x1 <= l {
                return;
            }
            x0 = x0.max(l);
            x1 = x1.min(r);
        }
        for x in x0..x1 {
            self.anti(x, y, a);
        }
    }

    /// `blit_v`: `h` pixels down from `(x, y)` at mask coverage `a`, through the clip.
    fn vline(&mut self, x: u32, y: u32, h: u32, a: u8) {
        let (mut y0, mut y1) = (y, y.wrapping_add(h));
        if let Some((l, t, r, b)) = self.clip {
            if x.wrapping_sub(l) >= r - l {
                return;
            }
            y0 = y0.max(t);
            y1 = y1.min(b);
        }
        for y in y0..y1 {
            self.mask(x, y, a);
        }
    }

    /// `blit_anti_h2`: `(x, y)` and `(x + 1, y)`; a mask, or through the clip a run.
    fn h2(&mut self, x: u32, y: u32, a0: u8, a1: u8) {
        if let Some((l, t, r, b)) = self.clip {
            let x1 = x.wrapping_add(2);
            if y.wrapping_sub(t) >= b - t || x >= r || x1 <= l {
                return;
            }
            for k in x.max(l)..x1.min(r) {
                self.anti(k, y, if k == x { a0 } else { a1 });
            }
        } else {
            self.mask(x, y, a0);
            self.mask(x.wrapping_add(1), y, a1);
        }
    }

    /// `blit_anti_v2`: `(x, y)` and `(x, y + 1)`; a mask, or through the clip two runs.
    fn v2(&mut self, x: u32, y: u32, a0: u8, a1: u8) {
        if self.clip.is_some() {
            self.run(x, y, 1, a0);
            self.run(x, y.wrapping_add(1), 1, a1);
        } else {
            self.mask(x, y, a0);
            self.mask(x, y.wrapping_add(1), a1);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::geom::oracle::{Own, OwnMut, Ts};
    use tiny_skia as ts;

    use crate::cmd::{
        DrawOpts, LineCap, LineJoin, Paint, Segment, Shape, Spread, Stop, StrokeStyle,
    };
    use crate::dash::tests::random_dash;
    use crate::rng::Rng;
    use crate::stroke::tests::random_path;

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

    /// A random paint: opaque and translucent solids, linear and radial gradients (focus on
    /// and off the centre, every spread, 1 to 6 stops or 15 to 64, opaque or not, some with a
    /// transform, a few with one too small to invert finitely, some degenerate), in a box of
    /// `size` pixels.
    pub(crate) fn random_paint(rng: &mut Rng, size: f32) -> Paint {
        let kind = rng.next();
        random_paint_of(rng, size, kind)
    }

    /// [`random_paint`] of `kind`: below 0.3 a solid, below 0.65 a linear gradient, else a
    /// radial one (with its focus off the centre, highp, 60% of the time).
    fn random_paint_of(rng: &mut Rng, size: f32, kind: f64) -> Paint {
        let r = |rng: &mut Rng, a: f64, b: f64| rng.range(a, b) as f32;
        let colour = |rng: &mut Rng, opaque: bool| {
            [
                rng.next() as f32,
                rng.next() as f32,
                rng.next() as f32,
                if opaque { 1.0 } else { r(rng, 0.0, 1.0) },
            ]
        };
        if kind < 0.3 {
            let opaque = rng.next() < 0.5;
            return Paint::Solid(colour(rng, opaque));
        }
        let opaque = rng.next() < 0.4;
        // Past `crate::gradient::INLINE_STOPS` now and then, up to 64.
        let n = if rng.next() < 0.15 {
            15 + (rng.next() * 50.0) as usize
        } else {
            1 + (rng.next() * 6.0) as usize
        };
        let stops = (0..n)
            .map(|_| Stop {
                offset: r(rng, -0.2, 1.2),
                color: colour(rng, opaque),
            })
            .collect();
        let spread = rng.pick(&[Spread::Pad, Spread::Reflect, Spread::Repeat]);
        let transform = match rng.next() {
            v if v < 0.3 => Some([
                r(rng, 0.5, 1.5),
                r(rng, -0.4, 0.4),
                r(rng, -0.4, 0.4),
                r(rng, 0.5, 1.5),
                r(rng, -10.0, 10.0),
                r(rng, -10.0, 10.0),
            ]),
            // A scale so small that the device-to-gradient transform is not finite once the
            // drawing transform moves it (tiny-skia then skips its `transform` stage).
            v if v < 0.36 => {
                let k = 10f32.powf(r(rng, -38.0, -35.0));
                Some([k, 0.0, 0.0, k * r(rng, 0.5, 2.0), 0.0, 0.0])
            }
            _ => None,
        };
        let p = |rng: &mut Rng| r(rng, -0.3, 1.3) * size;
        if kind < 0.65 {
            let (x1, y1) = (p(rng), p(rng));
            let (x2, y2) = if rng.next() < 0.05 {
                (x1, y1)
            } else {
                (p(rng), p(rng))
            };
            Paint::Linear {
                x1,
                y1,
                x2,
                y2,
                spread,
                transform,
                stops,
            }
        } else {
            let (cx, cy) = (p(rng), p(rng));
            let (fx, fy) = if rng.next() < 0.4 {
                (cx, cy)
            } else {
                (p(rng), p(rng))
            };
            Paint::Radial {
                cx,
                cy,
                r: if rng.next() < 0.05 {
                    0.0
                } else {
                    r(rng, 0.05, 1.0) * size
                },
                fx,
                fy,
                spread,
                transform,
                stops,
            }
        }
    }

    /// Draw `path` with `crate::draw::stroke` and with tiny-skia's `stroke_path`, on copies of
    /// `bg`; whether they match and whether tiny-skia drew a hairline.
    #[allow(clippy::too_many_arguments)]
    fn check(
        bg: &ts::Pixmap,
        path: &ts::Path,
        paint: &Paint,
        width: f32,
        cap: usize,
        dash: &(Vec<f32>, f32),
        opacity: f32,
        base: ts::Transform,
    ) -> (bool, bool) {
        if !crate::draw::invertible(base.own()) {
            // Pigment draws nothing under a transform it cannot invert (`full_transform`).
            return (true, false);
        }
        let style = StrokeStyle {
            width,
            dash: dash.0.clone(),
            dash_offset: dash.1,
            cap: [LineCap::Butt, LineCap::Round, LineCap::Square][cap],
            join: LineJoin::Miter,
        };
        // tiny-skia's `treat_as_hairline`.
        let hair = {
            let fast_len = |x: f32, y: f32| {
                let (x, y) = (x.abs(), y.abs());
                if x < y { y + x * 0.5 } else { x + y * 0.5 }
            };
            fast_len(width * base.sx, width * base.ky) <= 1.0
                && fast_len(width * base.kx, width * base.sy) <= 1.0
        };
        let shape = shape(path);
        let mut want = bg.clone();
        let stroke = ts::Stroke {
            width,
            miter_limit: 4.0,
            line_cap: [ts::LineCap::Butt, ts::LineCap::Round, ts::LineCap::Square][cap],
            line_join: ts::LineJoin::Miter,
            dash: ts::StrokeDash::new(dash.0.clone(), dash.1),
        };
        if let (Some(p), Some(tp)) = (
            crate::draw::path(&shape),
            crate::draw::tests::ts_paint(paint, opacity),
        ) {
            // tiny-skia's stroker panics on some huge curves (an unwrap of a NaN in
            // `find_quad_max_curvature`, an index past the pixmap in `lowp`): then only that the
            // own stroke does not is checked.
            let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut want = want.clone();
                want.stroke_path(&p.ts(), &tp, &stroke, base, None);
                want
            }));
            match drawn {
                Ok(d) => want = d,
                Err(_) => {
                    // Its hairlines only fail its debug assertions (`Point::is_finite`, a
                    // product that overflows, in `compute_nocheck_*_bounds`).
                    assert!(
                        !hair || cfg!(debug_assertions),
                        "tiny-skia's hairline panicked: {width} {base:?} {path:?}"
                    );
                    let mut got = bg.clone();
                    let opts = DrawOpts {
                        opacity,
                        transform: None,
                    };
                    crate::draw::stroke(
                        &mut got.own_mut(),
                        &shape,
                        paint,
                        &style,
                        &opts,
                        base.own(),
                    );
                    return (true, false);
                }
            }
        }
        let mut got = bg.clone();
        let opts = DrawOpts {
            opacity,
            transform: None,
        };
        crate::draw::stroke(&mut got.own_mut(), &shape, paint, &style, &opts, base.own());
        if got.data() != want.data() && std::env::var_os("HAIR_DIFF").is_some() {
            let w = bg.width() as usize;
            for (k, (g, t)) in got.data().chunks(4).zip(want.data().chunks(4)).enumerate() {
                if g != t {
                    eprintln!(
                        "({}, {}): got {g:?} want {t:?} bg {:?}",
                        k % w,
                        k / w,
                        &bg.data()[k * 4..k * 4 + 4]
                    );
                }
            }
        }
        (got.data() == want.data(), hair && want.data() != bg.data())
    }

    /// A random transform of scale about `s`: a scale, a shear or a rotation, moved by up to
    /// `reach` pixels.
    fn random_transform(rng: &mut Rng, s: f32, reach: f32) -> ts::Transform {
        let r = |rng: &mut Rng, a: f64, b: f64| rng.range(a, b) as f32;
        let (tx, ty) = (
            r(rng, -reach as f64, reach as f64),
            r(rng, -reach as f64, reach as f64),
        );
        match rng.next() {
            x if x < 0.4 => ts::Transform::from_row(s, 0.0, 0.0, s, tx, ty),
            x if x < 0.7 => ts::Transform::from_row(
                s,
                r(rng, -0.5, 0.5) * s,
                r(rng, -0.5, 0.5) * s,
                s * r(rng, 0.5, 1.5),
                tx,
                ty,
            ),
            _ => {
                let a = r(rng, 0.0, 6.3);
                ts::Transform::from_row(s * a.cos(), s * a.sin(), -s * a.sin(), s * a.cos(), tx, ty)
            }
        }
    }

    /// Strokes of a mapped width from 0 to a pixel (exactly a pixel too) draw tiny-skia's bytes:
    /// random paths (lines, quads, cubics, folds, degenerate and far points) under scales,
    /// shears and rotations, across and past the pixmap's edges, every cap, dashed or not, every
    /// paint (solids, linear and radial gradients in lowp and highp) at random opacities, on
    /// translucent backgrounds.
    #[test]
    fn hairlines_match_tiny_skia() {
        sweep(3.0, 6_000, 2_500, false);
    }

    /// [`hairlines_match_tiny_skia`] with radial gradients only, most of them highp (focal), so
    /// that the masks (`scale_u8`, a division by 255) and runs (`scale_1_float`, a product
    /// with 1 / 255) of the highp pipeline both draw often, clipped and not.
    #[test]
    fn highp_hairlines_match_tiny_skia() {
        sweep(7.0, 4_000, 1_500, true);
    }

    #[test]
    #[ignore = "long: run with --ignored"]
    fn hairlines_match_tiny_skia_long() {
        sweep(4.0, 100_000, 40_000, false);
        sweep(8.0, 50_000, 20_000, true);
    }

    fn sweep(seed: f64, cases: usize, min_drawn: usize, radial: bool) {
        let mut rng = Rng::new(seed);
        crate::gradient::tests::SKIPPED.set(0);
        let r = |rng: &mut Rng, a: f64, b: f64| rng.range(a, b) as f32;
        let mut drawn = 0;
        for i in 0..cases {
            let Some(path) = random_path(&mut rng) else {
                continue;
            };
            let b = path.bounds();
            // Fit the path into the pixmap at about 1 to 3 times its size, or not.
            let (w, h) = (
                1 + (rng.next() * 80.0) as u32,
                1 + (rng.next() * 60.0) as u32,
            );
            let extent = b.width().max(b.height()).max(1e-6);
            let fit = w.max(h) as f32 / extent;
            let s = match rng.next() {
                x if x < 0.7 => fit * r(&mut rng, 0.3, 2.0),
                x if x < 0.85 => r(&mut rng, 0.001, 3.0),
                _ => fit * r(&mut rng, 5.0, 1e4),
            };
            let mut base = random_transform(&mut rng, s, 20.0);
            if rng.next() < 0.8 {
                // Centre the path's box in the pixmap (or near it).
                let (cx, cy) = (b.left() + b.width() / 2.0, b.top() + b.height() / 2.0);
                let mut c = [ts::Point::from_xy(cx, cy)];
                base.map_points(&mut c);
                base = base.post_translate(
                    w as f32 / 2.0 - c[0].x + r(&mut rng, -10.0, 10.0),
                    h as f32 / 2.0 - c[0].y + r(&mut rng, -10.0, 10.0),
                );
            }
            // A width mapping to at most a pixel: up to one over the larger axis scale.
            let axis = (base.sx.hypot(base.ky)).max(base.kx.hypot(base.sy));
            let width = match rng.next() {
                x if x < 0.1 => 1.0 / s,
                x if x < 0.15 => 1e-6,
                _ => r(&mut rng, 0.0, 1.05) / axis,
            };
            if width.is_nan() || width <= 0.0 {
                continue;
            }
            let kind = if radial { 0.99 } else { rng.next() };
            let paint = random_paint_of(&mut rng, w.max(h) as f32, kind);
            let dash = if rng.next() < 0.25 {
                let k = r(&mut rng, 1.0, 20.0);
                random_dash(&mut rng, k / s)
            } else {
                (Vec::new(), 0.0)
            };
            let opacity = if rng.next() < 0.6 {
                1.0
            } else {
                r(&mut rng, 0.0, 1.0)
            };
            let mut bg = ts::Pixmap::new(w, h).unwrap();
            if rng.next() < 0.7 {
                let c = [rng.next(), rng.next(), rng.next(), rng.next()].map(|v| v as f32);
                bg.fill(ts::Color::from_rgba(c[0], c[1], c[2], c[3]).unwrap());
            }
            let cap = i % 3;
            let (same, did) = check(&bg, &path, &paint, width, cap, &dash, opacity, base);
            assert!(
                same,
                "case {i}: {w}x{h} width {width} cap {cap} dash {dash:?} opacity {opacity} {base:?} {path:?} {paint:?}"
            );
            drawn += usize::from(did);
        }
        assert!(drawn > min_drawn, "{drawn}");
        // Gradients whose device-to-gradient transform is not finite (no `transform` stage).
        let skipped = crate::gradient::tests::SKIPPED.get();
        assert!(skipped > cases / 400, "{skipped}");
    }

    /// The highp mask blend (`blit_v`'s `scale_u8`, which divides by 255) is tiny-skia's to
    /// the bit: it differs from the run blend's product with 1 / 255 in about 2 of a million
    /// channel blends, too few for the sweeps, so here a thousand 64 x 64 noisy pixmaps are
    /// covered by masks of hairlines (vertical ones across the edges, `blit_v`, and sloped ones
    /// whose clip is dropped, `blit_anti_v2`) under translucent focal gradients.
    #[test]
    fn highp_masks_match_tiny_skia() {
        let mut rng = Rng::new(11.0);
        let r = |rng: &mut Rng, a: f64, b: f64| rng.range(a, b) as f32;
        for i in 0..1000 {
            let mut pb = ts::PathBuilder::new();
            for k in 0..64 {
                let k = k as f32 + r(&mut rng, 0.0, 1.0);
                if i % 2 == 0 {
                    // Across the pixmap's edges: `blit_v` through the clip.
                    pb.move_to(k, r(&mut rng, -2.0, 3.0));
                    pb.line_to(k, r(&mut rng, 61.0, 66.0));
                } else {
                    // Sloped, across the left and right edges but within the top and bottom:
                    // `blit_anti_v2` pairs, the clip dropped.
                    let k = k.clamp(3.0, 60.0);
                    pb.move_to(r(&mut rng, -3.0, 8.0), k);
                    pb.line_to(
                        r(&mut rng, 55.0, 67.0),
                        (k + r(&mut rng, -2.0, 2.0)).clamp(3.0, 60.0),
                    );
                }
            }
            let path = pb.finish().unwrap();
            let mut bg = ts::Pixmap::new(64, 64).unwrap();
            for p in bg.pixels_mut() {
                let a = (rng.next() * 256.0) as u8;
                let c = |rng: &mut Rng| (rng.next() * f64::from(a) + 0.5) as u8;
                *p = ts::PremultipliedColorU8::from_rgba(c(&mut rng), c(&mut rng), c(&mut rng), a)
                    .unwrap();
            }
            let stops = (0..2 + i % 3)
                .map(|k| Stop {
                    offset: k as f32 / (1 + i % 3) as f32,
                    color: [rng.next(), rng.next(), rng.next(), rng.next()].map(|v| v as f32),
                })
                .collect();
            let paint = Paint::Radial {
                cx: r(&mut rng, 0.0, 64.0),
                cy: r(&mut rng, 0.0, 64.0),
                r: r(&mut rng, 10.0, 60.0),
                fx: r(&mut rng, 0.0, 64.0),
                fy: r(&mut rng, 0.0, 64.0),
                spread: Spread::Reflect,
                transform: None,
                stops,
            };
            let base = ts::Transform::identity();
            let (same, _) = check(
                &bg,
                &path,
                &paint,
                1.0,
                i % 3,
                &(Vec::new(), 0.0),
                1.0,
                base,
            );
            assert!(same, "case {i}: {paint:?}");
        }
    }

    /// Thin hairlines (coverage below 1, so tiny-skia scales the paint's opacity) painted with
    /// degenerate linear gradients (a vector shorter than 2^-15 but not zero): pad paints the
    /// last stop, reflect and repeat the stops' average, which tiny-skia scales after averaging.
    #[test]
    fn thin_degenerate_gradients_match_tiny_skia() {
        let mut rng = Rng::new(13.0);
        let r = |rng: &mut Rng, a: f64, b: f64| rng.range(a, b) as f32;
        let mut bg = ts::Pixmap::new(40, 30).unwrap();
        bg.fill(ts::Color::from_rgba8(40, 120, 200, 160));
        let mut drawn = 0;
        for i in 0..300 {
            let mut pb = ts::PathBuilder::new();
            pb.move_to(r(&mut rng, 0.0, 40.0), r(&mut rng, 0.0, 30.0));
            pb.line_to(r(&mut rng, 0.0, 40.0), r(&mut rng, 0.0, 30.0));
            pb.quad_to(
                r(&mut rng, 0.0, 40.0),
                r(&mut rng, 0.0, 30.0),
                r(&mut rng, 0.0, 40.0),
                r(&mut rng, 0.0, 30.0),
            );
            let path = pb.finish().unwrap();
            let (x1, y1) = (r(&mut rng, 0.0, 40.0), r(&mut rng, 0.0, 30.0));
            let n = 2 + i % 5;
            let stops = (0..n)
                .map(|k| Stop {
                    offset: k as f32 / (n - 1) as f32 * r(&mut rng, 0.5, 1.0),
                    color: [
                        rng.next() as f32,
                        rng.next() as f32,
                        rng.next() as f32,
                        rng.next() as f32,
                    ],
                })
                .collect();
            let paint = Paint::Linear {
                x1,
                y1,
                x2: x1 + r(&mut rng, 1e-6, 2e-5),
                y2: y1,
                spread: [Spread::Pad, Spread::Reflect, Spread::Repeat][i % 3],
                transform: None,
                stops,
            };
            let width = r(&mut rng, 0.1, 0.95);
            let base = ts::Transform::identity();
            let (same, did) = check(
                &bg,
                &path,
                &paint,
                width,
                i % 3,
                &(Vec::new(), 0.0),
                1.0,
                base,
            );
            assert!(same, "case {i}: {paint:?} width {width}");
            drawn += usize::from(did);
        }
        assert!(drawn > 250, "{drawn}");
    }

    /// Lines longer than 511 pixels on the pixmap, which tiny-skia halves until they are not:
    /// shallow and steep, across a 1100 x 1100 pixmap, as polylines and curves.
    #[test]
    fn long_hairlines_match_tiny_skia() {
        let mut rng = Rng::new(12.0);
        let r = |rng: &mut Rng, a: f64, b: f64| rng.range(a, b) as f32;
        let bg = ts::Pixmap::new(1100, 1100).unwrap();
        for i in 0..60 {
            let mut pb = ts::PathBuilder::new();
            let p = |rng: &mut Rng| (r(rng, -60.0, 1160.0), r(rng, -60.0, 1160.0));
            let (x, y) = p(&mut rng);
            pb.move_to(x, y);
            for _ in 0..3 {
                let ((x1, y1), (x2, y2), (x3, y3)) = (p(&mut rng), p(&mut rng), p(&mut rng));
                match i % 3 {
                    0 => pb.line_to(x1, y1),
                    1 => pb.quad_to(x1, y1, x2, y2),
                    _ => pb.cubic_to(x1, y1, x2, y2, x3, y3),
                }
            }
            let path = pb.finish().unwrap();
            let paint = random_paint(&mut rng, 1100.0);
            let width = r(&mut rng, 0.1, 1.0);
            let base = ts::Transform::identity();
            let (same, _) = check(
                &bg,
                &path,
                &paint,
                width,
                i % 3,
                &(Vec::new(), 0.0),
                1.0,
                base,
            );
            assert!(same, "case {i}: {path:?} {paint:?}");
        }
    }

    /// Hairlines on pixmaps wider or taller than 8191 pixels, drawn tile by tile, the shader
    /// moved with each tile as tiny-skia moves it: lines and curves across the tiles' edges.
    #[test]
    fn tiled_hairlines_match_tiny_skia() {
        let mut rng = Rng::new(5.0);
        let r = |rng: &mut Rng, a: f64, b: f64| rng.range(a, b) as f32;
        let mut drawn = 0;
        for i in 0..240 {
            let wide = i % 2 == 0;
            let (w, h) = if wide { (8200, 4) } else { (4, 8200) };
            let mut pb = ts::PathBuilder::new();
            let p = |rng: &mut Rng| {
                let (a, b) = (r(rng, 8150.0, 8240.0), r(rng, -2.0, 6.0));
                if wide { (a, b) } else { (b, a) }
            };
            let (x, y) = p(&mut rng);
            pb.move_to(x, y);
            for _ in 0..1 + i % 4 {
                let ((x1, y1), (x2, y2), (x3, y3)) = (p(&mut rng), p(&mut rng), p(&mut rng));
                match rng.next() {
                    v if v < 0.4 => pb.line_to(x1, y1),
                    v if v < 0.7 => pb.quad_to(x1, y1, x2, y2),
                    _ => pb.cubic_to(x1, y1, x2, y2, x3, y3),
                }
            }
            if rng.next() < 0.3 {
                pb.close();
            }
            let Some(path) = pb.finish() else {
                continue;
            };
            let base = if i % 3 == 0 {
                ts::Transform::identity()
            } else {
                ts::Transform::from_row(
                    r(&mut rng, 0.9, 1.1),
                    r(&mut rng, -0.01, 0.01),
                    r(&mut rng, -0.01, 0.01),
                    r(&mut rng, 0.9, 1.1),
                    r(&mut rng, -3.0, 3.0),
                    r(&mut rng, -3.0, 3.0),
                )
            };
            let paint = random_paint(&mut rng, 8200.0);
            let dash = if i % 5 == 0 {
                random_dash(&mut rng, 5.0)
            } else {
                (Vec::new(), 0.0)
            };
            let mut bg = ts::Pixmap::new(w, h).unwrap();
            bg.fill(ts::Color::from_rgba8(30, 60, 90, 120));
            let width = r(&mut rng, 0.05, 1.0);
            let (same, did) = check(&bg, &path, &paint, width, i % 3, &dash, 1.0, base);
            assert!(same, "case {i}: {path:?} {paint:?} {base:?} width {width}");
            drawn += usize::from(did);
        }
        assert!(drawn > 60, "{drawn}");
    }

    /// Far, huge and degenerate geometry draws tiny-skia's bytes (in a debug build, without
    /// overflowing): coordinates out to 1e30, scales that overflow to infinity, zero lengths,
    /// lines past the 32767-pixel fixed-point range and lines longer than 511 pixels.
    #[test]
    fn extreme_hairlines_match_tiny_skia() {
        let mut rng = Rng::new(6.0);
        let r = |rng: &mut Rng, a: f64, b: f64| rng.range(a, b) as f32;
        let mut bg = ts::Pixmap::new(50, 40).unwrap();
        bg.fill(ts::Color::from_rgba8(200, 100, 50, 255));
        let mags = [1.0, 50.0, 600.0, 4e4, 1e6, 3e7, 1e10, 1e20, 1e30, 3e38];
        for i in 0..4_000 {
            let mag = mags[i % mags.len()];
            let mut pb = ts::PathBuilder::new();
            let p = |rng: &mut Rng| {
                if rng.next() < 0.3 {
                    (r(rng, -5.0, 55.0), r(rng, -5.0, 45.0))
                } else {
                    (r(rng, -1.0, 1.0) * mag, r(rng, -1.0, 1.0) * mag)
                }
            };
            let (x, y) = p(&mut rng);
            pb.move_to(x, y);
            for _ in 0..1 + i % 3 {
                let ((x1, y1), (x2, y2), (x3, y3)) = (p(&mut rng), p(&mut rng), p(&mut rng));
                match rng.next() {
                    v if v < 0.2 => pb.line_to(x, y),
                    v if v < 0.5 => pb.line_to(x1, y1),
                    v if v < 0.75 => pb.quad_to(x1, y1, x2, y2),
                    _ => pb.cubic_to(x1, y1, x2, y2, x3, y3),
                }
            }
            if rng.next() < 0.3 {
                pb.close();
            }
            let Some(path) = pb.finish() else {
                continue;
            };
            let s = [1.0, 1e-3, 1e5, 1e30][(i / 7) % 4];
            let base = random_transform(&mut rng, s, 1e3);
            let paint = random_paint(&mut rng, 50.0);
            let width = r(&mut rng, 0.0, 1.0) / s;
            if !width.is_finite() || width <= 0.0 {
                continue;
            }
            let (same, _) = check(
                &bg,
                &path,
                &paint,
                width,
                i % 3,
                &(Vec::new(), 0.0),
                1.0,
                base,
            );
            assert!(same, "case {i}: {path:?} {paint:?} {base:?} width {width}");
        }
    }
}
