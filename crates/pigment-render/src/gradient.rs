//! Pigment's own gradient shaders: tiny-skia 0.12's linear and two-point conical (radial)
//! gradients, copied so a fill through `crate::raster` draws the bytes tiny-skia's pipeline
//! writes. Round 16 (track S4) added them; before, every gradient but the simple radial
//! (`crate::raster::Radial`: focus on the centre, pad, up to 8 stops) went to tiny-skia.
//!
//! What is copied, step for step:
//! - the shader factories: `LinearGradient::new` (a degenerate vector paints a solid: the last
//!   stop's colour for pad, the stops' average for reflect and repeat) and `RadialGradient::new`
//!   with its `create`, for a start radius of 0 (SVG's focus, the only radial the command buffer
//!   has): a simple radial on the focus or on the centre (coincident or nearly coincident
//!   centres), the strip (a radius too small to tell from 0), and the focal cases of
//!   `FocalData` (the focus inside the circle, on it, outside it). With a start radius of 0
//!   tiny-skia never swaps the radii, negates or compensates `t`, or scales and biases a
//!   concentric one, so those stages are not copied;
//! - `Gradient::new` and `push_stages`: the dummy first and last stops, positions made
//!   monotonic and pinned, the uniform-spacing test that decides whether pad clamps `t`, the
//!   intervals (factor and bias per stop pair, the dummies folded into the end colours), the
//!   evenly spaced two-stop case;
//! - the pipeline's choice: a linear gradient and a radial with its focus on the centre run in
//!   the low-precision (lowp) pipeline, every other two-point conical in the high-precision
//!   (highp) one, as `RasterPipelineBuilder::compile` picks (a lowp stage exists for each stage
//!   of the former and not for the conical stages of the latter);
//! - per pixel, each pipeline's arithmetic: `seed_shader` (the pixel centre), `transform` (`x *
//!   sx + (y * kx + tx)`, skipped for the identity), the conical stage and its masks, the tile
//!   stage (`pad_x1`, `reflect_x1`, `repeat_x1`), the stop search and `mad`, and then lowp's
//!   `round_f32_to_u16` and `div255` premultiply, or highp's f32 premultiply and vector mask;
//! - the blend: lowp as `crate::raster::blend` (source-over, or source when a linear gradient's
//!   colours are all opaque, as the blitter swaps it in); highp `scale_1_float`, `source_over`
//!   and `store` (round half to even) in f32, without fused multiply-adds.
//!
//! Where tiny-skia's SIMD lanes behave differently per target, the copy follows the target:
//! `max` and `min` (a NaN `t` stays NaN on aarch64 and wasm32, and becomes 0 with SSE) and
//! highp's `floor` (a true floor in wasm32's simd128; elsewhere a round trip through `i32`,
//! which saturates on aarch64 and gives `i32::MIN` with SSE). Those only matter for a `t` that is
//! NaN or past 2^31, as far from a gradient as a fill can reach.
//!
//! Any number of stops is taken (tiny-skia's are a `Vec` too), and a device-to-gradient
//! transform that is not finite skips the `transform` stage, as `push_transform` skips it. A
//! factory returns `None` only where tiny-skia makes no shader or draws nothing (round 17,
//! track S5b closed the two cases that were declined before).
//!
//! Adapted from tiny-skia 0.12.0 (`shaders/gradient.rs`, `shaders/linear_gradient.rs`,
//! `shaders/radial_gradient.rs`, `pipeline/mod.rs`, `pipeline/blitter.rs`, `pipeline/lowp.rs`,
//! `pipeline/highp.rs`, `wide/`), https://github.com/linebender/tiny-skia, under the notice
//! quoted in `crate::raster`'s header (Copyright (c) 2011 Google Inc., Copyright (c) 2020
//! Yevhenii Reizner; BSD 3-clause).

use crate::cmd::Spread as SpreadMode;
use crate::geom;
use geom::{Color, Point, Transform};

#[cfg(test)]
use crate::raster;
use crate::raster::{blend, div255};
use crate::simd::F4;

/// How many stops callers keep on the stack before they spill to the heap.
pub(crate) const INLINE_STOPS: usize = 16;

/// tiny-skia's `DEGENERATE_THRESHOLD`.
const DEGENERATE: f32 = 1.0 / (1 << 15) as f32;
/// tiny-skia's `SCALAR_NEARLY_ZERO`.
const NEARLY_ZERO: f32 = 1.0 / (1 << 12) as f32;

fn nearly_zero(v: f32) -> bool {
    v.abs() <= NEARLY_ZERO
}

/// How `t` is found from the gradient-space point.
#[derive(Clone, Copy)]
enum Kind {
    /// `t = x` (lowp).
    Linear,
    /// `xy_to_radius` (lowp).
    Radial,
    /// `xy_to_2pt_conical_strip` with `p0`, then `mask_2pt_conical_nan` (highp).
    Strip(f32),
    /// The focal stage with `p0` (`1 / r1`), then `mask_2pt_conical_degenerates` unless it is
    /// well behaved (highp).
    Focal(Conical, f32),
}

/// The focal stage `push_stages` picks.
#[derive(Clone, Copy, PartialEq)]
enum Conical {
    OnCircle,
    WellBehaved,
    Greater,
}

/// A gradient shader as tiny-skia's pipeline evaluates it, for one fill: device pixel centre to
/// gradient space, `t`, its tiling, then the colour per interval between stops.
pub(crate) struct Gradient {
    /// Device to gradient space; `None` for the identity (no `transform` stage).
    ts: Option<Transform>,
    kind: Kind,
    tile: SpreadMode,
    /// `pad_x1` runs (pad, with evenly spaced stops).
    clamp: bool,
    /// `premultiply` runs (some stop is not opaque).
    premul: bool,
    /// The shader is opaque (a linear gradient of opaque colours): drawn with source.
    pub(crate) opaque: bool,
    /// The highp pipeline runs.
    highp: bool,
    /// `apply_vector_mask` runs: masked pixels get a transparent colour.
    masked: bool,
    /// Intervals: `t_values`, factors and biases (straight RGBA). Up to [`INLINE`] of them
    /// here, where the per-pixel search knows their bound; more in `heap`.
    len: usize,
    t: [f32; INLINE],
    f: [[f32; 4]; INLINE],
    b: [[f32; 4]; INLINE],
    heap: Option<Box<Heap>>,
}

/// How many intervals a [`Gradient`] holds inline: as many as [`INLINE_STOPS`] stops make, with
/// one of the two dummies.
const INLINE: usize = INLINE_STOPS + 2;

/// A [`Gradient`]'s intervals when there are more than [`INLINE`].
#[derive(Default)]
struct Heap {
    t: Vec<f32>,
    f: Vec<[f32; 4]>,
    b: Vec<[f32; 4]>,
}

/// The intervals as the per-pixel code reads them: the interval `t` falls in (how many stops
/// it has passed), and that interval's factor and bias.
trait Lut {
    fn interval(&self, t: f32) -> usize;
    fn fb(&self, i: usize) -> (&[f32; 4], &[f32; 4]);
}

/// The inline intervals, `len` of them.
struct Inline<'a> {
    t: &'a [f32; INLINE],
    f: &'a [[f32; 4]; INLINE],
    b: &'a [[f32; 4]; INLINE],
    len: usize,
}

impl Lut for Inline<'_> {
    #[inline(always)]
    fn interval(&self, t: f32) -> usize {
        let mut idx = 0;
        for &tt in &self.t[1..self.len] {
            idx += usize::from(t >= tt);
        }
        idx
    }

    #[inline(always)]
    fn fb(&self, i: usize) -> (&[f32; 4], &[f32; 4]) {
        (&self.f[i], &self.b[i])
    }
}

impl Lut for Heap {
    #[inline(always)]
    fn interval(&self, t: f32) -> usize {
        let mut idx = 0;
        for &tt in &self.t[1..] {
            idx += usize::from(t >= tt);
        }
        idx
    }

    #[inline(always)]
    fn fb(&self, i: usize) -> (&[f32; 4], &[f32; 4]) {
        (&self.f[i], &self.b[i])
    }
}

/// What a gradient factory makes: a solid colour (a degenerate gradient, or one stop), or a
/// shader. `None` from a factory: tiny-skia makes no shader (the fill draws nothing).
// Made once per fill on the stack and moved into `crate::raster::Paint`: the size costs nothing.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Shader {
    Solid(Color),
    Gradient(Gradient),
}

/// `LinearGradient::new(start, end, stops, mode, gt)` drawn with `device` (the fill's
/// transform). `stops` as `crate::draw::ts_stops` makes them: positions in 0..1,
/// non-decreasing; colours straight.
pub(crate) fn linear(
    start: Point,
    end: Point,
    stops: &[(f32, Color)],
    mode: SpreadMode,
    gt: Transform,
    device: Transform,
) -> Option<Shader> {
    match stops {
        [] => return None,
        [s] => return Some(Shader::Solid(s.1)),
        _ => {}
    }
    let length = (end - start).length();
    if !length.is_finite() {
        return None;
    }
    if length.abs() <= DEGENERATE {
        return Some(Shader::Solid(match mode {
            SpreadMode::Pad => stops[stops.len() - 1].1,
            _ => average(stops)?,
        }));
    }
    gt.invert()?;
    // `points_to_unit_ts`.
    let mut vec = end - start;
    let mag = vec.length();
    let inv = if mag != 0.0 { 1.0 / mag } else { 0.0 };
    vec.scale(inv);
    let (sin, cos) = (-vec.y, vec.x);
    let cos_inv = 1.0 - cos;
    let unit = Transform::from_row(
        cos,
        sin,
        -sin,
        cos,
        sin * start.y + cos_inv * start.x,
        -sin * start.x + cos_inv * start.y,
    )
    .post_translate(-start.x, -start.y)
    .post_scale(inv, inv);
    Gradient::new(stops, mode, gt, device, unit, Kind::Linear).map(Shader::Gradient)
}

/// `average_gradient_color`: the colour a degenerate reflected or repeated linear gradient
/// paints (distinct ends closer than [`DEGENERATE`]; exactly equal ends never get here, they
/// are SVG's zero-length vector, painted as the last stop's solid colour). `None` when it falls outside 0..1, where tiny-skia panics unwrapping it: the fill
/// then draws nothing, a deliberate deviation (docs/command-buffer.md, "Paints tiny-skia cannot
/// make"). The average is a weighted mean of clamped colours, so only rounding could push it out.
fn average(stops: &[(f32, Color)]) -> Option<Color> {
    let rgba = |c: Color| [c.red(), c.green(), c.blue(), c.alpha()];
    let mut blend = [0f32; 4];
    for w in stops.windows(2) {
        let (c0, c1) = (rgba(w[0].1), rgba(w[1].1));
        let k = 0.5 * (w[1].0 - w[0].0);
        for i in 0..4 {
            blend[i] += k * (c1[i] + c0[i]);
        }
    }
    let first = stops[0];
    if first.0 > 0.0 {
        let c = rgba(first.1);
        for i in 0..4 {
            blend[i] += first.0 * c[i];
        }
    }
    let last = stops[stops.len() - 1];
    if last.0 < 1.0 {
        let c = rgba(last.1);
        for i in 0..4 {
            blend[i] += (1.0 - last.0) * c[i];
        }
    }
    Color::from_rgba(blend[0], blend[1], blend[2], blend[3])
}

/// `RadialGradient::new(focus, 0, centre, r, stops, mode, gt)` (two-point conical, from a
/// point) drawn with `device`. `stops` as for [`linear`].
pub(crate) fn radial(
    focus: Point,
    centre: Point,
    r: f32,
    stops: &[(f32, Color)],
    mode: SpreadMode,
    gt: Transform,
    device: Transform,
) -> Option<Shader> {
    if r < 0.0 {
        return None;
    }
    match stops {
        [] => return None,
        [s] => return Some(Shader::Solid(s.1)),
        _ => {}
    }
    gt.invert()?;
    let length = (focus - centre).length();
    if !length.is_finite() {
        return None;
    }
    let (kind, unit) = if length.abs() <= DEGENERATE {
        // The radii (0 and `r`) nearly equal: nothing (no hard ring for a start radius of 0).
        if r.abs() <= DEGENERATE {
            return None;
        }
        // `new_radial_unchecked`: a simple radial on the focus.
        let inv = 1.0 / r;
        let unit = Transform::from_translate(-focus.x, -focus.y).post_scale(inv, inv);
        (Kind::Radial, unit)
    } else if nearly_zero(length) {
        // `create`'s concentric case: a simple radial on the centre.
        if nearly_zero(r) {
            return None;
        }
        let scale = 1.0 / r;
        let unit = Transform::from_translate(-centre.x, -centre.y).post_scale(scale, scale);
        (Kind::Radial, unit)
    } else {
        let mut m = poly_to_poly(
            focus,
            centre,
            Point::from_xy(0.0, 0.0),
            Point::from_xy(1.0, 0.0),
        )?;
        if nearly_zero(-r) {
            // The strip: `scaled_r0` is `0 / d`.
            let scaled_r0 = 0.0 / length;
            (Kind::Strip(scaled_r0 * scaled_r0), m)
        } else {
            (focal(r / length, &mut m)?, m)
        }
    };
    Gradient::new(stops, mode, gt, device, unit, kind).map(Shader::Gradient)
}

/// `FocalData::set(0, r1, matrix)` (`focal_x` is `0 / -r1`, so the radii are never swapped and
/// the focus is natively focal), then the stage `push_stages` picks.
fn focal(r1: f32, matrix: &mut Transform) -> Option<Kind> {
    let focal_x = 0.0 / (0.0 - r1);
    let to_focal = poly_to_poly(
        Point::from_xy(focal_x, 0.0),
        Point::from_xy(1.0, 0.0),
        Point::from_xy(0.0, 0.0),
        Point::from_xy(1.0, 0.0),
    )?;
    *matrix = matrix.post_concat(to_focal);
    let k = (1.0 - focal_x).abs();
    let r1 = r1 / k;
    let on_circle = nearly_zero(1.0 - r1);
    *matrix = if on_circle {
        matrix.post_scale(0.5, 0.5)
    } else {
        matrix.post_scale(r1 / (r1 * r1 - 1.0), 1.0 / (r1 * r1 - 1.0).abs().sqrt())
    };
    *matrix = matrix.post_scale(k, k);
    let stage = if on_circle {
        Conical::OnCircle
    } else if r1 > 1.0 {
        Conical::WellBehaved
    } else {
        Conical::Greater
    };
    Some(Kind::Focal(stage, 1.0 / r1))
}

/// `ts_from_poly_to_poly` for two points.
fn poly_to_poly(src1: Point, src2: Point, dst1: Point, dst2: Point) -> Option<Transform> {
    let poly2 = |p0: Point, p1: Point| {
        Transform::from_row(
            p1.y - p0.y,
            p0.x - p1.x,
            p1.x - p0.x,
            p1.y - p0.y,
            p0.x,
            p0.y,
        )
    };
    let res = poly2(src1, src2).invert()?;
    Some(poly2(dst1, dst2).pre_concat(res))
}

impl Gradient {
    /// `Gradient::new` and `push_stages` for `stops` and `mode` under the gradient transform
    /// `gt`, moved by the fill's `device` (`Shader::transform`, when it is not the identity),
    /// with `points_to_unit` and the stages of `kind`. `None` when tiny-skia draws nothing (a
    /// singular transform).
    fn new(
        stops: &[(f32, Color)],
        mode: SpreadMode,
        gt: Transform,
        device: Transform,
        points_to_unit: Transform,
        kind: Kind,
    ) -> Option<Gradient> {
        // Dummy first and last stops, so the positions span 0..1. On the stack for up to
        // `INLINE_STOPS` stops, on the heap past that.
        let dummy_first = stops[0].0 != 0.0;
        let dummy_last = stops[stops.len() - 1].0 != 1.0;
        let n = stops.len() + usize::from(dummy_first) + usize::from(dummy_last);
        let mut small = [(0f32, Color::TRANSPARENT); INLINE_STOPS + 2];
        let mut big = Vec::new();
        let st: &mut [(f32, Color)] = match small.get_mut(..n) {
            Some(s) => s,
            None => {
                big.resize(n, (0f32, Color::TRANSPARENT));
                &mut big
            }
        };
        let first = usize::from(dummy_first);
        st[first..first + stops.len()].copy_from_slice(stops);
        if dummy_first {
            st[0] = (0.0, stops[0].1);
        }
        if dummy_last {
            st[n - 1] = (1.0, stops[stops.len() - 1].1);
        }
        let colors_are_opaque = st.iter().all(|s| s.1.is_opaque());
        // The last position pinned to 1, the others monotonic (`bound(prev, 1)`).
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

        let rgba = |c: Color| [c.red(), c.green(), c.blue(), c.alpha()];
        let (highp, masked) = match kind {
            Kind::Linear | Kind::Radial => (false, false),
            Kind::Strip(_) => (true, true),
            Kind::Focal(stage, _) => (true, stage != Conical::WellBehaved),
        };
        let mut g = Gradient {
            ts: None,
            kind,
            tile: mode,
            clamp: mode == SpreadMode::Pad && uniform,
            premul: !colors_are_opaque,
            opaque: matches!(kind, Kind::Linear) && colors_are_opaque,
            highp,
            masked,
            len: 0,
            t: [0.0; INLINE],
            f: [[0.0; 4]; INLINE],
            b: [[0.0; 4]; INLINE],
            // `n` stops make at most `n + 1` intervals (one before the first and one after
            // the last).
            heap: (n + 1 > INLINE).then(Box::default),
        };
        if n == 2 {
            // `evenly_spaced_2_stop_gradient`: one interval.
            let (c0, c1) = (rgba(st[0].1), rgba(st[1].1));
            g.push(0.0, std::array::from_fn(|k| c1[k] - c0[k]), c0);
        } else {
            // The dummies are folded into the colours before the first and after the last.
            let first = if st[0].1 != st[1].1 { 0 } else { 1 };
            let last = if st[n - 2].1 != st[n - 1].1 {
                n - 1
            } else {
                n - 2
            };
            let mut t_l = st[first].0;
            let mut c_l = rgba(st[first].1);
            let mut push_interval = |t: f32, f: [f32; 4], b: [f32; 4]| g.push(t, f, b);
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
        }

        // `Shader::transform` (the painter's, for a fill with a transform), then
        // `push_stages`: the inverse, then `points_to_unit`. `push_transform` skips the
        // `transform` stage for a non-finite result (`t` then reads the device point itself),
        // as for the identity.
        let gt = if device.is_identity() {
            gt
        } else {
            gt.post_concat(device)
        };
        let ts = gt.invert()?.post_concat(points_to_unit);
        #[cfg(test)]
        if !ts.is_finite() {
            tests::SKIPPED.set(tests::SKIPPED.get() + 1);
        }
        g.ts = (ts.is_finite() && !ts.is_identity()).then_some(ts);
        Some(g)
    }

    /// `t` at the device point (`x`, `y`), a pixel centre, after the tile stage, and whether
    /// the vector mask keeps it. One copy, shared by both pipelines' pixel paths.
    #[inline(never)]
    fn t(&self, x: f32, y: f32) -> (f32, bool) {
        let (t, keep) = self.unit_t(x, y);
        let floor = |v: f32| {
            if self.highp {
                floor_highp(v)
            } else {
                v.floor()
            }
        };
        let t = match self.tile {
            SpreadMode::Pad if self.clamp => pin(t),
            SpreadMode::Pad => t,
            SpreadMode::Reflect => {
                let f = floor((t - 1.0) * 0.5);
                pin(((t - 1.0) - (f + f) - 1.0).abs())
            }
            SpreadMode::Repeat => pin(t - floor(t)),
        };
        (t, keep)
    }

    /// `t` at the device point (`x`, `y`) before the tile stage, and whether the vector mask
    /// keeps it: the `transform` stage, then the kind's stages.
    fn unit_t(&self, x: f32, y: f32) -> (f32, bool) {
        // `transform`: `mad(x, sx, mad(y, kx, tx))`.
        let (x, y) = match &self.ts {
            Some(m) => (x * m.sx + (y * m.kx + m.tx), x * m.ky + (y * m.sy + m.ty)),
            None => (x, y),
        };
        let mut keep = true;
        let t = match self.kind {
            Kind::Linear => x,
            Kind::Radial => (x * x + y * y).sqrt(),
            Kind::Strip(p0) => {
                let t = x + (p0 - y * y).sqrt();
                // `mask_2pt_conical_nan`.
                keep = !t.is_nan();
                if keep { t } else { 0.0 }
            }
            Kind::Focal(stage, p0) => {
                let t = match stage {
                    Conical::OnCircle => x + y * y / x,
                    Conical::WellBehaved => (x * x + y * y).sqrt() - x * p0,
                    Conical::Greater => (x * x - y * y).sqrt() - x * p0,
                };
                // `mask_2pt_conical_degenerates`.
                keep = stage == Conical::WellBehaved || t > 0.0;
                if keep { t } else { 0.0 }
            }
        };
        (t, keep)
    }

    /// Append the interval from `t` (the colour `t * f + b`).
    fn push(&mut self, t: f32, f: [f32; 4], b: [f32; 4]) {
        match &mut self.heap {
            Some(h) => {
                h.t.push(t);
                h.f.push(f);
                h.b.push(b);
            }
            None => {
                self.t[self.len] = t;
                self.f[self.len] = f;
                self.b[self.len] = b;
                self.len += 1;
            }
        }
    }

    /// The inline intervals.
    #[inline(always)]
    fn inline(&self) -> Inline<'_> {
        Inline {
            t: &self.t,
            f: &self.f,
            b: &self.b,
            len: self.len,
        }
    }

    /// [`Gradient::lowp`] with the intervals wherever they are.
    fn lowp_at(&self, x: f32, y: f32) -> [u16; 4] {
        match &self.heap {
            None => self.lowp(&self.inline(), x, y),
            Some(h) => self.lowp(&**h, x, y),
        }
    }

    /// [`Gradient::highp`] with the intervals wherever they are.
    fn highp_at(&self, x: f32, y: f32) -> [f32; 4] {
        match &self.heap {
            None => self.highp(&self.inline(), x, y),
            Some(h) => self.highp(&**h, x, y),
        }
    }

    /// The lowp pipeline's premultiplied colour (0..255 in 16-bit lanes) at (`x`, `y`).
    #[inline(always)]
    fn lowp<L: Lut>(&self, lut: &L, x: f32, y: f32) -> [u16; 4] {
        let (t, _) = self.t(x, y);
        let (f, b) = lut.fb(lut.interval(t));
        // `round_f32_to_u16`: the colour pinned to 0..1, alpha not; `as` saturates.
        let mut c: [u16; 4] = std::array::from_fn(|k| {
            let v = t * f[k] + b[k];
            let v = if k < 3 { pin(v) } else { v };
            (v * 255.0 + 0.5) as u16
        });
        if self.premul {
            let a = c[3];
            for v in &mut c[..3] {
                *v = div255(v.wrapping_mul(a));
            }
        }
        c
    }

    /// The highp pipeline's premultiplied colour (0..1 floats) at (`x`, `y`).
    #[inline(always)]
    fn highp<L: Lut>(&self, lut: &L, x: f32, y: f32) -> [f32; 4] {
        let (t, keep) = self.t(x, y);
        let (f, b) = lut.fb(lut.interval(t));
        let mut c: [f32; 4] = std::array::from_fn(|k| t * f[k] + b[k]);
        if self.premul {
            let a = c[3];
            for v in &mut c[..3] {
                *v *= a;
            }
        }
        // `apply_vector_mask`: the bits cleared.
        if self.masked && !keep {
            c = [0.0; 4];
        }
        c
    }

    /// Blend the gradient onto `p`, the pixel whose centre is (`x`, `y`), at coverage `a` (1 to
    /// 255): tiny-skia's `blit_anti_h` (or, at 255, `blit_h`) for one pixel.
    pub(crate) fn blend(&self, p: &mut [u8; 4], x: f32, y: f32, a: u8) {
        if self.highp {
            over_highp(p, self.highp_at(x, y), a);
        } else {
            blend(p, self.lowp_at(x, y), self.opaque, a);
        }
    }

    /// Blend the gradient onto `p` at mask coverage `a` (0 to 255): tiny-skia's `blit_mask`
    /// (`blit_v`, `blit_anti_h2`, `blit_anti_v2`) for one pixel. lowp's `scale_u8` and `lerp_u8`
    /// are [`Gradient::blend`]'s arithmetic (`a = 0` changes nothing), but highp's `scale_u8`
    /// divides by 255 where `scale_1_float` multiplies by `1 / 255`, which differs in 126 levels.
    pub(crate) fn blend_mask(&self, p: &mut [u8; 4], x: f32, y: f32, a: u8) {
        if self.highp {
            let c = f32::from(a) / 255.0;
            over_highp(p, self.highp_at(x, y).map(|v| v * c), 255);
        } else if a != 0 {
            blend(p, self.lowp_at(x, y), self.opaque, a);
        }
    }

    /// Blend the gradient at full coverage onto `px`, pixels `x0`, `x0 + 1`, ... of the row
    /// `row`. The lowp pipeline runs four pixels at a time ([`Gradient::over4`]).
    pub(crate) fn span(&self, px: &mut [[u8; 4]], x0: usize, row: usize) {
        match &self.heap {
            None => self.span_with(&self.inline(), px, x0, row),
            Some(h) => self.span_with(&**h, px, x0, row),
        }
    }

    /// [`Gradient::span`] with the intervals `lut`.
    #[inline(always)]
    fn span_with<L: Lut>(&self, lut: &L, px: &mut [[u8; 4]], x0: usize, row: usize) {
        let y = row as f32 + 0.5;
        if self.highp {
            for (k, p) in (x0..).zip(px) {
                over_highp(p, self.highp(lut, k as f32 + 0.5, y), 255);
            }
            return;
        }
        let (quads, tail) = px.as_chunks_mut::<4>();
        for (k, q) in quads.iter_mut().enumerate() {
            let x = x0 + k * 4;
            if !self.over4(lut, q, x, y) {
                for (j, p) in q.iter_mut().enumerate() {
                    blend(p, self.lowp(lut, (x + j) as f32 + 0.5, y), self.opaque, 255);
                }
            }
        }
        let x = x0 + quads.len() * 4;
        for (k, p) in (x..).zip(tail) {
            blend(p, self.lowp(lut, k as f32 + 0.5, y), self.opaque, 255);
        }
    }

    /// Four lowp pixels at full coverage, `x0` to `x0 + 3` on the row whose centre is `y`: the
    /// same steps as [`Gradient::lowp`] and `crate::raster::blend` (as
    /// `crate::raster::Radial::over4`). `t` runs with a lane per pixel (`transform`,
    /// `xy_to_radius` and the tile stages are lane-wise f32 operations, `x0 + j + 0.5` exact for
    /// a pixel index), then each colour with a lane per channel, in f32 on whole numbers:
    /// `round_f32_to_u16`'s truncation is a floor of the pinned colour, premultiply's
    /// `div255(c a)` and source-over's `div255(d (255 - a))` are exact. `false`, having written
    /// nothing, when some `t` is not finite (the pins differ by target there) or some alpha level
    /// falls outside 0..=255 (the 16-bit lanes saturate or wrap): then take the pixels one by
    /// one.
    #[inline(always)]
    fn over4<L: Lut>(&self, lut: &L, q: &mut [[u8; 4]; 4], x0: usize, y: f32) -> bool {
        let (zero, one) = (F4::splat(0.0), F4::splat(1.0));
        let xs = F4::splat(x0 as f32).add(F4::load(&[0.5, 1.5, 2.5, 3.5]));
        let (x, yv) = match &self.ts {
            Some(m) => (
                xs.mul(F4::splat(m.sx)).add(F4::splat(y * m.kx + m.tx)),
                xs.mul(F4::splat(m.ky)).add(F4::splat(y * m.sy + m.ty)),
            ),
            None => (xs, F4::splat(y)),
        };
        let t = match self.kind {
            Kind::Radial => x.mul(x).add(yv.mul(yv)).sqrt(),
            _ => x,
        };
        let t = match self.tile {
            SpreadMode::Pad if self.clamp => t.clamp(zero, one),
            SpreadMode::Pad => t,
            SpreadMode::Reflect => {
                let m1 = t.sub(one);
                let f = m1.mul(F4::splat(0.5)).floor();
                m1.sub(f.add(f)).sub(one).abs().clamp(zero, one)
            }
            SpreadMode::Repeat => t.sub(t.floor()).clamp(zero, one),
        };
        let t = t.to_array();
        if !t.iter().all(|v| v.is_finite()) {
            return false;
        }
        // The colour pinned to 0..1, alpha not.
        let lo = F4::load(&[0.0, 0.0, 0.0, f32::NEG_INFINITY]);
        let hi = F4::load(&[1.0, 1.0, 1.0, f32::INFINITY]);
        let (k255, half, inv256) = (F4::splat(255.0), F4::splat(0.5), F4::splat(1.0 / 256.0));
        let mut out = [k255; 4];
        for (j, o) in out.iter_mut().enumerate() {
            let t = t[j];
            let (f, b) = lut.fb(lut.interval(t));
            let mut c = F4::splat(t)
                .mul(F4::load(f))
                .add(F4::load(b))
                .clamp(lo, hi)
                .mul(k255)
                .add(half)
                .floor();
            if self.opaque {
                // Source at full coverage: the colour stored. Every stop's alpha is 1, so the
                // alpha lane is `t * 0 + 1` for a finite `t`: 255.
                *o = c;
                continue;
            }
            let a = c.to_array()[3];
            if !(0.0..=255.0).contains(&a) {
                return false;
            }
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
            *o = c.add(d.add(k255).mul(inv256).floor());
        }
        // Whole numbers in 0..=255: `pack4` stores what `as u8` would.
        q.as_flattened_mut().copy_from_slice(&F4::pack4(out));
        true
    }
}

/// Fill every pixel of `pm` with `g` at full coverage: the bytes tiny-skia writes for a rect
/// that `crate::raster::covers` the pixmap.
pub(crate) fn fill_cover(pm: &mut geom::PixmapMut, g: &Gradient) {
    let w = pm.width() as usize;
    for (row, px) in pm.data_mut().chunks_exact_mut(w * 4).enumerate() {
        g.span(px.as_chunks_mut::<4>().0, 0, row);
    }
}

/// The highp pipeline's source-over of the premultiplied `s` onto `p` at coverage `a`:
/// `scale_1_float` (below full coverage), `load_dst`, `source_over` and `store`.
#[inline(always)]
fn over_highp(p: &mut [u8; 4], mut s: [f32; 4], a: u8) {
    if a != 255 {
        let c = f32::from(a) * (1.0 / 255.0);
        for v in &mut s {
            *v *= c;
        }
    }
    let sa = s[3];
    for (d, s) in p.iter_mut().zip(s) {
        let v = f32::from(*d) * (1.0 / 255.0) * (1.0 - sa) + s;
        // `unnorm`: pinned, scaled, rounded half to even.
        *d = (pin(v) * 255.0).round_ties_even() as i32 as u8;
    }
}

/// tiny-skia's `normalize` (`max(0)`, then `min(1)`, in its SIMD lanes) on this target. A NaN
/// stays NaN on aarch64 (NEON `fmax`/`fmin`) and wasm32 (`pmax`/`pmin`); SSE's `maxps` gives 0.
#[inline(always)]
fn pin(v: f32) -> f32 {
    #[cfg(target_feature = "sse2")]
    {
        let m = if v > 0.0 { v } else { 0.0 };
        if m < 1.0 { m } else { 1.0 }
    }
    #[cfg(not(target_feature = "sse2"))]
    {
        let m = if v < 0.0 { 0.0 } else { v };
        if m > 1.0 { 1.0 } else { m }
    }
}

/// The highp pipeline's `floor` on this target: a true floor in wasm32's simd128, elsewhere
/// the truncation to `i32` and back, less one where that rounded up.
#[inline(always)]
fn floor_highp(v: f32) -> f32 {
    #[cfg(target_feature = "simd128")]
    {
        v.floor()
    }
    #[cfg(not(target_feature = "simd128"))]
    {
        // NEON's `fcvtzs` saturates and takes NaN to 0, as `as` does; SSE's `cvttps2dq` gives
        // `i32::MIN` for both.
        #[cfg(target_feature = "sse2")]
        let i = if (-2_147_483_648.0..2_147_483_648.0).contains(&v) {
            v as i32
        } else {
            i32::MIN
        };
        #[cfg(not(target_feature = "sse2"))]
        let i = v as i32;
        let r = i as f32;
        if r > v { r - 1.0 } else { r }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::geom::oracle::{Own, OwnMut, Ts};
    use crate::rng::Rng;
    use tiny_skia as ts;

    thread_local! {
        /// How many gradients skipped the `transform` stage (not finite), in this thread.
        pub(crate) static SKIPPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    impl Gradient {
        /// The kind's name, and the pipeline, for the tests' tallies.
        fn name(&self) -> &'static str {
            match self.kind {
                Kind::Linear => "linear",
                Kind::Radial => "radial",
                Kind::Strip(_) => "strip",
                Kind::Focal(Conical::OnCircle, _) => "focal on circle",
                Kind::Focal(Conical::WellBehaved, _) => "focal inside",
                Kind::Focal(Conical::Greater, _) => "focal outside",
            }
        }
    }

    fn at(p: Point, k: f32) -> Point {
        Point::from_xy(p.x * k, p.y * k)
    }

    fn r(rng: &mut Rng, a: f32, b: f32) -> f32 {
        rng.range(f64::from(a), f64::from(b)) as f32
    }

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

    /// 1 to 64 stops (mostly 2 to 5; 15 to 64, past the stack's [`INLINE_STOPS`], 8% of the
    /// time): offsets inside 0..1 or on its ends, some equal (hard stops), colours repeated now
    /// and then, alphas opaque, random or zero.
    fn random_stops(rng: &mut Rng) -> Vec<(f32, Color)> {
        let n = match rng.next() {
            v if v < 0.05 => 1,
            v if v < 0.74 => 2 + (rng.next() * 4.0) as usize,
            v if v < 0.92 => 6 + (rng.next() * 9.0) as usize,
            _ => 15 + (rng.next() * 50.0) as usize,
        };
        let mut offsets: Vec<f32> = (0..n)
            .map(|_| match rng.next() {
                v if v < 0.1 => 0.0,
                v if v < 0.2 => 1.0,
                _ => rng.next() as f32,
            })
            .collect();
        offsets.sort_by(f32::total_cmp);
        if rng.next() < 0.4 {
            offsets[0] = 0.0;
        }
        if rng.next() < 0.4 {
            offsets[n - 1] = 1.0;
        }
        if n > 2 && rng.next() < 0.2 {
            offsets[1] = offsets[0];
        }
        let opaque = rng.next() < 0.35;
        let mut colors: Vec<Color> = (0..n)
            .map(|_| {
                let a = match rng.next() {
                    _ if opaque => 1.0,
                    v if v < 0.2 => 1.0,
                    v if v < 0.27 => 0.0,
                    _ => rng.next() as f32,
                };
                let v = |r: &mut Rng| r.next() as f32;
                Color::from_rgba(v(rng), v(rng), v(rng), a).unwrap()
            })
            .collect();
        for i in 1..n {
            if rng.next() < 0.15 {
                colors[i] = colors[i - 1];
            }
        }
        offsets.into_iter().zip(colors).collect()
    }

    /// A random affine transform: identity, translate, scale, mirror, rotate with skew, or (for
    /// gradients) near singular, huge, or so small or large that the device-to-gradient
    /// transform overflows (tiny-skia then skips its `transform` stage).
    fn random_transform(rng: &mut Rng, wild: bool) -> Transform {
        let (s1, s2, a) = (r(rng, 0.3, 2.5), r(rng, 0.3, 2.5), r(rng, 0.0, 6.3));
        let (tx, ty) = (r(rng, -20.0, 20.0), r(rng, -20.0, 20.0));
        match (rng.next() * if wild { 10.0 } else { 6.0 }) as u32 {
            0 => Transform::identity(),
            1 => Transform::from_translate(tx, ty),
            2 => Transform::from_row(s1, 0.0, 0.0, s2, tx, ty),
            3 => Transform::from_row(-s1, 0.0, 0.0, s2, tx, ty),
            4 | 5 => Transform::from_row(
                s1 * a.cos(),
                s1 * a.sin(),
                -s2 * a.sin() + r(rng, -0.4, 0.4),
                s2 * a.cos(),
                tx,
                ty,
            ),
            6 => {
                let k = 10f32.powf(r(rng, -13.0, -2.0));
                Transform::from_row(k, 0.0, r(rng, -1.0, 1.0) * k, k, tx, ty)
            }
            7 => {
                let k = 10f32.powf(r(rng, 2.0, 7.0));
                Transform::from_row(k, r(rng, -1.0, 1.0), 0.0, k * 0.5, tx * k, ty)
            }
            8 => {
                // A scale and translate so small that its inverse (which tiny-skia takes
                // without a determinant test) or that inverse after `points_to_unit` is not
                // finite: no `transform` stage.
                let k = 10f32.powf(r(rng, -38.0, -33.0));
                Transform::from_row(k, 0.0, 0.0, k * r(rng, 0.5, 2.0), tx, ty)
            }
            _ => {
                // Huge, with a translation that overflows when composed.
                let k = 10f32.powf(r(rng, 17.0, 19.0));
                Transform::from_row(
                    k,
                    0.0,
                    r(rng, -1.0, 1.0) * k,
                    k,
                    r(rng, -1.0, 1.0) * 3e38,
                    ty,
                )
            }
        }
    }

    /// A random closed path in user space around (`cx`, `cy`), about `size` across: a rect, an
    /// ellipse, or a polygon with curves (non-zero or even-odd).
    fn random_path(rng: &mut Rng, cx: f32, cy: f32, size: f32) -> (ts::Path, bool) {
        let mut pb = crate::geom::PathBuilder::new();
        let kind = (rng.next() * 3.0) as u32;
        match kind {
            0 => pb.push_rect(
                crate::geom::Rect::from_xywh(
                    cx - size / 2.0,
                    cy - size / 3.0,
                    size * r(rng, 0.2, 1.0),
                    size * r(rng, 0.2, 0.7),
                )
                .unwrap(),
            ),
            1 => crate::draw::ellipse(&mut pb, cx, cy, size / 2.0, size * r(rng, 0.15, 0.5)),
            _ => {
                let p =
                    |rng: &mut Rng| (cx + r(rng, -0.5, 0.5) * size, cy + r(rng, -0.5, 0.5) * size);
                let (x, y) = p(rng);
                pb.move_to(x, y);
                for k in 0..5 {
                    let (x, y) = p(rng);
                    match k % 3 {
                        0 => pb.line_to(x, y),
                        1 => {
                            let (x1, y1) = p(rng);
                            pb.quad_to(x1, y1, x, y);
                        }
                        _ => {
                            let ((x1, y1), (x2, y2)) = (p(rng), p(rng));
                            pb.cubic_to(x1, y1, x2, y2, x, y);
                        }
                    }
                }
                pb.close();
            }
        }
        (pb.finish().unwrap().ts(), kind == 2 && rng.next() < 0.5)
    }

    fn spread(rng: &mut Rng) -> SpreadMode {
        match (rng.next() * 3.0) as u32 {
            0 => SpreadMode::Pad,
            1 => SpreadMode::Reflect,
            _ => SpreadMode::Repeat,
        }
    }

    #[derive(Default, Debug)]
    struct Tally {
        drawn: std::collections::BTreeMap<&'static str, usize>,
        nothing: usize,
        /// Drawn gradients with more than [`INLINE_STOPS`] intervals.
        many_stops: usize,
        /// Drawn, with the path's box leaving the pixmap (clipped: `crate::clip`).
        clipped: usize,
    }

    /// Draw `path` (user space, filled under `device`) with tiny-skia's `shader` and with
    /// `mine` (what this module made of the same factory call) on the same background, and
    /// assert the bytes are equal. Tallies what was drawn.
    #[allow(clippy::too_many_arguments)]
    fn check(
        case: &str,
        rng: &mut Rng,
        (w, h): (u32, u32),
        (path, even_odd): (&ts::Path, bool),
        device: Transform,
        shader: Option<ts::Shader<'static>>,
        mine: Option<Shader>,
        t: &mut Tally,
    ) {
        let Some(shader) = shader else {
            // tiny-skia makes no shader: the fill draws nothing. This module must not draw.
            assert!(
                mine.is_none(),
                "{case}: tiny-skia makes no shader, this module does"
            );
            t.nothing += 1;
            return;
        };
        let Some(mine) = mine else {
            // No shader here: tiny-skia's must draw nothing either (its `push_stages` fails on
            // a singular device-to-gradient transform).
            let bg = background(w, h, rng);
            let mut want = bg.clone();
            let ts_paint = ts::Paint {
                shader,
                anti_alias: true,
                ..ts::Paint::default()
            };
            want.fill_path(path, &ts_paint, ts::FillRule::Winding, device.ts(), None);
            assert!(
                want.data() == bg.data(),
                "{case}: tiny-skia draws a shader this module makes nothing of"
            );
            t.nothing += 1;
            return;
        };
        let (paint, name) = match mine {
            Shader::Solid(c) => {
                let ts::Shader::SolidColor(want) = shader else {
                    panic!("{case}: a solid colour where tiny-skia makes a gradient");
                };
                assert_eq!(c, want.own(), "{case}");
                (raster::Paint::Solid(c), "solid")
            }
            Shader::Gradient(g) => {
                let name = g.name();
                t.many_stops += usize::from(g.heap.is_some());
                (raster::Paint::Gradient(g), name)
            }
        };
        let bg = background(w, h, rng);
        let mut got = bg.clone();
        let Some(dev) = path.clone().transform(device.ts()) else {
            return;
        };
        raster::fill_path(
            &mut got.own_mut(),
            &(&dev).own(),
            even_odd,
            &paint,
            &mut |_| None,
        );
        let mut want = bg.clone();
        let ts_paint = ts::Paint {
            shader,
            anti_alias: true,
            ..ts::Paint::default()
        };
        let rule = if even_odd {
            ts::FillRule::EvenOdd
        } else {
            ts::FillRule::Winding
        };
        want.fill_path(path, &ts_paint, rule, device.ts(), None);
        if got.data() != want.data() {
            let (i, (a, b)) = got
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .zip(want.data().as_chunks::<4>().0)
                .enumerate()
                .find(|(_, (a, b))| a != b)
                .unwrap();
            panic!(
                "{case} ({name}): pixel ({}, {}) is {a:?}, tiny-skia's {b:?}",
                i % w as usize,
                i / w as usize
            );
        }
        *t.drawn.entry(name).or_default() += 1;
        let b = dev.bounds();
        if b.left() < 0.0 || b.top() < 0.0 || b.right() > w as f32 || b.bottom() > h as f32 {
            t.clipped += 1;
        }
    }

    fn ts_stops(stops: &[(f32, Color)]) -> Vec<ts::GradientStop> {
        stops
            .iter()
            .map(|&(o, c)| ts::GradientStop::new(o, c.ts()))
            .collect()
    }

    /// A user-space point near the shape at (`cx`, `cy`) of side `size`, or (now and then) far
    /// from it.
    fn near(rng: &mut Rng, cx: f32, cy: f32, size: f32) -> Point {
        let k = if rng.next() < 0.1 { 20.0 } else { 1.0 };
        Point::from_xy(cx + r(rng, -k, k) * size, cy + r(rng, -k, k) * size)
    }

    /// One random case's canvas, shape, device transform and gradient transform.
    fn setup(rng: &mut Rng, max: f32) -> ((u32, u32), (ts::Path, bool), Transform, Transform, f32) {
        let size = r(rng, 2.0, max);
        let side = (size * 2.0) as u32 + 8;
        let (w, h) = (side, side - 4);
        let device = random_transform(rng, false);
        // The shape's centre in user space lands on the canvas's centre, or (40%) anywhere on
        // and around it, so the shape crosses the pixmap's edges and is clipped (`crate::clip`).
        let (ax, ay) = if rng.next() < 0.4 {
            (r(rng, -0.2, 1.2) * w as f32, r(rng, -0.2, 1.2) * h as f32)
        } else {
            (w as f32 / 2.0, h as f32 / 2.0)
        };
        let c = device
            .invert()
            .map(|inv| {
                let mut p = [Point::from_xy(ax, ay)];
                inv.map_points(&mut p);
                p[0]
            })
            .unwrap();
        let scale = (device.sx * device.sy - device.kx * device.ky).abs().sqrt();
        let user = size / scale.max(0.1);
        let path = random_path(rng, c.x, c.y, user);
        let gt = if rng.next() < 0.3 {
            // objectBoundingBox: the unit square on the shape's box.
            let b = path.0.bounds();
            Transform::from_row(b.width(), 0.0, 0.0, b.height(), b.left(), b.top())
        } else {
            random_transform(rng, true)
        };
        ((w, h), path, device, gt, user)
    }

    fn linear_cases(seed: f64, count: usize, max: f32) -> Tally {
        let mut rng = Rng::new(seed);
        let mut t = Tally::default();
        for i in 0..count {
            let (wh, (path, eo), device, gt, user) = setup(&mut rng, max);
            let bbox = gt.sx != 1.0 && rng.next() < 0.5;
            let (c, size) = if bbox {
                (Point::from_xy(0.5, 0.5), 1.0)
            } else {
                let b = path.bounds();
                (
                    Point::from_xy(b.left() + b.width() / 2.0, b.top() + b.height() / 2.0),
                    user,
                )
            };
            let start = near(&mut rng, c.x, c.y, size);
            let end = match rng.next() {
                // Degenerate, near the threshold, short (many repeats) or ordinary.
                v if v < 0.05 => start,
                v if v < 0.1 => start + Point::from_xy(r(&mut rng, -1.0, 1.0) * 4e-5, 0.0),
                v if v < 0.2 => {
                    start
                        + at(
                            Point::from_xy(r(&mut rng, -1.0, 1.0), r(&mut rng, -1.0, 1.0)),
                            size * 0.02,
                        )
                }
                _ => near(&mut rng, c.x, c.y, size),
            };
            let stops = random_stops(&mut rng);
            let mode = spread(&mut rng);
            let shader = ts::LinearGradient::new(
                start.ts(),
                end.ts(),
                ts_stops(&stops),
                crate::draw::tests::ts_spread(mode),
                gt.ts(),
            );
            let mine = linear(start, end, &stops, mode, gt, device);
            let case =
                format!("linear case {i}: {start:?} {end:?} {mode:?} {gt:?} {device:?} {stops:?}");
            check(
                &case,
                &mut rng,
                wh,
                (&path, eo),
                device,
                shader,
                mine,
                &mut t,
            );
        }
        t
    }

    fn radial_cases(seed: f64, count: usize, max: f32) -> Tally {
        let mut rng = Rng::new(seed);
        let mut t = Tally::default();
        for i in 0..count {
            let (wh, (path, eo), device, gt, user) = setup(&mut rng, max);
            let bbox = gt.sx != 1.0 && rng.next() < 0.5;
            let (c, size) = if bbox {
                (Point::from_xy(0.5, 0.5), 1.0)
            } else {
                let b = path.bounds();
                (
                    Point::from_xy(b.left() + b.width() / 2.0, b.top() + b.height() / 2.0),
                    user,
                )
            };
            let end = near(&mut rng, c.x, c.y, size * 0.3);
            let r1 = match rng.next() {
                // Tiny (a strip, or nothing), on the thresholds, zero, ordinary.
                v if v < 0.05 => r(&mut rng, 0.0, 1e-4) * size,
                v if v < 0.08 => [DEGENERATE, NEARLY_ZERO][(rng.next() * 2.0) as usize],
                v if v < 0.1 => 0.0,
                _ => r(&mut rng, 0.05, 1.5) * size,
            };
            let a = r(&mut rng, 0.0, 6.3);
            let dir = Point::from_xy(a.cos(), a.sin());
            let start = match rng.next() {
                v if v < 0.15 => end,
                v if v < 0.2 => end + at(dir, r(&mut rng, 0.0, 6e-5)),
                v if v < 0.25 => end + at(dir, r(&mut rng, 3e-5, 5e-4)),
                // The focus on the circle (as far as rounding lets it).
                v if v < 0.4 => end + at(dir, r1),
                v if v < 0.45 => end + at(dir, r1 * (1.0 + r(&mut rng, -1.0, 1.0) * 1e-3)),
                // Inside, outside.
                v if v < 0.75 => end + at(dir, r1 * r(&mut rng, 0.0, 1.0)),
                _ => end + at(dir, r1 * r(&mut rng, 1.0, 3.0)),
            };
            let stops = random_stops(&mut rng);
            let mode = spread(&mut rng);
            let shader = ts::RadialGradient::new(
                start.ts(),
                0.0,
                end.ts(),
                r1,
                ts_stops(&stops),
                crate::draw::tests::ts_spread(mode),
                gt.ts(),
            );
            let mine = radial(start, end, r1, &stops, mode, gt, device);
            let case = format!(
                "radial case {i}: {start:?} {end:?} {r1} {mode:?} {gt:?} {device:?} {stops:?}"
            );
            check(
                &case,
                &mut rng,
                wh,
                (&path, eo),
                device,
                shader,
                mine,
                &mut t,
            );
        }
        t
    }

    /// Linear gradients (lowp), every spread, against tiny-skia's fill: random vectors (some
    /// degenerate, some just past the threshold, some short enough to repeat many times),
    /// 1 to 14 stops, gradient transforms from the identity to near singular and huge, on
    /// shapes under random device transforms.
    #[test]
    fn linear_matches_tiny_skia() {
        SKIPPED.set(0);
        let t = linear_cases(3.0, 6000, 60.0);
        println!("{t:?} skipped transform: {}", SKIPPED.get());
        assert!(t.many_stops > 200, "{t:?}");
        assert!(SKIPPED.get() > 25, "{}", SKIPPED.get());
        assert!(t.drawn["linear"] > 3000, "{t:?}");
        assert!(t.drawn["solid"] > 100, "{t:?}");
        assert!(t.clipped > 1000, "{t:?}");
    }

    /// Radial gradients with a focus (two-point conical from a point) against tiny-skia's fill:
    /// simple radials (lowp; the focus on, or within either threshold of, the centre), strips,
    /// and the focus inside, on and outside the circle, zero and tiny radii, every spread.
    #[test]
    fn radial_matches_tiny_skia() {
        SKIPPED.set(0);
        let t = radial_cases(5.0, 8000, 60.0);
        println!("{t:?} skipped transform: {}", SKIPPED.get());
        assert!(t.many_stops > 200, "{t:?}");
        assert!(SKIPPED.get() > 25, "{}", SKIPPED.get());
        for kind in [
            "radial",
            "strip",
            "focal on circle",
            "focal inside",
            "focal outside",
        ] {
            assert!(t.drawn.get(kind).is_some_and(|&n| n > 50), "{kind}: {t:?}");
        }
        assert!(t.clipped > 1000, "{t:?}");
    }

    /// The same on larger shapes, up to 600 pixels.
    #[test]
    fn large_gradients_match_tiny_skia() {
        let t = linear_cases(7.0, 150, 600.0);
        println!("{t:?}");
        let t = radial_cases(9.0, 200, 600.0);
        println!("{t:?}");
    }

    /// `crate::draw::fill` and `stroke` with gradient paints (linear and radial with a focus,
    /// every spread, opacity, user-space or bounding-box transforms) on rects (some covering the
    /// canvas), rounded rects, ellipses and paths, against tiny-skia's own fill and stroke of the
    /// same path and paint: the routing, the covering fill and the fallback.
    #[test]
    fn draw_matches_tiny_skia_with_gradients() {
        use crate::cmd::{DrawOpts, Paint as P, Segment, Shape, Spread, Stop, StrokeStyle};
        let mut rng = Rng::new(43.0);
        let (w, h) = (96u32, 72u32);
        let mut covered = 0;
        for i in 0..3000 {
            let shape = match i % 5 {
                0 => Shape::Rect {
                    x: r(&mut rng, -30.0, -0.1),
                    y: r(&mut rng, -30.0, -0.1),
                    w: r(&mut rng, 100.0, 140.0),
                    h: r(&mut rng, 75.0, 110.0),
                    rx: 0.0,
                },
                1 => Shape::Rect {
                    x: r(&mut rng, -10.0, 80.0),
                    y: r(&mut rng, -10.0, 60.0),
                    w: r(&mut rng, 0.0, 70.0),
                    h: r(&mut rng, 0.0, 60.0),
                    rx: r(&mut rng, -2.0, 12.0),
                },
                2 => Shape::Ellipse {
                    cx: r(&mut rng, 0.0, 96.0),
                    cy: r(&mut rng, 0.0, 72.0),
                    rx: r(&mut rng, 0.5, 40.0),
                    ry: r(&mut rng, 0.5, 40.0),
                },
                _ => {
                    let mut segments = Vec::new();
                    let mut p = || (r(&mut rng, 4.0, 92.0), r(&mut rng, 4.0, 68.0));
                    let (x, y) = p();
                    segments.push(Segment::MoveTo(x, y));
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
                    segments.push(Segment::Close);
                    Shape::Path {
                        segments,
                        fill_rule: if i % 2 == 0 {
                            crate::cmd::FillRule::EvenOdd
                        } else {
                            crate::cmd::FillRule::NonZero
                        },
                    }
                }
            };
            let n = 1 + (rng.next() * 6.0) as usize;
            let mut offsets: Vec<f32> = (0..n).map(|_| r(&mut rng, -0.2, 1.2)).collect();
            if rng.next() < 0.5 {
                offsets.sort_by(f32::total_cmp);
            }
            let opaque = rng.next() < 0.4;
            let stops: Vec<Stop> = offsets
                .iter()
                .map(|&offset| Stop {
                    offset,
                    color: [
                        rng.next() as f32,
                        rng.next() as f32,
                        rng.next() as f32,
                        if opaque { 1.0 } else { r(&mut rng, -0.1, 1.1) },
                    ],
                })
                .collect();
            let spread = match i % 3 {
                0 => Spread::Pad,
                1 => Spread::Reflect,
                _ => Spread::Repeat,
            };
            let transform = match (rng.next() * 3.0) as u32 {
                0 => None,
                1 => Some([60.0, 0.0, 0.0, 40.0, 10.0, 8.0]),
                _ => Some([
                    r(&mut rng, -2.0, 2.0),
                    r(&mut rng, -1.0, 1.0),
                    r(&mut rng, -1.0, 1.0),
                    r(&mut rng, -2.0, 2.0),
                    r(&mut rng, -20.0, 20.0),
                    r(&mut rng, -20.0, 20.0),
                ]),
            };
            let unit = transform.is_some_and(|m| m[0] == 60.0);
            let k = if unit { 1.0 } else { 90.0 };
            let pt = |rng: &mut Rng| (r(rng, -0.2, 1.2) * k, r(rng, -0.2, 1.2) * k);
            let paint = if rng.next() < 0.5 {
                let ((x1, y1), (x2, y2)) = (pt(&mut rng), pt(&mut rng));
                P::Linear {
                    x1,
                    y1,
                    x2: if i % 50 == 0 { x1 } else { x2 },
                    y2: if i % 50 == 0 { y1 } else { y2 },
                    spread,
                    transform,
                    stops,
                }
            } else {
                let ((cx, cy), (fx, fy)) = (pt(&mut rng), pt(&mut rng));
                let r = r(&mut rng, -0.1, 0.8) * k;
                let near = rng.next() < 0.3;
                P::Radial {
                    cx,
                    cy,
                    r,
                    fx: if near { cx } else { fx },
                    fy: if near { cy } else { fy },
                    spread,
                    transform,
                    stops,
                }
            };
            let opts = DrawOpts {
                opacity: if rng.next() < 0.7 {
                    1.0
                } else {
                    rng.next() as f32
                },
                ..DrawOpts::default()
            };
            let base = match i % 4 {
                0 => Transform::identity(),
                1 => Transform::from_row(0.5, 0.0, 0.0, 0.5, 0.25, 0.0),
                2 => Transform::from_row(1.0, 0.0, 0.0, 1.0, 0.0, 0.0),
                _ => Transform::from_row(0.9, 0.2, -0.1, 0.8, 10.0, 5.0),
            };
            let stroke = (i % 7 == 6).then(|| StrokeStyle {
                width: r(&mut rng, 1.5, 9.0),
                ..StrokeStyle::default()
            });
            let bg = background(w, h, &mut rng);
            let mut got = bg.clone();
            let mut want = bg.clone();
            let ts_paint = crate::draw::tests::ts_paint(&paint, opts.opacity);
            let path = crate::draw::path(&shape);
            match &stroke {
                Some(s) => {
                    crate::draw::stroke(&mut got.own_mut(), &shape, &paint, s, &opts, base);
                    if let (Some(path), Some(p)) = (path, ts_paint) {
                        let st = ts::Stroke {
                            width: s.width,
                            miter_limit: 4.0,
                            ..ts::Stroke::default()
                        };
                        want.stroke_path(&path.ts(), &p, &st, base.ts(), None);
                    }
                }
                None => {
                    crate::draw::fill(&mut got.own_mut(), &shape, &paint, &opts, base);
                    if let (Some(path), Some(p)) = (path, ts_paint) {
                        let rule = match &shape {
                            Shape::Path {
                                fill_rule: crate::cmd::FillRule::EvenOdd,
                                ..
                            } => ts::FillRule::EvenOdd,
                            _ => ts::FillRule::Winding,
                        };
                        want.fill_path(&path.ts(), &p, rule, base.ts(), None);
                    }
                }
            }
            covered += usize::from(i % 5 == 0);
            assert!(
                got.data() == want.data(),
                "case {i}: {shape:?} {paint:?} {opts:?}"
            );
        }
        assert!(covered > 500);
    }

    /// Far from a gradient, as a small gradient transform with a short vector or a tiny radius
    /// puts a fill: `t` reaching past 2^31 and to infinity (and NaN, where infinities meet), so
    /// the tile stages' `floor` and the pins meet values where tiny-skia's SIMD lanes differ by
    /// target. Every spread, linear and two-point conical, against tiny-skia's fill; and the
    /// cases must reach such `t` on many pixels, in both pipelines.
    ///
    /// On x86_64 it checks the SSE branches of `pin` and `floor_highp` (aarch64 and wasm32 run
    /// the others): `cargo test --release -p pigment-render --lib gradient::tests`.
    #[test]
    fn far_gradients_match_tiny_skia() {
        let mut rng = Rng::new(11.0);
        let mut t = Tally::default();
        let (mut far_lowp, mut far_highp) = (0usize, 0usize);
        for i in 0..3000 {
            let (w, h) = (40u32, 30u32);
            let k = 10f32.powf(r(&mut rng, -5.4, -2.0));
            // (tiny-skia inverts a determinant above about 1.5e-11: a scale down to 3.9e-6.)
            let a = r(&mut rng, 0.0, 6.3);
            let gt = Transform::from_row(
                k * a.cos(),
                k * a.sin(),
                -k * a.sin(),
                k * a.cos(),
                r(&mut rng, -30.0, 30.0),
                r(&mut rng, -30.0, 30.0),
            );
            let device = random_transform(&mut rng, false);
            let c = device
                .invert()
                .map(|inv| {
                    let mut p = [Point::from_xy(20.0, 15.0)];
                    inv.map_points(&mut p);
                    p[0]
                })
                .unwrap();
            let path = random_path(&mut rng, c.x, c.y, 12.0);
            // Gradient space: the canvas lies about 1 / k from the origin, give or take.
            let len = 10f32.powf(r(&mut rng, -4.4, 0.0));
            let p = |rng: &mut Rng| Point::from_xy(r(rng, -3.0, 3.0), r(rng, -3.0, 3.0));
            let (start, end) = (p(&mut rng), p(&mut rng));
            let stops = random_stops(&mut rng);
            let mode = match i % 3 {
                0 => SpreadMode::Pad,
                1 => SpreadMode::Reflect,
                _ => SpreadMode::Repeat,
            };
            let (shader, mine) = if i % 2 == 0 {
                let end = start + at(Point::from_xy(a.sin(), a.cos()), len);
                (
                    ts::LinearGradient::new(
                        start.ts(),
                        end.ts(),
                        ts_stops(&stops),
                        crate::draw::tests::ts_spread(mode),
                        gt.ts(),
                    ),
                    linear(start, end, &stops, mode, gt, device),
                )
            } else {
                // The focus just past `create`'s concentric threshold from the centre: the focal
                // matrix divides by that distance, and by `r1^2 - 1` with the focus near the
                // circle, or the strip's by the distance alone.
                let d = r(&mut rng, 2.5e-4, 2e-3);
                let end = start + at(Point::from_xy(a.cos(), a.sin()), d);
                let r1 = match rng.next() {
                    v if v < 0.3 => r(&mut rng, 0.0, 2e-4),
                    v if v < 0.7 => d * (1.0 + r(&mut rng, -0.01, 0.01)),
                    _ => d * r(&mut rng, 0.2, 3.0),
                };
                (
                    ts::RadialGradient::new(
                        start.ts(),
                        0.0,
                        end.ts(),
                        r1,
                        ts_stops(&stops),
                        crate::draw::tests::ts_spread(mode),
                        gt.ts(),
                    ),
                    radial(start, end, r1, &stops, mode, gt, device),
                )
            };
            if let Some(Shader::Gradient(g)) = &mine {
                for y in 0..h {
                    for x in 0..w {
                        let (v, _) = g.unit_t(x as f32 + 0.5, y as f32 + 0.5);
                        if v.is_nan() || v.abs() >= 2_147_483_648.0 {
                            *if g.highp {
                                &mut far_highp
                            } else {
                                &mut far_lowp
                            } += 1;
                        }
                    }
                }
            }
            let case = format!("far case {i}: {start:?} {end:?} {len} {mode:?} {gt:?} {device:?}");
            check(
                &case,
                &mut rng,
                (w, h),
                (&path.0, path.1),
                device,
                shader,
                mine,
                &mut t,
            );
        }
        println!("{t:?} far t: {far_lowp} lowp, {far_highp} highp pixels");
        assert!(
            far_lowp > 10_000 && far_highp > 10_000,
            "{far_lowp} {far_highp}"
        );
    }

    #[test]
    fn helpers_follow_the_target() {
        assert_eq!(pin(-0.5), 0.0);
        assert_eq!(pin(1.5), 1.0);
        assert_eq!(pin(0.25), 0.25);
        assert_eq!(floor_highp(-0.5), -1.0);
        assert_eq!(floor_highp(2.0), 2.0);
        assert_eq!(floor_highp(-3.0), -3.0);
    }
}
