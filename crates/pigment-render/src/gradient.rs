//! Pigment's own gradient shaders: tiny-skia 0.12's linear and two-point conical (radial)
//! gradients, copied so a fill through `crate::raster` draws the bytes tiny-skia's pipeline
//! writes. Round 16 (track S4) added them; before, every gradient but the simple radial
//! (`crate::raster::Radial`: focus on the centre, pad, up to 8 stops) went to tiny-skia.
//!
//! What is copied, step for step:
//! - the shader factories: `LinearGradient::new` (a degenerate vector paints a solid: the last
//!   stop's colour for pad, the stops' average for reflect and repeat) and `RadialGradient::new`
//!   with its `create` (concentric circles, the strip of equal radii, and the focal cases with
//!   `FocalData`: well behaved, focal on the circle, the focus outside it, swapped radii);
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
//! Anything else (a non-finite gradient transform, more than [`MAX_STOPS`] stops) is declined
//! and the caller draws with tiny-skia.
//!
//! Adapted from tiny-skia 0.12.0 (`shaders/gradient.rs`, `shaders/linear_gradient.rs`,
//! `shaders/radial_gradient.rs`, `pipeline/mod.rs`, `pipeline/blitter.rs`, `pipeline/lowp.rs`,
//! `pipeline/highp.rs`, `wide/`), https://github.com/linebender/tiny-skia, under the notice
//! quoted in `crate::raster`'s header (Copyright (c) 2011 Google Inc., Copyright (c) 2020
//! Yevhenii Reizner; BSD 3-clause).

use tiny_skia as ts;
use ts::{Color, Point, SpreadMode, Transform};

#[cfg(test)]
use crate::raster;
use crate::raster::{blend, div255};
use crate::simd::F4;

/// The most stops after tiny-skia adds its dummy first and last.
pub(crate) const MAX_STOPS: usize = 16;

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
    /// `xy_to_radius`, then `apply_concentric_scale_bias` with `(p0, p1)` (highp).
    Concentric(f32, f32),
    /// `xy_to_2pt_conical_strip` with `p0`, then `mask_2pt_conical_nan` (highp).
    Strip(f32),
    /// The focal stages (highp).
    Focal(Focal),
}

/// `FocalData` as `push_stages` turns it into stages.
#[derive(Clone, Copy)]
struct Focal {
    stage: Conical,
    /// `1 / r1` and `focal_x`.
    p0: f32,
    p1: f32,
    /// `mask_2pt_conical_degenerates` (not well behaved).
    degenerates: bool,
    negate: bool,
    compensate: bool,
    unswap: bool,
}

#[derive(Clone, Copy)]
enum Conical {
    OnCircle,
    WellBehaved,
    Smaller,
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
    /// Intervals: `t_values` (the first unused), factors and biases (straight RGBA).
    len: usize,
    t: [f32; MAX_STOPS + 1],
    f: [[f32; 4]; MAX_STOPS + 1],
    b: [[f32; 4]; MAX_STOPS + 1],
}

/// What a gradient factory makes: a solid colour (a degenerate gradient, or one stop), or a
/// shader. `None` from a factory: tiny-skia makes no shader (the fill draws nothing), or this
/// module declines it.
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
/// paints. `None` when it falls outside 0..1 (tiny-skia would panic unwrapping it).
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

/// `RadialGradient::new(start, r0, end, r1, stops, mode, gt)` (two-point conical) drawn with
/// `device`. `stops` as for [`linear`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn radial(
    start: Point,
    r0: f32,
    end: Point,
    r1: f32,
    stops: &[(f32, Color)],
    mode: SpreadMode,
    gt: Transform,
    device: Transform,
) -> Option<Shader> {
    if r0 < 0.0 || r1 < 0.0 {
        return None;
    }
    match stops {
        [] => return None,
        [s] => return Some(Shader::Solid(s.1)),
        _ => {}
    }
    gt.invert()?;
    let length = (start - end).length();
    if !length.is_finite() {
        return None;
    }
    // `new_radial_unchecked`: a simple radial on `start`.
    let simple = |stops: &[(f32, Color)]| {
        let inv = 1.0 / r1;
        let unit = Transform::from_translate(-start.x, -start.y).post_scale(inv, inv);
        Gradient::new(stops, mode, gt, device, unit, Kind::Radial).map(Shader::Gradient)
    };
    if length.abs() <= DEGENERATE {
        if (r0 - r1).abs() <= DEGENERATE {
            // An infinitely thin ring: the first colour, then the last past it.
            if mode == SpreadMode::Pad && r1 > DEGENERATE {
                let (first, last) = (stops[0].1, stops[stops.len() - 1].1);
                return simple(&[(0.0, first), (1.0, first), (1.0, last)]);
            }
            return None;
        }
        if r0.abs() <= DEGENERATE {
            return simple(stops);
        }
    }
    // `create`.
    let (c0, c1) = (start, end);
    let (kind, unit) = if nearly_zero((c0 - c1).length()) {
        if nearly_zero(r0.max(r1)) || (r0 - r1).abs() <= NEARLY_ZERO {
            return None;
        }
        // Concentric: a radial, scaled and biased so `t` is 0 at `r0` and 1 at `r1`.
        let scale = 1.0 / r0.max(r1);
        let unit = Transform::from_translate(-c1.x, -c1.y).post_scale(scale, scale);
        let kind = if r0 == 0.0 {
            Kind::Radial
        } else {
            let d = r1 - r0;
            Kind::Concentric(r0.max(r1) / d, -r0 / d)
        };
        (kind, unit)
    } else {
        let mut m = poly_to_poly(c0, c1, Point::from_xy(0.0, 0.0), Point::from_xy(1.0, 0.0))?;
        let d_center = (c0 - c1).length();
        if nearly_zero(r0 - r1) {
            let scaled_r0 = r0 / d_center;
            (Kind::Strip(scaled_r0 * scaled_r0), m)
        } else {
            let f = focal(r0 / d_center, r1 / d_center, &mut m)?;
            (Kind::Focal(f), m)
        }
    };
    Gradient::new(stops, mode, gt, device, unit, kind).map(Shader::Gradient)
}

/// `FocalData::set` on `matrix`, then the stages `push_stages` picks for it.
fn focal(mut r0: f32, mut r1: f32, matrix: &mut Transform) -> Option<Focal> {
    let mut swapped = false;
    let mut focal_x = r0 / (r0 - r1);
    if nearly_zero(focal_x - 1.0) {
        *matrix = matrix.post_translate(-1.0, 0.0).post_scale(-1.0, 1.0);
        std::mem::swap(&mut r0, &mut r1);
        focal_x = 0.0;
        swapped = true;
    }
    let to_focal = poly_to_poly(
        Point::from_xy(focal_x, 0.0),
        Point::from_xy(1.0, 0.0),
        Point::from_xy(0.0, 0.0),
        Point::from_xy(1.0, 0.0),
    )?;
    *matrix = matrix.post_concat(to_focal);
    let r1 = r1 / (1.0 - focal_x).abs();
    let on_circle = nearly_zero(1.0 - r1);
    if on_circle {
        *matrix = matrix.post_scale(0.5, 0.5);
    } else {
        *matrix = matrix.post_scale(r1 / (r1 * r1 - 1.0), 1.0 / (r1 * r1 - 1.0).abs().sqrt());
    }
    let k = (1.0 - focal_x).abs();
    *matrix = matrix.post_scale(k, k);
    let well_behaved = !on_circle && r1 > 1.0;
    Some(Focal {
        stage: if on_circle {
            Conical::OnCircle
        } else if well_behaved {
            Conical::WellBehaved
        } else if swapped || (1.0 - focal_x) < 0.0 {
            Conical::Smaller
        } else {
            Conical::Greater
        },
        p0: 1.0 / r1,
        p1: focal_x,
        degenerates: !well_behaved,
        negate: (1.0 - focal_x) < 0.0,
        compensate: !nearly_zero(focal_x),
        unswap: swapped,
    })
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
    /// singular transform) or this module declines (more than [`MAX_STOPS`] stops with the
    /// dummies, a non-finite transform).
    fn new(
        stops: &[(f32, Color)],
        mode: SpreadMode,
        gt: Transform,
        device: Transform,
        points_to_unit: Transform,
        kind: Kind,
    ) -> Option<Gradient> {
        // Dummy first and last stops, so the positions span 0..1.
        let mut st = [(0f32, Color::TRANSPARENT); MAX_STOPS];
        let mut n = 0;
        let mut push = |s: (f32, Color)| {
            *st.get_mut(n)? = s;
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
            Kind::Concentric(..) => (true, false),
            Kind::Strip(_) => (true, true),
            Kind::Focal(f) => (true, f.degenerates),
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
            t: [0.0; MAX_STOPS + 1],
            f: [[0.0; 4]; MAX_STOPS + 1],
            b: [[0.0; 4]; MAX_STOPS + 1],
        };
        if n == 2 {
            // `evenly_spaced_2_stop_gradient`: one interval.
            let (c0, c1) = (rgba(st[0].1), rgba(st[1].1));
            g.f[0] = std::array::from_fn(|k| c1[k] - c0[k]);
            g.b[0] = c0;
            g.len = 1;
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

        // `Shader::transform` (the painter's, for a fill with a transform), then
        // `push_stages`: the inverse, then `points_to_unit`. A non-finite result skips the
        // `transform` stage in tiny-skia; that is declined here.
        let gt = if device.is_identity() {
            gt
        } else {
            gt.post_concat(device)
        };
        let ts = gt.invert()?.post_concat(points_to_unit);
        if !ts.is_finite() {
            return None;
        }
        g.ts = (!ts.is_identity()).then_some(ts);
        Some(g)
    }

    /// `t` at the device point (`x`, `y`), a pixel centre, after the tile stage, and whether
    /// the vector mask keeps it.
    #[inline(always)]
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
    #[inline(always)]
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
            Kind::Concentric(p0, p1) => (x * x + y * y).sqrt() * p0 + p1,
            Kind::Strip(p0) => {
                let t = x + (p0 - y * y).sqrt();
                // `mask_2pt_conical_nan`.
                keep = !t.is_nan();
                if keep { t } else { 0.0 }
            }
            Kind::Focal(f) => {
                let mut t = match f.stage {
                    Conical::OnCircle => x + y * y / x,
                    Conical::WellBehaved => (x * x + y * y).sqrt() - x * f.p0,
                    Conical::Greater => (x * x - y * y).sqrt() - x * f.p0,
                    Conical::Smaller => -(x * x - y * y).sqrt() - x * f.p0,
                };
                if f.degenerates {
                    // `mask_2pt_conical_degenerates`.
                    keep = t > 0.0;
                    if !keep {
                        t = 0.0;
                    }
                }
                if f.negate {
                    t = -t;
                }
                if f.compensate {
                    t += f.p1;
                }
                if f.unswap {
                    t = 1.0 - t;
                }
                t
            }
        };
        (t, keep)
    }

    /// The interval `t` falls in: how many stops it has passed.
    #[inline(always)]
    fn interval(&self, t: f32) -> usize {
        let mut idx = 0;
        for &tt in &self.t[1..self.len] {
            idx += usize::from(t >= tt);
        }
        idx
    }

    /// The lowp pipeline's premultiplied colour (0..255 in 16-bit lanes) at (`x`, `y`).
    #[inline(always)]
    fn lowp(&self, x: f32, y: f32) -> [u16; 4] {
        let (t, _) = self.t(x, y);
        let i = self.interval(t);
        let (f, b) = (&self.f[i], &self.b[i]);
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
    fn highp(&self, x: f32, y: f32) -> [f32; 4] {
        let (t, keep) = self.t(x, y);
        let i = self.interval(t);
        let (f, b) = (&self.f[i], &self.b[i]);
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
    #[inline(always)]
    pub(crate) fn blend(&self, p: &mut [u8; 4], x: f32, y: f32, a: u8) {
        if self.highp {
            over_highp(p, self.highp(x, y), a);
        } else {
            blend(p, self.lowp(x, y), self.opaque, a);
        }
    }

    /// Blend the gradient at full coverage onto `px`, pixels `x0`, `x0 + 1`, ... of the row
    /// `row`. The lowp pipeline runs four pixels at a time ([`Gradient::over4`]).
    pub(crate) fn span(&self, px: &mut [[u8; 4]], x0: usize, row: usize) {
        let y = row as f32 + 0.5;
        if self.highp {
            for (k, p) in (x0..).zip(px) {
                over_highp(p, self.highp(k as f32 + 0.5, y), 255);
            }
            return;
        }
        let (quads, tail) = px.as_chunks_mut::<4>();
        for (k, q) in quads.iter_mut().enumerate() {
            let x = x0 + k * 4;
            if !self.over4(q, x, y) {
                for (j, p) in q.iter_mut().enumerate() {
                    blend(p, self.lowp((x + j) as f32 + 0.5, y), self.opaque, 255);
                }
            }
        }
        let x = x0 + quads.len() * 4;
        for (k, p) in (x..).zip(tail) {
            blend(p, self.lowp(k as f32 + 0.5, y), self.opaque, 255);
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
    fn over4(&self, q: &mut [[u8; 4]; 4], x0: usize, y: f32) -> bool {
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
            let i = self.interval(t);
            let mut c = F4::splat(t)
                .mul(F4::load(&self.f[i]))
                .add(F4::load(&self.b[i]))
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
pub(crate) fn fill_cover(pm: &mut ts::PixmapMut, g: &Gradient) {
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
mod tests {
    use super::*;
    use crate::rng::Rng;

    impl Gradient {
        /// The kind's name, and the pipeline, for the tests' tallies.
        fn name(&self) -> &'static str {
            match self.kind {
                Kind::Linear => "linear",
                Kind::Radial => "radial",
                Kind::Concentric(..) => "concentric",
                Kind::Strip(_) => "strip",
                Kind::Focal(f) => match f.stage {
                    Conical::OnCircle => "focal on circle",
                    Conical::WellBehaved => "focal inside",
                    Conical::Greater => "focal outside",
                    Conical::Smaller => "focal swapped",
                },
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

    /// 1 to 14 stops (mostly 2 to 5): offsets inside 0..1 or on its ends, some equal (hard
    /// stops), colours repeated now and then, alphas opaque, random or zero.
    fn random_stops(rng: &mut Rng) -> Vec<(f32, Color)> {
        let n = match rng.next() {
            v if v < 0.05 => 1,
            v if v < 0.8 => 2 + (rng.next() * 4.0) as usize,
            _ => 6 + (rng.next() * 9.0) as usize,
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
    /// gradients) near singular or huge.
    fn random_transform(rng: &mut Rng, wild: bool) -> Transform {
        let (s1, s2, a) = (r(rng, 0.3, 2.5), r(rng, 0.3, 2.5), r(rng, 0.0, 6.3));
        let (tx, ty) = (r(rng, -20.0, 20.0), r(rng, -20.0, 20.0));
        match (rng.next() * if wild { 8.0 } else { 6.0 }) as u32 {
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
            _ => {
                let k = 10f32.powf(r(rng, 2.0, 7.0));
                Transform::from_row(k, r(rng, -1.0, 1.0), 0.0, k * 0.5, tx * k, ty)
            }
        }
    }

    /// A random closed path in user space around (`cx`, `cy`), about `size` across: a rect, an
    /// ellipse, or a polygon with curves (non-zero or even-odd).
    fn random_path(rng: &mut Rng, cx: f32, cy: f32, size: f32) -> (ts::Path, bool) {
        let mut pb = ts::PathBuilder::new();
        let kind = (rng.next() * 3.0) as u32;
        match kind {
            0 => pb.push_rect(
                ts::Rect::from_xywh(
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
        (pb.finish().unwrap(), kind == 2 && rng.next() < 0.5)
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
        declined: usize,
        not_contained: usize,
        nothing: usize,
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
            t.declined += 1;
            return;
        };
        let (paint, name) = match mine {
            Shader::Solid(c) => {
                let ts::Shader::SolidColor(want) = shader else {
                    panic!("{case}: a solid colour where tiny-skia makes a gradient");
                };
                assert_eq!(c, want, "{case}");
                (raster::Paint::Solid(c), "solid")
            }
            Shader::Gradient(g) => {
                let name = g.name();
                (raster::Paint::Gradient(g), name)
            }
        };
        let bg = background(w, h, rng);
        let mut got = bg.clone();
        let Some(dev) = path.clone().transform(device) else {
            return;
        };
        if !raster::fill_path(&mut got.as_mut(), &dev, even_odd, &paint) {
            t.not_contained += 1;
            assert!(got.data() == bg.data(), "{case}: declined after drawing");
            return;
        }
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
        want.fill_path(path, &ts_paint, rule, device, None);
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
    }

    fn ts_stops(stops: &[(f32, Color)]) -> Vec<ts::GradientStop> {
        stops
            .iter()
            .map(|&(o, c)| ts::GradientStop::new(o, c))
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
        // The shape's centre in user space lands on the canvas's centre.
        let c = device
            .invert()
            .map(|inv| {
                let mut p = [Point::from_xy(w as f32 / 2.0, h as f32 / 2.0)];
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
            let shader = ts::LinearGradient::new(start, end, ts_stops(&stops), mode, gt);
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
                v if v < 0.05 => r(&mut rng, 0.0, 1e-4) * size,
                v if v < 0.1 => 0.0,
                _ => r(&mut rng, 0.05, 1.5) * size,
            };
            let r0 = match rng.next() {
                v if v < 0.6 => 0.0,
                v if v < 0.7 => r1,
                v if v < 0.75 => r1 + r(&mut rng, -1.0, 1.0) * 1e-4,
                _ => r(&mut rng, 0.0, 1.5) * size,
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
            let shader = ts::RadialGradient::new(start, r0, end, r1, ts_stops(&stops), mode, gt);
            let mine = radial(start, r0, end, r1, &stops, mode, gt, device);
            let case = format!(
                "radial case {i}: {start:?} {r0} {end:?} {r1} {mode:?} {gt:?} {device:?} {stops:?}"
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
        let t = linear_cases(3.0, 6000, 60.0);
        println!("{t:?}");
        assert!(t.drawn["linear"] > 3000, "{t:?}");
        assert!(t.drawn["solid"] > 100, "{t:?}");
    }

    /// Two-point conical gradients against tiny-skia's fill: simple radials (lowp), concentric
    /// circles, strips, and the focus inside, on and outside the circle, coincident and nearly
    /// coincident centres, zero and tiny radii, every spread.
    #[test]
    fn radial_matches_tiny_skia() {
        let t = radial_cases(5.0, 8000, 60.0);
        println!("{t:?}");
        for kind in [
            "radial",
            "concentric",
            "strip",
            "focal on circle",
            "focal inside",
            "focal outside",
            "focal swapped",
        ] {
            assert!(t.drawn.get(kind).is_some_and(|&n| n > 50), "{kind}: {t:?}");
        }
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
            let ts_paint = crate::draw::ts_paint(&paint, opts.opacity);
            let path = crate::draw::path(&shape);
            match &stroke {
                Some(s) => {
                    crate::draw::stroke(&mut got.as_mut(), &shape, &paint, s, &opts, base);
                    if let (Some(path), Some(p)) = (path, ts_paint) {
                        let st = ts::Stroke {
                            width: s.width,
                            miter_limit: 4.0,
                            ..ts::Stroke::default()
                        };
                        want.stroke_path(&path, &p, &st, base, None);
                    }
                }
                None => {
                    crate::draw::fill(&mut got.as_mut(), &shape, &paint, &opts, base);
                    if let (Some(path), Some(p)) = (path, ts_paint) {
                        let rule = match &shape {
                            Shape::Path {
                                fill_rule: crate::cmd::FillRule::EvenOdd,
                                ..
                            } => ts::FillRule::EvenOdd,
                            _ => ts::FillRule::Winding,
                        };
                        want.fill_path(&path, &p, rule, base, None);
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
                    ts::LinearGradient::new(start, end, ts_stops(&stops), mode, gt),
                    linear(start, end, &stops, mode, gt, device),
                )
            } else if i % 4 == 1 {
                let r0 = if rng.next() < 0.3 { len * 0.5 } else { 0.0 };
                (
                    ts::RadialGradient::new(start, r0, end, len, ts_stops(&stops), mode, gt),
                    radial(start, r0, end, len, &stops, mode, gt, device),
                )
            } else {
                // Concentric rings of nearly equal radii: the scale-bias stage multiplies the
                // radius by up to 4096.
                let (r1, e) = (r(&mut rng, 0.5, 2.0), r(&mut rng, 2.5e-4, 2e-3));
                let r0 = if rng.next() < 0.5 { r1 - e } else { r1 + e };
                (
                    ts::RadialGradient::new(start, r0, start, r1, ts_stops(&stops), mode, gt),
                    radial(start, r0, start, r1, &stops, mode, gt, device),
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
