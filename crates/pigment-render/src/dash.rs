//! Pigment's own dasher: tiny-skia-path 0.12's `Path::dash` (`dash.rs`, Skia's `SkDashPath`,
//! `SkDashPathEffect` and `SkContourMeasure`), copied so a dashed path has the same verbs and
//! points, bit for bit. `crate::stroke::outline` strokes it and `crate::hairline` draws it, so
//! neither reaches tiny-skia's dasher.
//!
//! The steps are tiny-skia's: each contour is measured ([`Measure`]: lines by their length,
//! quads and cubics split in half until flat within `0.5 / res_scale`, each piece a segment
//! with its end distance and `t`), then walked with the dash intervals from the first one the
//! phase lands in, each "on" interval cut out of the segments it spans (curves chopped at their
//! `t`). A closed contour starts with its first interval skipped, and ends by joining it (or
//! starting it anew). More than a million dashes, or a dashed path with no segment or with
//! bounds that are not finite, is `None`. Every float operation keeps tiny-skia's order (the
//! distance is an `f32`, as tiny-skia's is), so the points are equal, not just close. Index
//! lookups tiny-skia would panic on (none is reachable) end the piece instead.
//!
//! Adapted from tiny-skia-path 0.12.0 (`dash.rs`, `path_geometry.rs`),
//! <https://github.com/linebender/tiny-skia>, under this notice:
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

use crate::stroke::{
    Builder, Verb, Verbs, bounded, chop_cubic_at2, eval_cubic_pos_at, eval_quad_at,
};

/// A dash pattern, as tiny-skia's `StrokeDash::new` checks and prepares it.
#[derive(Clone, Debug)]
pub(crate) struct Dash {
    array: Vec<f32>,
    interval_len: f32,
    first_len: f32,
    first_index: usize,
}

impl Dash {
    /// `StrokeDash::new`: `None` unless `array` has an even number (at least two) of entries,
    /// none negative, with a positive finite sum, and `offset` is finite.
    pub(crate) fn new(array: Vec<f32>, offset: f32) -> Option<Dash> {
        if !offset.is_finite() || array.len() < 2 || !array.len().is_multiple_of(2) {
            return None;
        }
        if array.iter().any(|n| *n < 0.0) {
            return None;
        }
        let interval_len: f32 = array.iter().sum();
        if !(interval_len.is_finite() && interval_len > 0.0) {
            return None;
        }
        // `adjust_dash_offset`: the phase in 0..len, a negative one flipped.
        let offset = if offset < 0.0 {
            let mut o = -offset;
            if o > interval_len {
                o %= interval_len;
            }
            o = interval_len - o;
            if o == interval_len { 0.0 } else { o }
        } else if offset >= interval_len {
            offset % interval_len
        } else {
            offset
        };
        // `find_first_interval`.
        let mut rest = offset;
        let mut first = (array[0], 0);
        for (i, gap) in array.iter().copied().enumerate() {
            if rest > gap || (rest == gap && gap != 0.0) {
                rest -= gap;
            } else {
                first = (gap - rest, i);
                break;
            }
        }
        Some(Dash {
            array,
            interval_len,
            first_len: first.0,
            first_index: first.1,
        })
    }
}

/// The most dashes a path may make (tiny-skia's `MAX_DASH_COUNT`).
const MAX_DASH_COUNT: usize = 1_000_000;

/// tiny-skia's `MAX_T_VALUE`: segment `t` values in 30-bit fixed point.
const MAX_T_VALUE: u32 = 0x3FFF_FFFF;

/// `path` dashed with `dash` at `res_scale` (`Path::dash`), as a builder whose verbs and points
/// are the dashed path's. `None` when tiny-skia's is: over [`MAX_DASH_COUNT`] dashes, at most a
/// move, or bounds that are not finite.
pub(crate) fn dash(path: Verbs, dash: &Dash, res_scale: f32) -> Option<Builder> {
    let mut pb = Builder::default();
    let mut dash_count = 0.0f32;
    let mut contours = Contours {
        path,
        verb: 0,
        point: 0,
        tolerance: 0.5 * (1.0 / res_scale),
        m: Measure::default(),
    };
    while contours.next() {
        let contour = &contours.m;
        let mut skip_first_segment = contour.is_closed;
        let mut added_segment = false;
        let length = contour.length;
        let mut index = dash.first_index;
        dash_count += length * (dash.array.len() >> 1) as f32 / dash.interval_len;
        if dash_count > MAX_DASH_COUNT as f32 {
            return None;
        }
        let mut distance = 0.0f32;
        let mut d_len = dash.first_len;
        while distance < length {
            added_segment = false;
            if index.is_multiple_of(2) && !skip_first_segment {
                added_segment = true;
                contour.push_segment(distance, distance + d_len, true, &mut pb);
            }
            distance += d_len;
            skip_first_segment = false;
            index += 1;
            if index == dash.array.len() {
                index = 0;
            }
            d_len = dash.array[index];
        }
        // A closed contour that ended in a dash joins it with the skipped first one.
        if contour.is_closed && dash.first_index.is_multiple_of(2) && dash.first_len >= 0.0 {
            contour.push_segment(0.0, dash.first_len, !added_segment, &mut pb);
        }
    }
    // `PathBuilder::finish`.
    (pb.verbs.len() > 1 && geom::Rect::from_points(&pb.points).is_some()).then_some(pb)
}

/// tiny-skia's `ContourMeasureIter`: the path's contours, one at a time, measured into `m`.
struct Contours<'a> {
    path: Verbs<'a>,
    verb: usize,
    point: usize,
    tolerance: f32,
    m: Measure,
}

impl Contours<'_> {
    /// Measure the next contour into `self.m`: `false` when there is none, or its length is not
    /// finite (which ends tiny-skia's dashing of the path there too).
    fn next(&mut self) -> bool {
        let m = &mut self.m;
        m.segments.clear();
        m.points.clear();
        let (verbs, pts) = (self.path.verbs, self.path.points);
        let mut point_index = 0;
        let mut distance = 0.0f32;
        let mut have_seen_close = false;
        let mut prev_p = Point::zero();
        while let Some(&verb) = verbs.get(self.verb) {
            self.verb += 1;
            let p = self.point;
            match verb {
                Verb::Move => {
                    self.point += 1;
                    m.points.push(pts[p]);
                    prev_p = pts[p];
                }
                Verb::Line => {
                    self.point += 1;
                    let prev_d = distance;
                    distance = m.line_seg(prev_p, pts[p], distance, point_index);
                    if distance > prev_d {
                        m.points.push(pts[p]);
                        point_index += 1;
                    }
                    prev_p = pts[p];
                }
                Verb::Quad => {
                    self.point += 2;
                    let prev_d = distance;
                    let q = [prev_p, pts[p], pts[p + 1]];
                    distance =
                        m.quad_segs(q, distance, 0, MAX_T_VALUE, point_index, self.tolerance);
                    if distance > prev_d {
                        m.points.extend_from_slice(&q[1..]);
                        point_index += 2;
                    }
                    prev_p = q[2];
                }
                Verb::Cubic => {
                    self.point += 3;
                    let prev_d = distance;
                    let c = [prev_p, pts[p], pts[p + 1], pts[p + 2]];
                    distance =
                        m.cubic_segs(c, distance, 0, MAX_T_VALUE, point_index, self.tolerance);
                    if distance > prev_d {
                        m.points.extend_from_slice(&c[1..]);
                        point_index += 3;
                    }
                    prev_p = c[3];
                }
                Verb::Close => have_seen_close = true,
            }
            if verbs.get(self.verb) == Some(&Verb::Move) {
                break;
            }
        }
        if !distance.is_finite() {
            return false;
        }
        if have_seen_close {
            let prev_d = distance;
            let first = m.points[0];
            distance = m.line_seg(m.points[point_index], first, distance, point_index);
            if distance > prev_d {
                m.points.push(first);
            }
        }
        m.length = distance;
        m.is_closed = have_seen_close;
        !m.points.is_empty()
    }
}

#[derive(Copy, Clone, PartialEq, Debug)]
enum Kind {
    Line,
    Quad,
    Cubic,
}

/// A measured piece of a contour (`Segment`).
#[derive(Copy, Clone, Debug)]
struct Segment {
    /// The contour's length up to the piece's end.
    distance: f32,
    /// The index of the piece's curve's first point in [`Measure::points`].
    point_index: usize,
    /// The curve's `t` at the piece's end, in [`MAX_T_VALUE`] units.
    t_value: u32,
    kind: Kind,
}

impl Segment {
    fn scalar_t(&self) -> f32 {
        const MAX_T_RECIPROCAL: f32 = 1.0 / MAX_T_VALUE as f32;
        self.t_value as f32 * MAX_T_RECIPROCAL
    }
}

/// One contour, measured (`ContourMeasure`). Kept between contours for its storage.
#[derive(Default)]
struct Measure {
    segments: Vec<Segment>,
    points: Vec<Point>,
    length: f32,
    is_closed: bool,
}

impl Measure {
    /// Add the part of the contour from `start_d` to `stop_d` to `pb`, starting with a move
    /// when `move_to`.
    fn push_segment(&self, mut start_d: f32, mut stop_d: f32, move_to: bool, pb: &mut Builder) {
        if start_d < 0.0 {
            start_d = 0.0;
        }
        if stop_d > self.length {
            stop_d = self.length;
        }
        // NaN fails too.
        // Not `start_d <= stop_d`, a NaN included.
        if start_d.partial_cmp(&stop_d).is_none_or(|o| o.is_gt()) || self.segments.is_empty() {
            return;
        }
        let Some((seg_index, mut start_t)) = self.distance_to_segment(start_d) else {
            return;
        };
        let mut seg = self.segments[seg_index];
        let Some((stop_index, stop_t)) = self.distance_to_segment(stop_d) else {
            return;
        };
        let stop_seg = self.segments[stop_index];
        if move_to {
            let p = pos(&self.points[seg.point_index..], seg.kind, start_t);
            pb.move_to(p);
        }
        if seg.point_index == stop_seg.point_index {
            segment_to(
                &self.points[seg.point_index..],
                seg.kind,
                start_t,
                stop_t,
                pb,
            );
        } else {
            let mut new_index = seg_index;
            loop {
                segment_to(&self.points[seg.point_index..], seg.kind, start_t, 1.0, pb);
                let old = seg.point_index;
                loop {
                    new_index += 1;
                    match self.segments.get(new_index) {
                        Some(s) if s.point_index != old => break,
                        Some(_) => {}
                        None => return,
                    }
                }
                seg = self.segments[new_index];
                start_t = 0.0;
                if seg.point_index >= stop_seg.point_index {
                    break;
                }
            }
            segment_to(&self.points[seg.point_index..], seg.kind, 0.0, stop_t, pb);
        }
    }

    /// The segment holding `distance`, and the `t` there on its curve (`None` when that `t` is
    /// not in 0..=1).
    fn distance_to_segment(&self, distance: f32) -> Option<(usize, f32)> {
        let mut index = find_segment(&self.segments, distance);
        // An exact match or not, the same segment.
        index ^= index >> 31;
        let index = index as usize;
        let seg = *self.segments.get(index)?;
        let (mut start_t, mut start_d) = (0.0, 0.0);
        if index > 0 {
            let prev = self.segments[index - 1];
            start_d = prev.distance;
            if prev.point_index == seg.point_index {
                start_t = prev.scalar_t();
            }
        }
        let t =
            start_t + (seg.scalar_t() - start_t) * (distance - start_d) / (seg.distance - start_d);
        (t.is_finite() && (0.0..=1.0).contains(&t)).then_some((index, t))
    }

    fn line_seg(&mut self, p0: Point, p1: Point, mut distance: f32, point_index: usize) -> f32 {
        let d = length(p0.x - p1.x, p0.y - p1.y);
        let prev_d = distance;
        distance += d;
        if distance > prev_d {
            self.segments.push(Segment {
                distance,
                point_index,
                t_value: MAX_T_VALUE,
                kind: Kind::Line,
            });
        }
        distance
    }

    fn quad_segs(
        &mut self,
        p: [Point; 3],
        mut distance: f32,
        min_t: u32,
        max_t: u32,
        point_index: usize,
        tolerance: f32,
    ) -> f32 {
        if (max_t - min_t) >> 10 != 0 && quad_too_curvy(&p, tolerance) {
            let mut tmp = [Point::zero(); 5];
            let half_t = (min_t + max_t) >> 1;
            chop_quad_at(&p, 0.5, &mut tmp);
            let (a, b) = ([tmp[0], tmp[1], tmp[2]], [tmp[2], tmp[3], tmp[4]]);
            distance = self.quad_segs(a, distance, min_t, half_t, point_index, tolerance);
            distance = self.quad_segs(b, distance, half_t, max_t, point_index, tolerance);
        } else {
            let d = length(p[0].x - p[2].x, p[0].y - p[2].y);
            let prev_d = distance;
            distance += d;
            if distance > prev_d {
                self.segments.push(Segment {
                    distance,
                    point_index,
                    t_value: max_t,
                    kind: Kind::Quad,
                });
            }
        }
        distance
    }

    fn cubic_segs(
        &mut self,
        p: [Point; 4],
        mut distance: f32,
        min_t: u32,
        max_t: u32,
        point_index: usize,
        tolerance: f32,
    ) -> f32 {
        if (max_t - min_t) >> 10 != 0 && cubic_too_curvy(&p, tolerance) {
            let mut tmp = [Point::zero(); 7];
            let half_t = (min_t + max_t) >> 1;
            chop_cubic_at2(&p, 0.5, &mut tmp);
            let (a, b) = (
                [tmp[0], tmp[1], tmp[2], tmp[3]],
                [tmp[3], tmp[4], tmp[5], tmp[6]],
            );
            distance = self.cubic_segs(a, distance, min_t, half_t, point_index, tolerance);
            distance = self.cubic_segs(b, distance, half_t, max_t, point_index, tolerance);
        } else {
            let d = length(p[0].x - p[3].x, p[0].y - p[3].y);
            let prev_d = distance;
            distance += d;
            if distance > prev_d {
                self.segments.push(Segment {
                    distance,
                    point_index,
                    t_value: max_t,
                    kind: Kind::Cubic,
                });
            }
        }
        distance
    }
}

/// `Point::length` of `(x, y)`: in f64 when the f32 square overflows.
fn length(x: f32, y: f32) -> f32 {
    let mag2 = x * x + y * y;
    if mag2.is_finite() {
        mag2.sqrt()
    } else {
        let (xx, yy) = (f64::from(x), f64::from(y));
        (xx * xx + yy * yy).sqrt() as f32
    }
}

/// `find_segment`: the index of the first segment ending at or past `key`, bitwise negated
/// unless it ends exactly there.
fn find_segment(base: &[Segment], key: f32) -> i32 {
    let mut lo = 0u32;
    let mut hi = (base.len() - 1) as u32;
    while lo < hi {
        let mid = (hi + lo) >> 1;
        if base[mid as usize].distance < key {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if base[hi as usize].distance < key {
        hi += 1;
        hi = !hi;
    } else if key < base[hi as usize].distance {
        hi = !hi;
    }
    hi as i32
}

/// `compute_pos_tan`'s position: the point at `t` on the curve starting at `points[0]`.
fn pos(points: &[Point], kind: Kind, t: f32) -> Point {
    match kind {
        Kind::Line => Point::from_xy(
            interp(points[0].x, points[1].x, t),
            interp(points[0].y, points[1].y, t),
        ),
        Kind::Quad => eval_quad_at(points, t),
        Kind::Cubic => eval_cubic_pos_at(points, t),
    }
}

/// `segment_to`: the curve starting at `points[0]` from `start_t` to `stop_t`, appended to `pb`
/// (a zero-length line when they are equal).
fn segment_to(points: &[Point], kind: Kind, start_t: f32, stop_t: f32, pb: &mut Builder) {
    if start_t == stop_t {
        if let Some(p) = pb.last_point() {
            // A zero-length dash: a zero-length line, which the stroker caps.
            pb.line_to(p);
        }
        return;
    }
    match kind {
        Kind::Line => {
            if stop_t == 1.0 {
                pb.line_to(points[1]);
            } else {
                pb.line_to(Point::from_xy(
                    interp(points[0].x, points[1].x, stop_t),
                    interp(points[0].y, points[1].y, stop_t),
                ));
            }
        }
        Kind::Quad => {
            let (mut tmp0, mut tmp1) = ([Point::zero(); 5], [Point::zero(); 5]);
            if start_t == 0.0 {
                if stop_t == 1.0 {
                    pb.quad_to(points[1], points[2]);
                } else {
                    chop_quad_at(points, bounded(stop_t), &mut tmp0);
                    pb.quad_to(tmp0[1], tmp0[2]);
                }
            } else {
                chop_quad_at(points, bounded(start_t), &mut tmp0);
                if stop_t == 1.0 {
                    pb.quad_to(tmp0[3], tmp0[4]);
                } else {
                    let new_t = (stop_t - start_t) / (1.0 - start_t);
                    chop_quad_at(&tmp0[2..], bounded(new_t), &mut tmp1);
                    pb.quad_to(tmp1[1], tmp1[2]);
                }
            }
        }
        Kind::Cubic => {
            let (mut tmp0, mut tmp1) = ([Point::zero(); 7], [Point::zero(); 7]);
            if start_t == 0.0 {
                if stop_t == 1.0 {
                    pb.cubic_to(points[1], points[2], points[3]);
                } else {
                    chop_cubic_at2(points, bounded(stop_t), &mut tmp0);
                    pb.cubic_to(tmp0[1], tmp0[2], tmp0[3]);
                }
            } else {
                chop_cubic_at2(points, bounded(start_t), &mut tmp0);
                if stop_t == 1.0 {
                    pb.cubic_to(tmp0[4], tmp0[5], tmp0[6]);
                } else {
                    let new_t = (stop_t - start_t) / (1.0 - start_t);
                    chop_cubic_at2(&tmp0[3..], bounded(new_t), &mut tmp1);
                    pb.cubic_to(tmp1[1], tmp1[2], tmp1[3]);
                }
            }
        }
    }
}

/// `chop_quad_at`: the quad at `src[0..3]` split at `t` into `dst[0..3]` and `dst[2..5]`.
fn chop_quad_at(src: &[Point], t: f32, dst: &mut [Point; 5]) {
    let (p0, p1, p2) = (src[0], src[1], src[2]);
    let lerp = |a: Point, b: Point| Point::from_xy(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
    let p01 = lerp(p0, p1);
    let p12 = lerp(p1, p2);
    *dst = [p0, p01, lerp(p01, p12), p12, p2];
}

fn quad_too_curvy(p: &[Point; 3], tolerance: f32) -> bool {
    // (a/4 + b/2 + c/4) - (a/2 + c/2)
    let dx = p[1].x * 0.5 - (p[0].x + p[2].x) * 0.5 * 0.5;
    let dy = p[1].y * 0.5 - (p[0].y + p[2].y) * 0.5 * 0.5;
    dx.abs().max(dy.abs()) > tolerance
}

fn cubic_too_curvy(p: &[Point; 4], tolerance: f32) -> bool {
    let exceeds = |c: Point, t: f32| {
        let (x, y) = (interp(p[0].x, p[3].x, t), interp(p[0].y, p[3].y, t));
        (x - c.x).abs().max((y - c.y).abs()) > tolerance
    };
    let n0 = exceeds(p[1], 1.0 / 3.0);
    let n1 = exceeds(p[2], 2.0 / 3.0);
    n0 || n1
}

fn interp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::geom::oracle::Own;
    use crate::rng::Rng;
    use crate::stroke::tests::{bits, random_path};
    use crate::stroke::verbs_of;
    use tiny_skia as ts;

    /// A random dash pattern for the oracles: 1 to 4 pairs (odd lists doubled, as SVG does),
    /// mixing ordinary lengths with zeros, tiny and huge ones, and a phase that can be negative,
    /// past the pattern or huge. Sometimes invalid (all zero, negative, not finite), as callers
    /// can pass.
    pub(crate) fn random_dash(rng: &mut Rng, scale: f32) -> (Vec<f32>, f32) {
        let n = 1 + (rng.next() * 4.0) as usize;
        let mut v: Vec<f32> = (0..n)
            .map(|_| match rng.next() {
                x if x < 0.12 => 0.0,
                x if x < 0.17 => 1e-4 * scale,
                x if x < 0.2 => 1e3 * scale,
                x if x < 0.21 => -1.0,
                x if x < 0.215 => f32::INFINITY,
                _ => rng.range(0.05, 3.0) as f32 * scale,
            })
            .collect();
        if v.len() % 2 == 1 {
            v.extend_from_within(..);
        }
        let offset = match rng.next() {
            x if x < 0.4 => 0.0,
            x if x < 0.6 => rng.range(-10.0, 10.0) as f32 * scale,
            x if x < 0.7 => rng.range(-1e6, 1e6) as f32,
            x if x < 0.72 => f32::NAN,
            x if x < 0.8 => v.iter().take(1).sum::<f32>(),
            _ => rng.range(0.0, 3.0) as f32 * scale,
        };
        (v, offset)
    }

    /// Dashes `cases` random paths with random patterns and resolution scales, and checks each
    /// against tiny-skia's `Path::dash` (and `StrokeDash::new`'s checks); returns how many
    /// dashed to a path.
    fn check_dashes(seed: f64, cases: u32) -> u32 {
        let mut rng = Rng::new(seed);
        let mut verbs = Vec::new();
        let mut made = 0;
        for i in 0..cases {
            let Some(path) = random_path(&mut rng) else {
                continue;
            };
            let b = path.bounds();
            let scale = match rng.next() {
                x if x < 0.5 => (b.width() + b.height()).max(1e-3) / 20.0,
                x if x < 0.8 => 1.0,
                _ => rng.range(-5.0, 5.0).exp() as f32,
            };
            let (array, offset) = random_dash(&mut rng, scale);
            let res_scale = match rng.next() {
                x if x < 0.5 => 1.0,
                x if x < 0.95 => rng.range(-4.6, 4.6).exp() as f32,
                _ => [1e3f32, 1e-3][(rng.next() * 2.0) as usize],
            };
            let want_dash = ts::StrokeDash::new(array.clone(), offset);
            let got_dash = Dash::new(array.clone(), offset);
            assert_eq!(
                want_dash.is_some(),
                got_dash.is_some(),
                "case {i}: {array:?} {offset}"
            );
            let (Some(wd), Some(gd)) = (want_dash, got_dash) else {
                continue;
            };
            let want = path.dash(&wd, res_scale);
            verbs_of(&(&path).own(), &mut verbs);
            let got = dash(
                Verbs {
                    verbs: &verbs,
                    points: &path.points().iter().map(|p| p.own()).collect::<Vec<_>>(),
                },
                &gd,
                res_scale,
            )
            .map(|b| b.finish().expect("dash checks finish"));
            assert_eq!(
                want.as_ref().map(bits),
                got.as_ref().map(bits),
                "case {i}: {path:?} dash {array:?} offset {offset} res {res_scale}"
            );
            made += u32::from(want.is_some());
        }
        made
    }

    /// The dashed path equals tiny-skia's `Path::dash`, verb for verb and bit for bit: random
    /// paths (lines, quads, cubics, closed and open, repeats, cusps, far and tiny coordinates)
    /// with random intervals (zeros, tiny, huge), phases (negative, past the pattern, huge) and
    /// resolution scales.
    #[test]
    fn dashes_match_tiny_skia() {
        let made = check_dashes(11.0, 8_000);
        assert!(made > 4_000, "{made}");
    }

    /// The same over 100,000 more cases (about 3 minutes in release).
    #[test]
    #[ignore]
    fn dashes_match_tiny_skia_long() {
        check_dashes(12.0, 100_000);
    }

    /// The dash count limit: a long line with tiny dashes is `None` past a million dashes,
    /// as tiny-skia's is, and dashed just under it.
    #[test]
    fn dash_count_limit_matches_tiny_skia() {
        let mut verbs = Vec::new();
        for len in [9.99e5f32, 1e6, 1.0001e6, 2e6, 1e9] {
            let path = {
                let mut pb = ts::PathBuilder::new();
                pb.move_to(0.0, 0.0);
                pb.line_to(len, 0.0);
                pb.finish().unwrap()
            };
            let want = path.dash(&ts::StrokeDash::new(vec![0.5, 0.5], 0.0).unwrap(), 1.0);
            verbs_of(&(&path).own(), &mut verbs);
            let got = dash(
                Verbs {
                    verbs: &verbs,
                    points: &path.points().iter().map(|p| p.own()).collect::<Vec<_>>(),
                },
                &Dash::new(vec![0.5, 0.5], 0.0).unwrap(),
                1.0,
            )
            .and_then(|b| b.finish());
            assert_eq!(want.as_ref().map(bits), got.as_ref().map(bits), "{len}");
        }
    }
}
