//! Fast quality: content that will be blurred is computed on a coarse grid.
//!
//! Content blurred with deviation σ (device pixels) is computed on a grid of step
//! `s = clamp(round(0.75 σ), 1, 16)` ([`step`]), per layer, anchored to scene coordinates (cell
//! edges at scene multiples of `s`, so a crop computes the same cells as the full scene), blurred
//! there with `σ / s`, and upsampled (Catmull-Rom). Masks and everything after the blur run at
//! full resolution. A layer whose content is one flat colour times coverage keeps alpha only and
//! blurs one channel. Arithmetic is f32 instead of resvg's 8-bit steps (the 8-bit truncations of
//! the noise pipeline, and the 8-bit linearRGB to sRGB conversion, are kept: they shift the
//! result visibly).
//!
//! The grid blur copies resvg's box blur (σ >= 2): its five box passes, each turned into a box of
//! the same variance in cells, with the cells outside the layer box cleared after each pass the
//! way resvg pads each pass with transparent pixels (`grid_blur`). Near the box edge the cells
//! are then extended past it (`extend_edges`) so the upsampling does not lean on those zeros.
//!
//! - Groups with a blur whose step is above 1: the children are drawn straight into the grid (at
//!   up to 4 x 4 pixels per cell, then averaged) when nothing in them depends on the device pixel
//!   grid, else drawn at full resolution and averaged down. Cells half outside the layer box
//!   count only the part inside it. The colour space conversion runs on the drawing, the colour
//!   matrix on the grid, the conversion back to sRGB after upsampling. Where the layer box cuts
//!   content and sigma is under 40, a strip about 3 sigma wide along that edge is made at full
//!   resolution as Exact makes it and replaces the grid's pixels (`cut_strips`). linearRGB groups
//!   with more than one colour run as Exact (see `coarse`).
//! - Noise layers: per layer, the step of its blur. The shape's alpha is drawn once (on the grid
//!   of the steps' common divisor, summed into the others; a shape of radial-gradient blobs is
//!   evaluated directly instead, `blob_alpha`, on a coarser grid where its gradients allow,
//!   `mask_step`, and interpolated onto that one), the turbulence is computed per cell (only
//!   where the shape shows), the colour matrix and the arithmetic composite per cell, the blur on
//!   the grid; the merge, the conversion to sRGB and the composite run per output pixel.
//!   Layers whose step is 1 (blur under 2, resvg's recursive blur, or none) are made as Exact
//!   makes them (`effects::exact_layers`). A layer whose blur reaches content the noise box cuts
//!   is divided by the box's blurred profile on the grid and multiplied back by it per pixel
//!   (`normalise_edges`), so resvg's falloff at the cut lands on the right pixels. Where the
//!   noise's alpha is low, resvg's premultiplied 8-bit round trip makes pixel-wide specks: those
//!   cells take 2 x 2 samples with the round trip (`noise_grid`). A noise box under 4 cells
//!   across runs as Exact (`too_narrow`). A layer whose colour matrix gives one flat colour keeps
//!   alpha only, and its colour is taken down by what resvg's separate truncation of each colour
//!   channel costs (`trunc_loss`).

use crate::geom;

use crate::blur::{self, cols, rows};
use crate::cmd::{
    ColorSpace, GroupOpts, NoiseKind, NoiseLayer, NoiseLayersOpts, NoiseSource, Op, Paint,
};
use crate::draw;
use crate::layer::{self, Pool};
use crate::profile::{self, Stage};
use crate::render::{Bounds, Ctx, Error, Target, draw_ops};
use crate::simd::F4;
use crate::simd::lanes::{M4, V4};
use crate::turb::{ExactParams, ExactTurbulence, Turbulence};

/// Drawing pixels per cell side when content is drawn straight into a grid.
const SUPERSAMPLE: usize = 4;

/// The largest grid step.
pub(crate) const MAX_STEP: usize = 16;

/// Turbo: the least blur (device pixels) of a group layer put on a grid coarser than
/// [`MAX_STEP`], up to [`TURBO_MAX_STEP`] (the nebula's haze, sigma 194 at 1080p and about 119 at
/// 1179 x 2556). Round 9 measured steps of sigma / 4 failing groups at sigma 24 to 40 only; at
/// sigma 49 (the nebula's thumbnail) step 32 cost 0.35 dB, so it stays at [`MAX_STEP`] there
/// (track TC's measurements, Task 11 round 14).
const TURBO_WIDE_SIGMA: f32 = 96.0;

/// See [`TURBO_WIDE_SIGMA`].
const TURBO_MAX_STEP: usize = 32;

/// The grid step for content blurred with deviation `sigma` (device pixels).
pub(crate) fn step(sigma: f32) -> usize {
    let s = (0.75 * sigma).round();
    if s.is_nan() {
        1
    } else {
        s.clamp(1.0, MAX_STEP as f32) as usize
    }
}

/// Whether a group's blur runs on a coarse grid in Fast (and Turbo). Not when its step is 1, and
/// in Fast not for a linearRGB group whose content is more than one flat colour: resvg rounds to
/// 8 bits after each of its ten box passes, and in linearRGB a channel that is near black (a few
/// levels) comes back to sRGB in steps of about 13 levels, which a float blur on a grid does not
/// copy (even per-pass rounding of the cells does not: a cell is not a pixel). Such groups are
/// drawn as Exact draws them. Flat colour layers keep their colour and only blur alpha, so the
/// steps do not arise.
///
/// Turbo puts those on the grid too (milestone 3): the full-resolution blur of a share card's
/// aurora, mesh or glass layers is 15 to 30 ms a strip, the grid's well under one. Measured
/// against resvg, spirograph, frutiger-aero and mesh-gradient still meet the bar; cutting-mat's
/// near-black mat moves by a level or two over 14% of its pixels (it met the bar only without
/// text at 1200x630, and has text), and aurora (which did not meet it) moves further from it.
pub(crate) fn coarse(opts: &GroupOpts, children: &[Op], turbo: bool) -> bool {
    let grid = opts.blur >= blur::MIN_SIGMA && step(opts.blur) > 1;
    let flat = opts.color_matrix.is_none() && flat_color(children).is_some();
    grid && (opts.color_space != ColorSpace::Linear || flat || turbo)
}

/// A grid of `gw` x `gh` cells of `s` device pixels; cell (i, j) covers device x from
/// `x0 + i s` to `x0 + (i + 1) s` (and likewise y).
#[derive(Clone, Copy, Debug)]
struct Grid {
    x0: f64,
    y0: f64,
    s: usize,
    gw: usize,
    gh: usize,
}

impl Grid {
    /// The cells (anchored at `anchor`, the device position of scene point (0, 0)) that cover `b`,
    /// plus one on each side.
    fn covering(b: Bounds, s: usize, anchor: (f32, f32)) -> Grid {
        let sf = s as f64;
        let (ax, ay) = (f64::from(anchor.0), f64::from(anchor.1));
        // One empty cell past each side: the blur spreads into it as it would past the layer
        // box, so upsampling near the box edge interpolates the falloff instead of clamping.
        let kx0 = ((b.x0 as f64 - ax) / sf).floor() - 1.0;
        let kx1 = ((b.x1 as f64 - ax) / sf).ceil() + 1.0;
        let ky0 = ((b.y0 as f64 - ay) / sf).floor() - 1.0;
        let ky1 = ((b.y1 as f64 - ay) / sf).ceil() + 1.0;
        Grid {
            x0: ax + kx0 * sf,
            y0: ay + ky0 * sf,
            s,
            gw: ((kx1 - kx0) as usize).max(1),
            gh: ((ky1 - ky0) as usize).max(1),
        }
    }

    fn len(&self) -> usize {
        self.gw * self.gh
    }
}

/// The share of each of `n` cells (from device `origin`, `s` wide) inside device `lo..hi`.
fn cover(origin: f64, s: usize, n: usize, lo: i64, hi: i64) -> Vec<f32> {
    let sf = s as f64;
    (0..n)
        .map(|i| {
            let c0 = origin + i as f64 * sf;
            let inside = (c0 + sf).min(hi as f64) - c0.max(lo as f64);
            (inside.max(0.0) / sf) as f32
        })
        .collect()
}

/// An interpolation tap: four cells and their weights.
#[derive(Clone, Copy, Debug)]
struct Tap {
    i: [u32; 4],
    w: [f32; 4],
}

impl Tap {
    #[inline(always)]
    fn apply(&self, p: &[f32]) -> f32 {
        let i = self.i.map(|v| v as usize);
        p[i[0]] * self.w[0] + p[i[1]] * self.w[1] + p[i[2]] * self.w[2] + p[i[3]] * self.w[3]
    }
}

/// Taps that repeat with a period of `period` outputs (a layer whose step `s` is a whole number
/// of the target's `k`, period `s / k`; or an odd step on 2 pixel cells, period `s`): for each
/// phase, the longest run of outputs `p + m period` whose taps are the same weights, bit for bit,
/// on cells `adv` further along per step of `m` (1, or 2 for an odd step). Over such a run four
/// outputs read four consecutive cells per tap (every other one of eight when `adv` is 2), so
/// they are made with vector loads.
struct Phases {
    period: usize,
    adv: usize,
    runs: Vec<Run>,
}

/// One phase's run (see [`Phases`]): outputs `p + m period` for `m` in `m0..m1`, whose tap `k`
/// reads cell `i[k] + (m - m0) adv` with weight `w[k]`.
struct Run {
    p: usize,
    m0: usize,
    m1: usize,
    i: [usize; 4],
    w: [F4; 4],
}

impl Phases {
    /// The phases of `taps` for a layer of step `s` on a target of `k` pixels a value, when they
    /// repeat (see [`Phases`]).
    fn of(taps: &[Tap], s: usize, k: usize) -> Option<Phases> {
        let g = gcd(s, k);
        let (period, adv) = (s / g, k / g);
        (adv <= 2).then(|| Phases::new(taps, period, adv))
    }

    fn new(taps: &[Tap], period: usize, adv: usize) -> Phases {
        let mut runs = Vec::with_capacity(period);
        for p in 0..period.min(taps.len()) {
            let n = (taps.len() - p).div_ceil(period);
            let at = |m: usize| &taps[p + m * period];
            let (mut best, mut start) = ((0, 0), 0);
            for m in 1..=n {
                let next = m < n && {
                    let (a, b) = (at(m - 1), at(m));
                    (0..4).all(|k| {
                        b.i[k] as usize == a.i[k] as usize + adv
                            && b.w[k].to_bits() == a.w[k].to_bits()
                    })
                };
                if !next {
                    if m - start > best.1 - best.0 {
                        best = (start, m);
                    }
                    start = m;
                }
            }
            let t = at(best.0);
            runs.push(Run {
                p,
                m0: best.0,
                m1: best.1,
                i: t.i.map(|v| v as usize),
                w: t.w.map(F4::splat),
            });
        }
        Phases { period, adv, runs }
    }

    /// `out[x] = taps[x].apply(row)` for `x` in `s0..s1`, bit for bit: the runs four outputs at
    /// a time, with the same products summed in the same order as [`Tap::apply`], the rest one
    /// at a time.
    fn apply(&self, taps: &[Tap], row: &[f32], out: &mut [f32], s0: usize, s1: usize) {
        let pd = self.period;
        // Outputs of each phase not in its run, below and above it.
        for r in &self.runs {
            // `m` with `p + m pd` in `s0..s1`.
            let lo = s0.saturating_sub(r.p).div_ceil(pd);
            let hi = s1.saturating_sub(r.p).div_ceil(pd);
            let (a, b) = (lo.max(r.m0), hi.min(r.m1));
            let one = |m: usize, out: &mut [f32]| {
                let x = r.p + m * pd;
                out[x] = taps[x].apply(row);
            };
            for m in lo..a.min(hi) {
                one(m, out);
            }
            for m in b.max(lo)..hi {
                one(m, out);
            }
            if a >= b {
                continue;
            }
            // Four outputs at a time: tap `k` reads cells `i[k] + (m - m0) adv` on, four at a
            // time, and the outputs are `pd` apart from `p + a pd`.
            let mut at = r.p + a * pd;
            let mut store = |v: F4| {
                let v = v.to_array();
                let o = &mut out[at..=at + 3 * pd];
                o[0] = v[0];
                o[pd] = v[1];
                o[2 * pd] = v[2];
                o[3 * pd] = v[3];
                at += 4 * pd;
            };
            let sum = |c: [F4; 4]| {
                c[0].mul(r.w[0])
                    .add(c[1].mul(r.w[1]))
                    .add(c[2].mul(r.w[2]))
                    .add(c[3].mul(r.w[3]))
            };
            let first = r.i.map(|i| i + (a - r.m0) * self.adv);
            let n = if self.adv == 1 {
                let n = (b - a) / 4 * 4;
                let cells = first.map(|f| row[f..][..n].as_chunks::<4>().0);
                for j in 0..n / 4 {
                    store(sum(cells.map(|c| F4::load(&c[j]))));
                }
                n
            } else {
                // Eight cells per four outputs, all inside the row.
                let room = first.iter().map(|&f| row.len() - f).min().unwrap_or(0);
                let n = ((b - a) / 4).min(room / 8) * 4;
                let cells = first.map(|f| row[f..][..2 * n].as_chunks::<8>().0);
                for j in 0..n / 4 {
                    store(sum(cells.map(|c| F4::evens(&c[j]))));
                }
                n
            };
            for m in a + n..b {
                one(m, out);
            }
        }
    }
}

/// Catmull-Rom taps at device positions `centres` over `n` cell centres (cell `i` centred at
/// `origin + (i + 0.5) s`); cells past the ends repeat the end cell. A cubic, not bilinear: the
/// grid is about one blur deviation per cell, where a straight line between cells is visibly
/// off on blurred edges.
fn taps(origin: f64, s: usize, n: usize, centres: impl Iterator<Item = f64>) -> Vec<Tap> {
    let last = n as i64 - 1;
    centres
        .map(|c| {
            let g = (c - origin) / s as f64 - 0.5;
            let i = g.floor();
            let t = (g - i) as f32;
            let i = i as i64;
            let (t2, t3) = (t * t, t * t * t);
            let w = [
                (-t3 + 2.0 * t2 - t) * 0.5,
                (3.0 * t3 - 5.0 * t2 + 2.0) * 0.5,
                (-3.0 * t3 + 4.0 * t2 + t) * 0.5,
                (t3 - t2) * 0.5,
            ];
            let at = |k: i64| (i + k).max(0).min(last.max(0)) as u32;
            Tap {
                i: [at(-1), at(0), at(1), at(2)],
                w,
            }
        })
        .collect()
}

/// Whether `ops` can be drawn at the grid's scale: nothing in them is tied to the device pixel
/// grid (blurs and colour matrices, noise, grain) or placed in device pixels (externals).
fn scalable(ops: &[Op]) -> bool {
    ops.iter().all(|op| match op {
        Op::Fill { .. } | Op::Stroke { .. } => true,
        Op::Group {
            opts,
            mask,
            children,
        } => {
            !layer::has_effects(opts) && mask.as_deref().is_none_or(scalable) && scalable(children)
        }
        _ => false,
    })
}

/// The one colour (straight sRGB 0..1) every leaf of `ops` paints with, if there is one: the
/// layer is then that colour times its alpha.
fn flat_color(ops: &[Op]) -> Option<[f32; 3]> {
    fn walk(ops: &[Op], c: &mut Option<[f32; 3]>) -> bool {
        for op in ops {
            match op {
                Op::Fill {
                    paint: Paint::Solid(col),
                    ..
                }
                | Op::Stroke {
                    paint: Paint::Solid(col),
                    ..
                } => {
                    let rgb = [draw::unit(col[0]), draw::unit(col[1]), draw::unit(col[2])];
                    match c {
                        None => *c = Some(rgb),
                        Some(p) if *p == rgb => {}
                        Some(_) => return false,
                    }
                }
                Op::Group { opts, children, .. } if opts.color_matrix.is_none() => {
                    if !walk(children, c) {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        true
    }
    let mut c = None;
    if walk(ops, &mut c) { c } else { None }
}

/// `ops` drawn into the grid as premultiplied 0..1 planes, `[a]` when `alpha_only` else
/// `[r, g, b, a]`, each cell counting only its part inside `b`. `full` caches a full resolution
/// drawing of `ops` over `b` between calls (for content that cannot be drawn scaled). With
/// `rows`, only the cell rows `j0..j1` are drawn (a strip's, [`strip_cells`]); the rest stay 0.
#[allow(clippy::too_many_arguments)]
fn grid_planes(
    ops: &[Op],
    g: &Grid,
    b: Bounds,
    user: geom::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
    alpha_only: bool,
    linear: bool,
    max_q: usize,
    full: &mut Option<geom::Pixmap>,
    rows: Option<(usize, usize)>,
) -> Result<Vec<Vec<f32>>, Error> {
    let (j0, j1) = rows.unwrap_or((0, g.gh));
    // The box's rows those cells cover (all of `b` without `rows`).
    let b = match rows {
        None => b,
        Some(_) => {
            let y0 = (g.y0 + (j0 * g.s) as f64).floor() as i64;
            let y1 = (g.y0 + (j1 * g.s) as f64).ceil() as i64;
            match b.intersect(Bounds { y0, y1, ..b }) {
                Some(c) => c,
                None => {
                    let n = g.len();
                    let k = if alpha_only { 1 } else { 4 };
                    return (0..k).map(|_| zeros::<f32>(n)).collect();
                }
            }
        }
    };
    let n = g.len();
    let channels: &[usize] = if alpha_only { &[3] } else { &[0, 1, 2, 3] };
    let mut planes = Vec::with_capacity(channels.len());
    for _ in channels {
        planes.push(zeros::<f32>(n)?);
    }
    if scalable(ops) && full.is_none() {
        // Drawn at `q` pixels per cell and averaged down: tiny-skia places antialiased edges to
        // a quarter of a pixel, which at one pixel per cell would move edges by up to s / 8.
        let q = g.s.min(max_q).max(1);
        let (pw, ph) = (g.gw * q, (j1 - j0) * q);
        let mut pm = pool.pixmap(pw as u32, ph as u32)?;
        let k = q as f32 / g.s as f32;
        let t = user
            .post_translate(-g.x0 as f32, -g.y0 as f32)
            .post_scale(k, k);
        let t = if j0 > 0 {
            t.post_translate(0.0, -((j0 * q) as f32))
        } else {
            t
        };
        {
            let mut tgt = Target {
                pm: pm.as_mut(),
                ox: 0,
                oy: 0,
                scale: 1,
                float: None,
                rows: None,
                uncut: None,
            };
            draw_ops(ops, &mut tgt, t, ctx, pool)?;
        }
        if linear {
            layer::convert(pm.data_mut(), &layer::tables().to_linear);
        }
        // Each cell's sum of its q x q bytes, a whole number under 2^24 (at most 255 x 16), is
        // exact in f32 whatever the order: summed as integers, a row of cells at a time, then
        // weighted by the cell's share of the box.
        let wx = cover(g.x0, g.s, g.gw, b.x0, b.x1);
        let wy = cover(g.y0, g.s, g.gh, b.y0, b.y1);
        let norm = 1.0 / (255.0 * (q * q) as f32);
        let data = pm.data();
        let mut acc = vec![0u32; g.gw];
        for (p, &c) in planes.iter_mut().zip(channels) {
            for (j, (prow, &fy)) in p.chunks_exact_mut(g.gw).zip(&wy).enumerate() {
                if !(j0..j1).contains(&j) {
                    continue;
                }
                acc.fill(0);
                for row in data[(j - j0) * q * pw * 4..][..q * pw * 4].chunks_exact(pw * 4) {
                    for (a, cell) in acc.iter_mut().zip(row.chunks_exact(q * 4)) {
                        let mut sum = 0;
                        for px in cell.as_chunks::<4>().0 {
                            sum += u32::from(px[c]);
                        }
                        *a += sum;
                    }
                }
                for ((v, &a), &fx) in prow.iter_mut().zip(&acc).zip(&wx) {
                    *v = a as f32 * (fx * fy * norm);
                }
            }
        }
        pool.give(pm.take());
        return Ok(planes);
    }
    if full.is_none() {
        let mut pm = pool.pixmap(b.width(), b.height())?;
        let mut tgt = Target {
            pm: pm.as_mut(),
            ox: b.x0 as i32,
            oy: b.y0 as i32,
            scale: 1,
            float: None,
            rows: None,
            uncut: None,
        };
        draw_ops(ops, &mut tgt, user, ctx, pool)?;
        if linear {
            layer::convert(pm.data_mut(), &layer::tables().to_linear);
        }
        *full = Some(pm);
    }
    let Some(pm) = full.as_ref() else {
        return Ok(planes);
    };
    // Average the full resolution pixels into the cells holding their centres.
    let (w, h) = (b.width() as usize, b.height() as usize);
    let sf = g.s as f64;
    let cell = |p: i64, origin: f64, n: usize| {
        (((p as f64 + 0.5 - origin) / sf).floor().max(0.0) as usize).min(n - 1)
    };
    let cx: Vec<usize> = (0..w).map(|x| cell(b.x0 + x as i64, g.x0, g.gw)).collect();
    let data = pm.data();
    for y in 0..h {
        let j = cell(b.y0 + y as i64, g.y0, g.gh);
        let row = &data[y * w * 4..(y + 1) * w * 4];
        for (x, px) in row.as_chunks::<4>().0.iter().enumerate() {
            let k = j * g.gw + cx[x];
            for (p, &c) in planes.iter_mut().zip(channels) {
                p[k] += f32::from(px[c]);
            }
        }
    }
    let norm = 1.0 / (255.0 * (g.s * g.s) as f32);
    for p in planes.iter_mut() {
        p.iter_mut().for_each(|v| *v *= norm);
    }
    Ok(planes)
}

/// How far the shape mask's own grid may be from the true mask: the largest change of slope of
/// its gradients (levels per device pixel) times the grid step over 8 (the interpolation error
/// at a kink, research section 3.E) must stay under this many levels.
const MASK_LEVELS: f32 = 0.5;

/// Turbo's [`MASK_LEVELS`] for noise layers' blob shapes: 2 levels, so the nebula's mask is made
/// on a grid of 5 pixels at 1080p (where Fast's rule asks for every pixel, then sums the cells)
/// and read bilinearly at each noise grid's cell centres. The mask multiplies noise that is
/// blurred afterwards, by about a cell or more: on the bench scenes it cost under 0.02 dB of
/// PSNR and at most a level at the worst pixel (Task 11 round 14).
const TURBO_MASK_LEVELS: f32 = 2.0;

/// One fill of a noise layers' shape evaluated directly ([`direct_shape`]): an ellipse filled
/// with a radial gradient that fades to transparent inside it, so its alpha is the gradient's
/// alpha everywhere (zero outside the ellipse).
struct Blob {
    /// Device to gradient space, less the gradient's centre: `(u, v)`, with `t = |(u, v)| / r`.
    inv: geom::Transform,
    /// `1 / r`.
    inv_r: f32,
    /// The alpha at `t` = 0: the first stop's, with opacity.
    a0: f32,
    /// Per segment between stops: its start offset, length and slope of alpha per unit of `t`.
    segs: Vec<(f32, f32, f32)>,
    /// Device box where the alpha can show (the ellipse's, a pixel wider).
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    /// The last stop's offset, when the alpha from there on rounds to level 0 ([`blob_end`]):
    /// samples whose `t` reaches it leave the mask as it was, so [`Blob::lanes`] may skip them.
    end: Option<f32>,
}

impl Blob {
    /// The alpha at `t` (four lanes): piecewise linear through the stops, padded. (A segment's
    /// length is above 0, so `clamp0` is `max(0)` then `min(len)`.)
    #[inline(always)]
    fn alpha(&self, t: F4) -> F4 {
        let mut a = F4::splat(self.a0);
        for &(o, len, slope) in &self.segs {
            let d = t.sub(F4::splat(o)).clamp0(F4::splat(len));
            a = a.add(d.mul(F4::splat(slope)));
        }
        a
    }

    /// The lanes `k0..k1` (whole lanes of four) of a row of samples at device `y`, sample `k` at
    /// `x0 + (k + 0.5) d` (`n4` of them, none further than `xmag` from 0), outside which the
    /// blob leaves the mask as it was; `None` when it leaves the whole row. Outside, the exact
    /// `|(u, v)|` is past a `reach` that puts `t` as [`blob_alpha`] computes it (in f32: each of
    /// its operations off by at most 2^-24 of the sum of its operands' sizes, about 1.8e-7 of
    /// `mu + mv` for `u` and `v`, under 2.4e-7 of `t` after) at or past [`Blob::end`]: then the
    /// alpha is the last stop's, level 0. The solve runs in f64 and the span is a sample wider
    /// on each side; when its error could reach the margin it gives up and returns every lane.
    fn lanes(&self, y: f32, x0: f64, d: f64, n4: usize, xmag: f64) -> Option<(usize, usize)> {
        let all = Some((0, n4));
        let Some(end) = self.end else {
            return all;
        };
        // A gradient this small (in its own units) would put a skipped sample's `u^2 + v^2`
        // near f32's smallest normal (1.2e-38), where it underflows and `t` reads short. From
        // 1e-15 on, the larger square is at least 5e-31, and what the smaller loses is under
        // 3e-8 of the sum, far inside the margin on `reach`.
        let radius = f64::from(end) / f64::from(self.inv_r);
        if radius.partial_cmp(&1e-15) != Some(std::cmp::Ordering::Greater) {
            return all;
        }
        let (i, y) = (self.inv, f64::from(y));
        let (au, bu) = (f64::from(i.sx), f64::from(i.kx) * y + f64::from(i.tx));
        let (av, bv) = (f64::from(i.ky), f64::from(i.sy) * y + f64::from(i.ty));
        let mu = au.abs() * xmag + (f64::from(i.kx) * y).abs() + f64::from(i.tx).abs();
        let mv = av.abs() * xmag + (f64::from(i.sy) * y).abs() + f64::from(i.ty).abs();
        let reach = radius * (1.0 + 1e-6) + 1e-6 * (mu + mv);
        let b2 = bu * bu + bv * bv;
        // The discriminant's rounding (about 1e-16 of `b2` times `a`) must stay far under what
        // the margin on `reach` adds to it (about 2e-6 `reach^2` times `a`).
        if b2.partial_cmp(&(1e8 * reach * reach)) != Some(std::cmp::Ordering::Less) {
            return all;
        }
        // |(u, v)|^2 = a x^2 + 2 h x + c0 along the row: at most `reach^2` between the roots.
        let a = au * au + av * av;
        let h = au * bu + av * bv;
        let disc = h * h - a * (b2 - reach * reach);
        if disc < 0.0 {
            return None;
        }
        let r = disc.sqrt();
        let (xa, xb) = ((-h - r) / a, (-h + r) / a);
        if !(xa.is_finite() && xb.is_finite()) {
            return all;
        }
        let lane = |k: f64| k.max(0.0).min(n4 as f64) as usize;
        let k0 = lane(((xa - x0) / d - 1.5).floor()) / 4 * 4;
        let k1 = lane(((xb - x0) / d + 0.5).floor() + 1.0).div_ceil(4) * 4;
        Some((k0, k1.min(n4)))
    }
}

/// `end`, the last stop's offset (at or past every segment's end), when `bl`'s alpha there
/// rounds to level 0 as [`blob_alpha`] rounds it. Past it the alpha is the same: each segment's
/// `t - o` is at least its length (`o' - o` rounded, and f32 subtraction keeps order). Then a
/// sample whose `t` reaches `end` adds nothing: source-over of level 0 keeps every level.
fn blob_end(bl: &Blob, end: f32) -> Option<f32> {
    let a = bl.alpha(F4::splat(end)).unit();
    let s8 = a.mul(F4::splat(255.0)).nearest().to_array()[0];
    (s8 == 0.0).then_some(end)
}

/// The shape of noise layers as [`Blob`]s, and the largest change of slope of their alpha (levels
/// per device pixel, `coarse::kink`), when every op in it is a fill of an ellipse with a radial
/// gradient (pad, centred on its focus, centre inside the ellipse, no hard step) that is
/// transparent all along the ellipse's edge (`coarse::fades_inside`). Then the shape's alpha is
/// a smooth function the mask can evaluate directly, at any step, instead of drawing it with
/// tiny-skia. Fills that draw nothing are left out. `None` for any other shape.
fn direct_shape(shape: &[Op], user: geom::Transform) -> Option<(Vec<Blob>, f32)> {
    use crate::cmd::{Shape, Spread};
    let mut blobs = Vec::with_capacity(shape.len());
    let mut kink = 0.0f32;
    for op in shape {
        let Op::Fill {
            shape: sh @ Shape::Ellipse { cx, cy, rx, ry },
            paint:
                paint @ Paint::Radial {
                    cx: gx,
                    cy: gy,
                    r,
                    fx,
                    fy,
                    spread: Spread::Pad,
                    transform,
                    stops,
                },
            opts,
        } = op
        else {
            return None;
        };
        let opacity = draw::unit(opts.opacity);
        let Some(t) = draw::full_transform(opts, user) else {
            continue; // draws nothing
        };
        if opacity == 0.0 || stops.is_empty() || *rx <= 0.0 || *ry <= 0.0 {
            continue; // draws nothing
        }
        if fx != gx || fy != gy || *r <= 0.0 || !crate::coarse::fades_inside(sh, paint) {
            return None;
        }
        let pt = transform
            .as_ref()
            .map_or(geom::Transform::identity(), draw::transform);
        // The gradient's centre inside the ellipse: then where the gradient shows lies inside it.
        let mut c = [geom::Point::from_xy(*gx, *gy)];
        pt.map_points(&mut c);
        let (dx, dy) = ((c[0].x - cx) / rx, (c[0].y - cy) / ry);
        if dx * dx + dy * dy >= 1.0 {
            return None;
        }
        let k = crate::coarse::kink(paint, t, opacity, 3..4)?;
        let full = t.pre_concat(pt);
        if !draw::invertible(full) {
            return None;
        }
        let inv = full.invert()?.post_translate(-gx, -gy);
        let alpha = |s: &crate::cmd::Stop| draw::unit(s.color[3]) * opacity;
        let mut segs = Vec::with_capacity(stops.len());
        let mut prev = (draw::unit(stops[0].offset), alpha(&stops[0]));
        for st in &stops[1..] {
            let o = draw::unit(st.offset).max(prev.0);
            let a = alpha(st);
            if o > prev.0 {
                segs.push((prev.0, o - prev.0, (a - prev.1) / (o - prev.0)));
            }
            prev = (o, a);
        }
        let last = prev.0;
        let mut corners = [
            geom::Point::from_xy(cx - rx, cy - ry),
            geom::Point::from_xy(cx + rx, cy - ry),
            geom::Point::from_xy(cx - rx, cy + ry),
            geom::Point::from_xy(cx + rx, cy + ry),
        ];
        t.map_points(&mut corners);
        let xs = corners.map(|p| p.x);
        let ys = corners.map(|p| p.y);
        let lo = |v: [f32; 4]| v.into_iter().fold(f32::INFINITY, f32::min) - 1.0;
        let hi = |v: [f32; 4]| v.into_iter().fold(f32::NEG_INFINITY, f32::max) + 1.0;
        kink = kink.max(k);
        let mut bl = Blob {
            inv,
            inv_r: 1.0 / r,
            a0: alpha(&stops[0]),
            segs,
            x0: lo(xs),
            y0: lo(ys),
            x1: hi(xs),
            y1: hi(ys),
            end: None,
        };
        bl.end = blob_end(&bl, last);
        blobs.push(bl);
    }
    Some((blobs, kink))
}

/// The largest grid step the [`MASK_LEVELS`] rule allows for a mask whose alpha changes slope by
/// at most `kink` levels per device pixel: `8 MASK_LEVELS / kink`, 1 to [`MAX_STEP`].
fn mask_step(kink: f32) -> usize {
    mask_step_for(kink, MASK_LEVELS)
}

/// [`mask_step`] for an error of `levels` in place of [`MASK_LEVELS`].
fn mask_step_for(kink: f32, levels: f32) -> usize {
    let h = 8.0 * levels / kink;
    if h.is_nan() {
        1
    } else {
        h.floor().clamp(1.0, MAX_STEP as f32) as usize
    }
}

/// The alpha (0..1) of `blobs` composited source-over in order, per cell of `g`: the mean of
/// `q` x `q` samples at the centres of the cell's sub-pixels (as tiny-skia draws the shape at `q`
/// pixels per cell), each cell weighted by its share of the box `b` when `b` is given. Each
/// blob's alpha is rounded to 8 bits and composited with tiny-skia's lowp source-over, as
/// tiny-skia draws the shape: then the two agree to a level on a few cells (float compositing
/// read up to 2.5 levels apart where blobs overlap, 0.1 level darker on average).
fn blob_alpha(blobs: &[Blob], g: &Grid, q: usize, b: Option<Bounds>) -> Result<Vec<f32>, Error> {
    let mut out = zeros::<f32>(g.len())?;
    let q = q.max(1);
    let d = g.s as f64 / q as f64;
    // Sample x positions, padded to whole lanes (the padding lies past the grid: those samples
    // are computed and not used). Each row holds 8-bit levels.
    let n = g.gw * q;
    let n4 = n.div_ceil(4) * 4;
    let xs: Vec<f32> = (0..n4)
        .map(|k| (g.x0 + (k as f64 + 0.5) * d) as f32)
        .collect();
    let xmag = xs.iter().fold(0f64, |m, &x| m.max(f64::from(x).abs()));
    // The box's share per cell, applied to a row of cells once its last sample row is in (the
    // same product `apply_cover` makes afterwards).
    let (wx, wy) = match b {
        Some(b) => (
            cover(g.x0, g.s, g.gw, b.x0, b.x1),
            cover(g.y0, g.s, g.gh, b.y0, b.y1),
        ),
        None => (Vec::new(), Vec::new()),
    };
    let mut row = vec![0f32; n4];
    let norm = 1.0 / (q * q) as f32;
    let k255 = F4::splat(255.0);
    let inv256 = F4::splat(1.0 / 256.0);
    for r in 0..g.gh * q {
        let y = (g.y0 + (r as f64 + 0.5) * d) as f32;
        row.fill(0.0);
        for bl in blobs {
            if y < bl.y0 || y > bl.y1 {
                continue;
            }
            // The lanes holding samples inside the blob's box, and of those the ones its
            // gradient reaches.
            let at = |x: f32| {
                ((f64::from(x) - g.x0) / d - 0.5)
                    .floor()
                    .clamp(0.0, n4 as f64) as usize
            };
            let Some((s0, s1)) = bl.lanes(y, g.x0, d, n4, xmag) else {
                continue;
            };
            let k0 = (at(bl.x0) / 4 * 4).max(s0);
            let k1 = (at(bl.x1).saturating_add(1).min(n4).div_ceil(4) * 4).min(s1);
            if k0 >= k1 {
                continue;
            }
            let i = bl.inv;
            let (ua, ub) = (F4::splat(i.sx), F4::splat(i.kx * y + i.tx));
            let (va, vb) = (F4::splat(i.ky), F4::splat(i.sy * y + i.ty));
            let inv_r = F4::splat(bl.inv_r);
            for (m, x) in row[k0..k1]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(xs[k0..k1].as_chunks::<4>().0)
            {
                let x = F4::load(x);
                let u = ua.mul(x).add(ub);
                let v = va.mul(x).add(vb);
                let t = u.mul(u).add(v.mul(v)).sqrt().mul(inv_r);
                let a = bl.alpha(t).unit();
                // Source-over in tiny-skia's lowp arithmetic, on levels: `s + div255(m (255 -
                // s))`, `div255(v) = (v + 255) >> 8`.
                let s8 = a.mul(k255).nearest();
                let kept = F4::load(m).mul(k255.sub(s8)).add(k255).mul(inv256).floor();
                *m = s8.add(kept).to_array();
            }
        }
        let cells = &mut out[(r / q) * g.gw..][..g.gw];
        if q == 1 {
            // One sample per cell: its level (the sum of one level, which is never -0) over 255,
            // four cells at a time.
            let (cv, ct) = cells.as_chunks_mut::<4>();
            let (rv, rt) = row[..n].as_chunks::<4>();
            let nv = F4::splat(norm);
            for (c, v) in cv.iter_mut().zip(rv) {
                *c = F4::load(c).add(F4::load(v).mul(nv).div(k255)).to_array();
            }
            for (c, &v) in ct.iter_mut().zip(rt) {
                *c += v * norm / 255.0;
            }
        } else {
            for (c, v) in cells.iter_mut().zip(row[..n].chunks_exact(q)) {
                *c += v.iter().sum::<f32>() * norm / 255.0;
            }
        }
        if r % q == q - 1
            && let Some(&fy) = wy.get(r / q)
        {
            for (v, &fx) in cells.iter_mut().zip(&wx) {
                *v *= fx * fy;
            }
        }
    }
    Ok(out)
}

/// Weight each cell of `p` (on `g`) by its share of the box `b`.
fn apply_cover(p: &mut [f32], g: &Grid, b: Bounds) {
    let wx = cover(g.x0, g.s, g.gw, b.x0, b.x1);
    let wy = cover(g.y0, g.s, g.gh, b.y0, b.y1);
    for (row, &fy) in p.chunks_exact_mut(g.gw).zip(&wy) {
        for (v, &fx) in row.iter_mut().zip(&wx) {
            *v *= fx * fy;
        }
    }
}

/// [`bilinear`] from `from` to `to`, each cell then weighted by its share of the box `b`.
fn resample(p: &[f32], from: &Grid, to: &Grid, b: Bounds) -> Result<Vec<f32>, Error> {
    let mut out = bilinear(p, from, to)?;
    apply_cover(&mut out, to, b);
    Ok(out)
}

/// [`resample`] on the cells a strip's window needs (`win`, on `to`), the rest 0: each of them
/// bit for bit as `resample` makes it (each cell's bilinear and share are its own).
fn resample_window(
    p: &[f32],
    from: &Grid,
    to: &Grid,
    b: Bounds,
    win: &GridRows,
) -> Result<Vec<f32>, Error> {
    let (tx, ty) = bilinear_taps(from, to);
    // The source rows the wanted rows read, each as much of it as they want.
    let mut src_want = vec![RowWant::Skip; from.gh];
    for (&w, &(k0, k1, _)) in win.rows.iter().zip(&ty) {
        for k in [k0, k1] {
            src_want[k] = match (src_want[k], w) {
                (RowWant::Full, _) | (_, RowWant::Full) => RowWant::Full,
                (RowWant::Cols, _) | (_, RowWant::Cols) => RowWant::Cols,
                _ => RowWant::Skip,
            };
        }
    }
    let src_rows = GridRows {
        rows: src_want,
        segs: win.segs.clone(),
        gw: to.gw,
    };
    // Along x, as `bilinear` does, value by value.
    let lerp = |src: &[f32], (k0, k1, w): (usize, usize, f32)| src[k0] + (src[k1] - src[k0]) * w;
    let mut rows = zeros::<f32>(from.gh * to.gw)?;
    for (k, (src, dst)) in p
        .chunks_exact(from.gw)
        .zip(rows.chunks_exact_mut(to.gw))
        .enumerate()
    {
        for (c0, c1) in src_rows.ranges(k) {
            for (o, &t) in dst[c0..c1].iter_mut().zip(&tx[c0..c1]) {
                *o = lerp(src, t);
            }
        }
    }
    // Along y (`lerp_rows` gives each value as its scalar lerp, wherever the slice starts),
    // then the box's share.
    let wx = cover(to.x0, to.s, to.gw, b.x0, b.x1);
    let wy = cover(to.y0, to.s, to.gh, b.y0, b.y1);
    let mut out = zeros::<f32>(to.len())?;
    for (j, (dst, &(k0, k1, w))) in out.chunks_exact_mut(to.gw).zip(&ty).enumerate() {
        let (a, bb) = (&rows[k0 * to.gw..][..to.gw], &rows[k1 * to.gw..][..to.gw]);
        for (c0, c1) in win.ranges(j) {
            lerp_rows(&mut dst[c0..c1], &a[c0..c1], &bb[c0..c1], w);
            for (v, &fx) in dst[c0..c1].iter_mut().zip(&wx[c0..c1]) {
                *v *= fx * wy[j];
            }
        }
    }
    Ok(out)
}

/// [`bilinear`]'s taps along x and y: per cell of `to`, the two cells of `from` and the weight
/// of the second.
#[allow(clippy::type_complexity)]
fn bilinear_taps(from: &Grid, to: &Grid) -> (Vec<(usize, usize, f32)>, Vec<(usize, usize, f32)>) {
    let taps = |o_to: f64, n_to: usize, o_from: f64, n_from: usize| -> Vec<(usize, usize, f32)> {
        (0..n_to)
            .map(|i| {
                let c = o_to + (i as f64 + 0.5) * to.s as f64;
                let pos = ((c - o_from) / from.s as f64 - 0.5).clamp(0.0, (n_from - 1) as f64);
                let k = (pos.floor() as usize).min(n_from.saturating_sub(2));
                let k1 = (k + 1).min(n_from - 1);
                (k, k1, (pos - k as f64).clamp(0.0, 1.0) as f32)
            })
            .collect()
    };
    (
        taps(to.x0, to.gw, from.x0, from.gw),
        taps(to.y0, to.gh, from.y0, from.gh),
    )
}

/// `p` (cell centre values on `from`) interpolated bilinearly at the cell centres of `to`
/// (clamped at the edges of `from`).
fn bilinear(p: &[f32], from: &Grid, to: &Grid) -> Result<Vec<f32>, Error> {
    let (tx, ty) = bilinear_taps(from, to);
    // Along x, every row of `from`, then along y.
    let mut rows = zeros::<f32>(from.gh * to.gw)?;
    let lerp = |src: &[f32], (k0, k1, w): (usize, usize, f32)| src[k0] + (src[k1] - src[k0]) * w;
    let (tx4, txr) = tx.as_chunks::<4>();
    for (src, dst) in p.chunks_exact(from.gw).zip(rows.chunks_exact_mut(to.gw)) {
        // Four values per loop step (constant offsets into the taps), for V8's baseline
        // compiler (Liftoff), which does not unroll.
        let (d4, dr) = dst.as_chunks_mut::<4>();
        for (o, t) in d4.iter_mut().zip(tx4) {
            *o = [
                lerp(src, t[0]),
                lerp(src, t[1]),
                lerp(src, t[2]),
                lerp(src, t[3]),
            ];
        }
        for (o, &t) in dr.iter_mut().zip(txr) {
            *o = lerp(src, t);
        }
    }
    let mut out = zeros::<f32>(to.len())?;
    for (dst, &(k0, k1, w)) in out.chunks_exact_mut(to.gw).zip(&ty) {
        let (a, b) = (&rows[k0 * to.gw..][..to.gw], &rows[k1 * to.gw..][..to.gw]);
        lerp_rows(dst, a, b, w);
    }
    Ok(out)
}

/// `dst = a + (b - a) w`, value by value: sixteen values per step, as four vectors of the same
/// lane-wise sums (so V8's baseline compiler, Liftoff, runs a quarter of the loop steps), then
/// the rest one at a time.
fn lerp_rows(dst: &mut [f32], a: &[f32], b: &[f32], w: f32) {
    let n = dst.len();
    let (a, b) = (&a[..n], &b[..n]);
    let wv = F4::splat(w);
    let (d16, dt) = dst.as_chunks_mut::<16>();
    let (a16, at) = a.as_chunks::<16>();
    let (b16, bt) = b.as_chunks::<16>();
    for ((o, a), b) in d16.iter_mut().zip(a16).zip(b16) {
        let (o, a, b) = (
            o.as_chunks_mut::<4>().0,
            a.as_chunks::<4>().0,
            b.as_chunks::<4>().0,
        );
        for i in 0..4 {
            let (a, b) = (F4::load(&a[i]), F4::load(&b[i]));
            o[i] = a.add(b.sub(a).mul(wv)).to_array();
        }
    }
    for ((o, &a), &b) in dt.iter_mut().zip(at).zip(bt) {
        *o = a + (b - a) * w;
    }
}

/// Whether the blur of `buf` (on `g`) by `sigma` (Turbo's passes with `turbo`) reaches the
/// layer box's edges: then resvg's zero padding there shapes the result.
fn touches(buf: &[f32], g: &Grid, sigma: f32, inside: &Inside, turbo: bool) -> bool {
    reaches_edge(buf, g, &pass_kernels(sigma, g.s, turbo), inside)
}

/// [`touches`] with the blur's pass kernels already made.
fn reaches_edge(buf: &[f32], g: &Grid, kernels: &[Vec<f32>], inside: &Inside) -> bool {
    let w = g.gw;
    let reach: usize = kernels.iter().map(|k| k.len() / 2).sum::<usize>() + 1;
    let near = |i: usize, lo: usize, hi: usize| i < lo + reach || i + reach >= hi;
    buf.iter().enumerate().any(|(k, &v)| {
        v != 0.0 && (near(k % w, inside.x_lo, inside.x_hi) || near(k / w, inside.y_lo, inside.y_hi))
    })
}

/// The planes of a layer blurred (masked, see [`grid_blur`]) over content the box `b` cuts,
/// divided by the box's own profile on the grid (the same masked passes applied to the cells'
/// share of the box, per axis), with the cells where that profile is small extrapolated. What
/// is left is smooth up to the edge and upsamples well; [`merge_onto`] multiplies it back by the
/// profile per pixel ([`blur::box_profile`]), which carries the steep falloff resvg's zero
/// padding gives at a cut edge. Cells cannot place that falloff: the grid's own falloff,
/// interpolated, came out too bright in the first pixels (a cut at x = 0 read 19 levels off).
/// With `turbo`, the profile takes the blur's Turbo passes, as [`grid_blur`] does.
fn normalise_edges(
    planes: &mut [Vec<f32>],
    g: &Grid,
    sigma: f32,
    inside: &Inside,
    b: Bounds,
    (hold, turbo): (bool, bool),
    profiles: &mut EdgeProfiles,
) -> Option<Edge> {
    let _p = profile::span(Stage::Blur);
    let kernels = pass_kernels(sigma, g.s, turbo);
    let profile = |share: &[f32]| {
        let n = share.len();
        let mut q = share.to_vec();
        let mut t = vec![0f32; n];
        for k in &kernels {
            rows(&q, &mut t, n, k, &[]);
            for ((o, &v), &f) in q.iter_mut().zip(&t).zip(share) {
                *o = v * f;
            }
        }
        q
    };
    let qx = profile(&inside.x);
    let qy = profile(&inside.y);
    // With no cell on an axis where the profile is large enough to divide by, `extend_edges_by`
    // leaves the planes as they are (falloff included), and multiplying by the profile again
    // would apply the falloff twice (a region narrower than a cell): keep the grid's own falloff.
    let valid = |q: &[f32]| q.iter().any(|&v| v >= MIN_SHARE);
    if !valid(&qx) || !valid(&qy) {
        for p in planes.iter_mut() {
            extend_edges(p, g, inside, hold);
        }
        return None;
    }
    for p in planes.iter_mut() {
        extend_edges_by(p, g, &qx, &qy, hold);
    }
    let (x, y) = profiles.get(b, sigma);
    Some(Edge {
        x0: b.x0,
        y0: b.y0,
        x,
        y,
    })
}

/// The box profiles ([`blur::box_profile`]) of one layer box's width and height, made once per
/// blur for the layers that share the box, and along y only as far down as the merge reads them
/// (`end` rows from the box's top: a strip's last row; [`blur::box_profile_to`]).
struct EdgeProfiles {
    end: usize,
    made: Vec<(u32, Profiles)>,
}

impl EdgeProfiles {
    /// Every row's.
    #[cfg(test)]
    fn whole() -> EdgeProfiles {
        EdgeProfiles {
            end: usize::MAX,
            made: Vec::new(),
        }
    }

    /// For the box `b` merged onto `tgt`: the rows [`merge_onto`] reads the profile along y at,
    /// from the box's top, end before its last window row's last device row (`Target::rows`;
    /// its reads are clamped to the profile's ends, so at least the first row).
    fn for_target(tgt: &Target, b: Bounds) -> EdgeProfiles {
        let end = match tgt.rows {
            Some((_, r1)) => {
                let last = i64::from(tgt.oy) + i64::from(r1) * i64::from(tgt.scale);
                (last - b.y0).clamp(1, i64::from(u32::MAX)) as usize
            }
            None => usize::MAX,
        };
        EdgeProfiles {
            end,
            made: Vec::new(),
        }
    }

    /// The profiles along x and y for a blur of `sigma` over `b`, shared by every layer that
    /// asks for the same blur.
    fn get(&mut self, b: Bounds, sigma: f32) -> Profiles {
        let key = sigma.to_bits();
        if let Some((_, p)) = self.made.iter().find(|m| m.0 == key) {
            return p.clone();
        }
        let p: Profiles = (
            blur::box_profile(b.width() as usize, sigma).into(),
            blur::box_profile_to(b.height() as usize, sigma, self.end).into(),
        );
        self.made.push((key, p.clone()));
        p
    }
}

/// A box's profiles along x and y ([`Edge::x`], [`Edge::y`]).
type Profiles = (std::rc::Rc<[f32]>, std::rc::Rc<[f32]>);

/// The grid blur copies resvg's: five box passes per axis, with everything outside the layer
/// box cleared after each pass (resvg pads each pass with transparent pixels). A box `w` pixels
/// wide becomes, on the grid, a box with fractional end taps of the same variance in cells
/// (`(w^2 - 1) / 12 / s^2`). Cells partly outside the box are scaled by their share inside it
/// after each pass (`inside`). When nothing is near enough to the box edge to be cut, the five
/// passes are folded into one kernel per axis. With `turbo`, fewer passes of the same total
/// variance ([`blur::turbo_passes`]).
fn grid_blur(
    buf: &mut [f32],
    g: &Grid,
    sigma: f32,
    inside: &Inside,
    tmp: &mut Vec<f32>,
    turbo: bool,
) {
    let _p = profile::span(Stage::Blur);
    let kernels = pass_kernels(sigma, g.s, turbo);
    if kernels.is_empty() {
        return;
    }
    let (w, h) = (g.gw, g.gh);
    let touches = reaches_edge(buf, g, &kernels, inside);
    if !touches {
        tmp.clear();
        tmp.resize(w * h, 0.0);
        let k = kernels
            .iter()
            .skip(1)
            .fold(kernels[0].clone(), |acc, k| convolve(&acc, k));
        cols(buf, tmp, w, h, &k, None);
        rows(tmp, buf, w, &k, &[]);
        return;
    }
    // Multiplying by a share of 1 changes nothing: only the rows and columns cut by the box edge
    // are scaled.
    let wx: Vec<(usize, f32)> = inside
        .x
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, f)| f != 1.0)
        .collect();
    if kernels.len() >= 2 && kernels.iter().all(|k| k.len() == 3) {
        blur::rows3(buf, w, h, &kernels, &inside.y, &wx, tmp);
        return;
    }
    tmp.clear();
    tmp.resize(w * h, 0.0);
    for k in &kernels {
        cols(buf, tmp, w, h, k, Some(&inside.y));
        rows(tmp, buf, w, k, &wx);
    }
}

/// Prepares blurred cells for upsampling near the layer box edge, where resvg's result stops
/// sharply: a cell mostly inside the box holds its inside part's average times its share, so it
/// is divided by the share; cells outside (or barely inside) are extrapolated linearly from the
/// two nearest inside ones, per axis. Only pixels inside the box are written, so these cells
/// only steer the interpolation; without this it would lean towards the zeros past the edge and
/// darken the last pixels inside. With `hold` (Turbo, see [`turbo_holds_edges`]) the cells
/// outside copy the nearest inside one instead.
fn extend_edges(buf: &mut [f32], g: &Grid, inside: &Inside, hold: bool) {
    let _p = profile::span(Stage::Blur);
    extend_edges_by(buf, g, &inside.x, &inside.y, hold);
}

/// [`extend_edges`] with the given weights per column (`wx`) and row (`wy`) in place of the
/// cells' share of the box. Along y the same steps run a row at a time.
fn extend_edges_by(buf: &mut [f32], g: &Grid, wx: &[f32], wy: &[f32], hold: bool) {
    let w = g.gw;
    let fx = EdgeFix::new(wx);
    for row in buf.chunks_exact_mut(w) {
        fx.line(row, hold);
    }
    let fy = EdgeFix::new(wy);
    for &(y, f) in &fy.divide {
        buf[y * w..(y + 1) * w].iter_mut().for_each(|v| *v /= f);
    }
    let Some((lo, hi)) = fy.ends else {
        return;
    };
    let mut fill = |y: usize, a: usize, b: usize, d: f32| {
        let (dst, src) = if y < a {
            let (head, tail) = buf.split_at_mut(a * w);
            (&mut head[y * w..(y + 1) * w], &tail[..])
        } else {
            let (head, tail) = buf.split_at_mut(y * w);
            (&mut tail[..w], &head[..])
        };
        let off = if y < a { a * w } else { 0 };
        let va = &src[a * w - off..][..w];
        if a == b || hold {
            dst.copy_from_slice(va);
        } else {
            let vb = &src[b * w - off..][..w];
            for ((o, &x), &z) in dst.iter_mut().zip(va).zip(vb) {
                *o = (x + (x - z) * d).max(0.0);
            }
        }
    };
    for y in 0..lo {
        fill(y, lo, (lo + 1).min(hi), (lo - y) as f32);
    }
    for y in hi + 1..g.gh {
        fill(y, hi, hi.saturating_sub(1).max(lo), (y - hi) as f32);
    }
}

/// One axis of [`extend_edges_by`]: the cells to divide by their weight (valid, under 1) and the
/// first and last valid cell, past which cells are extrapolated.
struct EdgeFix {
    divide: Vec<(usize, f32)>,
    ends: Option<(usize, usize)>,
}

impl EdgeFix {
    fn new(share: &[f32]) -> EdgeFix {
        let valid = |f: f32| f >= MIN_SHARE;
        let divide = share
            .iter()
            .copied()
            .enumerate()
            .filter(|&(_, f)| valid(f) && f < 1.0)
            .collect();
        let ends = share.iter().position(|&f| valid(f)).map(|lo| {
            let hi = share.iter().rposition(|&f| valid(f)).unwrap_or(lo);
            (lo, hi)
        });
        EdgeFix { divide, ends }
    }

    fn line(&self, line: &mut [f32], hold: bool) {
        for &(i, f) in &self.divide {
            line[i] /= f;
        }
        let Some((lo, hi)) = self.ends else {
            return;
        };
        let extrapolate = |line: &[f32], a: usize, b: usize, d: f32| {
            let va = line[a];
            if a == b || hold {
                va
            } else {
                (va + (va - line[b]) * d).max(0.0)
            }
        };
        for i in 0..lo {
            line[i] = extrapolate(line, lo, (lo + 1).min(hi), (lo - i) as f32);
        }
        for i in hi + 1..line.len() {
            line[i] = extrapolate(line, hi, hi.saturating_sub(1).max(lo), (i - hi) as f32);
        }
    }
}

/// The least share inside the layer box for a cell's value to be trusted near the edge.
const MIN_SHARE: f32 = 0.25;

/// The five pass kernels (odd length, normalised) for a blur of `sigma` pixels on a grid of step
/// `s`: resvg's boxes for sigma >= 2, else five equal passes of a Gaussian's variance (resvg's
/// IIR filter there approximates a Gaussian). Empty when there is no blur. With `turbo`, the
/// passes [`blur::turbo_passes`] makes of them: fewer, of the same total variance, where each
/// stays three taps wide (Task 11 round 19, T4: the nebula's filament blur in two passes instead
/// of five).
fn pass_kernels(sigma: f32, s: usize, turbo: bool) -> Vec<Vec<f32>> {
    if sigma < blur::MIN_SIGMA {
        return Vec::new();
    }
    let s2 = (s * s) as f32;
    let variances: Vec<f32> = if sigma >= blur::BOX_THRESHOLD {
        blur::box_radii(sigma)
            .iter()
            // In f64: exact (so the same f32) for any radius a real blur has, and no overflow
            // for a huge one (a deviation of 1e33 makes radii near `usize::MAX`).
            .map(|&r| (r as f64 * (r as f64 + 1.0)) as f32 / 3.0 / s2)
            .collect()
    } else {
        vec![sigma * sigma / 5.0 / s2; 5]
    };
    let variances: Vec<f32> = variances.into_iter().filter(|&v| v > 0.0).collect();
    let variances = if turbo {
        blur::turbo_passes(&variances)
    } else {
        variances
    };
    variances.into_iter().map(box_kernel).collect()
}

/// A symmetric box with fractional end taps whose variance is `v` (cells squared): weight 1 for
/// `|d| <= n`, `f` at `|d| = n + 1`.
fn box_kernel(v: f32) -> Vec<f32> {
    let mut n = 0usize;
    loop {
        let nf = n as f32;
        let sn = nf * (nf + 1.0) * (2.0 * nf + 1.0) / 3.0;
        let f = (v * (2.0 * nf + 1.0) - sn) / (2.0 * ((nf + 1.0) * (nf + 1.0) - v));
        if (0.0..=1.0).contains(&f) || n > 4096 {
            let f = f.clamp(0.0, 1.0);
            let mut k = vec![1.0f32; 2 * n + 3];
            k[0] = f;
            k[2 * n + 2] = f;
            let t: f32 = k.iter().sum();
            k.iter_mut().for_each(|x| *x /= t);
            return k;
        }
        n += 1;
    }
}

/// The full convolution of two odd kernels.
fn convolve(a: &[f32], b: &[f32]) -> Vec<f32> {
    let mut out = vec![0f32; a.len() + b.len() - 1];
    for (i, &x) in a.iter().enumerate() {
        for (j, &y) in b.iter().enumerate() {
            out[i + j] += x * y;
        }
    }
    out
}

/// Each cell's share inside the layer box, per column and row, and the range of cells that
/// are wholly inside.
struct Inside {
    x: Vec<f32>,
    y: Vec<f32>,
    x_lo: usize,
    x_hi: usize,
    y_lo: usize,
    y_hi: usize,
}

impl Inside {
    fn new(g: &Grid, b: Bounds) -> Inside {
        let x = cover(g.x0, g.s, g.gw, b.x0, b.x1);
        let y = cover(g.y0, g.s, g.gh, b.y0, b.y1);
        let range = |v: &[f32]| {
            let lo = v.iter().position(|&f| f >= 1.0).unwrap_or(0);
            let hi = v.iter().rposition(|&f| f >= 1.0).map_or(0, |i| i + 1);
            (lo, hi)
        };
        let (x_lo, x_hi) = range(&x);
        let (y_lo, y_hi) = range(&y);
        Inside {
            x,
            y,
            x_lo,
            x_hi,
            y_lo,
            y_hi,
        }
    }

    /// Whether `alpha` (on a grid `gw` cells wide) is 0 in every cell partly inside the box.
    /// Turbo's fewer blur passes ([`blur::turbo_passes`]) need that: a cell partly inside is
    /// scaled by its share after each pass, and with two passes instead of five, content in
    /// such a cell came out up to 14 levels off at the edge (Task 11 round 20 U1: the bench
    /// noise texture at 1280 x 1040, opaque to its box, whose last row of step 3 cells is two
    /// thirds inside, against 6 with five passes). The nebula's gas has none there: its partly
    /// inside cells, at the sides of its box, are clear at 1080p, 4K and on the phone.
    fn partial_cells_empty(&self, alpha: &[f32], gw: usize) -> bool {
        let part = |f: f32| f > 0.0 && f < 1.0;
        // Partly inside cells are at most a column or row past each end: only those are read.
        let cols: Vec<usize> = (0..self.x.len()).filter(|&i| part(self.x[i])).collect();
        let rows = alpha.chunks(gw);
        rows.clone()
            .all(|row| cols.iter().all(|&i| row.get(i).is_none_or(|&a| a == 0.0)))
            && rows
                .zip(&self.y)
                .all(|(row, &f)| !part(f) || row.iter().all(|&a| a == 0.0))
    }
}

/// A Fast group layer (see the module docs). With `direct` set (no mask follows) and one flat
/// colour, the layer is composited onto `tgt` with opacity `direct` and `None` is returned;
/// otherwise the layer (the box `b`, premultiplied sRGB) is returned for the mask and composite.
#[allow(clippy::too_many_arguments)]
pub(crate) fn group_layer(
    opts: &GroupOpts,
    children: &[Op],
    b: Bounds,
    lb: Bounds,
    direct: Option<f32>,
    tgt: &mut Target,
    user: geom::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
) -> Result<Option<geom::Pixmap>, Error> {
    let _p = profile::span(Stage::Group);
    let s = if ctx.turbo && opts.blur >= TURBO_WIDE_SIGMA {
        (0.75 * opts.blur).round().min(TURBO_MAX_STEP as f32) as usize
    } else {
        step(opts.blur)
    };
    let g = Grid::covering(b, s, ctx.anchor);
    let flat = if opts.color_matrix.is_none() {
        flat_color(children)
    } else {
        None
    };
    let linear = opts.color_space == ColorSpace::Linear;
    let mut full = None;
    let mut planes = grid_planes(
        children,
        &g,
        b,
        user,
        ctx,
        pool,
        flat.is_some(),
        flat.is_none() && linear,
        SUPERSAMPLE,
        &mut full,
        strip_cells(&g, lb, opts, ctx),
    )?;
    if let Some(f) = full {
        pool.give(f.take());
    }
    if let (None, Some(m)) = (flat, opts.color_matrix.as_ref()) {
        color_matrix(&mut planes, m);
    }
    let inside = Inside::new(&g, b);
    let strips = cut_strips(planes.last().map_or(&[][..], |p| &p[..]), &g, b, opts.blur);
    let mut tmp = Vec::new();
    for p in planes.iter_mut() {
        grid_blur(p, &g, opts.blur, &inside, &mut tmp, false);
        extend_edges(p, &g, &inside, false);
    }
    if let (Some(c), Some(opacity), true) = (flat, direct, strips.is_empty()) {
        let layers = [Layer {
            grid: g,
            color: Some(c),
            planes,
            edge: None,
            loss: None,
        }];
        merge_onto(tgt, &layers, b, false, opacity, ctx.turbo);
        return Ok(None);
    }
    if tgt.scale > 1 && !strips.is_empty() {
        // Cut strips are full-resolution detail: not for a cell grid.
        ctx.bail.set(true);
        return Ok(None);
    }
    // `lb`: the layer's box on the target (on a cell grid whole cells of it; in a strip only the
    // rows the strip needs), which the caller composites it over.
    let mut pm = tgt.layer(lb, pool)?;
    {
        let layers = [Layer {
            grid: g,
            color: flat,
            planes,
            edge: None,
            loss: None,
        }];
        let mut lt = Target {
            pm: pm.as_mut(),
            ox: lb.x0 as i32,
            oy: lb.y0 as i32,
            scale: tgt.scale,
            float: None,
            rows: None,
            uncut: None,
        };
        // Into a transparent layer, so the merge's source-over is a plain write; flat layers keep
        // their colour through the colour space round trip, so only general ones convert.
        merge_onto(
            &mut lt,
            &layers,
            b,
            linear && flat.is_none(),
            1.0,
            ctx.turbo,
        );
    }
    for (strip, ext) in strips {
        // In a strip render, only the rows of the layer it keeps, computed over those rows and
        // the blur's reach (as the windowed renderer cuts an Exact layer).
        let (strip, ext) = if ctx.cut.get() {
            let Some(strip) = strip.intersect(lb) else {
                continue;
            };
            let reach = i64::from(crate::layer::effect_margin(opts)) + 2;
            let Some(ext) = ext.intersect(Bounds {
                y0: strip.y0 - reach,
                y1: strip.y1 + reach,
                ..ext
            }) else {
                continue;
            };
            (strip, ext)
        } else {
            (strip, ext)
        };
        exact_strip(&mut pm, lb, strip, ext, opts, children, user, ctx, pool)?;
    }
    Ok(Some(pm))
}

/// In a strip render (`lb`, the layer's rows the strip needs): the cell rows of `g` whose content
/// can reach those rows, through the blur (its reach on device pixels, and a cell per box pass on
/// the grid) and the upsampling's taps (two cells). The rest of the layer is not drawn: their
/// cells stay 0, which only cells beyond that reach read. `None` (every row) outside a strip.
fn strip_cells(g: &Grid, lb: Bounds, opts: &GroupOpts, ctx: &Ctx) -> Option<(usize, usize)> {
    if !ctx.cut.get() {
        return None;
    }
    let reach = f64::from(layer::effect_margin(opts)) + (2 + PASS_CELLS) as f64 * g.s as f64;
    let s = g.s as f64;
    let j0 = ((lb.y0 as f64 - reach - g.y0) / s).floor().max(0.0) as usize;
    let j1 = (((lb.y1 as f64 + reach - g.y0) / s).ceil().max(0.0) as usize).min(g.gh);
    (j0 > 0 || j1 < g.gh).then_some((j0.min(j1), j1))
}

/// The cells a grid blur's passes spread content by, beyond its reach on device pixels, at most
/// (each pass's kernel reaches a cell further at most; resvg's three boxes, one cell each).
pub(crate) const PASS_CELLS: usize = 3;

/// Where the layer box cuts content (the shape reaches the box edge), the blur's falloff at the
/// edge is resvg's zero padding applied to a hard edge, which a grid cell straddling the edge
/// cannot reproduce. Those edges get a strip `3 sigma` wide computed at full resolution as Exact
/// computes it: (strip, box it is computed over). The box reaches past the strip by the blur's
/// reach, so the inner cut does not show in the strip.
fn cut_strips(alpha: &[f32], g: &Grid, b: Bounds, sigma: f32) -> Vec<(Bounds, Bounds)> {
    if alpha.is_empty() || sigma >= STRIP_MAX_SIGMA {
        return Vec::new();
    }
    let reach = (blur::box_reach(sigma) as i64).wrapping_add(2);
    let wide = (3.0 * sigma).ceil() as i64 + 1;
    let xs = cover(g.x0, g.s, g.gw, b.x0, b.x1);
    let ys = cover(g.y0, g.s, g.gh, b.y0, b.y1);
    let first = |v: &[f32]| v.iter().position(|&f| f > 0.0);
    let last = |v: &[f32]| v.iter().rposition(|&f| f > 0.0);
    // Content in a column or row of edge cells (the ones the box edge passes through).
    let col = |i: usize| (0..g.gh).any(|j| alpha[j * g.gw + i] > CUT_ALPHA);
    let row = |j: usize| {
        alpha[j * g.gw..(j + 1) * g.gw]
            .iter()
            .any(|&v| v > CUT_ALPHA)
    };
    let mut out = Vec::new();
    let clip = |x0: i64, y0: i64, x1: i64, y1: i64| Bounds { x0, y0, x1, y1 }.intersect(b);
    let mut push = |strip: Option<Bounds>, ext: Option<Bounds>| {
        if let (Some(s), Some(e)) = (strip, ext) {
            out.push((s, e));
        }
    };
    if first(&xs).is_some_and(col) {
        push(
            clip(b.x0, b.y0, b.x0 + wide, b.y1),
            clip(b.x0, b.y0, b.x0 + wide + reach, b.y1),
        );
    }
    if last(&xs).is_some_and(col) {
        push(
            clip(b.x1 - wide, b.y0, b.x1, b.y1),
            clip(b.x1 - wide - reach, b.y0, b.x1, b.y1),
        );
    }
    if first(&ys).is_some_and(row) {
        push(
            clip(b.x0, b.y0, b.x1, b.y0 + wide),
            clip(b.x0, b.y0, b.x1, b.y0 + wide + reach),
        );
    }
    if last(&ys).is_some_and(row) {
        push(
            clip(b.x0, b.y1 - wide, b.x1, b.y1),
            clip(b.x0, b.y1 - wide - reach, b.x1, b.y1),
        );
    }
    out
}

/// Noise samples per axis per cell, at most (and at most the step). The colour matrix clips
/// (a gain and a negative offset make a threshold) and resvg's 8-bit round trip makes specks
/// a pixel wide (see [`noise_grid`]), so a cell's value is the mean of the matrix applied to
/// several samples rather than the matrix of one sample at the cell centre, which turned a
/// one-pixel speck into a whole cell (or missed it).
const NOISE_SAMPLES: usize = 2;

/// The premultiplied round trip moves a colour by up to 128 / alpha (8-bit) levels, times the
/// matrix's gain on colour channels. A cell takes [`NOISE_SAMPLES`] per axis where that can
/// exceed this many levels.
const SPECK_LEVELS: f32 = 32.0;

/// From this sigma on the grid alone meets the bar at a cut edge (the step is capped at 16, so
/// cells shrink against the falloff), and strips would cost a lot (they are about 6 sigma
/// wide): a hard edge cut by a region measured 92.6 to 96.4% within 2 for sigma 16 to 28,
/// 99.1% at 30 and 99.3% at 40 without strips; with strips 99.5% or more from sigma 6.
pub(crate) const STRIP_MAX_SIGMA: f32 = 40.0;

/// Alpha in an edge cell above which the box edge counts as cutting content.
const CUT_ALPHA: f32 = 1.0 / 255.0;

/// The layer's pixels in `strip` (inside the layer `pm` over `b`) replaced by Exact's: the
/// children drawn over `ext`, the effects applied there, the strip copied out.
#[allow(clippy::too_many_arguments)]
fn exact_strip(
    pm: &mut geom::Pixmap,
    b: Bounds,
    strip: Bounds,
    ext: Bounds,
    opts: &GroupOpts,
    children: &[Op],
    user: geom::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
) -> Result<(), Error> {
    let mut e = pool.pixmap(ext.width(), ext.height())?;
    {
        let mut et = Target {
            pm: e.as_mut(),
            ox: ext.x0 as i32,
            oy: ext.y0 as i32,
            scale: 1,
            float: None,
            rows: None,
            uncut: None,
        };
        draw_ops(children, &mut et, user, ctx, pool)?;
    }
    layer::effects(&mut e, opts, pool)?;
    let (ew, pw) = (ext.width() as usize * 4, b.width() as usize * 4);
    let n = strip.width() as usize * 4;
    let src = e.data();
    let dst = pm.data_mut();
    for y in strip.y0..strip.y1 {
        let si = (y - ext.y0) as usize * ew + (strip.x0 - ext.x0) as usize * 4;
        let di = (y - b.y0) as usize * pw + (strip.x0 - b.x0) as usize * 4;
        dst[di..di + n].copy_from_slice(&src[si..si + n]);
    }
    pool.give(e.take());
    Ok(())
}

/// The colour matrix on premultiplied `[r, g, b, a]` planes, on unpremultiplied values (also
/// where alpha is 0, as resvg does).
fn color_matrix(planes: &mut [Vec<f32>], m: &crate::cmd::ColorMatrix) {
    let [r, g, b, a] = planes else {
        return;
    };
    for i in 0..a.len() {
        let al = a[i];
        let c = if al > 0.0 {
            [r[i] / al, g[i] / al, b[i] / al].map(|v| v.min(1.0))
        } else {
            [0.0; 3]
        };
        let row = |k: usize| {
            (c[0] * m[k] + c[1] * m[k + 1] + c[2] * m[k + 2] + al * m[k + 3] + m[k + 4])
                .clamp(0.0, 1.0)
        };
        let out_a = row(15);
        r[i] = row(0) * out_a;
        g[i] = row(5) * out_a;
        b[i] = row(10) * out_a;
        a[i] = out_a;
    }
}

/// One blurred layer on its grid: alpha only with a flat colour, else premultiplied RGBA planes.
struct Layer {
    grid: Grid,
    color: Option<[f32; 3]>,
    planes: Vec<Vec<f32>>,
    /// For a layer blurred over content the box cuts: the planes hold the blur divided by the
    /// box's own blurred profile (see [`normalise_edges`]), and the upsampled values are
    /// multiplied back by the per-pixel profiles.
    edge: Option<Edge>,
    /// For a flat noise layer: what resvg's truncation of each colour channel takes off it
    /// (see [`trunc_loss`]), taken off its colour as it is merged.
    loss: Option<[f32; 4]>,
}

/// What resvg's arithmetic composite truncates off a flat noise layer's colour, per channel
/// (premultiplied, 0..1), where the layer shows. resvg truncates the layer's alpha (`u`, in
/// 8-bit levels) and each premultiplied colour channel (about `c u`) to 8 bits separately. A
/// flat layer here holds the alpha alone and is coloured `c` times it as it is merged, which is
/// `{c u} - c {u}` levels more than resvg's channel at each pixel: on average `(1 - c) / 2` of a
/// level, once the alpha is a level or more (below that both truncate to 0). Left in, it summed
/// over the nebula gas's five flat layers to about half a level too bright in red and green,
/// enough to take a dense gas under the bar (ruling R24's dense corner, Task 11 round 5).
fn trunc_loss(c: [f32; 3]) -> [f32; 4] {
    let l = |c: f32| (1.0 - c) * 0.5 / 255.0;
    [l(c[0]), l(c[1]), l(c[2]), 0.0]
}

/// resvg's zero padding at the layer box's edges, per pixel: how much of a constant survives
/// the blur at each column (`x`, from the box's left edge) and row (`y`, from its top).
struct Edge {
    x0: i64,
    y0: i64,
    x: std::rc::Rc<[f32]>,
    y: std::rc::Rc<[f32]>,
}

/// Upsample `layers` (Catmull-Rom), merge them source-over in order, convert to sRGB when `linear`,
/// and composite the result with `opacity` onto `tgt` over the device box `b`. On a cell grid
/// (`tgt.scale` above 1) each cell takes the value at its centre, and the cells one past `b`
/// are written too (from the layers' extended edges), so the final upsampling near the box edge
/// does not lean on cells the layer never reached (see `crate::coarse`). In Turbo (`turbo`), a
/// layer not on the target's columns is upsampled along x first ([`XRows`]).
fn merge_onto(
    tgt: &mut Target,
    layers: &[Layer],
    b: Bounds,
    linear: bool,
    opacity: f32,
    turbo: bool,
) {
    let _p = profile::span(Stage::Composite);
    let (tw, th) = (i64::from(tgt.pm.width()), i64::from(tgt.pm.height()));
    let (ox, oy) = (i64::from(tgt.ox), i64::from(tgt.oy));
    let k = i64::from(tgt.scale);
    // The target pixels to write, as indices into the target.
    let span = |lo: i64, hi: i64, o: i64, n: i64| {
        if k == 1 {
            ((lo - o).max(0), (hi - o).min(n))
        } else {
            (
                (lo - k - o).div_euclid(k).max(0),
                (hi + k - o + k - 1).div_euclid(k).min(n),
            )
        }
    };
    let (x_lo, x_hi) = span(b.x0, b.x1, ox, tw);
    let (y_lo, y_hi) = span(b.y0, b.y1, oy, th);
    // A strip's window: only its rows (each target row is made on its own from the grid rows
    // its taps read, so they are the whole merge's rows).
    let (y_lo, y_hi, f_row0) = match tgt.rows {
        Some((r0, r1)) => (
            y_lo.max(i64::from(r0)),
            y_hi.min(i64::from(r1)),
            i64::from(r0),
        ),
        None => (y_lo, y_hi, 0),
    };
    if x_lo >= x_hi || y_lo >= y_hi {
        return;
    }
    let nx = (x_hi - x_lo) as usize;
    // The device position of target pixel `i`'s centre along an axis from `o`.
    let centre = move |o: i64, i: i64| (o + i * k) as f64 + 0.5 * k as f64;
    let tx: Vec<Vec<Tap>> = layers
        .iter()
        .map(|l| {
            let c = (x_lo..x_hi).map(|i| centre(ox, i));
            taps(l.grid.x0, l.grid.s, l.grid.gw, c)
        })
        .collect();
    let ty: Vec<Vec<Tap>> = layers
        .iter()
        .map(|l| {
            let c = (y_lo..y_hi).map(|j| centre(oy, j));
            taps(l.grid.y0, l.grid.s, l.grid.gh, c)
        })
        .collect();
    // Per layer whose taps along x are all the identity on consecutive cells (its grid is the
    // target's, as for a step-2 layer on the coarse frame's cells): the offset from target
    // column to cell.
    let shift: Vec<Option<usize>> = tx
        .iter()
        .map(|t| {
            let off = t.first()?.i[1] as usize;
            t.iter()
                .enumerate()
                .all(|(x, t)| t.w == IDENTITY && t.i[1] as usize == x + off)
                .then_some(off)
        })
        .collect();
    // Per layer whose taps repeat (see `Phases::of`): its taps by phase.
    let phases: Vec<Option<Phases>> = layers
        .iter()
        .zip(&tx)
        .zip(&shift)
        .map(|((l, t), sh)| {
            let k = k as usize;
            if sh.is_some() {
                return None;
            }
            Phases::of(t, l.grid.s, k)
        })
        .collect();
    // Per layer with an edge: its profile per target column and row (the mean over a cell's
    // pixels, the end values past the box).
    let profile = |p: &[f32], p0: i64, o: i64, lo: i64, hi: i64| -> Vec<f32> {
        let n = p.len() as i64;
        (lo..hi)
            .map(|i| {
                let d0 = o + i * k - p0;
                let sum: f32 = (d0..d0 + k).map(|d| p[d.max(0).min(n - 1) as usize]).sum();
                sum / k as f32
            })
            .collect()
    };
    let edges: Vec<Option<(Vec<f32>, Vec<f32>)>> = layers
        .iter()
        .map(|l| {
            l.edge.as_ref().map(|e| {
                // Whole blocks of four along x, as the merge reads it (see `RowLayer`).
                let mut x = profile(&e.x, e.x0, ox, x_lo, x_hi);
                x.resize(nx.next_multiple_of(4), 0.0);
                (x, profile(&e.y, e.y0, oy, y_lo, y_hi))
            })
        })
        .collect();
    // Per layer and plane, the current output row interpolated from the grid rows.
    let mut rows: Vec<Vec<Vec<f32>>> = layers
        .iter()
        .map(|l| vec![vec![0f32; l.grid.gw]; l.planes.len()])
        .collect();
    // Per layer: the pixel span this row touches, and each plane upsampled over the row.
    let mut span = vec![(0usize, 0usize); layers.len()];
    let mut up: Vec<Vec<Vec<f32>>> = layers
        .iter()
        .map(|l| vec![vec![0f32; nx.next_multiple_of(4)]; l.planes.len()])
        .collect();
    // Turbo: layers not on the target's columns are upsampled along x once per grid row (into a
    // ring of the last four, see `XRows`), and a target row is those rows' sum along y.
    let mut xrows: Vec<Option<XRows>> = layers
        .iter()
        .zip(&shift)
        .map(|(l, sh)| (turbo && sh.is_none()).then(|| XRows::new(l.planes.len(), nx)))
        .collect();
    let colors: Vec<[f32; 3]> = layers.iter().map(|l| l.color.unwrap_or([0.0; 3])).collect();
    // The merged row in blocks of four pixels, and one pixel per entry (whole blocks).
    let mut blocks = vec![[[0f32; 4]; 4]; nx.div_ceil(4)];
    let mut acc = vec![[0f32; 4]; blocks.len() * 4];
    let stride = tw as usize * 4;
    // On float cells: what the 8-bit writers left goes under this layer first.
    tgt.flush();
    let mut float = tgt.float.as_deref_mut();
    // One flat layer (no truncation loss) onto float cells takes `flat_over`.
    let one_flat = !linear
        && float.is_some()
        && matches!(layers, [l] if l.loss.is_none()
            && l.color.is_some_and(|c| c.iter().all(|c| (0.0..=1.0).contains(c))));
    // Turbo: a flat layer upsampled along x per grid row is summed along y as the merge reads it
    // (`RowLayer::ys`), not into `up` first (`one_flat` reads `up`).
    let fused: Vec<bool> = layers
        .iter()
        .zip(&xrows)
        .map(|(l, xr)| xr.is_some() && l.color.is_some() && l.planes.len() == 1 && !one_flat)
        .collect();
    let data = tgt.pm.data_mut();
    for (yy, y) in (y_lo..y_hi).enumerate() {
        let (mut x_min, mut x_max) = (nx, 0);
        // Along y: grid rows a target row's centre sits on are read in place; others are
        // interpolated into `rows`.
        for (li, l) in layers.iter().enumerate() {
            let t = ty[li][yy];
            if t.w == IDENTITY || xrows[li].is_some() {
                continue;
            }
            let gw = l.grid.gw;
            for (row, p) in rows[li].iter_mut().zip(&l.planes) {
                let r = t.i.map(|j| &p[j as usize * gw..][..gw]);
                for (x, o) in row.iter_mut().enumerate() {
                    *o = r[0][x] * t.w[0] + r[1][x] * t.w[1] + r[2][x] * t.w[2] + r[3][x] * t.w[3];
                }
            }
        }
        for (li, l) in layers.iter().enumerate() {
            let t = ty[li][yy];
            let flat = l.color.is_some();
            let (s0, s1) = if let Some(xr) = &mut xrows[li] {
                let ph = phases[li].as_ref();
                if fused[li] {
                    xr.span(l, t, &tx[li], ph)
                } else {
                    xr.row(l, t, &tx[li], ph, &mut up[li])
                }
            } else {
                let gw = l.grid.gw;
                // A cell centre on the target's centre: the interpolated row is exactly this one.
                let at = t.i[1] as usize * gw;
                let row = |pi: usize| -> &[f32] {
                    if t.w == IDENTITY {
                        &l.planes[pi][at..at + gw]
                    } else {
                        &rows[li][pi]
                    }
                };
                // The alpha plane is the last one; only pixels whose taps reach a cell with
                // alpha are computed.
                let (s0, s1) = reach(row(l.planes.len() - 1), &tx[li]);
                // A flat layer's edge profile is applied by the merge.
                if s0 < s1 {
                    for (pi, u) in up[li].iter_mut().enumerate() {
                        let ph = phases[li].as_ref();
                        upsample_x(row(pi), u, &tx[li], shift[li], ph, s0, s1);
                    }
                }
                (s0, s1)
            };
            span[li] = (s0, s1);
            if s0 >= s1 {
                continue;
            }
            x_min = x_min.min(s0);
            x_max = x_max.max(s1);
            if !flat && let Some((ex, ey)) = &edges[li] {
                let fy = ey[yy];
                let ex = &ex[s0..s1];
                for u in up[li].iter_mut() {
                    for (o, &fx) in u[s0..s1].iter_mut().zip(ex) {
                        *o *= fx * fy;
                    }
                }
            }
        }
        if x_min >= x_max {
            continue;
        }
        // This row's part of layer `li` (see `RowLayer`), `None` where it has none.
        let row_layer = |li: usize| -> Option<RowLayer> {
            let l = &layers[li];
            let (s0, s1) = span[li];
            if s0 >= s1 {
                return None;
            }
            let u = &up[li];
            let ys = match &xrows[li] {
                Some(xr) if fused[li] => Some((xr.ring(ty[li][yy], 0), ty[li][yy].w)),
                _ => None,
            };
            let ua = if ys.is_some() {
                &[][..]
            } else {
                &u[u.len() - 1][..]
            };
            // A flat layer's edge profile, `fx fy` per pixel (the planes' own edge multiply
            // above, done here).
            let edge = match (&edges[li], l.color) {
                (Some((ex, ey)), Some(_)) => Some((&ex[..], ey[yy])),
                _ => None,
            };
            let rgb = l.color.is_none().then(|| [&u[0][..], &u[1][..], &u[2][..]]);
            Some(RowLayer {
                s0,
                s1,
                ua,
                ys,
                rgb,
                color: colors[li],
                loss: l.loss,
                edge,
            })
        };
        // Float cells hold the window's rows only (`Target::rows`).
        let start = (y - f_row0) as usize * tw as usize + x_lo as usize;
        if one_flat && let Some(f) = float.as_deref_mut() {
            // One flat layer onto float cells: straight onto them (see `flat_over`).
            if let Some(row) = row_layer(0) {
                flat_over(&mut f[start + row.s0..start + row.s1], &row, opacity);
            }
            continue;
        }
        // Merge source-over, layer by layer over the row (premultiplied), four pixels at a time
        // (see `merge_layer`), then one pixel per entry of `acc`.
        let (b_lo, b_hi) = (x_min / 4, x_max.div_ceil(4));
        blocks[b_lo..b_hi].fill([[0.0; 4]; 4]);
        for row in (0..layers.len()).filter_map(row_layer) {
            merge_layer(&mut blocks, &row);
        }
        if !linear && let Some(f) = float.as_deref_mut() {
            // The same source-over, unrounded, straight from the blocks (pixels before `x_min`
            // in the first block hold no alpha).
            blocks_over(
                &mut f[start + b_lo * 4..start + x_max],
                &blocks[b_lo..b_hi],
                opacity,
            );
            continue;
        }
        unblock(&blocks[b_lo..b_hi], &mut acc[b_lo * 4..b_hi * 4]);
        if let Some(f) = float.as_deref_mut() {
            // The same source-over, unrounded.
            let line = &mut f[start + x_min..start + x_max];
            let acc = &acc[x_min..x_max];
            if linear {
                for (px, &m) in line.iter_mut().zip(acc) {
                    let Some((c, a)) = merged(m, true) else {
                        continue;
                    };
                    let a = a * opacity;
                    let ia = 1.0 - a;
                    for k in 0..3 {
                        px[k] = c[k] * opacity + px[k] * ia;
                    }
                    px[3] = a + px[3] * ia;
                }
                continue;
            }
            for (px, m) in line.iter_mut().zip(acc) {
                if m[3] > 0.0 {
                    cell_over(px, m, opacity);
                }
            }
            continue;
        }
        let line_start = y as usize * stride + x_lo as usize * 4;
        let line = &mut data[line_start..line_start + nx * 4];
        for (x, px) in line.as_chunks_mut::<4>().0[x_min..x_max]
            .iter_mut()
            .enumerate()
            .map(|(i, p)| (i + x_min, p))
        {
            let Some((c, a)) = merged(acc[x], linear) else {
                continue;
            };
            let a = a * opacity;
            let ia = 1.0 - a;
            for k in 0..3 {
                px[k] = (c[k] * opacity * 255.0 + f32::from(px[k]) * ia + 0.5) as u8;
            }
            px[3] = (a * 255.0 + f32::from(px[3]) * ia + 0.5) as u8;
        }
    }
}

/// The target pixels (by their taps along x, `tx`) whose taps reach a cell where `alpha` is
/// above 0.
#[inline(never)]
fn reach(alpha: &[f32], tx: &[Tap]) -> (usize, usize) {
    match alpha_ends(alpha) {
        (Some(c0), Some(c1)) => {
            let s0 = tx.partition_point(|t| (t.i[3] as usize) < c0);
            let s1 = tx.partition_point(|t| (t.i[0] as usize) <= c1);
            (s0, s1.max(s0))
        }
        _ => (0, 0),
    }
}

/// The first and the last of `alpha`'s cells above 0 (`position` and `rposition` of `v > 0`),
/// four cells at a time: a row is mostly cleared cells either side of a layer's content.
fn alpha_ends(alpha: &[f32]) -> (Option<usize>, Option<usize>) {
    let zero = F4::splat(0.0);
    let (quads, rest) = alpha.as_chunks::<4>();
    let n4 = quads.len() * 4;
    // Lanes above 0 of four cells (bit `i` for cell `i`).
    let above = |q: &[f32; 4]| zero.lt(F4::load(q));
    let first = quads
        .iter()
        .enumerate()
        .find_map(|(j, q)| match above(q) {
            0 => None,
            m => Some(j * 4 + m.trailing_zeros() as usize),
        })
        .or_else(|| rest.iter().position(|&v| v > 0.0).map(|i| n4 + i));
    let Some(first) = first else {
        return (None, None);
    };
    let last = rest
        .iter()
        .rposition(|&v| v > 0.0)
        .map(|i| n4 + i)
        .or_else(|| {
            quads
                .iter()
                .enumerate()
                .rev()
                .find_map(|(j, q)| match above(q) {
                    0 => None,
                    m => Some(j * 4 + 31 - m.leading_zeros() as usize),
                })
        });
    (Some(first), last)
}

/// Row `r` upsampled along x (taps `tx`) into `u` over `s0..s1`: a copy for identity taps on
/// consecutive cells (from cell `shift`, exactly what the taps give), by phase (`ph`), else tap
/// by tap.
fn upsample_x(
    r: &[f32],
    u: &mut [f32],
    tx: &[Tap],
    shift: Option<usize>,
    ph: Option<&Phases>,
    s0: usize,
    s1: usize,
) {
    if let Some(off) = shift {
        u[s0..s1].copy_from_slice(&r[s0 + off..s1 + off]);
    } else if let Some(ph) = ph {
        ph.apply(tx, r, u, s0, s1);
    } else {
        for (o, t) in u[s0..s1].iter_mut().zip(&tx[s0..s1]) {
            *o = t.apply(r);
        }
    }
}

/// Turbo's upsampling of a layer not on the target's columns (see [`merge_onto`]): each grid
/// row is upsampled along x once, into slot `j % 4` of a ring (a target row's taps read four
/// consecutive grid rows), and a target row is the sum along y of its rows' upsampled values,
/// four pixels at a time. Fast upsamples along y first, per target row, then along x; the two
/// orders differ in f32 rounding, plus near-zero Catmull-Rom ringing (about a level at most)
/// on the pixels where Fast's span clips and XRows' wider span does not
/// (`tests::xrows_match_the_y_first_upsample`), but the x
/// pass then runs once per grid row instead of once per target row (a step 6 layer on 2 pixel
/// cells: a third as often). The nebula's composite at 1080p: -0.3 ms with Fast's steps, -0.5
/// with Turbo's step 3 filaments (Task 11 round 14).
struct XRows {
    /// Per slot: the grid row it holds (`u32::MAX` for none), its span of target pixels (taps
    /// reaching a cell with alpha; 0 outside it) and its upsampled planes.
    key: [u32; 4],
    span: [(usize, usize); 4],
    planes: [Vec<Vec<f32>>; 4],
}

impl XRows {
    fn new(n: usize, nx: usize) -> XRows {
        XRows {
            key: [u32::MAX; 4],
            span: [(0, 0); 4],
            planes: std::array::from_fn(|_| vec![vec![0f32; nx.next_multiple_of(4)]; n]),
        }
    }

    /// Grid row `j` of `l` upsampled along x into its slot (if it is not there already).
    fn load(&mut self, l: &Layer, j: u32, tx: &[Tap], ph: Option<&Phases>) {
        let k = j as usize % 4;
        if self.key[k] == j {
            return;
        }
        let (o0, o1) = self.span[k];
        for p in self.planes[k].iter_mut() {
            p[o0..o1].fill(0.0);
        }
        let gw = l.grid.gw;
        let at = j as usize * gw;
        let (s0, s1) = reach(&l.planes[l.planes.len() - 1][at..at + gw], tx);
        for (p, u) in l.planes.iter().zip(self.planes[k].iter_mut()) {
            upsample_x(&p[at..at + gw], u, tx, None, ph, s0, s1);
        }
        self.key[k] = j;
        self.span[k] = (s0, s1);
    }

    /// The grid rows the target row whose taps along y are `t` reads, loaded (see `load`), and
    /// the span of target pixels it touches (the union of its rows' spans; (0, 0) for none).
    fn span(&mut self, l: &Layer, t: Tap, tx: &[Tap], ph: Option<&Phases>) -> (usize, usize) {
        for &j in &t.i {
            self.load(l, j, tx, ph);
        }
        let (s0, s1) =
            t.i.iter()
                .map(|&j| self.span[j as usize % 4])
                .filter(|s| s.0 < s.1)
                .fold((usize::MAX, 0), |a, s| (a.0.min(s.0), a.1.max(s.1)));
        if s0 >= s1 { (0, 0) } else { (s0, s1) }
    }

    /// Plane `pi` of the four grid rows (loaded by `span`) the target row whose taps along y are
    /// `t` reads, whole groups of four (0 outside their spans): its value is their sum with
    /// weights `t.w`, in that order.
    fn ring(&self, t: Tap, pi: usize) -> [&[f32]; 4] {
        t.i.map(|j| &self.planes[j as usize % 4][pi][..])
    }

    /// The target row whose taps along y are `t` into `up` (per plane, padded to whole groups of
    /// four), over the span it returns (the union of its rows' spans). Whole groups of four, so
    /// a few pixels either side of the span are written too.
    fn row(
        &mut self,
        l: &Layer,
        t: Tap,
        tx: &[Tap],
        ph: Option<&Phases>,
        up: &mut [Vec<f32>],
    ) -> (usize, usize) {
        let (s0, s1) = self.span(l, t, tx, ph);
        if s0 >= s1 {
            return (0, 0);
        }
        let ks = t.i.map(|j| j as usize % 4);
        let (g0, g1) = (s0 / 4, s1.div_ceil(4));
        let w = t.w.map(F4::splat);
        for (pi, u) in up.iter_mut().enumerate() {
            let [r0, r1, r2, r3] = ks.map(|k| &self.planes[k][pi].as_chunks::<4>().0[g0..g1]);
            let out = &mut u.as_chunks_mut::<4>().0[g0..g1];
            let sum = |a: &[f32; 4], b: &[f32; 4], c: &[f32; 4], d: &[f32; 4]| {
                F4::load(a)
                    .mul(w[0])
                    .add(F4::load(b).mul(w[1]))
                    .add(F4::load(c).mul(w[2]))
                    .add(F4::load(d).mul(w[3]))
                    .to_array()
            };
            // Sixteen pixels per step, then the rest four at a time: a step's loads are constant
            // offsets from one pointer per row, so V8's baseline compiler (Liftoff, which does
            // not unroll) pays its per-iteration cost a quarter as often. Zipped, so the loops
            // index nothing (one bounds check per access in wasm).
            let n = out.len();
            let (o16, ot) = out.as_chunks_mut::<4>();
            fn q(r: &[[f32; 4]], n: usize) -> (&[[[f32; 4]; 4]], &[[f32; 4]]) {
                r[..n].as_chunks::<4>()
            }
            let ((a16, at), (b16, bt)) = (q(r0, n), q(r1, n));
            let ((c16, ct), (d16, dt)) = (q(r2, n), q(r3, n));
            for ((((o, a), b), c), d) in o16.iter_mut().zip(a16).zip(b16).zip(c16).zip(d16) {
                for i in 0..4 {
                    o[i] = sum(&a[i], &b[i], &c[i], &d[i]);
                }
            }
            for ((((o, a), b), c), d) in ot.iter_mut().zip(at).zip(bt).zip(ct).zip(dt) {
                *o = sum(a, b, c, d);
            }
        }
        (s0, s1)
    }
}

/// One layer's part of a merged row: its span `s0..s1` of the row and, per pixel of the row, its
/// alpha and (a general layer) its premultiplied colour planes, else its flat colour, with
/// resvg's truncation loss and edge profile when it has them. The rows are indexed by the pixel
/// and hold whole blocks of four (at least `4 ceil(s1 / 4)` values): the merge loads a block's
/// four values at once, at the span's ends too, and keeps only the lanes in the span. Values
/// outside the span are never used, whatever they are.
struct RowLayer<'r> {
    s0: usize,
    s1: usize,
    /// Alpha per pixel; empty when `ys` holds it.
    ua: &'r [f32],
    /// Turbo, a flat layer upsampled along x per grid row ([`XRows`]): alpha per pixel is the sum
    /// of these four rows with these weights, in order, which is what [`XRows::row`] writes, made
    /// as the merge reads it.
    ys: Option<([&'r [f32]; 4], [f32; 4])>,
    rgb: Option<[&'r [f32]; 3]>,
    color: [f32; 3],
    loss: Option<[f32; 4]>,
    /// A flat layer's edge profile along the row, and down it at this row (`fx fy` per pixel).
    edge: Option<(&'r [f32], f32)>,
}

/// Merge `l` source-over onto `blocks` over its span. Block `b` holds pixels `4b..4b + 4`, one
/// `[f32; 4]` per channel (R, G, B, A), so four pixels share each step. Lane by lane these are
/// the products, sums, clamps and maxima of a pixel at a time with its channels in the lanes
/// (`merge_layer_matches_the_pixel_merge`); lanes outside the span keep what they hold. Alpha's
/// clamp to 0..1 and the flat noise colour's maxima with 0 are the integer forms ([`F4::unit`],
/// [`F4::max0`]): the same values for anything but NaN, except that a -0 alpha comes out +0,
/// which gives the same sums (`a + o (1 - a)` with `o` at least +0, and `c a` taken to at least
/// +0 or added to such an `o`). On x86, V8's NaN-propagating `f32x4.max` is about eight
/// instructions where the integer form is one.
fn merge_layer(blocks: &mut [[[f32; 4]; 4]], l: &RowLayer) {
    let (s0, s1) = (l.s0, l.s1);
    let (zero, one) = (F4::splat(0.0), F4::splat(1.0));
    let k = [l.color[0], l.color[1], l.color[2], 1.0].map(F4::splat);
    match (l.rgb, l.loss, l.edge) {
        (Some([ur, ug, ub]), _, _) => each_block(blocks, s0, s1, [l.ua, ur, ug, ub], |o, v| {
            let a = v[0].unit();
            let ia = one.sub(a);
            let c = |i: usize| v[i + 1].clamp(zero, a).add(o[i].mul(ia));
            [c(0), c(1), c(2), a.add(o[3].mul(ia))]
        }),
        (None, Some(loss), _) => {
            // A flat noise layer: its colour less resvg's truncation (see `trunc_loss`),
            // which comes in over the first level of alpha and, where the box cuts the layer,
            // falls off with the blur's profile there (`reach`) as the alpha does:
            // `c a - loss min(255 a, reach)`, at least 0, which is the larger of
            // `c a - loss reach` and `(c - 255 loss) a`. `min(255 a, reach)` is a proxy, not
            // the exact condition: resvg's truncation happens before the blur, where the
            // layer's alpha is a level or more, and `a` here is the blurred alpha.
            let low = F4::load(&[l.color[0], l.color[1], l.color[2], 1.0])
                .sub(F4::load(&loss).mul(F4::splat(255.0)))
                .to_array()
                .map(F4::splat);
            // Alpha loses nothing (`trunc_loss`): its lane is `max(a - 0, 1 a, 0) + o (1 - a)`,
            // which is `a + o (1 - a)` (for a negative zero `a` too, under the sum).
            debug_assert_eq!(loss[3], 0.0);
            let loss = loss.map(F4::splat);
            let rgb = [loss[0], loss[1], loss[2]];
            flat_blocks(blocks, l, |o: [F4; 4], a: F4, f: Option<F4>| {
                let cut = match f {
                    Some(f) => rgb.map(|l| l.mul(f)),
                    None => rgb,
                };
                let a = a.unit();
                let ia = one.sub(a);
                let c = |i: usize| {
                    k[i].mul(a)
                        .sub(cut[i])
                        .max0(low[i].mul(a))
                        .add(o[i].mul(ia))
                };
                [c(0), c(1), c(2), a.add(o[3].mul(ia))]
            })
        }
        (None, None, _) => {
            // Alpha's colour is 1: `1 a` is `a`.
            flat_blocks(blocks, l, |o: [F4; 4], a: F4, _| {
                let a = a.unit();
                let ia = one.sub(a);
                let c = |i: usize| k[i].mul(a).add(o[i].mul(ia));
                [c(0), c(1), c(2), a.add(o[3].mul(ia))]
            })
        }
    }
}

/// A flat layer `l` merged onto `blocks` (see [`merge_layer`]) by `over`, which takes a block's
/// channels, the layer's alpha there and, with an edge profile, that profile (`fx fy`; the alpha
/// is already multiplied by it). The alpha is `l.ua` or, in Turbo, the sum of `l.ys`'s rows.
#[inline(always)]
fn flat_blocks(
    blocks: &mut [[[f32; 4]; 4]],
    l: &RowLayer,
    over: impl Fn([F4; 4], F4, Option<F4>) -> [F4; 4],
) {
    let (s0, s1) = (l.s0, l.s1);
    match (l.ys, l.edge) {
        (None, Some((ex, fy))) => {
            let fy = F4::splat(fy);
            each_block(blocks, s0, s1, [l.ua, ex], |o, v| {
                let f = v[1].mul(fy);
                over(o, v[0].mul(f), Some(f))
            })
        }
        (None, None) => each_block(blocks, s0, s1, [l.ua], |o, v| over(o, v[0], None)),
        (Some(([r0, r1, r2, r3], w)), edge) => {
            let w = w.map(F4::splat);
            // The same sum as `XRows::row`'s.
            let sum = |v: &[F4]| {
                v[0].mul(w[0])
                    .add(v[1].mul(w[1]))
                    .add(v[2].mul(w[2]))
                    .add(v[3].mul(w[3]))
            };
            match edge {
                Some((ex, fy)) => {
                    let fy = F4::splat(fy);
                    each_block(blocks, s0, s1, [r0, r1, r2, r3, ex], |o, v| {
                        let f = v[4].mul(fy);
                        over(o, sum(&v).mul(f), Some(f))
                    })
                }
                None => each_block(blocks, s0, s1, [r0, r1, r2, r3], |o, v| {
                    over(o, sum(&v), None)
                }),
            }
        }
    }
}

/// `kernel` over the blocks that span `s0..s1` touches: a block's channels and its four pixels
/// of each of `srcs` (indexed by the pixel, whole blocks of four, see [`RowLayer`]) to its new
/// channels. Lanes outside the span keep what they hold: at the span's ends the kernel runs on
/// the whole block (lanes are independent) and only the lanes in the span are kept. Building
/// those blocks lane by lane (0 outside the span) cost about a thousand WASM instructions per
/// end, twice per row and layer, which V8's baseline compiler (Liftoff) runs one by one (the
/// nebula's gas at 1080p, Task 11 round 22).
fn each_block<const N: usize>(
    blocks: &mut [[[f32; 4]; 4]],
    s0: usize,
    s1: usize,
    srcs: [&[f32]; N],
    kernel: impl Fn([F4; 4], [F4; N]) -> [F4; 4],
) {
    let load = |blk: &[[f32; 4]; 4]| blk.map(|c| F4::load(&c));
    debug_assert!(srcs.iter().all(|v| v.len() >= s1.next_multiple_of(4)));
    // Whole blocks, four pixels of each source at a time.
    let (f0, f1) = (s0.div_ceil(4), s1 / 4);
    if f0 < f1 {
        let n = f1 - f0;
        let ins = srcs.map(|v| &v[f0 * 4..f1 * 4].as_chunks::<4>().0[..n]);
        // Two blocks per step (see `XRows::row`), then the odd one.
        let (pairs, odd) = blocks[f0..f1].as_chunks_mut::<2>();
        for (j, blk) in pairs.iter_mut().enumerate() {
            for (h, blk) in blk.iter_mut().enumerate() {
                *blk = kernel(load(blk), ins.map(|v| F4::load(&v[2 * j + h]))).map(F4::to_array);
            }
        }
        if let [blk] = odd {
            *blk = kernel(load(blk), ins.map(|v| F4::load(&v[n - 1]))).map(F4::to_array);
        }
    }
    // The blocks the span only partly covers, at its ends (one when it is inside a block).
    let (b0, b1) = (s0 / 4, (s1 - 1) / 4);
    let ends = [Some(b0), (b1 != b0).then_some(b1)];
    for b in ends.into_iter().flatten() {
        let x0 = b * 4;
        if x0 >= s0 && x0 + 4 <= s1 {
            continue;
        }
        let ins = srcs.map(|v| F4::load(&v[x0..].as_chunks::<4>().0[0]));
        let new = kernel(load(&blocks[b]), ins);
        // The lanes in the span.
        let (lo, hi) = (s0.max(x0) - x0, s1.min(x0 + 4) - x0);
        for (c, v) in blocks[b].iter_mut().zip(new) {
            for (i, (c, v)) in c.iter_mut().zip(v.to_array()).enumerate() {
                if lo <= i && i < hi {
                    *c = v;
                }
            }
        }
    }
}

/// Blocks of four pixels (see [`merge_layer`]) out to one pixel per entry of `acc`, a transpose
/// per block. On the 8-bit merge (Fast's nebula gas at 1080p) it beats the lane by lane copy
/// under both tiers: composite 25.54 against 25.94 ms under Liftoff, 13.71 against 14.01 under
/// TurboFan (Task 11 round 22).
fn unblock(blocks: &[[[f32; 4]; 4]], acc: &mut [[f32; 4]]) {
    for (b, a) in blocks.iter().zip(acc.as_chunks_mut::<4>().0) {
        *a = F4::transpose(b.map(|c| F4::load(&c))).map(F4::to_array);
    }
}

/// Merged blocks (see [`merge_layer`]) written onto float cells `line` (pixel `4b + i` from lane
/// `i` of block `b`), each pixel whose alpha is above 0 as [`cell_over`] writes it, one pixel at
/// a time. Blocks whose four pixels all had alpha once ran as four lanes of pixels with the
/// cells turned into channel rows and back (`F4::transpose`): V8's baseline compiler (Liftoff)
/// makes each of those two-input shuffles a table lookup with its mask built anew, and a pixel
/// at a time is 0.25 ms faster under Liftoff on the nebula at 1080p and the same under TurboFan
/// (Task 11 round 22).
fn blocks_over(line: &mut [[f32; 4]], blocks: &[[[f32; 4]; 4]], opacity: f32) {
    for (px4, b) in line.chunks_mut(4).zip(blocks) {
        for (i, px) in px4.iter_mut().enumerate() {
            let m = [b[0][i], b[1][i], b[2][i], b[3][i]];
            if m[3] > 0.0 {
                cell_over(px, &m, opacity);
            }
        }
    }
}

/// One flat layer without truncation loss (`l`, `rgb` and `loss` unset; its colour within 0..1)
/// written source-over with `opacity` straight onto float cells `line` (its span `l.s0..l.s1`):
/// the values [`merge_layer`] onto cleared blocks then [`blocks_over`] give, with a zero's sign
/// the only difference (`flat_over_matches_merge_then_blocks_over`), without the blocks. A
/// pixel's merged colour there is `min(k u + 0, u)` (`u` its alpha, clamped to 0..1 as the merge
/// clamps it; the `+ 0` is the merge's `o (1 - u)` over cleared blocks), which is `k u` for a
/// colour `k` within 0..1 (up to a zero's sign), and it is written as [`cell_over`] writes it,
/// `k u opacity + px (1 - u opacity)`. Pixels where `u` is 0 are written too: `px` times 1 plus
/// a zero, which is `px` (a -0 channel comes out +0). One pixel per step with its four channels
/// in one `F4`, no branch and no transposes: about half the WASM instructions of the merge and
/// the write together, which V8's baseline compiler (Liftoff) pays one by one (the nebula's haze
/// at 1080p, Task 11 round 22).
fn flat_over(line: &mut [[f32; 4]], l: &RowLayer, opacity: f32) {
    debug_assert!(l.rgb.is_none() && l.loss.is_none());
    debug_assert!(l.color.iter().all(|c| (0.0..=1.0).contains(c)));
    let ua = &l.ua[l.s0..l.s1];
    match l.edge {
        Some((ex, fy)) => flat_over_by::<true>(line, ua, &ex[l.s0..l.s1], fy, l.color, opacity),
        None => flat_over_by::<false>(line, ua, &[], 1.0, l.color, opacity),
    }
}

/// [`flat_over`], with the edge profile `ex` (per pixel) times `fy` when `EDGE`.
fn flat_over_by<const EDGE: bool>(
    line: &mut [[f32; 4]],
    ua: &[f32],
    ex: &[f32],
    fy: f32,
    color: [f32; 3],
    opacity: f32,
) {
    let k = F4::load(&[color[0], color[1], color[2], 1.0]);
    let (one, op, fy) = (F4::splat(1.0), F4::splat(opacity), F4::splat(fy));
    // Four pixels: their alphas as the merge takes them (times the edge profile, then clamped),
    // then each pixel's write.
    let four = |px4: &mut [[f32; 4]; 4], a: &[f32; 4], e: &[f32; 4]| {
        let a = F4::load(a);
        let a = if EDGE { a.mul(F4::load(e).mul(fy)) } else { a };
        let u = a.unit();
        let ia = one.sub(u.mul(op)).to_array();
        let u = u.to_array();
        for ((px, &u), &ia) in px4.iter_mut().zip(&u).zip(&ia) {
            *px = k
                .mul(F4::splat(u))
                .mul(op)
                .add(F4::load(px).mul(F4::splat(ia)))
                .to_array();
        }
    };
    let n = ua.len().min(line.len());
    let (px16, _) = line[..n].as_chunks_mut::<4>();
    let (a16, _) = ua[..n].as_chunks::<4>();
    if EDGE {
        let (e16, _) = ex[..n].as_chunks::<4>();
        for ((px4, a), e) in px16.iter_mut().zip(a16).zip(e16) {
            four(px4, a, e);
        }
    } else {
        for (px4, a) in px16.iter_mut().zip(a16) {
            four(px4, a, &[0.0; 4]);
        }
    }
    // The last pixels (under four), padded with alpha 0 (pixels past `n` are not written).
    let done = n / 4 * 4;
    if done < n {
        let pad = |v: &[f32]| std::array::from_fn(|j| v.get(done + j).copied().unwrap_or(0.0));
        let mut px4: [[f32; 4]; 4] =
            std::array::from_fn(|j| line.get(done + j).copied().unwrap_or([0.0; 4]));
        four(&mut px4, &pad(ua), &if EDGE { pad(ex) } else { [0.0; 4] });
        line[done..n].copy_from_slice(&px4[..n - done]);
    }
}

/// A merged pixel `m` (alpha above 0) written onto a float cell four channels at once, the same
/// products and sums as [`merged`] and one channel at a time: the colour at most alpha (alpha's
/// own lane is `min(a, a) = a`; a NaN colour lane takes alpha, as `f32::min` does), then
/// `c opacity + px (1 - a opacity)`.
#[inline(always)]
fn cell_over(px: &mut [f32; 4], m: &[f32; 4], opacity: f32) {
    let a = m[3];
    let ia = F4::splat(1.0 - a * opacity);
    *px = F4::load(m)
        .min_num(F4::splat(a))
        .mul(F4::splat(opacity))
        .add(F4::load(px).mul(ia))
        .to_array();
}

/// A merged pixel (premultiplied, 0..1) as it is composited: colour at most alpha, and in
/// linearRGB resvg's 8-bit conversion of the result (demultiply, table, multiply), whose steps
/// show in dark colours. `None` when it is transparent.
fn merged(acc: [f32; 4], linear: bool) -> Option<([f32; 3], f32)> {
    let mut a = acc[3];
    if a <= 0.0 {
        return None;
    }
    let mut c = [acc[0].min(a), acc[1].min(a), acc[2].min(a)];
    if linear {
        let a8 = (a * 255.0 + 0.5).floor();
        if a8 == 0.0 {
            return None;
        }
        let t = &layer::tables().to_srgb;
        let af = a8 / 255.0;
        c = c.map(|v| {
            let d = ((v * 255.0 + 0.5).floor() / af + 0.5).min(255.0) as usize;
            (f32::from(t[d]) * af + 0.5).floor() / 255.0
        });
        a = af;
    }
    Some((c, a))
}

/// Catmull-Rom's weights at a cell centre.
const IDENTITY: [f32; 4] = [0.0, 1.0, 0.0, 0.0];

/// `v` (0..1) truncated to 8 bits, as resvg stores it.
fn trunc8(v: f32) -> f32 {
    (v.clamp(0.0, 1.0) * 255.0).floor() / 255.0
}

/// The planes of `layers` (all on noise source `src`, on grid `g`): per layer its alpha plane
/// when its colour is flat, else its four colour planes, each resvg's colour matrix of the
/// turbulence (truncated to 8 bits) times the shape's `alpha`, 0 where `alpha` does not show.
///
/// The turbulence is normalised to 0..1 per channel (resvg's 8-bit values / 255). resvg samples a
/// pixel at its top-left corner, so a cell is sampled half a pixel up and left of its centre. The
/// centre samples are made row by row as a polynomial where the lattice cells are wide enough
/// ([`poly_rows`]), else one at a time, and only for the channels some layer's matrix reads
/// (alpha too, which picks the cells sampled `q` x `q` times). The layers on one source and step
/// share the samples: each row's turbulence goes through every layer's matrix while it is in
/// cache, four cells at a time where the colour is flat.
#[allow(clippy::too_many_arguments)]
fn noise_planes(
    src: &NoiseSource,
    layers: &[&NoiseLayer],
    g: &Grid,
    q: usize,
    gain: f32,
    alpha: &[f32],
    b: Bounds,
    user: geom::Transform,
    want: Option<&GridRows>,
) -> Result<Vec<Vec<Vec<f32>>>, Error> {
    let (sx, sy) = user.get_scale();
    let (sx, sy) = (f64::from(sx), f64::from(sy));
    let sf = g.s as f64;
    // Device positions of `n` cells' samples, `q` per cell spread evenly over it (the cell
    // centre when q = 1, the pixel centres when q = s), and the same in user space.
    let devs = |o: f64, n: usize, q: usize| -> Vec<f64> {
        (0..n * q)
            .map(|k| o + ((k / q) as f64 + ((k % q) as f64 + 0.5) / q as f64) * sf - 0.5)
            .collect()
    };
    let user_of = |d: &[f64], t: f32, sc: f64| -> Vec<f64> {
        d.iter().map(|&d| (d - f64::from(t)) / sc).collect()
    };
    let (cx, cy) = (devs(g.x0, g.gw, 1), devs(g.y0, g.gh, 1));
    let (qx, qy) = (devs(g.x0, g.gw, q), devs(g.y0, g.gh, q));
    let (ucx, ucy) = (user_of(&cx, user.tx, sx), user_of(&cy, user.ty, sy));
    let (uqx, uqy) = (user_of(&qx, user.tx, sx), user_of(&qy, user.ty, sy));
    let fractal = src.kind == NoiseKind::FractalNoise;
    let t = Turbulence::new(src.seed);
    // resvg's own lattice, for stitched tiles only.
    let te = src.stitch.then(|| ExactTurbulence::new(src.seed));
    let (fx, fy) = (
        f64::from(src.base_frequency[0]),
        f64::from(src.base_frequency[1]),
    );
    let pe = ExactParams::new(
        (fx, fy),
        src.octaves,
        fractal,
        src.stitch,
        f64::from(b.width()),
        f64::from(b.height()),
    );
    let tables = |xs: &[f64], ys: &[f64]| {
        if src.stitch {
            (Vec::new(), Vec::new())
        } else {
            (
                t.axis(xs, fx, src.octaves, true),
                t.axis(ys, fy, src.octaves, false),
            )
        }
    };
    let (cxa, cya) = tables(&ucx, &ucy);
    // The turbulence sums at sample i, j of the positions (dx, dy) / (ux, uy) / tables
    // (xa, ya). Called through `dyn`, so its kernels are compiled once for both callers below.
    type Pos<'a> = (&'a [f64], &'a [f64], &'a [f64], &'a [f64]);
    type Sums<'a> =
        dyn Fn(&[crate::turb::Axis], &[crate::turb::Axis], Pos, usize, usize) -> [f32; 4] + 'a;
    let sums: &Sums = &|xa, ya, pos, i, j| {
        let (dx, dy, ux, uy) = pos;
        if let Some(te) = &te {
            // resvg's stitch wrap depends on the pixel's place in the region.
            let s = te.sums(ux[i], uy[j], dx[i] - b.x0 as f64, dy[j] - b.y0 as f64, &pe);
            s.map(|v| v as f32)
        } else if fractal {
            t.sum_at::<true>(xa, ya, i, j)
        } else {
            t.sum_at::<false>(xa, ya, i, j)
        }
    };
    let qq = q * q;
    // Where the noise's alpha is low enough for the round trip, through the matrices' gain, to
    // move a colour by more than SPECK_LEVELS, a cell takes `q` x `q` samples as well (the matrix
    // is applied to each and averaged).
    let a_min = gain * 128.0 / SPECK_LEVELS;
    let mut fine_cells = Vec::new();
    // The channels to sample: those a matrix reads, alpha when it picks the cells sampled `q` x
    // `q` times, and any whose gradients are not finite (a NaN times a 0 coefficient is NaN).
    // Every other channel reads as 0 at every cell: the matrices multiply it by 0 and so do
    // they the samples it stands for (0 or more), to the same signed zero.
    let mut chans = Vec::with_capacity(4);
    for c in 0..4 {
        let read = layers
            .iter()
            .any(|l| (0..4).any(|r| l.matrix[r * 5 + c] != 0.0));
        if read || (c == 3 && q > 1) || !t.finite(c) {
            chans.push(c);
        }
    }
    let flat: Vec<bool> = layers.iter().map(|l| flat_matrix(&l.matrix)).collect();
    let mut planes = Vec::with_capacity(layers.len());
    for &f in &flat {
        let n = if f { 1 } else { 4 };
        let mut p = Vec::with_capacity(n);
        for _ in 0..n {
            p.push(zeros::<f32>(g.len())?);
        }
        planes.push(p);
    }
    // One row: the turbulence sums, then in place its levels / 255, per channel; the alpha
    // levels; the shape's alpha; a flat layer's row. Padded to whole groups of four cells.
    let gw4 = g.gw.next_multiple_of(4);
    let mut v: [Vec<f32>; 4] = std::array::from_fn(|_| vec![0.0; gw4]);
    let (mut lev3, mut lev) = (vec![0f32; gw4], vec![0f32; gw4]);
    let frac = M4::splat(if fractal { !0 } else { 0 });
    let mut sa_row = vec![0f32; gw4];
    let mut out_row = vec![0f32; gw4];
    let poly = !src.stitch && poly_rows(src, g.s, user);
    let mut cache = crate::turb::RowCache::default();
    let (v255, v0, v1, half) = (
        V4::splat(255.0),
        V4::splat(0.0),
        V4::splat(1.0),
        V4::splat(0.5),
    );
    let zero = F4::splat(0.0);
    // A strip's window (`window_rows`): per row, the cells it needs, as column ranges; every
    // other cell stays 0. Each range is made as a whole row whose shape shows only there: every
    // value below is a function of its own cell (the turbulence of `row_lanes` too, whatever the
    // range), so the cells in the range come out as the whole row's.
    let whole_row = [(0, g.gw)];
    for j in 0..g.gh {
        let ranges: &[(usize, usize)] = match want.map_or(RowWant::Full, |w| w.rows[j]) {
            RowWant::Skip => &[],
            RowWant::Cols => want.map_or(&[][..], |w| &w.segs[..]),
            RowWant::Full => &whole_row,
        };
        for &(c0, c1) in ranges {
            let row = &alpha[j * g.gw..(j + 1) * g.gw];
            // The first and last cells where the shape shows, four at a time (the padding is 0).
            sa_row[..g.gw].copy_from_slice(row);
            if (c0, c1) != (0, g.gw) {
                sa_row[..c0].fill(0.0);
                sa_row[c1..g.gw].fill(0.0);
            }
            let shows = |k: &[f32; 4]| zero.lt(F4::load(k));
            let sa4 = sa_row.as_chunks::<4>().0;
            let Some(k0) = sa4.iter().position(|k| shows(k) != 0) else {
                continue;
            };
            let k1 = sa4.iter().rposition(|k| shows(k) != 0).unwrap_or(k0);
            let i0 = k0 * 4 + shows(&sa4[k0]).trailing_zeros() as usize;
            let i1 = k1 * 4 + 31 - shows(&sa4[k1]).leading_zeros() as usize;
            if poly {
                let range = i0..i1 + 1;
                t.row_lanes(&cxa, &cya, j, range, &chans, &mut v, &mut cache, fractal);
            } else {
                for i in i0..=i1 {
                    if row[i] <= 0.0 {
                        continue;
                    }
                    let sum = sums(&cxa, &cya, (&cx, &cy, &ucx, &ucy), i, j);
                    for &c in &chans {
                        v[c][i] = sum[c];
                    }
                }
            }
            // `value` then `unit`, four cells at a time: `(x 255 + 255) / 2` as `(x 255 + 255) 0.5`
            // (both the nearest float to the same number).
            let (g0, g1) = (i0 / 4, (i1 + 1).div_ceil(4));
            for &c in &chans {
                let vc = &mut v[c].as_chunks_mut::<4>().0[g0..g1];
                // Alpha's levels are kept, for the cells sampled `q` x `q` times.
                let lv = if c == 3 { &mut lev3 } else { &mut lev };
                let lv = &mut lv.as_chunks_mut::<4>().0[g0..g1];
                for (x, lv) in vc.iter_mut().zip(lv) {
                    let s = V4::load(x).mul(v255);
                    let n = s.add(v255).mul(half).select(frac, s);
                    let l = n.clamp(v0, v255).add(half).floor();
                    l.store(lv);
                    l.div(v255).store(x);
                }
            }
            if q > 1 {
                // The cells where the shape shows (only those of `i0..=i1` do; the padding is 0) and
                // alpha's level is under `a_min`, four at a time, in order.
                let (lv, sa) = (lev3.as_chunks::<4>().0, sa_row.as_chunks::<4>().0);
                let amin = F4::splat(a_min);
                for k in g0..g1 {
                    let mut m = F4::load(&lv[k]).lt(amin) & zero.lt(F4::load(&sa[k]));
                    while m != 0 {
                        fine_cells.push(j * g.gw + k * 4 + m.trailing_zeros() as usize);
                        m &= m - 1;
                    }
                }
            }
            let base = j * g.gw;
            for ((l, &f), p) in layers.iter().zip(&flat).zip(planes.iter_mut()) {
                let (m, k1) = (&l.matrix, l.opacity);
                if f {
                    // `trunc8(k1 row(v, 15) sa)` where the shape shows, as below.
                    let mv: [V4; 5] = std::array::from_fn(|k| V4::splat(m[15 + k]));
                    let k1v = V4::splat(k1);
                    let trunc8 = |x: V4| x.clamp(v0, v1).mul(v255).floor().div(v255);
                    let sa = sa_row.as_chunks::<4>().0;
                    let vs: [&[[f32; 4]]; 4] = std::array::from_fn(|c| v[c].as_chunks::<4>().0);
                    let out = out_row.as_chunks_mut::<4>().0;
                    for k in g0..g1 {
                        let r = V4::load(&vs[0][k])
                            .mul(mv[0])
                            .add(V4::load(&vs[1][k]).mul(mv[1]))
                            .add(V4::load(&vs[2][k]).mul(mv[2]))
                            .add(V4::load(&vs[3][k]).mul(mv[3]))
                            .add(mv[4]);
                        let sa = V4::load(&sa[k]);
                        trunc8(k1v.mul(trunc8(r)).mul(sa))
                            .keep(sa.gt0())
                            .store(&mut out[k]);
                    }
                    p[0][base + i0..=base + i1].copy_from_slice(&out_row[i0..=i1]);
                } else {
                    for i in i0..=i1 {
                        let sa = sa_row[i];
                        if sa > 0.0 {
                            let o = cell_matrix(m, k1, &[v[0][i], v[1][i], v[2][i], v[3][i]], sa);
                            for (pc, o) in p.iter_mut().zip(o) {
                                pc[base + i] = o;
                            }
                        }
                    }
                }
            }
        }
    }
    if fine_cells.is_empty() {
        return Ok(planes);
    }
    let mut fine = Vec::new();
    fine.try_reserve_exact(fine_cells.len() * qq)
        .map_err(|_| Error::Size)?;
    let (qxa, qya) = tables(&uqx, &uqy);
    for &k in &fine_cells {
        let (i, j) = (k % g.gw, k / g.gw);
        for c in 0..q {
            for a in 0..q {
                let x = sums(&qxa, &qya, (&qx, &qy, &uqx, &uqy), i * q + a, j * q + c);
                fine.push(fine_sample(x, fractal));
            }
        }
    }
    // Cells sampled several times: the mean of the samples' results.
    for ((l, &f), p) in layers.iter().zip(&flat).zip(planes.iter_mut()) {
        let (m, k1) = (&l.matrix, l.opacity);
        for (&k, vs) in fine_cells.iter().zip(fine.chunks_exact(qq)) {
            let sa = alpha[k];
            if f {
                let ca = |v: &[f32; 4]| {
                    trunc8(v[0] * m[15] + v[1] * m[16] + v[2] * m[17] + v[3] * m[18] + m[19])
                };
                let sum: f32 = vs.iter().map(|v| trunc8(k1 * ca(v) * sa)).sum();
                p[0][k] = sum / vs.len() as f32;
                continue;
            }
            let mut sum = [0f32; 4];
            for v in vs {
                for (s, o) in sum.iter_mut().zip(cell_matrix(m, k1, v, sa)) {
                    *s += o;
                }
            }
            let inv = 1.0 / vs.len() as f32;
            for (pc, v) in p.iter_mut().zip(sum) {
                pc[k] = v * inv;
            }
        }
    }
    Ok(planes)
}

/// A sample's turbulence sums `x` as [`noise_planes`] takes them where it samples a cell `q` x
/// `q` times: 8-bit levels (whole numbers held in f32, as resvg stores the turbulence), then
/// resvg's premultiplied 8-bit round trip, then 0..1.
///
/// resvg's turbulence image is premultiplied 8-bit, and the colour matrix demultiplies it again:
/// where the noise's alpha is small that round trip moves the colour a long way (at alpha 2/255
/// a colour can only come back as 0, 128 or 255), and the matrix, often a threshold, turns that
/// into specks a pixel wide. Skipping it left a 23-level hole in the benchmark's noise texture at
/// 4K. The round trip is the same f32 steps as `layer::multiply` and `layer::demultiply`
/// (truncating casts), on levels. Cells where it can move a colour by more than SPECK_LEVELS
/// through the matrices are sampled at `q` x `q` points with it; elsewhere the centre sample
/// goes without (it moves less, and the moves average out over a cell).
///
/// Four channels at a time, the same operations lane by lane as one channel at a time
/// (`tests::fine_sample_reference`): `(x 255 + 255) / 2` as `(x 255 + 255) 0.5` (both the nearest
/// float to the same number); `trunc` as `floor` (every value it meets is 0.5 or more); a NaN
/// level comes back from the round trip as 255, as `f32::min` gives it.
#[inline(always)]
fn fine_sample(x: [f32; 4], fractal: bool) -> [f32; 4] {
    let (v255, half) = (F4::splat(255.0), F4::splat(0.5));
    let s = F4::load(&x).mul(v255);
    let n = if fractal { s.add(v255).mul(half) } else { s };
    let l = n.clamp(F4::splat(0.0), v255).add(half).floor().to_array();
    let a = l[3] / 255.0;
    let mut o = [0.0; 4];
    if a > 0.0 {
        let a4 = F4::splat(a);
        let m = F4::load(&l).mul(a4).add(half).floor();
        o = m.div(a4).add(half).floor().min_num(v255).to_array();
    }
    o[3] = l[3];
    F4::load(&o).div(v255).to_array()
}

/// resvg's colour matrix `m` (outputs truncated to 8 bits) on one noise sample `v`, times the
/// layer's opacity `k1` and the shape's alpha `sa`: the colour, each at most the alpha, and the
/// alpha (the alpha alone for a flat colour).
#[inline(never)]
fn cell_matrix(m: &[f32; 20], k1: f32, v: &[f32; 4], sa: f32) -> [f32; 4] {
    let row = |k: usize| {
        trunc8(v[0] * m[k] + v[1] * m[k + 1] + v[2] * m[k + 2] + v[3] * m[k + 3] + m[k + 4])
    };
    let ca = row(15);
    let a = trunc8(k1 * ca * sa);
    let c = |k: usize| trunc8(k1 * row(k) * ca * sa).min(a);
    [c(0), c(5), c(10), a]
}

/// Whether a colour matrix's colour rows are constant (only alpha follows the noise).
fn flat_matrix(m: &[f32; 20]) -> bool {
    (0..3).all(|r| m[r * 5..r * 5 + 4].iter().all(|&v| v == 0.0))
}

/// Whether [`noise_planes`] evaluates `src` row by row as a polynomial (`Turbulence::row_lanes`)
/// on a grid of step `s` under `user`. `row_sums` pays a setup per run of samples in one lattice
/// cell and saves per sample, so it wins when lattice cells are wide: when the lattice cells
/// started per sample along x, averaged over the octaves (`f s / scale (2^octaves - 1) /
/// octaves`), stay at most [`POLY_RUNS`]. The finer lattices (cells about a sample wide, as for a
/// grain tile at base frequency near 1) keep the per-sample kernel.
fn poly_rows(src: &NoiseSource, s: usize, user: geom::Transform) -> bool {
    if src.octaves == 0 {
        return false;
    }
    let (sx, _) = user.get_scale();
    let octaves = f64::from(src.octaves.min(64));
    let per_sample = f64::from(src.base_frequency[0]).abs() * s as f64 / f64::from(sx);
    let runs = per_sample * (2f64.powf(octaves) - 1.0) / octaves;
    runs <= POLY_RUNS
}

/// See [`poly_rows`]. Measured per sample with both kernels over a 960-sample row, one to four
/// octaves, lattice cells 0.5 to 40 samples wide: `row_sums` breaks even at about 0.45 runs per
/// sample and octave in WASM (cells 2.2 samples wide at one octave, 1.7 at two, 1 at four) and
/// about 0.55 natively.
const POLY_RUNS: f64 = 0.4;

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// The cells of `fine` (on grid `gf`) averaged into grid `g`, whose step is a multiple of
/// `gf`'s and whose cell edges are `gf`'s (both anchored at the same point). Fine cells outside
/// `gf` count as empty.
fn nest(fine: &[f32], gf: &Grid, g: &Grid) -> Result<Vec<f32>, Error> {
    let r = g.s / gf.s;
    let off = |a: f64, b: f64| ((a - b) / gf.s as f64).round() as i64;
    let (ox, oy) = (off(g.x0, gf.x0), off(g.y0, gf.y0));
    let mut out = zeros::<f32>(g.len())?;
    let norm = 1.0 / (r * r) as f32;
    for fj in 0..gf.gh {
        let j = fj as i64 - oy;
        if j < 0 || j as usize >= g.gh * r {
            continue;
        }
        let row = &fine[fj * gf.gw..(fj + 1) * gf.gw];
        let orow = &mut out[(j as usize / r) * g.gw..][..g.gw];
        // Fine columns `ox..ox + g.gw r` fall in `g`, `r` to a coarse column, in order.
        let (f0, f1) = (ox.max(0), (ox + (g.gw * r) as i64).min(gf.gw as i64));
        if f0 >= f1 {
            continue;
        }
        let i0 = (f0 - ox) as usize;
        let row = &row[f0 as usize..f1 as usize];
        // A first coarse column the fine columns enter part way through, then whole ones. Each
        // sum runs in the fine cells' order. No test for zero: the cells are 0 or more, and
        // adding 0 leaves a sum as it was.
        let head = ((r - i0 % r) % r).min(row.len());
        let (first, rest) = row.split_at(head);
        let mut c = i0 / r;
        if r == 1 {
            // One fine cell to a coarse one: four at a time.
            let ov = orow[c..].as_chunks_mut::<4>().0;
            let rv = rest.as_chunks::<4>().0;
            let nv = F4::splat(norm);
            for (o, v) in ov.iter_mut().zip(rv) {
                *o = F4::load(o).add(F4::load(v).mul(nv)).to_array();
            }
            let done = ov.len().min(rv.len()) * 4;
            for (o, &v) in orow[c + done..].iter_mut().zip(&rest[done..]) {
                *o += v * norm;
            }
            continue;
        }
        if !first.is_empty() {
            let mut a = orow[c];
            for &v in first {
                a += v * norm;
            }
            orow[c] = a;
            c += 1;
        }
        for (o, chunk) in orow[c..].iter_mut().zip(rest.chunks(r)) {
            let mut a = *o;
            for &v in chunk {
                a += v * norm;
            }
            *o = a;
        }
    }
    Ok(out)
}

/// A zeroed buffer of `n` values, or [`Error::Size`] when it cannot be allocated (the grids
/// live outside the pool, so a failed allocation must not abort).
fn zeros<T: Copy + Default>(n: usize) -> Result<Vec<T>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| Error::Size)?;
    v.resize(n, T::default());
    Ok(v)
}

/// The bytes Fast noise layers hold at once over a `w` x `h` box (an upper bound, for the memory
/// budget): the shape drawn at full resolution, per grid its alpha, turbulence and layer planes,
/// and for layers made as Exact makes them (step 1) Exact's images, blur scratch and their f32
/// planes, which stay until the merge.
pub(crate) fn noise_layers_bytes(opts: &NoiseLayersOpts, w: usize, h: usize) -> usize {
    let px = w.saturating_mul(h);
    let cells = |s: usize| (w / s + 3).saturating_mul(h / s + 3);
    let steps: Vec<usize> = opts.layers.iter().map(|l| layer_step(l.blur)).collect();
    let mut need = px.saturating_mul(4);
    let mut distinct: Vec<usize> = steps.iter().copied().filter(|&s| s > 1).collect();
    distinct.sort_unstable();
    distinct.dedup();
    for &s in &distinct {
        // Alpha (4 B), turbulence per source (16 B, and up to NOISE_SAMPLES^2 more samples of
        // 16 B plus a cell index in low-alpha cells), and up to 4 f32 planes per layer.
        let layers = steps.iter().filter(|&&t| t == s).count();
        let q = NOISE_SAMPLES.min(s);
        let per_cell = 4 + (16 + 16 * q * q + 8) * opts.sources.len() + 16 * layers;
        need = need.saturating_add(cells(s).saturating_mul(per_cell));
    }
    let step1 = steps.iter().filter(|&&s| s == 1).count();
    if step1 > 0 {
        let blur = opts
            .layers
            .iter()
            .filter(|l| layer_step(l.blur) == 1)
            .map(|l| l.blur)
            .fold(0.0f32, f32::max);
        need = need
            .saturating_add(px.saturating_mul(4 * (2 + opts.sources.len())))
            .saturating_add(layer::blur_scratch_bytes(w, h, blur))
            .saturating_add(cells(1).saturating_mul(16 * step1));
    }
    need
}

/// Whether the noise box `b` is too narrow for Fast's grids: under [`NARROW_CELLS`] cells of the
/// coarsest step across. Then nearly every cell straddles an edge, and the grid can neither
/// place resvg's falloff at the cut nor divide it out (a region 6 pixels wide with steps 5 and
/// 7 read 14 levels off). Such a box is small, so Exact costs little there.
pub(crate) fn too_narrow(opts: &NoiseLayersOpts, b: Bounds) -> bool {
    let s = opts
        .layers
        .iter()
        .map(|l| layer_step(l.blur))
        .max()
        .unwrap_or(1);
    s > 1 && (b.width().min(b.height()) as usize) < NARROW_CELLS * s
}

/// See [`too_narrow`].
const NARROW_CELLS: usize = 4;

/// Whether a noise layer on step `s` (blur `sigma`) holds the cells outside its box at the
/// nearest inside cell's value instead of extrapolating them linearly ([`extend_edges_by`]):
/// only Turbo's layers [`turbo_step`] made coarser. Over their 3 pixel cells the linear step
/// overshot at a canvas edge (the nebula at 1179 x 2556 read 12 levels off in red at x = 0,
/// rows 1401 to 1422, where Fast reads 3); held, the worst there is 10, as before the coarser
/// step (Task 11 round 14, fix round 1).
fn turbo_holds_edges(turbo: bool, s: usize, sigma: f32) -> bool {
    turbo && s != layer_step(sigma)
}

/// Turbo's grid step for a noise layer on `src` that Fast puts on step `s`: the finest grids
/// (steps 2 to 4, the filaments' layers, about 1.35 blur deviations per cell) half as coarse
/// again, about 0.9 deviations per cell, so they take under half the turbulence samples and
/// cells to blur. The filaments are most of the noise work (Task 11 round 14: the nebula's
/// turbulence at step 2 is 751 x 542 cells against 252 x 182 for the soft layers at step 6).
///
/// Only where the noise's finest octave stays at most [`TURBO_CYCLES`] cycles per new cell: a
/// cell samples the noise at its centre, and an octave near the sampling rate folds onto a slow
/// wave the blur keeps (the effects tests' gas, whose turbulence makes 0.3 cycles a pixel, read
/// 46.9 dB at step 3; the nebula's makes 0.05).
///
/// Step 2 becomes 4 (twice as coarse) where the blur `sigma` is at least
/// [`TURBO_STEP4_SIGMA`], about 0.66 deviations per cell (Task 11 round 19, T4: the nebula's
/// filaments at 1080p, sigma 2.7). Round 14 measured 12 levels off at the nebula's canvas edge
/// for that, before Turbo held the coarser layers' edge cells ([`turbo_holds_edges`]); held, the
/// worst is 10 (Milky Way 1080p, which reads 9 at step 3) and the phone nebula 9. The bench
/// noise texture at 4K (sigma 2, 0.5 deviations per cell) read 14 at step 4, so it stays at 3.
/// Round 20 U1's margin check: from sigma 2.4, Milky Way at 1366 x 1024 (sigma 2.56) read 11
/// against 10 at step 3 and at 1706 x 960 (sigma 2.4) 13 against 12; from 2.6, at 1680 x 1050
/// (sigma 2.625) 11 against 10. From 2.65 (a short side of 1060 for the nebula) every size
/// measured, 1060 to 1200 short, reads 10 or below.
fn turbo_step(s: usize, src: &NoiseSource, user: geom::Transform, sigma: f32) -> usize {
    let (sx, sy) = user.get_scale();
    let f = (src.base_frequency[0] / sx)
        .abs()
        .max((src.base_frequency[1] / sy).abs())
        * 2f32.powi(src.octaves.clamp(1, 32) as i32 - 1);
    let slow = |t: usize| (2..=TURBO_COARSEN_MAX).contains(&s) && f * t as f32 <= TURBO_CYCLES;
    if s == 2 && sigma >= TURBO_STEP4_SIGMA && slow(2 * s) {
        2 * s
    } else if slow(s + s / 2) {
        s + s / 2
    } else {
        s
    }
}

/// See [`turbo_step`].
const TURBO_COARSEN_MAX: usize = 4;

/// See [`turbo_step`]: 4 samples or more per cycle of the finest octave.
const TURBO_CYCLES: f32 = 0.25;

/// See [`turbo_step`]: the least blur (device pixels) for step 4 in place of 2.
const TURBO_STEP4_SIGMA: f32 = 2.65;

/// The grid step of a noise layer blurred by `blur` (1 when it is not blurred).
pub(crate) fn layer_step(blur: f32) -> usize {
    if blur >= blur::MIN_SIGMA {
        step(blur)
    } else {
        1
    }
}

/// Which cells of a grid row a strip's window needs (see [`GridRows`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowWant {
    /// None: the row stays 0.
    Skip,
    /// Only the cells in the window's column segments ([`GridRows::segs`]).
    Cols,
    /// Every cell.
    Full,
}

/// The cells of a grid a strip's window needs, row by row ([`RowWant`]), and the column segments
/// a [`RowWant::Cols`] row needs (at most two, in order, apart, none empty).
struct GridRows {
    rows: Vec<RowWant>,
    segs: Vec<(usize, usize)>,
    gw: usize,
}

impl GridRows {
    /// The columns `a` and `b` (ranges, clamped to `gw`) of a `Cols` row, joined where they
    /// meet or overlap.
    fn new(rows: Vec<RowWant>, gw: usize, a: (usize, usize), b: (usize, usize)) -> GridRows {
        let clamp = |(x, y): (usize, usize)| (x.min(gw), y.min(gw));
        let mut segs: Vec<(usize, usize)> = [clamp(a), clamp(b)]
            .into_iter()
            .filter(|s| s.0 < s.1)
            .collect();
        segs.sort_unstable();
        if let [x, y] = segs[..]
            && y.0 <= x.1
        {
            segs = vec![(x.0, x.1.max(y.1))];
        }
        GridRows { rows, segs, gw }
    }

    /// Whether cell `i` of row `j` is needed.
    #[cfg(test)]
    fn wants(&self, j: usize, i: usize) -> bool {
        match self.rows[j] {
            RowWant::Skip => false,
            RowWant::Full => true,
            RowWant::Cols => self.segs.iter().any(|s| (s.0..s.1).contains(&i)),
        }
    }

    /// The column ranges of row `j` to make: none, the segments, or the whole row.
    fn ranges(&self, j: usize) -> impl Iterator<Item = (usize, usize)> + '_ {
        let segs: &[(usize, usize)] = match self.rows[j] {
            RowWant::Cols => &self.segs,
            _ => &[],
        };
        let whole = (self.rows[j] == RowWant::Full).then_some((0, self.gw));
        whole.into_iter().chain(segs.iter().copied())
    }
}

/// The farthest any of the blurs `blurs` (device pixels) on a grid of step `s` reaches, in cells:
/// the sum of its passes' radii, Turbo's or the full ones, whichever is more, plus the cell
/// [`reaches_edge`] adds.
fn blur_reach(blurs: &[f32], s: usize) -> usize {
    blurs
        .iter()
        .flat_map(|&b| [false, true].map(|t| pass_kernels(b, s, t)))
        .map(|ks| ks.iter().map(|k| k.len() / 2).sum::<usize>())
        .max()
        .unwrap_or(0)
        + 1
}

/// A strip's window on a noise grid (see [`window_rows`]) for blurs reaching `reach` cells
/// ([`blur_reach`]): the rows its merge reads, grown by the reach (`lo..=hi`), the bands at the
/// box's top and bottom, and the columns near its sides.
struct GridWindow {
    lo: i64,
    hi: i64,
    /// Band rows: `j < band.0` or `j >= band.1`.
    band: (i64, i64),
    /// The window reaches a band: both bands are kept whole.
    near_edge: bool,
    /// The columns near the box's sides, `0..a` and `b..gw` (partly inside ones among them).
    a: usize,
    b: usize,
}

impl GridWindow {
    /// `None` without a window (`Target::rows`).
    fn new(tgt: &Target, g: &Grid, inside: &Inside, reach: usize) -> Option<GridWindow> {
        let (r0, r1) = tgt.rows?;
        // The window's device rows, then the grid rows the taps read (two cells either side of a
        // row's centre, one more for rounding).
        let k = i64::from(tgt.scale);
        let (d0, d1) = (
            i64::from(tgt.oy) + i64::from(r0) * k,
            i64::from(tgt.oy) + i64::from(r1) * k,
        );
        let row_of = |d: i64| ((d as f64 - g.y0) / g.s as f64).floor() as i64;
        let lo = row_of(d0) - 3 - reach as i64;
        let hi = row_of(d1) + 3 + reach as i64;
        // The first and last valid rows of the extrapolation sit within a reach of the box's
        // edge; with the rows they read through the blur, twice the reach, and a few cells to
        // spare.
        let edge = (2 * reach + 4) as i64;
        let band = (inside.y_lo as i64 + edge, inside.y_hi as i64 - edge);
        let near_edge = lo < band.0 || hi >= band.1;
        Some(GridWindow {
            lo,
            hi,
            band,
            near_edge,
            a: inside.x_lo + reach,
            b: inside.x_hi.saturating_sub(reach),
        })
    }

    fn band(&self, j: i64) -> bool {
        j < self.band.0 || j >= self.band.1
    }

    /// Rows every cell of which the window needs whatever the shape: the merge's rows grown by
    /// the reach, and the bands when the window reaches one.
    fn full(&self, j: i64) -> bool {
        (self.lo..=self.hi).contains(&j) || (self.near_edge && self.band(j))
    }

    /// The column segments near the sides for a grid `gw` cells wide.
    fn rows(&self, rows: Vec<RowWant>, gw: usize) -> GridRows {
        GridRows::new(rows, gw, (0, self.a), (self.b, gw))
    }
}

/// A strip's window (`Target::rows` on the coarse frame's cells): the cells of the noise grid
/// `g` that the layers on it (blurred by `blurs`) need computed for that window to come out as
/// the whole frame's, or `None` for every cell (no window). Every other cell is left 0 and
/// nothing that is kept reads it:
///
/// - the rows the merge's taps read for the window's rows, grown by the blur passes' reach (the
///   grid blur is a sum of taps per pass: a row depends on rows within its kernels' radii, the
///   same with Turbo's passes or without, folded or not);
/// - when the rows above come within twice that reach and a few cells of the box's top or
///   bottom, that whole band, where the edge extrapolation (`extend_edges_by`, from the first
///   and last rows whose share of the box, or its blurred profile, is large enough) reads and
///   writes; otherwise the band's rows where the shape shows at all (the choices below read every
///   cell of the rows near the top and bottom);
/// - in every other row where the shape shows (alpha above 0) in a cell the data-dependent
///   choices read, those cells: the columns near the box's sides and the partly inside ones
///   (`reaches_edge`, `Inside::partial_cells_empty`). A layer's value is 0 wherever the shape's
///   alpha is, so the cells left out hold 0 there in the whole frame too, and each choice comes
///   out the same. The rest of such a row is read by nothing the window keeps: a row's blur
///   along x stays in the row, and these rows are past the reach of the merge's rows.
///
/// `alpha` must hold the whole frame's values on the cells [`mask_rows`] asks for (with a reach
/// at least this one's).
fn window_rows(
    tgt: &Target,
    g: &Grid,
    alpha: &[f32],
    inside: &Inside,
    blurs: &[f32],
) -> Option<GridRows> {
    let win = GridWindow::new(tgt, g, inside, blur_reach(blurs, g.s))?;
    let gw = g.gw;
    let probe = win.rows(Vec::new(), gw);
    let rows = (0..g.gh)
        .map(|j| {
            let row = &alpha[j * gw..(j + 1) * gw];
            let ji = j as i64;
            let shows = |a: &f32| *a > 0.0;
            if win.full(ji) {
                RowWant::Full
            } else if win.band(ji) {
                // The choices read every cell of a row near the top or bottom.
                if row.iter().any(shows) {
                    RowWant::Full
                } else {
                    RowWant::Skip
                }
            } else if probe.segs.iter().any(|&(a, b)| row[a..b].iter().any(shows)) {
                RowWant::Cols
            } else {
                RowWant::Skip
            }
        })
        .collect();
    Some(win.rows(rows, gw))
}

/// The cells of the shape's mask on `g` that [`window_rows`] and [`noise_planes`] read for a
/// strip's window, for layers on `g` whose blurs reach at most `reach` cells: the merge's rows
/// grown by the reach and the bands whole, the columns near the sides in every other row.
/// `None` for every cell (no window).
fn mask_rows(tgt: &Target, g: &Grid, inside: &Inside, reach: usize) -> Option<GridRows> {
    let win = GridWindow::new(tgt, g, inside, reach)?;
    let rows = (0..g.gh as i64)
        .map(|j| {
            if win.full(j) || win.band(j) {
                RowWant::Full
            } else {
                RowWant::Cols
            }
        })
        .collect();
    Some(win.rows(rows, g.gw))
}

#[cfg(feature = "measure")]
thread_local! {
    /// Direct blob masks made on a grid coarser than the layers' shared one, on this thread
    /// (the `measure` feature only; see `coarse::coarse_masks`).
    pub(crate) static COARSE_MASKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Fast noise layers (see the module docs). `b` is the op's layer box.
#[allow(clippy::too_many_arguments)]
pub(crate) fn noise_layers(
    opts: &NoiseLayersOpts,
    shape: &[Op],
    b: Bounds,
    cut: Bounds,
    opacity: f32,
    tgt: &mut Target,
    user: geom::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
) -> Result<(), Error> {
    let steps: Vec<usize> = opts
        .layers
        .iter()
        .map(|l| {
            let s = layer_step(l.blur);
            match opts.sources.get(l.source as usize) {
                Some(src) if ctx.turbo => turbo_step(s, src, user, l.blur),
                _ => s,
            }
        })
        .collect();
    // One grid, with the shape's alpha on it, per distinct step.
    let mut grids: Vec<(usize, Grid, Vec<f32>)> = Vec::new();
    let mut full = None;
    // Layers blurred by less than 2 (resvg's recursive blur, whose response a grid blur does not
    // copy) or not at all are drawn as Exact draws them.
    let exact_idx: Vec<usize> = (0..steps.len()).filter(|&i| steps[i] == 1).collect();
    if tgt.scale > 1 && !exact_idx.is_empty() {
        // Full-resolution layers: not for a cell grid (`coarse::smooth` keeps them off it).
        ctx.bail.set(true);
        return Ok(());
    }
    let mut exact: Vec<(usize, Grid, Vec<Vec<f32>>)> = Vec::new();
    if !exact_idx.is_empty() {
        // In a strip render, over the rows the target needs only (`cut`, see `exact_layers`).
        let g1 = Grid::covering(cut, 1, ctx.anchor);
        let (dx, dy) = (
            (cut.x0 as f64 - g1.x0).round() as usize,
            (cut.y0 as f64 - g1.y0).round() as usize,
        );
        let (bw, bh) = (cut.width() as usize, cut.height() as usize);
        let mut failed = None;
        crate::effects::exact_layers(
            opts,
            &exact_idx,
            shape,
            b,
            cut,
            user,
            ctx,
            pool,
            |i, lay| {
                let mut planes = Vec::with_capacity(4);
                for _ in 0..4 {
                    match zeros::<f32>(g1.len()) {
                        Ok(p) => planes.push(p),
                        Err(e) => {
                            failed = Some(e);
                            return;
                        }
                    }
                }
                let data = lay.data();
                for y in 0..bh.min(g1.gh.saturating_sub(dy)) {
                    let row = &data[y * bw * 4..(y + 1) * bw * 4];
                    let base = (y + dy) * g1.gw + dx;
                    for (x, px) in row.as_chunks::<4>().0.iter().enumerate() {
                        if px[3] == 0 || x + dx >= g1.gw {
                            continue;
                        }
                        for (p, &c) in planes.iter_mut().zip(px) {
                            p[base + x] = f32::from(c) / 255.0;
                        }
                    }
                }
                exact.push((i, g1, planes));
            },
        )?;
        if let Some(e) = failed {
            return Err(e);
        }
    }
    let mut distinct: Vec<usize> = steps.iter().copied().filter(|&s| s > 1).collect();
    distinct.sort_unstable();
    distinct.dedup();
    // Several grids: the shape is drawn once, on the grid whose step is their common divisor
    // (one pixel per cell: the shapes are soft, and edges placed to a quarter of a cell are
    // close enough before the blur), and summed into the coarser ones, whose cells nest in it.
    let mask_span = profile::span(Stage::Mask);
    // A shape of radial-gradient blobs is evaluated directly, never finer than the grids below
    // and coarser where its gradients allow (`MASK_LEVELS`), then interpolated onto them.
    let direct = direct_shape(shape, user);
    // Turbo: a direct shape on one coarse grid (`TURBO_MASK_LEVELS`), read at every grid's cell
    // centres.
    let turbo_mask = match &direct {
        Some((blobs, kink)) if ctx.turbo => {
            let h = mask_step_for(*kink, TURBO_MASK_LEVELS);
            if h > 1 {
                #[cfg(feature = "measure")]
                COARSE_MASKS.set(COARSE_MASKS.get() + 1);
                let gh = Grid::covering(b, h, ctx.anchor);
                Some((gh, blob_alpha(blobs, &gh, 1, None)?))
            } else {
                None
            }
        }
        _ => None,
    };
    let f = distinct.iter().fold(0, |a, &b| gcd(a, b));
    // Turbo's steps can share no divisor (3 with Fast's 6 and 10): then each grid takes its own
    // mask, as one drawn at every pixel cost more than the noise saved.
    let shared = if turbo_mask.is_none() && distinct.len() > 1 && (f > 1 || !ctx.turbo) {
        let gf = Grid::covering(b, f, ctx.anchor);
        let fine = match &direct {
            Some((blobs, kink)) => {
                let h = f * (mask_step(*kink) / f).max(1);
                if h == f {
                    blob_alpha(blobs, &gf, 1, Some(b))?
                } else {
                    #[cfg(feature = "measure")]
                    COARSE_MASKS.set(COARSE_MASKS.get() + 1);
                    let gh = Grid::covering(b, h, ctx.anchor);
                    let coarse = blob_alpha(blobs, &gh, 1, None)?;
                    resample(&coarse, &gh, &gf, b)?
                }
            }
            None => {
                let mut p = grid_planes(
                    shape, &gf, b, user, ctx, pool, true, false, 1, &mut full, None,
                )?;
                p.pop().unwrap_or_default()
            }
        };
        Some((gf, fine))
    } else {
        None
    };
    for &s in &distinct {
        let g = Grid::covering(b, s, ctx.anchor);
        if let Some((gh, coarse)) = &turbo_mask {
            // A strip's window: only the cells its layers read (`mask_rows`).
            let blurs: Vec<f32> = (opts.layers.iter().zip(&steps))
                .filter(|&(_, &ls)| ls == s)
                .map(|(l, _)| l.blur)
                .collect();
            let reach = blur_reach(&blurs, s);
            let a = match mask_rows(tgt, &g, &Inside::new(&g, b), reach) {
                Some(win) => resample_window(coarse, gh, &g, b, &win)?,
                None => resample(coarse, gh, &g, b)?,
            };
            grids.push((s, g, a));
            continue;
        }
        let a = match (&shared, &direct) {
            (Some((gf, fine)), _) => nest(fine, gf, &g)?,
            (None, Some((blobs, kink))) => {
                // As many samples per cell as the rule asks for, at most as many as tiny-skia's.
                let q = s.div_ceil(mask_step(*kink)).max(1).min(s.min(SUPERSAMPLE));
                blob_alpha(blobs, &g, q, Some(b))?
            }
            (None, None) => {
                let mut planes = grid_planes(
                    shape,
                    &g,
                    b,
                    user,
                    ctx,
                    pool,
                    true,
                    false,
                    SUPERSAMPLE,
                    &mut full,
                    None,
                )?;
                planes.pop().unwrap_or_default()
            }
        };
        grids.push((s, g, a));
    }
    drop(mask_span);
    if let Some(f) = full {
        pool.give(f.take());
    }
    // The planes of the layers on each (source, step), made together (`noise_planes`).
    let mut made: Vec<Option<Vec<Vec<f32>>>> = (0..opts.layers.len()).map(|_| None).collect();
    for (li, (l, &s)) in opts.layers.iter().zip(&steps).enumerate() {
        if made[li].is_some() {
            continue;
        }
        let Some((_, g, alpha)) = grids.iter().find(|g| g.0 == s) else {
            continue;
        };
        let group: Vec<usize> = (li..opts.layers.len())
            .filter(|&k| opts.layers[k].source == l.source && steps[k] == s)
            .collect();
        let src = &opts.sources[l.source as usize];
        // The largest gain any layer on this source puts on a colour channel.
        let gain = opts
            .layers
            .iter()
            .filter(|o| o.source == l.source)
            .flat_map(|o| (0..4).flat_map(move |r| o.matrix[r * 5..r * 5 + 3].iter()))
            .fold(0.0f32, |a, v| a.max(v.abs()));
        let ls: Vec<&NoiseLayer> = group.iter().map(|&k| &opts.layers[k]).collect();
        let blurs: Vec<f32> = ls.iter().map(|l| l.blur).collect();
        let want = window_rows(tgt, g, alpha, &Inside::new(g, b), &blurs);
        let q = NOISE_SAMPLES.min(s);
        let planes = noise_planes(src, &ls, g, q, gain, alpha, b, user, want.as_ref())?;
        for (k, p) in group.into_iter().zip(planes) {
            made[k] = Some(p);
        }
    }
    let mut layers = Vec::with_capacity(opts.layers.len());
    let mut tmp = Vec::new();
    let mut profiles = EdgeProfiles::for_target(tgt, b);
    for (li, (l, &s)) in opts.layers.iter().zip(&steps).enumerate() {
        if let Some(pos) = exact.iter().position(|e| e.0 == li) {
            let (_, g, planes) = exact.swap_remove(pos);
            layers.push(Layer {
                grid: g,
                color: None,
                planes,
                edge: None,
                loss: None,
            });
            continue;
        }
        let Some((_, g, _)) = grids.iter().find(|g| g.0 == s) else {
            continue;
        };
        let Some(mut planes) = made[li].take() else {
            continue;
        };
        let m = &l.matrix;
        let flat = flat_matrix(m);
        let color = flat.then(|| [m[4], m[9], m[14]].map(trunc8));
        let mut edge = None;
        if l.blur >= blur::MIN_SIGMA {
            let hold = turbo_holds_edges(ctx.turbo, s, l.blur);
            let inside = Inside::new(g, b);
            let few = ctx.turbo
                && planes
                    .last()
                    .is_some_and(|a| inside.partial_cells_empty(a, g.gw));
            let cut = planes
                .last()
                .is_some_and(|a| touches(a, g, l.blur, &inside, few));
            for p in planes.iter_mut() {
                grid_blur(p, g, l.blur, &inside, &mut tmp, few);
            }
            if cut {
                edge = normalise_edges(
                    &mut planes,
                    g,
                    l.blur,
                    &inside,
                    b,
                    (hold, few),
                    &mut profiles,
                );
            } else {
                for p in planes.iter_mut() {
                    extend_edges(p, g, &inside, hold);
                }
            }
        }
        layers.push(Layer {
            grid: *g,
            color,
            planes,
            edge,
            loss: color.map(trunc_loss),
        });
    }
    merge_onto(
        tgt,
        &layers,
        b,
        opts.color_space == ColorSpace::Linear,
        opacity,
        ctx.turbo,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::oracle::{Own, Ts};
    use tiny_skia as ts;

    /// The nebula's gas: its shape ops, layer box and transform at `w` x `h`.
    fn gas_shape(w: u32, h: u32) -> (Vec<Op>, Bounds, ts::Transform) {
        let scene = crate::cmd::decode(&crate::scenes::nebula_violet(w, h).cmds).unwrap();
        let user = ts::Transform::from_translate(-scene.view_x, -scene.view_y);
        for op in scene.ops {
            if let Op::NoiseLayers { opts, shape } = op {
                let b = crate::render::region_bounds(opts.region, user.own()).unwrap();
                return (shape, b, user);
            }
        }
        panic!("no gas");
    }

    /// The direct mask is the shape tiny-skia draws, to a level on a few cells and a thousandth of
    /// a level on average (measured: worst 1, mean 3e-5), on a step 2 grid at one sample per cell
    /// and a step 7 grid at four, over the nebula's gas at 1080p and 1179x2556 and with the scene
    /// shifted by a fraction of a pixel.
    #[test]
    fn blob_alpha_matches_the_drawn_shape() {
        for (w, h, shift) in [(1920, 1080, 0.0), (1179, 2556, 0.0), (1920, 1080, 0.37)] {
            let (shape, b, user) = gas_shape(w, h);
            let user = user.post_translate(shift, shift * 0.5);
            let (blobs, _) = direct_shape(&shape, user.own()).expect("blobs");
            assert_eq!(blobs.len(), shape.len());
            let ctx = Ctx::new(crate::render::Quality::Fast, &[], w, h, (0.0, 0.0));
            let mut pool = Pool::default();
            for (step, q) in [(2, 1), (7, 4)] {
                let g = Grid::covering(b, step, (0.0, 0.0));
                let mut full = None;
                let drawn = grid_planes(
                    &shape,
                    &g,
                    b,
                    user.own(),
                    &ctx,
                    &mut pool,
                    true,
                    false,
                    q,
                    &mut full,
                    None,
                )
                .unwrap()
                .pop()
                .unwrap();
                let direct = blob_alpha(&blobs, &g, q, Some(b)).unwrap();
                let (mut worst, mut sum) = (0f32, 0f32);
                for (a, d) in drawn.iter().zip(&direct) {
                    worst = worst.max((a - d).abs());
                    sum += (a - d).abs();
                }
                let mean = sum / drawn.len() as f32 * 255.0;
                assert!(
                    worst * 255.0 < 1.01,
                    "{w}x{h} step {step}: worst {} levels",
                    worst * 255.0
                );
                assert!(mean < 0.001, "{w}x{h} step {step}: mean {mean} levels");
            }
        }
    }

    /// Only shapes whose alpha is a smooth gradient inside every ellipse are evaluated directly.
    #[test]
    fn direct_shape_takes_only_fading_radial_ellipses() {
        use crate::cmd::{Shape, Stop};
        let (shape, _, user) = gas_shape(1920, 1080);
        let Op::Fill {
            shape: sh,
            paint,
            opts,
        } = shape[0].clone()
        else {
            panic!("a fill");
        };
        let Paint::Radial { stops, .. } = paint.clone() else {
            panic!("radial");
        };
        let with_paint = |p: Paint| {
            vec![Op::Fill {
                shape: sh.clone(),
                paint: p,
                opts,
            }]
        };
        let radial = |f: &dyn Fn(&mut Paint)| {
            let mut p = paint.clone();
            f(&mut p);
            with_paint(p)
        };
        assert!(direct_shape(&shape, user.own()).is_some());
        // A solid fill has a hard edge.
        assert!(direct_shape(&with_paint(Paint::Solid([1.0; 4])), user.own()).is_none());
        // The last stop opaque: the ellipse's edge shows.
        let mut opaque = stops.clone();
        opaque.last_mut().unwrap().color[3] = 1.0;
        assert!(
            direct_shape(
                &radial(&|p| if let Paint::Radial { stops, .. } = p {
                    *stops = opaque.clone()
                }),
                user.own()
            )
            .is_none()
        );
        // A hard step between two stops.
        let mut hard: Vec<Stop> = stops.clone();
        hard[2].offset = hard[1].offset;
        assert!(
            direct_shape(
                &radial(&|p| if let Paint::Radial { stops, .. } = p {
                    *stops = hard.clone()
                }),
                user.own()
            )
            .is_none()
        );
        // Off its focus.
        assert!(
            direct_shape(
                &radial(&|p| if let Paint::Radial { fx, .. } = p {
                    *fx += 0.1
                }),
                user.own()
            )
            .is_none()
        );
        // A rect, not an ellipse.
        let rect = vec![Op::Fill {
            shape: Shape::Rect {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 10.0,
                rx: 0.0,
            },
            paint: paint.clone(),
            opts,
        }];
        assert!(direct_shape(&rect, user.own()).is_none());
    }

    /// The step rule: `8 MASK_LEVELS / kink`. The blob gradient's largest change of slope is at
    /// its centre, twice the first segment's (0.25 of alpha over 0.3 of the radius): 425 levels
    /// over the gradient's radius in pixels.
    #[test]
    fn mask_step_follows_the_gradient() {
        for (ry, want) in [(134.4f32, 1), (268.8, 2), (540.0, 5), (5000.0, MAX_STEP)] {
            let kink = 2.0 * 0.25 * 255.0 / (0.3 * ry);
            assert_eq!(mask_step(kink), want, "radius {ry}");
        }
        assert_eq!(mask_step(0.0), MAX_STEP);
        assert_eq!(mask_step(f32::NAN), 1);
        let (shape, _, user) = gas_shape(1920, 1080);
        let (_, kink) = direct_shape(&shape, user.own()).unwrap();
        assert!(
            (kink - 425.0 / 134.4).abs() < 0.01,
            "nebula 1080p kink {kink}"
        );
    }

    /// `blob_alpha` as of 920f03e: the reference for the one in use.
    fn blob_alpha_reference(blobs: &[Blob], g: &Grid, q: usize, b: Option<Bounds>) -> Vec<f32> {
        let mut out = vec![0f32; g.len()];
        let q = q.max(1);
        let d = g.s as f64 / q as f64;
        // Sample x positions, padded to whole lanes (the padding lies past the grid: those samples
        // are computed and not used). Each row holds 8-bit levels.
        let n = g.gw * q;
        let n4 = n.div_ceil(4) * 4;
        let xs: Vec<f32> = (0..n4)
            .map(|k| (g.x0 + (k as f64 + 0.5) * d) as f32)
            .collect();
        let mut row = vec![0f32; n4];
        let norm = 1.0 / (q * q) as f32;
        let (one, zero, k255) = (F4::splat(1.0), F4::splat(0.0), F4::splat(255.0));
        let inv256 = F4::splat(1.0 / 256.0);
        for r in 0..g.gh * q {
            let y = (g.y0 + (r as f64 + 0.5) * d) as f32;
            row.fill(0.0);
            for bl in blobs {
                if y < bl.y0 || y > bl.y1 {
                    continue;
                }
                // The lanes holding samples inside the blob's box.
                let at = |x: f32| {
                    ((f64::from(x) - g.x0) / d - 0.5)
                        .floor()
                        .clamp(0.0, n4 as f64) as usize
                };
                let (k0, k1) = (
                    at(bl.x0) / 4 * 4,
                    at(bl.x1).saturating_add(1).min(n4).div_ceil(4) * 4,
                );
                let i = bl.inv;
                let (ua, ub) = (F4::splat(i.sx), F4::splat(i.kx * y + i.tx));
                let (va, vb) = (F4::splat(i.ky), F4::splat(i.sy * y + i.ty));
                let inv_r = F4::splat(bl.inv_r);
                for (m, x) in row[k0..k1]
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(xs[k0..k1].as_chunks::<4>().0)
                {
                    let x = F4::load(x);
                    let u = ua.mul(x).add(ub);
                    let v = va.mul(x).add(vb);
                    let t = u.mul(u).add(v.mul(v)).sqrt().mul(inv_r);
                    let a = bl.alpha(t).max(zero).min(one);
                    // Source-over in tiny-skia's lowp arithmetic, on levels: `s + div255(m (255 -
                    // s))`, `div255(v) = (v + 255) >> 8`.
                    let s8 = a.mul(k255).nearest();
                    let kept = F4::load(m).mul(k255.sub(s8)).add(k255).mul(inv256).floor();
                    *m = s8.add(kept).to_array();
                }
            }
            let cells = &mut out[(r / q) * g.gw..][..g.gw];
            for (c, v) in cells.iter_mut().zip(row[..n].chunks_exact(q)) {
                *c += v.iter().sum::<f32>() * norm / 255.0;
            }
        }
        if let Some(b) = b {
            apply_cover(&mut out, g, b);
        }
        out
    }

    /// `grid_planes` as of 920f03e: the reference for the one in use.
    #[allow(clippy::too_many_arguments)]
    fn grid_planes_reference(
        ops: &[Op],
        g: &Grid,
        b: Bounds,
        user: ts::Transform,
        ctx: &Ctx,
        pool: &mut Pool,
        alpha_only: bool,
        linear: bool,
        max_q: usize,
        full: &mut Option<ts::Pixmap>,
    ) -> Result<Vec<Vec<f32>>, Error> {
        let n = g.len();
        let channels: &[usize] = if alpha_only { &[3] } else { &[0, 1, 2, 3] };
        let mut planes = Vec::with_capacity(channels.len());
        for _ in channels {
            planes.push(zeros::<f32>(n)?);
        }
        if scalable(ops) && full.is_none() {
            // Drawn at `q` pixels per cell and averaged down: tiny-skia places antialiased edges to
            // a quarter of a pixel, which at one pixel per cell would move edges by up to s / 8.
            let q = g.s.min(max_q).max(1);
            let (pw, ph) = (g.gw * q, g.gh * q);
            let mut pm = pool.pixmap(pw as u32, ph as u32)?;
            let k = q as f32 / g.s as f32;
            let t = user
                .post_translate(-g.x0 as f32, -g.y0 as f32)
                .post_scale(k, k);
            {
                let mut tgt = Target {
                    pm: pm.as_mut(),
                    ox: 0,
                    oy: 0,
                    scale: 1,
                    float: None,
                    rows: None,
                    uncut: None,
                };
                draw_ops(ops, &mut tgt, t.own(), ctx, pool)?;
            }
            if linear {
                layer::convert(pm.data_mut(), &layer::tables().to_linear);
            }
            let data = pm.data();
            for y in 0..ph {
                let row = &data[y * pw * 4..(y + 1) * pw * 4];
                let base = (y / q) * g.gw;
                for (x, px) in row.as_chunks::<4>().0.iter().enumerate() {
                    let cell = base + x / q;
                    for (p, &c) in planes.iter_mut().zip(channels) {
                        p[cell] += f32::from(px[c]);
                    }
                }
            }
            pool.give(pm.take());
            let wx = cover(g.x0, g.s, g.gw, b.x0, b.x1);
            let wy = cover(g.y0, g.s, g.gh, b.y0, b.y1);
            let norm = 1.0 / (255.0 * (q * q) as f32);
            for p in planes.iter_mut() {
                for (row, &fy) in p.chunks_exact_mut(g.gw).zip(&wy) {
                    for (v, &fx) in row.iter_mut().zip(&wx) {
                        *v *= fx * fy * norm;
                    }
                }
            }
            return Ok(planes);
        }
        if full.is_none() {
            let mut pm = pool.pixmap(b.width(), b.height())?;
            let mut tgt = Target {
                pm: pm.as_mut(),
                ox: b.x0 as i32,
                oy: b.y0 as i32,
                scale: 1,
                float: None,
                rows: None,
                uncut: None,
            };
            draw_ops(ops, &mut tgt, user.own(), ctx, pool)?;
            if linear {
                layer::convert(pm.data_mut(), &layer::tables().to_linear);
            }
            *full = Some(pm.ts());
        }
        let Some(pm) = full.as_ref() else {
            return Ok(planes);
        };
        // Average the full resolution pixels into the cells holding their centres.
        let (w, h) = (b.width() as usize, b.height() as usize);
        let sf = g.s as f64;
        let cell = |p: i64, origin: f64, n: usize| {
            (((p as f64 + 0.5 - origin) / sf).floor().max(0.0) as usize).min(n - 1)
        };
        let cx: Vec<usize> = (0..w).map(|x| cell(b.x0 + x as i64, g.x0, g.gw)).collect();
        let data = pm.data();
        for y in 0..h {
            let j = cell(b.y0 + y as i64, g.y0, g.gh);
            let row = &data[y * w * 4..(y + 1) * w * 4];
            for (x, px) in row.as_chunks::<4>().0.iter().enumerate() {
                let k = j * g.gw + cx[x];
                for (p, &c) in planes.iter_mut().zip(channels) {
                    p[k] += f32::from(px[c]);
                }
            }
        }
        let norm = 1.0 / (255.0 * (g.s * g.s) as f32);
        for p in planes.iter_mut() {
            p.iter_mut().for_each(|v| *v *= norm);
        }
        Ok(planes)
    }

    /// The nebula's haze: its children and box at `w` x `h`.
    fn haze(w: u32, h: u32) -> (Vec<Op>, Bounds, ts::Transform) {
        let scene = crate::cmd::decode(&crate::scenes::nebula_violet(w, h).cmds).unwrap();
        let user = ts::Transform::from_translate(-scene.view_x, -scene.view_y);
        for op in scene.ops {
            if let Op::Group { opts, children, .. } = op
                && opts.blur > 0.0
            {
                let b = opts.region.map_or(
                    Bounds {
                        x0: 0,
                        y0: 0,
                        x1: i64::from(w),
                        y1: i64::from(h),
                    },
                    |r| crate::render::region_bounds(r, user.own()).unwrap(),
                );
                return (children, b, user);
            }
        }
        panic!("no haze");
    }

    /// The device transforms the mask tests draw the gas under: as placed, shifted by a fraction
    /// of a pixel, shrunk to blobs a few pixels wide, rotated and skewed, grown past the grid,
    /// and moved off it.
    fn mask_users(user: ts::Transform) -> Vec<ts::Transform> {
        vec![
            user,
            user.post_translate(0.37, 0.185),
            user.post_scale(0.01, 0.013),
            user.post_concat(ts::Transform::from_row(0.8, 0.6, -0.6, 0.8, 300.0, -200.0)),
            user.post_concat(ts::Transform::from_row(1.0, 0.0, 0.9, 0.4, -100.0, 30.0)),
            user.post_scale(3.0, 2.5).post_translate(-900.0, -700.0),
            user.post_translate(5000.0, -3000.0),
        ]
    }

    /// `blob_alpha` gives the 920f03e code's cells bit for bit: the nebula's gas at three sizes
    /// under the transforms of [`mask_users`], steps 1 to 16 at one to four samples per cell,
    /// with and without the box's cover.
    #[test]
    fn blob_alpha_matches_the_reference() {
        let mut clipped = 0;
        for (w, h) in [(1920, 1080), (1179, 2556), (640, 360)] {
            let (shape, b, user) = gas_shape(w, h);
            for (ui, u) in mask_users(user).into_iter().enumerate() {
                let Some((blobs, _)) = direct_shape(&shape, u.own()) else {
                    panic!("{w}x{h} user {ui}: blobs");
                };
                clipped += blobs.iter().filter(|bl| bl.end.is_some()).count();
                for (step, q) in [(1, 1), (2, 1), (3, 2), (6, 2), (7, 4), (10, 3), (16, 4)] {
                    let g = Grid::covering(b, step, (0.0, 0.0));
                    for cut in [Some(b), None] {
                        let got = blob_alpha(&blobs, &g, q, cut).unwrap();
                        let want = blob_alpha_reference(&blobs, &g, q, cut);
                        assert!(
                            bits(&got) == bits(&want),
                            "{w}x{h} user {ui} step {step} q {q} cut {}",
                            cut.is_some()
                        );
                    }
                }
            }
        }
        assert!(clipped > 0, "the span clipping ran");
    }

    /// Gradients far smaller than f32's squares can hold (`u^2 + v^2` underflows to 0, so `t`
    /// reads 0 however far the sample is): no lane is skipped, and the mask stays the
    /// reference's bit for bit. The blobs are the gas's, with the device to gradient transform
    /// scaled by `k` and the radius with it (the same `t` on paper).
    #[test]
    fn blob_alpha_keeps_tiny_gradients() {
        let (shape, b, user) = gas_shape(640, 360);
        let (blobs, _) = direct_shape(&shape, user.own()).unwrap();
        for k in [1e-21f32, 1e-22, 1e-23, 1e-25] {
            let scaled: Vec<Blob> = blobs
                .iter()
                .map(|bl| {
                    let i = bl.inv;
                    Blob {
                        inv: crate::geom::Transform::from_row(
                            i.sx * k,
                            i.ky * k,
                            i.kx * k,
                            i.sy * k,
                            i.tx * k,
                            i.ty * k,
                        ),
                        inv_r: bl.inv_r / k,
                        segs: bl.segs.clone(),
                        ..*bl
                    }
                })
                .collect();
            for (step, q) in [(2, 1), (3, 2)] {
                let g = Grid::covering(b, step, (0.0, 0.0));
                let got = blob_alpha(&scaled, &g, q, Some(b)).unwrap();
                let want = blob_alpha_reference(&scaled, &g, q, Some(b));
                assert!(bits(&got) == bits(&want), "k {k} step {step}");
            }
        }
    }

    /// Random blobs (seeded): rotated and stretched gradients from a few pixels to past the grid,
    /// last stops short of 1, tails that are 0, a little over 0 or under it but round to level
    /// 0, or round to level 1 (never clipped). The mask is the reference's bit for bit.
    #[test]
    fn blob_alpha_matches_the_reference_on_random_blobs() {
        let mut rng = crate::rng::Rng::new(17.0);
        let b = Bounds {
            x0: 3,
            y0: -5,
            x1: 301,
            y1: 203,
        };
        let mut clipped = 0;
        for case in 0..60 {
            let mut blobs = Vec::new();
            for _ in 0..1 + case % 4 {
                let r = rng.range(0.1, 2.0) as f32;
                let px = rng.range(2.0, 160.0) as f32;
                let (s1, s2) = (px / r, px / r * rng.range(0.2, 1.0) as f32);
                let th = rng.range(0.0, 6.3) as f32;
                let (cx, cy) = (
                    rng.range(-40.0, 340.0) as f32,
                    rng.range(-40.0, 240.0) as f32,
                );
                let full = ts::Transform::from_row(
                    s1 * th.cos(),
                    s1 * th.sin(),
                    -s2 * th.sin(),
                    s2 * th.cos(),
                    cx,
                    cy,
                );
                let last = rng.range(0.4, 1.0) as f32;
                let offs = [0.0, last * 0.3, last * 0.7, last];
                let tail = [0.0f32, 0.0015, -0.001, 0.003][case % 4];
                let a0 = rng.range(0.3, 1.0) as f32;
                let alphas = [a0, a0 * 0.7, a0 * 0.3, tail];
                let segs: Vec<(f32, f32, f32)> = (0..3)
                    .map(|k| {
                        let len = offs[k + 1] - offs[k];
                        (offs[k], len, (alphas[k + 1] - alphas[k]) / len)
                    })
                    .collect();
                let mut bl = Blob {
                    inv: full.invert().unwrap().own(),
                    inv_r: 1.0 / r,
                    a0,
                    segs,
                    x0: cx - 2.5 * px,
                    y0: cy - 2.5 * px,
                    x1: cx + 2.5 * px,
                    y1: cy + 2.5 * px,
                    end: None,
                };
                bl.end = blob_end(&bl, last);
                clipped += usize::from(bl.end.is_some());
                blobs.push(bl);
            }
            for (step, q) in [(1, 1), (2, 1), (3, 2), (5, 4)] {
                let g = Grid::covering(b, step, (0.0, 0.0));
                for cut in [Some(b), None] {
                    let got = blob_alpha(&blobs, &g, q, cut).unwrap();
                    let want = blob_alpha_reference(&blobs, &g, q, cut);
                    assert!(bits(&got) == bits(&want), "case {case} step {step} q {q}");
                }
            }
        }
        assert!(clipped > 0, "the span clipping ran");
    }

    /// A blob whose alpha past its last stop does not round to level 0 is never clipped.
    #[test]
    fn blob_end_needs_a_clear_last_stop() {
        let (shape, _, user) = gas_shape(1920, 1080);
        let (blobs, _) = direct_shape(&shape, user.own()).unwrap();
        assert!(blobs.iter().all(|bl| bl.end == Some(1.0)));
        let mut bl = direct_shape(&shape[..1], user.own()).unwrap().0.remove(0);
        bl.a0 += 0.01;
        assert_eq!(blob_end(&bl, 1.0), None);
        bl.a0 -= 0.01 - 0.5 / 255.0 * 0.5;
        assert_eq!(blob_end(&bl, 1.0), Some(1.0));
    }

    /// `grid_planes` gives the 920f03e code's planes bit for bit: the haze and the gas, alpha
    /// only and in colour, in sRGB and linearRGB, at one to four pixels per cell.
    #[test]
    fn grid_planes_matches_the_reference() {
        let ctx = Ctx::new(crate::render::Quality::Fast, &[], 1920, 1080, (0.0, 0.0));
        let mut pool = Pool::default();
        let (haze, hb, hu) = haze(1920, 1080);
        let (gas, gb, gu) = gas_shape(1920, 1080);
        for (ops, b, user) in [(&haze, hb, hu), (&gas, gb, gu)] {
            for (step, q) in [(16, 4), (6, 4), (3, 2), (5, 3), (2, 1)] {
                let g = Grid::covering(b, step, (0.0, 0.0));
                for (alpha_only, linear) in [(true, false), (false, false), (false, true)] {
                    let mut f1 = None;
                    let got = grid_planes(
                        ops,
                        &g,
                        b,
                        user.own(),
                        &ctx,
                        &mut pool,
                        alpha_only,
                        linear,
                        q,
                        &mut f1,
                        None,
                    )
                    .unwrap();
                    let mut f2 = None;
                    let want = grid_planes_reference(
                        ops, &g, b, user, &ctx, &mut pool, alpha_only, linear, q, &mut f2,
                    )
                    .unwrap();
                    assert_eq!(got.len(), want.len());
                    for (a, w) in got.iter().zip(&want) {
                        assert!(
                            bits(a) == bits(w),
                            "step {step} q {q} alpha {alpha_only} linear {linear}"
                        );
                    }
                }
            }
        }
    }

    /// `nest` as first written (a division per fine cell): the reference for the one in use.
    fn nest_reference(fine: &[f32], gf: &Grid, g: &Grid) -> Vec<f32> {
        let r = g.s / gf.s;
        let off = |a: f64, b: f64| ((a - b) / gf.s as f64).round() as i64;
        let (ox, oy) = (off(g.x0, gf.x0), off(g.y0, gf.y0));
        let mut out = vec![0f32; g.len()];
        let norm = 1.0 / (r * r) as f32;
        for fj in 0..gf.gh {
            let j = fj as i64 - oy;
            if j < 0 || j as usize >= g.gh * r {
                continue;
            }
            let row = &fine[fj * gf.gw..(fj + 1) * gf.gw];
            let orow = &mut out[(j as usize / r) * g.gw..][..g.gw];
            for (fi, &v) in row.iter().enumerate() {
                let i = fi as i64 - ox;
                if v != 0.0 && i >= 0 && (i as usize) < g.gw * r {
                    orow[i as usize / r] += v * norm;
                }
            }
        }
        out
    }

    /// `nest` gives the reference's cells bit for bit, for coarse grids starting before, on and
    /// after the fine one, and boxes whose grids differ in size.
    #[test]
    fn nest_matches_the_reference() {
        for (b, f, s) in [
            (
                Bounds {
                    x0: 0,
                    y0: 0,
                    x1: 101,
                    y1: 37,
                },
                2,
                6,
            ),
            (
                Bounds {
                    x0: -13,
                    y0: 7,
                    x1: 211,
                    y1: 99,
                },
                2,
                10,
            ),
            (
                Bounds {
                    x0: 5,
                    y0: -3,
                    x1: 64,
                    y1: 40,
                },
                3,
                9,
            ),
            (
                Bounds {
                    x0: 1,
                    y0: 1,
                    x1: 20,
                    y1: 9,
                },
                1,
                7,
            ),
            (
                Bounds {
                    x0: 62,
                    y0: 0,
                    x1: 1559,
                    y1: 1080,
                },
                2,
                2,
            ),
            (
                Bounds {
                    x0: -7,
                    y0: 3,
                    x1: 90,
                    y1: 50,
                },
                1,
                2,
            ),
            (
                Bounds {
                    x0: 3,
                    y0: 3,
                    x1: 190,
                    y1: 70,
                },
                2,
                8,
            ),
            (
                Bounds {
                    x0: -4,
                    y0: 2,
                    x1: 130,
                    y1: 45,
                },
                1,
                8,
            ),
            (
                Bounds {
                    x0: 0,
                    y0: -9,
                    x1: 301,
                    y1: 60,
                },
                1,
                16,
            ),
            (
                Bounds {
                    x0: 5,
                    y0: 0,
                    x1: 77,
                    y1: 31,
                },
                3,
                12,
            ),
        ] {
            for anchor in [(0.0, 0.0), (3.0, -5.0)] {
                let gf = Grid::covering(b, f, anchor);
                let g = Grid::covering(b, s, anchor);
                let fine: Vec<f32> = (0..gf.len())
                    .map(|k| {
                        if k % 7 == 3 {
                            0.0
                        } else {
                            (k * 37 % 101) as f32 / 101.0
                        }
                    })
                    .collect();
                let got = nest(&fine, &gf, &g).unwrap();
                let want = nest_reference(&fine, &gf, &g);
                assert_eq!(
                    got.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    want.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    "{b:?} {f} {s}"
                );
                // Also a fine grid shifted against the coarse one.
                let shifted = Grid {
                    x0: gf.x0 + 3.0 * f as f64,
                    ..gf
                };
                let got = nest(&fine, &shifted, &g).unwrap();
                let want = nest_reference(&fine, &shifted, &g);
                assert_eq!(
                    got.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    want.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    "{b:?} {f} {s} shifted"
                );
            }
        }
    }

    /// The taps by phase give `Tap::apply`'s values bit for bit, for steps that are a whole
    /// number of target pixels, fractional grid origins (whose taps are not exactly periodic),
    /// grids shorter than four cells (clamped taps everywhere) and any span.
    #[test]
    fn phases_match_one_tap_at_a_time() {
        let mut rng = crate::rng::Rng::new(5.0);
        let (mut vector, mut odd) = (0, 0);
        for case in 0..600 {
            let k = [1usize, 2][case % 2];
            // Every third case on 2 pixel cells: an odd step (cells two further per period).
            let s = if k == 2 && case % 3 == 0 {
                [3, 5, 7][case / 6 % 3]
            } else {
                k * (1 + case / 2 % 8)
            };
            let n = if s % k != 0 {
                [40usize, 173, 9][case / 18 % 3]
            } else {
                [1usize, 2, 3, 5, 40, 173][case % 6]
            };
            let origin = -(s as f64) * 2.0 + [0.0, 0.5, 0.25, 1.0 / 3.0][case % 4] * k as f64;
            let nx = (n * s / k + 8).max(1);
            let centres = (0..nx).map(|i| (i * k) as f64 + 0.5 * k as f64);
            let t = taps(origin, s, n, centres);
            let row: Vec<f32> = (0..n).map(|_| rng.next() as f32 * 2.0 - 0.5).collect();
            let Some(ph) = Phases::of(&t, s, k) else {
                panic!("case {case}: no phases for step {s} on {k}");
            };
            let long = ph.runs.iter().filter(|r| r.m1 - r.m0 >= 4).count();
            vector += long;
            if s % k != 0 {
                odd += long;
            }
            let s0 = (rng.next() * nx as f64) as usize % nx;
            let s1 = s0 + (rng.next() * (nx - s0 + 1) as f64) as usize % (nx - s0 + 1);
            let mut got = vec![f32::NAN; nx];
            ph.apply(&t, &row, &mut got, s0, s1);
            for x in 0..nx {
                if (s0..s1).contains(&x) {
                    let want = t[x].apply(&row);
                    assert_eq!(got[x].to_bits(), want.to_bits(), "case {case} x {x}");
                } else {
                    assert!(
                        got[x].is_nan(),
                        "case {case}: x {x} outside {s0}..{s1} written"
                    );
                }
            }
        }
        assert!(vector > 100, "runs four or more long: {vector}");
        assert!(odd > 20, "odd steps' runs four or more long: {odd}");
    }

    /// On the layers Turbo coarsened, cells past the box copy the nearest valid cell instead of
    /// extrapolating; every other layer keeps the linear path.
    #[test]
    fn only_turbo_s_coarser_layers_hold_their_edges() {
        // The nebula's filaments at 1080p: blur 2.7, Fast's step 2, Turbo's 3.
        let sigma = 2.7;
        assert_eq!(layer_step(sigma), 2);
        assert!(turbo_holds_edges(true, 3, sigma));
        assert!(!turbo_holds_edges(true, 2, sigma));
        assert!(!turbo_holds_edges(false, 3, sigma));
        // Held cells copy the nearest valid one; linear ones carry its slope on.
        let g = Grid {
            x0: 0.0,
            y0: 0.0,
            s: 3,
            gw: 4,
            gh: 4,
        };
        let share = [0.0, 1.0, 1.0, 0.0];
        let ramp: Vec<f32> = (0..16).map(|k| (1 + k % 4 + 4 * (k / 4)) as f32).collect();
        let mut held = ramp.clone();
        extend_edges_by(&mut held, &g, &share, &share, true);
        let mut linear = ramp.clone();
        extend_edges_by(&mut linear, &g, &share, &share, false);
        // Row 1 (inside): 5 6 7 8 -> held 6 6 7 7, linear 5 6 7 8.
        assert_eq!(&held[4..8], &[6.0, 6.0, 7.0, 7.0]);
        assert_eq!(&linear[4..8], &[5.0, 6.0, 7.0, 8.0]);
        // Row 0 (outside) copies row 1 when held.
        assert_eq!(&held[0..4], &held[4..8]);
        assert_ne!(&linear[0..4], &linear[4..8]);
    }

    /// Turbo's x-first upsampling (`XRows`) gives what Fast's y-first one gives, to f32 rounding,
    /// over the span Fast's makes: layers of steps 3 to 16 on 2 pixel cells, offset by fractions
    /// of a cell, with zero rows and columns at the edges and planes of alpha and colour. From
    /// case 60 the grids are 1 to 4 cells a side and the rows 1 to 4 target pixels long (taps
    /// clamped onto fewer than four cells, rows shorter than one group of four).
    #[test]
    fn xrows_match_the_y_first_upsample() {
        let mut rng = crate::rng::Rng::new(11.0);
        let k = 2usize;
        let mut rows_checked = 0;
        let mut small = 0;
        for case in 0..124 {
            let s = [3usize, 5, 6, 7, 10, 16][case % 6];
            let tiny = case >= 60;
            let (gw, gh) = if tiny {
                (1 + case % 4, 1 + (case / 4) % 4)
            } else {
                (5 + case % 23, 4 + case % 17)
            };
            let origin = (
                -(s as f64) * 1.5 + [0.0, 0.5, 1.0 / 3.0][case % 3] * k as f64,
                -3.0,
            );
            let grid = Grid {
                x0: origin.0,
                y0: origin.1,
                s,
                gw,
                gh,
            };
            // Alpha last; zero the first and last columns and rows on some cases.
            let n = 1 + 3 * (case % 2);
            let planes: Vec<Vec<f32>> = (0..n)
                .map(|_| {
                    (0..gw * gh)
                        .map(|c| {
                            let (i, j) = (c % gw, c / gw);
                            let edge = i == 0 || j == 0 || i == gw - 1 || j == gh - 1;
                            if case % 4 < 2 && edge {
                                0.0
                            } else {
                                rng.next() as f32
                            }
                        })
                        .collect()
                })
                .collect();
            let layer = Layer {
                grid,
                color: None,
                planes,
                edge: None,
                loss: None,
            };
            let (nx, x0) = if tiny {
                (1 + (case / 16) % 4, case % 5)
            } else {
                ((gw * s).div_ceil(k) + 3, 0)
            };
            let ny = (gh * s).div_ceil(k) + 3;
            let centre = |i: usize| (i * k) as f64 + 0.5 * k as f64;
            let tx = taps(grid.x0, s, gw, (x0..x0 + nx).map(centre));
            let ty = taps(grid.y0, s, gh, (0..ny).map(centre));
            let ph = Phases::of(&tx, s, k);
            let mut xr = XRows::new(n, nx);
            let mut up = vec![vec![0f32; nx.next_multiple_of(4)]; n];
            for t in &ty {
                let (s0, s1) = xr.row(&layer, *t, &tx, ph.as_ref(), &mut up);
                // Fast's: along y, then the span from the alpha row, then along x.
                let rows: Vec<Vec<f32>> = layer
                    .planes
                    .iter()
                    .map(|p| {
                        (0..gw)
                            .map(|x| {
                                t.apply(&p.iter().skip(x).step_by(gw).copied().collect::<Vec<_>>())
                            })
                            .collect()
                    })
                    .collect();
                let (f0, f1) = reach(&rows[n - 1], &tx);
                if f0 < f1 {
                    assert!(
                        s0 <= f0 && f1 <= s1,
                        "case {case}: span {s0}..{s1} misses {f0}..{f1}"
                    );
                }
                for (pi, row) in rows.iter().enumerate() {
                    for x in s0..s1 {
                        let want = tx[x].apply(row);
                        let got = up[pi][x];
                        assert!(
                            (got - want).abs() <= 1e-5,
                            "case {case} plane {pi} x {x}: {got} against {want}"
                        );
                    }
                }
                rows_checked += 1;
                small += usize::from(tiny && s0 < s1);
            }
        }
        assert!(rows_checked > 1000, "{rows_checked}");
        assert!(small > 200, "rows on small grids with alpha: {small}");
    }

    /// Turbo coarsens only the finest noise grids, and only for noise slow against the new cell
    /// (`turbo_step`): the nebula's turbulence at 1080p and 4K, not the effects tests' gas.
    #[test]
    fn turbo_step_coarsens_only_slow_noise() {
        let src = |f: f32, octaves: u32| NoiseSource {
            kind: NoiseKind::Turbulence,
            base_frequency: [f, f],
            octaves,
            seed: 1,
            stitch: false,
        };
        let id = ts::Transform::identity();
        // The nebula's filaments at 1080p (step 2, sigma 2.7: step 4) and 4K (step 4), and its
        // soft layers; the bench noise texture's turbulence (sigma 2) at 4K.
        assert_eq!(turbo_step(2, &src(0.006173, 4), id.own(), 2.7), 4);
        assert_eq!(turbo_step(4, &src(0.003086, 4), id.own(), 5.4), 6);
        assert_eq!(turbo_step(6, &src(0.005051, 2), id.own(), 8.64), 6);
        assert_eq!(turbo_step(1, &src(0.005, 1), id.own(), 1.0), 1);
        assert_eq!(turbo_step(2, &src(0.003, 3), id.own(), 2.0), 3);
        assert_eq!(
            turbo_step(2, &src(0.003, 3), id.own(), TURBO_STEP4_SIGMA),
            4
        );
        // The nebula's filaments with a short side of 1050 (sigma 2.625), 1024 (2.56) and 960
        // (2.4) stay on step 3 (round 20 U1's margin check); 1060 (2.65) goes to step 4.
        assert_eq!(turbo_step(2, &src(0.006173, 4), id.own(), 2.625), 3);
        assert_eq!(turbo_step(2, &src(0.006173, 4), id.own(), 2.56), 3);
        assert_eq!(turbo_step(2, &src(0.006173, 4), id.own(), 2.4), 3);
        assert_eq!(turbo_step(2, &src(0.006173, 4), id.own(), 2.65), 4);
        // The effects tests' gas: 0.3 cycles a pixel in its finest octave.
        assert_eq!(turbo_step(2, &src(0.037, 4), id.own(), 2.7), 2);
        // Frequencies are in user units: a scene drawn at twice the size has noise half as fast.
        assert_eq!(turbo_step(2, &src(0.0125, 4), id.own(), 2.0), 2);
        assert_eq!(
            turbo_step(
                2,
                &src(0.0125, 4),
                (ts::Transform::from_scale(2.0, 2.0)).own(),
                2.0
            ),
            3
        );
        // Step 4's finest octave must stay slow against the step 4 cell, not only step 3's.
        assert_eq!(turbo_step(2, &src(0.0075, 4), id.own(), 2.7), 4);
        assert_eq!(turbo_step(2, &src(0.0085, 4), id.own(), 2.7), 3);
        assert_eq!(turbo_step(2, &src(0.0085, 4), id.own(), 2.0), 3);
        // Either axis; no frequency or no scale to speak of.
        let mut aniso = src(0.001, 4);
        aniso.base_frequency[1] = 0.04;
        assert_eq!(turbo_step(2, &aniso, id.own(), 2.7), 2);
        assert_eq!(turbo_step(2, &src(f32::NAN, 4), id.own(), 2.7), 2);
        assert_eq!(
            turbo_step(
                2,
                &src(0.006, 4),
                (ts::Transform::from_scale(0.0, 1.0)).own(),
                2.7
            ),
            2
        );
    }

    /// Turbo's fewer blur passes need every cell partly inside the box clear (round 20 U1): a
    /// box ending two thirds of the way into a step 3 cell, with content there or not.
    #[test]
    fn fewer_passes_only_with_clear_partial_cells() {
        let b = Bounds {
            x0: 0,
            y0: 0,
            x1: 30,
            y1: 29,
        };
        let g = Grid::covering(b, 3, (0.0, 0.0));
        let inside = Inside::new(&g, b);
        assert!(inside.y.iter().any(|&f| f > 0.0 && f < 1.0));
        assert!(inside.x.iter().all(|&f| f <= 0.0 || f >= 1.0));
        let row_of = |j: usize| (0..g.gw).map(move |i| j * g.gw + i);
        let last = inside.y.iter().rposition(|&f| f > 0.0).unwrap();
        // Content only in whole cells: fewer passes.
        let mut a = vec![0f32; g.len()];
        for k in row_of(last - 1) {
            a[k] = 0.5;
        }
        assert!(inside.partial_cells_empty(&a, g.gw));
        // One cell of the partial row with content: Fast's five.
        a[row_of(last).nth(4).unwrap()] = 0.01;
        assert!(!inside.partial_cells_empty(&a, g.gw));
    }

    /// Turbo's pass kernels (round 19, T4): the nebula's filament blur at 1080p (sigma 2.7 on
    /// Turbo's step 4 grid, and on step 3) in two three-tap passes of the same total variance as
    /// Fast's five; Fast's own are unchanged; the haze's wide boxes stay five.
    #[test]
    fn turbo_blurs_in_fewer_passes() {
        let var = |k: &[f32]| -> f32 {
            let r = (k.len() / 2) as f32;
            k.iter()
                .enumerate()
                .map(|(i, &v)| v * (i as f32 - r) * (i as f32 - r))
                .sum()
        };
        for s in [3, 4] {
            let fast = pass_kernels(2.7, s, false);
            let turbo = pass_kernels(2.7, s, true);
            assert_eq!(fast.len(), 5);
            assert_eq!(turbo.len(), 2, "step {s}");
            assert!(turbo.iter().all(|k| k.len() == 3 && k == &turbo[0]));
            let (vf, vt): (f32, f32) = (fast.iter().map(|k| var(k)).sum(), 2.0 * var(&turbo[0]));
            assert!((vf - vt).abs() < 1e-4, "step {s}: {vf} against {vt}");
        }
        assert_eq!(
            pass_kernels(194.4, 32, true),
            pass_kernels(194.4, 32, false)
        );
        assert!(pass_kernels(0.01, 3, true).is_empty());
    }

    /// Turbo's mask for the nebula's blobs (made on a grid of `TURBO_MASK_LEVELS` and read at the
    /// noise grids' cell centres) is within 3 levels of Fast's (the cell means of the shape at
    /// up to 4 x 4 samples per cell), measured worst 2.7, on grids of steps 3 to 16 at 1080p, 4K and
    /// 1179 x 2556. The noise it multiplies is blurred afterwards.
    #[test]
    fn turbo_mask_stays_near_fast_s() {
        for (w, h) in [(1920, 1080), (3840, 2160), (1179, 2556)] {
            let (shape, b, user) = gas_shape(w, h);
            let Some((blobs, kink)) = direct_shape(&shape, user.own()) else {
                panic!("{w}x{h}: blobs");
            };
            let hs = mask_step_for(kink, TURBO_MASK_LEVELS);
            assert!(hs > 1, "{w}x{h}: a coarse mask");
            let gh = Grid::covering(b, hs, (0.0, 0.0));
            let coarse = blob_alpha(&blobs, &gh, 1, None).unwrap();
            for s in [3, 6, 9, 10, 13, 16] {
                let g = Grid::covering(b, s, (0.0, 0.0));
                let got = resample(&coarse, &gh, &g, b).unwrap();
                let want = blob_alpha(&blobs, &g, s.min(SUPERSAMPLE), Some(b)).unwrap();
                let worst = got
                    .iter()
                    .zip(&want)
                    .map(|(a, b)| (a - b).abs() * 255.0)
                    .fold(0f32, f32::max);
                println!("{w}x{h} step {s} (mask grid {hs}): worst {worst:.3} levels");
                assert!(worst <= 3.0, "{w}x{h} step {s}: {worst} levels");
            }
        }
    }

    /// Bilinear onto another grid keeps a constant and a linear ramp.
    #[test]
    fn bilinear_keeps_ramps() {
        let from = Grid {
            x0: -8.0,
            y0: -4.0,
            s: 4,
            gw: 20,
            gh: 12,
        };
        let to = Grid {
            x0: -2.0,
            y0: 0.0,
            s: 2,
            gw: 30,
            gh: 18,
        };
        let centre = |g: &Grid, i: usize, o: f64| o + (i as f64 + 0.5) * g.s as f64;
        let ramp = |x: f64, y: f64| (0.3 + 0.01 * x - 0.02 * y) as f32;
        let p: Vec<f32> = (0..from.len())
            .map(|k| {
                ramp(
                    centre(&from, k % from.gw, from.x0),
                    centre(&from, k / from.gw, from.y0),
                )
            })
            .collect();
        let got = bilinear(&p, &from, &to).unwrap();
        for (k, v) in got.iter().enumerate() {
            let want = ramp(centre(&to, k % to.gw, to.x0), centre(&to, k / to.gw, to.y0));
            assert!((v - want).abs() < 1e-5, "cell {k}: {v} want {want}");
        }
    }

    /// `trunc_loss` is the mean of what resvg's separate truncations take off a flat colour's
    /// channel (`c floor(u) - floor(c u)` levels) over alphas `u` from one level to 255, in
    /// steps of 1/255 of a level, for the nebula gas's colour levels and the ends.
    #[test]
    fn trunc_loss_is_the_mean_truncation_gap() {
        for c8 in [4u8, 0x2b, 0x6a, 0x9b, 0xd9, 0xff] {
            let c = f64::from(c8) / 255.0;
            let gaps: Vec<f64> = (255..255 * 255)
                .map(|k| {
                    let u = f64::from(k) / 255.0;
                    c * u.floor() - (c * u).floor()
                })
                .collect();
            let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
            let model = f64::from(trunc_loss([c as f32; 3])[0]) * 255.0;
            assert!(
                (mean - model).abs() < 0.005,
                "colour {c8}: mean gap {mean:.4} levels, model {model:.4}"
            );
        }
    }

    /// The grid blur and edge handling as written before round 9 (whole-buffer sweeps, one tap at
    /// a time, columns copied out one by one): the reference for the ones in use.
    mod blur_reference {
        use super::super::{Grid, Inside, MIN_SHARE, convolve, pass_kernels, reaches_edge};

        pub(super) fn rows(src: &[f32], dst: &mut [f32], w: usize, k: &[f32]) {
            let r = k.len() / 2;
            for (s, d) in src.chunks_exact(w).zip(dst.chunks_exact_mut(w)) {
                d.fill(0.0);
                if s.iter().all(|&v| v == 0.0) {
                    continue;
                }
                for (j, &kv) in k.iter().enumerate() {
                    if j >= r {
                        let o = j - r;
                        if o < w {
                            for (dv, sv) in d[..w - o].iter_mut().zip(&s[o..]) {
                                *dv += kv * sv;
                            }
                        }
                    } else {
                        let o = r - j;
                        if o < w {
                            for (dv, sv) in d[o..].iter_mut().zip(&s[..w - o]) {
                                *dv += kv * sv;
                            }
                        }
                    }
                }
            }
        }

        fn cols(src: &[f32], dst: &mut [f32], w: usize, h: usize, k: &[f32]) {
            let r = k.len() / 2;
            dst.fill(0.0);
            for y in 0..h {
                let lo = y.saturating_sub(r);
                let hi = (y + r).min(h - 1);
                let out = &mut dst[y * w..(y + 1) * w];
                for yi in lo..=hi {
                    let kv = k[yi + r - y];
                    for (o, v) in out.iter_mut().zip(&src[yi * w..(yi + 1) * w]) {
                        *o += v * kv;
                    }
                }
            }
        }

        pub(super) fn grid_blur(buf: &mut [f32], g: &Grid, sigma: f32, inside: &Inside) {
            let kernels = pass_kernels(sigma, g.s, false);
            if kernels.is_empty() {
                return;
            }
            let (w, h) = (g.gw, g.gh);
            let touches = reaches_edge(buf, g, &kernels, inside);
            let mut tmp = vec![0f32; w * h];
            if !touches {
                let k = kernels
                    .iter()
                    .skip(1)
                    .fold(kernels[0].clone(), |acc, k| convolve(&acc, k));
                cols(buf, &mut tmp, w, h, &k);
                rows(&tmp, buf, w, &k);
                return;
            }
            for k in &kernels {
                cols(buf, &mut tmp, w, h, k);
                for (row, &wy) in tmp.chunks_exact_mut(w).zip(&inside.y) {
                    row.iter_mut().for_each(|v| *v *= wy);
                }
                rows(&tmp, buf, w, k);
                for row in buf.chunks_exact_mut(w) {
                    for (v, &wx) in row.iter_mut().zip(&inside.x) {
                        *v *= wx;
                    }
                }
            }
        }

        pub(super) fn extend_edges_by(buf: &mut [f32], g: &Grid, wx: &[f32], wy: &[f32]) {
            let (w, h) = (g.gw, g.gh);
            let fix = |line: &mut [f32], share: &[f32]| {
                let valid = |f: f32| f >= MIN_SHARE;
                for (v, &f) in line.iter_mut().zip(share) {
                    if valid(f) && f < 1.0 {
                        *v /= f;
                    }
                }
                let Some(lo) = share.iter().position(|&f| valid(f)) else {
                    return;
                };
                let hi = share.iter().rposition(|&f| valid(f)).unwrap_or(lo);
                let extrapolate = |line: &[f32], a: usize, b: usize, d: f32| {
                    let va = line[a];
                    if a == b {
                        va
                    } else {
                        (va + (va - line[b]) * d).max(0.0)
                    }
                };
                for i in 0..lo {
                    line[i] = extrapolate(line, lo, (lo + 1).min(hi), (lo - i) as f32);
                }
                for i in hi + 1..line.len() {
                    line[i] = extrapolate(line, hi, hi.saturating_sub(1).max(lo), (i - hi) as f32);
                }
            };
            for row in buf.chunks_exact_mut(w) {
                fix(row, wx);
            }
            let mut col = vec![0f32; h];
            for x in 0..w {
                for (y, c) in col.iter_mut().enumerate() {
                    *c = buf[y * w + x];
                }
                fix(&mut col, wy);
                for (y, c) in col.iter().enumerate() {
                    buf[y * w + x] = *c;
                }
            }
        }
    }

    fn bits(v: &[f32]) -> Vec<u32> {
        v.iter().map(|x| x.to_bits()).collect()
    }

    /// Test planes: values with empty rows, empty columns and an empty corner; one cell clear of
    /// the box edge (the folded kernel's case); a ring whose rows are nonzero over spans that
    /// grow and shrink; nothing.
    fn blur_planes(g: &Grid, inside: &Inside, rng: &mut crate::rng::Rng) -> Vec<Vec<f32>> {
        let (w, h) = (g.gw, g.gh);
        let mut a = vec![0f32; w * h];
        for (k, v) in a.iter_mut().enumerate() {
            let (x, y) = (k % w, k / w);
            if y % 9 == 4 || x % 13 == 7 || (x < w / 4 && y < h / 3) {
                continue;
            }
            *v = rng.next() as f32;
        }
        let mut c = vec![0f32; w * h];
        let (cx, cy) = (
            (inside.x_lo + inside.x_hi) / 2,
            (inside.y_lo + inside.y_hi) / 2,
        );
        c[cy * w + cx] = 1.0;
        // Rows nonzero over spans that grow and shrink (a disc off the centre, a hole in it).
        let mut d = vec![0f32; w * h];
        let (ex, ey) = (w as f32 * 0.6, h as f32 * 0.45);
        let (rx, ry) = (w as f32 * 0.35 + 1.0, h as f32 * 0.3 + 1.0);
        for (k, v) in d.iter_mut().enumerate() {
            let (x, y) = ((k % w) as f32, (k / w) as f32);
            let q = ((x - ex) / rx).powi(2) + ((y - ey) / ry).powi(2);
            if q < 1.0 && q > 0.04 {
                *v = rng.next() as f32;
            }
        }
        vec![a, c, d, vec![0.0; w * h]]
    }

    /// The grid blur, `extend_edges` and `normalise_edges` give the round 8 code's values bit for
    /// bit: steps 2 to 16, the nebula's sigmas and the small-sigma kernels, boxes on and off the
    /// cell edges, grids from 1 to hundreds of cells across.
    #[test]
    fn grid_blur_matches_the_reference() {
        let mut rng = crate::rng::Rng::new(9.0);
        let boxes = [
            Bounds {
                x0: 0,
                y0: 0,
                x1: 301,
                y1: 157,
            },
            Bounds {
                x0: -13,
                y0: 7,
                x1: 211,
                y1: 99,
            },
            Bounds {
                x0: 5,
                y0: -3,
                x1: 64,
                y1: 40,
            },
            Bounds {
                x0: 3,
                y0: 1,
                x1: 9,
                y1: 50,
            },
        ];
        let mut cases = 0;
        for b in boxes {
            for (s, sigma) in [
                (2, 2.7f32),
                (2, 1.2),
                (3, 4.0),
                (6, 8.64),
                (10, 12.96),
                (16, 194.4),
                (16, 30.0),
            ] {
                for anchor in [(0.0, 0.0), (0.5, -3.25)] {
                    let g = Grid::covering(b, s, anchor);
                    let inside = Inside::new(&g, b);
                    for plane in blur_planes(&g, &inside, &mut rng) {
                        let mut want = plane.clone();
                        blur_reference::grid_blur(&mut want, &g, sigma, &inside);
                        let mut got = plane.clone();
                        grid_blur(&mut got, &g, sigma, &inside, &mut Vec::new(), false);
                        assert_eq!(bits(&got), bits(&want), "blur {b:?} {s} {sigma}");

                        blur_reference::extend_edges_by(&mut want, &g, &inside.x, &inside.y);
                        extend_edges(&mut got, &g, &inside, false);
                        assert_eq!(bits(&got), bits(&want), "extend {b:?} {s} {sigma}");

                        let mut want = [plane.clone()];
                        let mut got = vec![plane];
                        let edge = normalise_edges(
                            &mut got,
                            &g,
                            sigma,
                            &inside,
                            b,
                            (false, false),
                            &mut EdgeProfiles::whole(),
                        );
                        // The reference: the same profile, then the reference extension.
                        let kernels = pass_kernels(sigma, g.s, false);
                        let profile = |share: &[f32]| {
                            let n = share.len();
                            let mut q = share.to_vec();
                            let mut t = vec![0f32; n];
                            for k in &kernels {
                                blur_reference::rows(&q, &mut t, n, k);
                                for ((o, &v), &f) in q.iter_mut().zip(&t).zip(share) {
                                    *o = v * f;
                                }
                            }
                            q
                        };
                        let (qx, qy) = (profile(&inside.x), profile(&inside.y));
                        let valid = |q: &[f32]| q.iter().any(|&v| v >= MIN_SHARE);
                        if valid(&qx) && valid(&qy) {
                            assert!(edge.is_some());
                            blur_reference::extend_edges_by(&mut want[0], &g, &qx, &qy);
                        } else {
                            assert!(edge.is_none());
                            blur_reference::extend_edges_by(&mut want[0], &g, &inside.x, &inside.y);
                        }
                        assert_eq!(bits(&got[0]), bits(&want[0]), "normalise {b:?} {s} {sigma}");
                        cases += 1;
                    }
                }
            }
        }
        assert_eq!(cases, 4 * 7 * 2 * 4);
    }
    /// Round 9's merge of one layer onto a row, a pixel at a time with the channels in the
    /// lanes: the reference `merge_layer` must match bit for bit.
    fn merge_layer_round9(acc: &mut [[f32; 4]], l: &RowLayer) {
        let (s0, s1) = (l.s0, l.s1);
        let acc = &mut acc[s0..s1];
        let ua = &l.ua[s0..s1];
        let edge = l.edge.map(|(ex, fy)| (&ex[s0..s1], fy));
        let rgb = l.rgb.map(|p| p.map(|p| &p[s0..s1]));
        let k = F4::load(&[l.color[0], l.color[1], l.color[2], 1.0]);
        if let (None, Some(loss)) = (rgb, l.loss) {
            let loss = F4::load(&loss);
            let k_low = k.sub(loss.mul(F4::splat(255.0)));
            let zero = F4::splat(0.0);
            let merge = |o: &mut [f32; 4], ua: f32, cut: F4| {
                let a = ua.clamp(0.0, 1.0);
                let ia = 1.0 - a;
                let av = F4::splat(a);
                *o = k
                    .mul(av)
                    .sub(cut)
                    .max(k_low.mul(av))
                    .max(zero)
                    .add(F4::load(o).mul(F4::splat(ia)))
                    .to_array();
            };
            match edge {
                Some((ex, fy)) => {
                    for ((o, &ua), &fx) in acc.iter_mut().zip(ua).zip(ex) {
                        let f = fx * fy;
                        merge(o, ua * f, loss.mul(F4::splat(f)));
                    }
                }
                None => {
                    for (o, &ua) in acc.iter_mut().zip(ua) {
                        merge(o, ua, loss);
                    }
                }
            }
        } else if let Some([ur, ug, ub]) = rgb {
            for (i, o) in acc.iter_mut().enumerate() {
                let a = ua[i].clamp(0.0, 1.0);
                let ia = 1.0 - a;
                o[0] = ur[i].clamp(0.0, a) + o[0] * ia;
                o[1] = ug[i].clamp(0.0, a) + o[1] * ia;
                o[2] = ub[i].clamp(0.0, a) + o[2] * ia;
                o[3] = a + o[3] * ia;
            }
        } else {
            let merge = |o: &mut [f32; 4], ua: f32| {
                let a = ua.clamp(0.0, 1.0);
                let ia = 1.0 - a;
                *o = k
                    .mul(F4::splat(a))
                    .add(F4::load(o).mul(F4::splat(ia)))
                    .to_array();
            };
            match edge {
                Some((ex, fy)) => {
                    for ((o, &ua), &fx) in acc.iter_mut().zip(ua).zip(ex) {
                        merge(o, ua * (fx * fy));
                    }
                }
                None => {
                    for (o, &ua) in acc.iter_mut().zip(ua) {
                        merge(o, ua);
                    }
                }
            }
        }
    }

    /// `lerp_rows` (sixteen values per step as vectors, then one at a time) gives each value as
    /// the scalar `a + (b - a) w` does, bit for bit, at every length from 0 to 70 (empty, under
    /// one step, whole steps, and steps plus a rest), with zeros, negative zeros and weights 0
    /// and 1 among the values.
    #[test]
    fn lerp_rows_matches_the_scalar_lerp() {
        let mut rng = crate::rng::Rng::new(5.0);
        let mut v = |lo: f32, hi: f32| -> f32 {
            match (rng.next() * 8.0) as u32 {
                0 => 0.0,
                1 => -0.0,
                _ => lo + rng.next() as f32 * (hi - lo),
            }
        };
        for n in 0..=70 {
            for w in [0.0, 1.0, 0.25, v(0.0, 1.0)] {
                let a: Vec<f32> = (0..n).map(|_| v(-3.0, 3.0)).collect();
                let b: Vec<f32> = (0..n).map(|_| v(-3.0, 3.0)).collect();
                let mut got = vec![f32::NAN; n];
                lerp_rows(&mut got, &a, &b, w);
                for i in 0..n {
                    let want = a[i] + (b[i] - a[i]) * w;
                    assert_eq!(got[i].to_bits(), want.to_bits(), "n {n} w {w} i {i}");
                }
            }
        }
    }

    /// `bilinear` (its x pass four values per step, its y pass through `lerp_rows`) gives the
    /// same bits as the one-value-at-a-time form, on grids 1 to 23 cells wide and 1 to 5 high,
    /// to grids of every width from 1 to 23 (whole steps and rests, one cell, a grid to itself).
    #[test]
    fn bilinear_matches_the_value_at_a_time_form() {
        let mut rng = crate::rng::Rng::new(9.0);
        let reference = |p: &[f32], from: &Grid, to: &Grid| -> Vec<f32> {
            let taps =
                |o_to: f64, n_to: usize, o_from: f64, n_from: usize| -> Vec<(usize, usize, f32)> {
                    (0..n_to)
                        .map(|i| {
                            let c = o_to + (i as f64 + 0.5) * to.s as f64;
                            let pos = ((c - o_from) / from.s as f64 - 0.5)
                                .clamp(0.0, (n_from - 1) as f64);
                            let k = (pos.floor() as usize).min(n_from.saturating_sub(2));
                            let k1 = (k + 1).min(n_from - 1);
                            (k, k1, (pos - k as f64).clamp(0.0, 1.0) as f32)
                        })
                        .collect()
                };
            let tx = taps(to.x0, to.gw, from.x0, from.gw);
            let ty = taps(to.y0, to.gh, from.y0, from.gh);
            let mut rows = vec![0f32; from.gh * to.gw];
            for (src, dst) in p.chunks_exact(from.gw).zip(rows.chunks_exact_mut(to.gw)) {
                for (o, &(k0, k1, w)) in dst.iter_mut().zip(&tx) {
                    *o = src[k0] + (src[k1] - src[k0]) * w;
                }
            }
            let mut out = vec![0f32; to.gw * to.gh];
            for (dst, &(k0, k1, w)) in out.chunks_exact_mut(to.gw).zip(&ty) {
                let (a, b) = (&rows[k0 * to.gw..][..to.gw], &rows[k1 * to.gw..][..to.gw]);
                for ((o, &a), &b) in dst.iter_mut().zip(a).zip(b) {
                    *o = a + (b - a) * w;
                }
            }
            out
        };
        for case in 0..400 {
            let (fw, fh) = (1 + case % 23, 1 + case % 5);
            let tw = 1 + (case * 7) % 23;
            let th = 1 + (case * 3) % 6;
            let from = Grid {
                x0: -3.0,
                y0: 2.0,
                s: 6,
                gw: fw,
                gh: fh,
            };
            let s = [2, 3, 6][case % 3];
            let to = Grid {
                x0: -3.0 + rng.next() * 4.0,
                y0: 2.0 - rng.next() * 4.0,
                s,
                gw: tw,
                gh: th,
            };
            let p: Vec<f32> = (0..fw * fh)
                .map(|_| rng.next() as f32 * 2.0 - 0.5)
                .collect();
            let got = bilinear(&p, &from, &to).unwrap();
            let want = reference(&p, &from, &to);
            assert_eq!(got.len(), want.len());
            for (i, (g, w)) in got.iter().zip(&want).enumerate() {
                assert_eq!(g.to_bits(), w.to_bits(), "case {case} at {i}");
            }
        }
    }

    /// The merge in blocks of four pixels gives round 9's pixel-at-a-time merge bit for bit:
    /// general, flat and flat noise layers, with and without an edge profile, over spans that
    /// start and end anywhere in a block (one block, several, the whole row), alpha below 0,
    /// above 1 and exactly 0, negative zero, and colours over alpha.
    #[test]
    fn merge_layer_matches_the_pixel_merge() {
        let mut rng = crate::rng::Rng::new(11.0);
        let mut v = |lo: f32, hi: f32| -> f32 {
            match (rng.next() * 16.0) as u32 {
                0 => 0.0,
                1 => -0.0,
                2 => 1.0,
                _ => lo + rng.next() as f32 * (hi - lo),
            }
        };
        for case in 0..300 {
            let nx = [1usize, 3, 4, 5, 8, 13, 31, 64][case % 8];
            let mut blocks = vec![[[0f32; 4]; 4]; nx.div_ceil(4)];
            let mut got = vec![[0f32; 4]; blocks.len() * 4];
            let mut want = vec![[0f32; 4]; nx];
            for layer in 0..1 + case % 4 {
                let a = (v(0.0, 1.0) * nx as f32) as usize % nx;
                let b = (v(0.0, 1.0) * nx as f32) as usize % nx;
                let (s0, s1) = if layer == 0 && case % 5 == 0 {
                    (0, nx)
                } else {
                    (a.min(b), a.max(b) + 1)
                };
                // Whole rows (blocks of four), NaN outside the span: never read there.
                let mut row = |lo: f32, hi: f32| -> Vec<f32> {
                    (0..nx.next_multiple_of(4))
                        .map(|x| {
                            if (s0..s1).contains(&x) {
                                v(lo, hi)
                            } else {
                                f32::NAN
                            }
                        })
                        .collect()
                };
                let ua = row(-0.2, 1.3);
                let planes: Vec<Vec<f32>> = (0..3).map(|_| row(-0.2, 1.3)).collect();
                let ex = row(0.0, 1.0);
                let color = [v(0.0, 1.0), v(0.0, 1.0), v(0.0, 1.0)];
                let kind = (case + layer) % 5;
                let l = RowLayer {
                    s0,
                    s1,
                    ua: &ua,
                    ys: None,
                    rgb: (kind == 0).then(|| [&planes[0][..], &planes[1], &planes[2]]),
                    color,
                    loss: (kind >= 3).then(|| trunc_loss(color)),
                    edge: (kind == 2 || kind == 3).then(|| (&ex[..], v(0.0, 1.0))),
                };
                merge_layer(&mut blocks, &l);
                merge_layer_round9(&mut want, &l);
            }
            unblock(&blocks, &mut got);
            for (x, (g, w)) in got.iter().zip(&want).enumerate() {
                assert_eq!(
                    g.map(f32::to_bits),
                    w.map(f32::to_bits),
                    "case {case}, pixel {x} of {nx}"
                );
            }
        }
    }

    /// `alpha_ends` (four cells at a time) finds the first and last cells above 0 as
    /// `position` and `rposition` do: rows of every length up to 13 with every pattern of cells
    /// at 0, -0, NaN, a subnormal, below 0 and above 0, and long rows with one cell set.
    #[test]
    fn alpha_ends_match_position() {
        let vals = [0.0f32, -0.0, f32::NAN, f32::from_bits(1), -0.5, 0.25];
        let mut rows: Vec<Vec<f32>> = Vec::new();
        for n in 0..=13usize {
            for k in 0..200usize {
                rows.push(
                    (0..n)
                        .map(|i| vals[(k * 7 + i * i * 3 + k / 5 * i) % 6])
                        .collect(),
                );
            }
        }
        for n in [64usize, 65, 99] {
            for at in 0..n {
                let mut r = vec![0f32; n];
                r[at] = 0.5;
                rows.push(r);
            }
        }
        for r in &rows {
            let want = (
                r.iter().position(|&v| v > 0.0),
                r.iter().rposition(|&v| v > 0.0),
            );
            assert_eq!(alpha_ends(r), want, "{r:?}");
        }
    }

    /// The write of merged blocks onto float cells four pixels at a time (`blocks_over`) gives
    /// `cell_over` per pixel with alpha above 0, bit for bit: blocks whose four pixels all have
    /// alpha, blocks with some or none, alpha of 0 and -0, colour over alpha and NaN colour, rows
    /// that end inside a block, opacity under 1.
    #[test]
    fn blocks_over_matches_cell_over() {
        let mut rng = crate::rng::Rng::new(3.0);
        let mut v = |lo: f32, hi: f32| -> f32 {
            match (rng.next() * 24.0) as u32 {
                0 => 0.0,
                1 => -0.0,
                2 => 1.0,
                3 => f32::NAN,
                _ => lo + rng.next() as f32 * (hi - lo),
            }
        };
        for case in 0..200 {
            let n = [1usize, 3, 4, 7, 8, 13, 32, 61][case % 8];
            let opacity = [1.0, 0.245, 0.7][case % 3];
            let blocks: Vec<[[f32; 4]; 4]> = (0..n.div_ceil(4))
                .map(|_| {
                    let sparse = v(0.0, 1.0) < 0.3;
                    let a: [f32; 4] = std::array::from_fn(|_| {
                        let a = v(0.0, 1.0);
                        if sparse || a.is_nan() {
                            [0.0, a][usize::from(a > 0.5)]
                        } else {
                            a
                        }
                    });
                    let mut c = |_| std::array::from_fn(|i| v(0.0, 1.2) * a[i]);
                    [c(0), c(1), c(2), a]
                })
                .collect();
            let cells: Vec<[f32; 4]> = (0..n)
                .map(|_| {
                    let a = v(0.0, 1.0);
                    [v(0.0, a), v(0.0, a), v(0.0, a), a]
                })
                .collect();
            let mut want = cells.clone();
            for (px4, b) in want.chunks_mut(4).zip(&blocks) {
                for (i, px) in px4.iter_mut().enumerate() {
                    let m = [b[0][i], b[1][i], b[2][i], b[3][i]];
                    if m[3] > 0.0 {
                        cell_over(px, &m, opacity);
                    }
                }
            }
            let mut got = cells.clone();
            blocks_over(&mut got, &blocks, opacity);
            for (x, (g, w)) in got.iter().zip(&want).enumerate() {
                assert_eq!(
                    g.map(f32::to_bits),
                    w.map(f32::to_bits),
                    "case {case}, pixel {x} of {n}"
                );
            }
        }
    }

    /// One flat layer straight onto float cells (`flat_over`) gives what the merge onto cleared
    /// blocks then `blocks_over` give, the same values (a zero's sign aside): spans of every length and offset into a row
    /// (1 pixel, odd, not a multiple of four), alphas at 0, -0, NaN, 1, below 0 and above 1,
    /// with and without an edge profile, colours 0 to 1 (a negative zero too), cells with NaN and
    /// zero channels, opacities 1 and below.
    #[test]
    fn flat_over_matches_merge_then_blocks_over() {
        let mut rng = crate::rng::Rng::new(29.0);
        let mut v = |lo: f32, hi: f32| -> f32 {
            match (rng.next() * 24.0) as u32 {
                0 => 0.0,
                1 => -0.0,
                2 => 1.0,
                3 => f32::NAN,
                _ => lo + rng.next() as f32 * (hi - lo),
            }
        };
        let mut written = 0;
        for case in 0..400 {
            let nx = [1usize, 2, 3, 4, 5, 7, 8, 13, 31, 64][case % 10];
            let a = (v(0.0, 1.0).abs() * nx as f32) as usize % nx;
            let b = (v(0.0, 1.0).abs() * nx as f32) as usize % nx;
            let (s0, s1) = if case % 7 == 0 {
                (0, nx)
            } else {
                (a.min(b), a.max(b) + 1)
            };
            // Whole rows (blocks of four), NaN outside the span: never read there.
            let mut row = |lo: f32, hi: f32| -> Vec<f32> {
                (0..nx.next_multiple_of(4))
                    .map(|x| {
                        if (s0..s1).contains(&x) {
                            v(lo, hi)
                        } else {
                            f32::NAN
                        }
                    })
                    .collect()
            };
            let ua = row(-0.2, 1.3);
            let ex = row(0.0, 1.0);
            let color = [v(0.0, 1.0), v(0.0, 1.0), v(0.0, 1.0)].map(|c| match case % 11 {
                0 => -0.0,
                _ if c.is_nan() => 0.5,
                _ => c,
            });
            let opacity = [1.0, 0.245, 0.7][case % 3];
            let l = RowLayer {
                s0,
                s1,
                ua: &ua,
                ys: None,
                rgb: None,
                color,
                loss: None,
                edge: (case % 2 == 1).then(|| (&ex[..], v(0.0, 1.0))),
            };
            let cells: Vec<[f32; 4]> = (0..nx)
                .map(|_| {
                    let a = v(0.0, 1.0);
                    [v(0.0, a), v(0.0, a), v(0.0, a), a]
                })
                .collect();
            let mut blocks = vec![[[0f32; 4]; 4]; nx.div_ceil(4)];
            merge_layer(&mut blocks, &l);
            let mut want = cells.clone();
            let (b_lo, b_hi) = (s0 / 4, s1.div_ceil(4));
            blocks_over(&mut want[b_lo * 4..s1], &blocks[b_lo..b_hi], 0.0 + opacity);
            let mut got = cells.clone();
            flat_over(&mut got[s0..s1], &l, opacity);
            for (x, (g, w)) in got.iter().zip(&want).enumerate() {
                // The same values; a zero may change sign (see `flat_over`).
                let same = g
                    .iter()
                    .zip(w)
                    .all(|(g, w)| g == w || g.is_nan() && w.is_nan());
                assert!(
                    same,
                    "case {case}, pixel {x} of {nx}, span {s0}..{s1}: {g:?} {w:?}"
                );
            }
            written += got.iter().zip(&cells).filter(|(g, c)| g != c).count();
        }
        assert!(written > 1000, "{written}");
    }

    /// Turbo's fused flat layer (`RowLayer::ys`: four x-upsampled grid rows summed as the merge
    /// reads them) merges bit for bit as the same layer with that sum written out first, which
    /// is `XRows::row`'s sum (`v0 w0 + v1 w1 + v2 w2 + v3 w3`, in order): with and without an
    /// edge profile and truncation loss, over spans of 1 to 64 pixels at every offset in a
    /// block, onto blocks that hold earlier layers.
    #[test]
    fn merge_layer_sums_ys_as_xrows_row() {
        let mut rng = crate::rng::Rng::new(41.0);
        let mut written = 0;
        let mut v = |lo: f32, hi: f32| lo + rng.next() as f32 * (hi - lo);
        for case in 0..400 {
            let nx = [1usize, 2, 3, 4, 5, 7, 8, 13, 31, 64][case % 10];
            let s0 = (v(0.0, 1.0) * nx as f32) as usize % nx;
            let s1 = s0 + 1 + (v(0.0, 1.0) * (nx - s0) as f32) as usize % (nx - s0);
            // Whole rows (blocks of four); the padding is never read into the span.
            let n4 = nx.next_multiple_of(4);
            let mut row = |lo: f32, hi: f32| -> Vec<f32> { (0..n4).map(|_| v(lo, hi)).collect() };
            let r = [row(-0.1, 0.9), row(0.0, 1.0), row(0.0, 1.0), row(-0.1, 0.6)];
            let ex = row(0.0, 1.0);
            let w = [v(-0.1, 0.0), v(0.4, 0.9), v(0.1, 0.6), v(-0.1, 0.0)];
            let ua: Vec<f32> = (0..n4)
                .map(|x| r[0][x] * w[0] + r[1][x] * w[1] + r[2][x] * w[2] + r[3][x] * w[3])
                .collect();
            let color = [v(0.0, 1.0), v(0.0, 1.0), v(0.0, 1.0)];
            let loss = (case % 3 == 0).then(|| [v(0.0, 0.002), v(0.0, 0.002), v(0.0, 0.002), 0.0]);
            let edge = (case % 2 == 1).then(|| (&ex[..], v(0.0, 1.0)));
            let base: Vec<[[f32; 4]; 4]> = (0..nx.div_ceil(4))
                .map(|_| {
                    let a = [v(0.0, 1.0), v(0.0, 1.0), v(0.0, 1.0), v(0.0, 1.0)];
                    [
                        a.map(|a| a * v(0.0, 1.0)),
                        a.map(|a| a * v(0.0, 1.0)),
                        a.map(|a| a * v(0.0, 1.0)),
                        a,
                    ]
                })
                .collect();
            let rows = [&r[0][..], &r[1][..], &r[2][..], &r[3][..]];
            let plain = RowLayer {
                s0,
                s1,
                ua: &ua,
                ys: None,
                rgb: None,
                color,
                loss,
                edge,
            };
            let fused = RowLayer {
                ua: &[],
                ys: Some((rows, w)),
                ..plain
            };
            let mut want = base.clone();
            merge_layer(&mut want, &plain);
            let mut got = base.clone();
            merge_layer(&mut got, &fused);
            let bits = |b: &[[[f32; 4]; 4]]| -> Vec<u32> {
                b.iter().flatten().flatten().map(|v| v.to_bits()).collect()
            };
            assert_eq!(
                bits(&got),
                bits(&want),
                "case {case}, {nx} px, span {s0}..{s1}"
            );
            written += usize::from(bits(&got) != bits(&base));
        }
        assert!(written > 300, "{written}");
    }

    /// The write of a merged pixel onto a float cell (four channels at once) gives the scalar
    /// one's values bit for bit (`merged` and one channel at a time): colour at most alpha, then
    /// `c opacity + px (1 - a opacity)`; a NaN colour channel counts as alpha there (`f32::min`),
    /// so it does here on every target.
    #[test]
    fn cell_over_matches_the_scalar_write() {
        let vals = [0.0f32, 0.1, 0.25, 0.5, 0.9, 1.0, 1.2, f32::NAN];
        let mut n = 0;
        for &a in &[0.05f32, 0.3, 0.5, 1.0] {
            for &c0 in &vals {
                for &c1 in &[0.0f32, 0.2, f32::NAN] {
                    for &op in &[0.245f32, 1.0] {
                        let m = [c0, c1, a * 0.5, a];
                        let px = [0.1f32, 0.3, 0.2, 0.6];
                        let mut got = px;
                        cell_over(&mut got, &m, op);
                        let (c, ma) = merged(m, false).unwrap();
                        let ma = ma * op;
                        let ia = 1.0 - ma;
                        let mut want = px;
                        for k in 0..3 {
                            want[k] = c[k] * op + px[k] * ia;
                        }
                        want[3] = ma + px[3] * ia;
                        assert_eq!(got.map(f32::to_bits), want.map(f32::to_bits), "{m:?} {op}");
                        n += 1;
                    }
                }
            }
        }
        assert_eq!(n, 4 * 8 * 3 * 2);
    }

    /// A box narrower than a cell on one axis: no cell's profile is large enough to divide by,
    /// so there is no per-pixel profile (it would apply the falloff a second time), and the
    /// planes get the grid's own edge handling.
    #[test]
    fn normalise_edges_skips_an_axis_with_no_valid_cell() {
        let b = Bounds {
            x0: 10,
            y0: 0,
            x1: 11,
            y1: 60,
        };
        let g = Grid::covering(b, 7, (0.0, 0.0));
        let inside = Inside::new(&g, b);
        let plane: Vec<f32> = (0..g.len()).map(|k| (k % 5) as f32 * 0.1).collect();
        let mut got = vec![plane.clone()];
        let edge = normalise_edges(
            &mut got,
            &g,
            9.0,
            &inside,
            b,
            (false, false),
            &mut EdgeProfiles::whole(),
        );
        assert!(edge.is_none(), "no per-pixel profile on a sub-cell box");
        let mut want = plane;
        extend_edges(&mut want, &g, &inside, false);
        assert_eq!(got[0], want);
    }

    /// A wide box keeps the per-pixel profile.
    #[test]
    fn normalise_edges_keeps_the_profile_on_a_wide_box() {
        let b = Bounds {
            x0: 0,
            y0: 0,
            x1: 80,
            y1: 60,
        };
        let g = Grid::covering(b, 7, (0.0, 0.0));
        let inside = Inside::new(&g, b);
        let mut planes = vec![vec![0.5f32; g.len()]];
        assert!(
            normalise_edges(
                &mut planes,
                &g,
                9.0,
                &inside,
                b,
                (false, false),
                &mut EdgeProfiles::whole()
            )
            .is_some()
        );
    }

    /// `fine_sample` one channel at a time, as a8bf351's `noise_planes` wrote it.
    fn fine_sample_reference(x: [f32; 4], fractal: bool) -> [f32; 4] {
        let value = |v: f32| {
            let n = if fractal {
                (v * 255.0 + 255.0) / 2.0
            } else {
                v * 255.0
            };
            (n.clamp(0.0, 255.0) + 0.5).floor()
        };
        let round_trip = |l: [f32; 4]| {
            let a = l[3] / 255.0;
            let rt = |c: f32| {
                let m = (c * a + 0.5).trunc();
                if a > 0.0 {
                    (m / a + 0.5).trunc().min(255.0)
                } else {
                    0.0
                }
            };
            [rt(l[0]), rt(l[1]), rt(l[2]), l[3]]
        };
        let unit = |l: [f32; 4]| l.map(|c| c / 255.0);
        unit(round_trip(x.map(value)))
    }

    /// `fine_sample` matches the reference to the bit: every alpha level against colour sums
    /// around every level boundary, random sums, signed zeros, infinities and NaN, both kinds.
    #[test]
    fn fine_sample_matches_the_reference() {
        let mut rng = crate::rng::Rng::new(41.0);
        let specials = [
            0.0,
            -0.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            1e-30,
            -1e-30,
        ];
        let check = |x: [f32; 4]| {
            for fractal in [false, true] {
                let (got, want) = (fine_sample(x, fractal), fine_sample_reference(x, fractal));
                assert_eq!(bits(&got), bits(&want), "{x:?} fractal {fractal}");
            }
        };
        for l in 0..=512 {
            // Sums whose levels land on and next to every level, for both kinds.
            let a = (l as f32 - 0.5) / 255.0;
            let fa = (l as f32 - 255.5) / 255.0;
            for d in [-1i32, 0, 1] {
                let nb = |v: f32| f32::from_bits((v.to_bits() as i32 + d) as u32);
                for &c in &[0.3f32, 0.0, 1.0, 0.77] {
                    check([c, nb(a), 1.0 - c, nb(a)]);
                    check([nb(fa), c - 0.5, -c, nb(fa)]);
                }
            }
        }
        for _ in 0..200_000 {
            let mut x = [0f32; 4];
            for v in x.iter_mut() {
                *v = if rng.next() < 0.05 {
                    specials[(rng.next() * specials.len() as f64) as usize % specials.len()]
                } else {
                    rng.range(-1.2, 1.2) as f32
                };
            }
            check(x);
        }
    }

    /// A seed whose lattice has a gradient that is not finite on some channel.
    fn nonfinite_seed() -> i32 {
        (1..)
            .find(|&s| (0..4).any(|c| !Turbulence::new(s).finite(c)))
            .unwrap()
    }

    /// `noise_planes` against [`noise_planes_reference`], plane by plane, to the bit.
    fn check_noise_planes(
        src: &NoiseSource,
        layers: &[NoiseLayer],
        g: &Grid,
        alpha: &[f32],
        b: Bounds,
        user: ts::Transform,
        what: &str,
    ) {
        let ls: Vec<&NoiseLayer> = layers.iter().collect();
        let gain = layers
            .iter()
            .flat_map(|o| (0..4).flat_map(move |r| o.matrix[r * 5..r * 5 + 3].iter()))
            .fold(0.0f32, |a, v| a.max(v.abs()));
        let q = NOISE_SAMPLES.min(g.s);
        let got = noise_planes(src, &ls, g, q, gain, alpha, b, user.own(), None).unwrap();
        let want = noise_planes_reference(src, &ls, g, q, gain, alpha, b, user).unwrap();
        assert_eq!(got.len(), want.len(), "{what}");
        // A strip's window: the rows and columns it asks for come out as the whole planes',
        // every other cell 0.
        for (wi, win) in test_windows(g).iter().enumerate() {
            let part = noise_planes(src, &ls, g, q, gain, alpha, b, user.own(), Some(win)).unwrap();
            for (k, (pl, wl)) in part.iter().zip(&got).enumerate() {
                for (c, (pp, wp)) in pl.iter().zip(wl).enumerate() {
                    for (i, (&pv, &wv)) in pp.iter().zip(wp).enumerate() {
                        let expect = if win.wants(i / g.gw, i % g.gw) {
                            wv
                        } else {
                            0.0
                        };
                        assert!(
                            pv.to_bits() == expect.to_bits(),
                            "{what} window {wi} layer {k} plane {c} cell {i}: {pv} against {expect}"
                        );
                    }
                }
            }
        }
        for (k, (gl, wl)) in got.iter().zip(&want).enumerate() {
            assert_eq!(gl.len(), wl.len(), "{what} layer {k}");
            for (c, (gp, wp)) in gl.iter().zip(wl).enumerate() {
                if bits(gp) != bits(wp) {
                    let i = (0..gp.len()).find(|&i| gp[i].to_bits() != wp[i].to_bits());
                    let i = i.unwrap();
                    panic!(
                        "{what} layer {k} plane {c} cell {i}: {} against {}",
                        gp[i], wp[i]
                    );
                }
            }
        }
    }

    /// Strip windows on `g` (see [`RowWant`]): every kind of row, column segments at the ends,
    /// near each other, overlapping, empty and the whole row, and a band of whole rows.
    fn test_windows(g: &Grid) -> Vec<GridRows> {
        let (gw, gh) = (g.gw, g.gh);
        let kinds = [RowWant::Skip, RowWant::Cols, RowWant::Full];
        let mut out = Vec::new();
        let cuts = [
            ((0, 3), (gw.saturating_sub(3), gw)),
            ((0, gw / 2), (gw / 2 + 1, gw)),
            ((0, gw / 3), (gw / 4, gw)),
            ((0, 0), (gw, gw)),
            ((0, 1), (gw.saturating_sub(1), gw)),
        ];
        for (ci, &(a, b)) in cuts.iter().enumerate() {
            let rows = (0..gh).map(|j| kinds[(j * 7 + ci) % 3]).collect();
            out.push(GridRows::new(rows, gw, a, b));
        }
        let band = (0..gh)
            .map(|j| {
                if (gh / 3..gh / 2 + 1).contains(&j) {
                    RowWant::Full
                } else {
                    RowWant::Cols
                }
            })
            .collect();
        out.push(GridRows::new(band, gw, (0, 4), (gw.saturating_sub(5), gw)));
        out
    }

    /// `resample` over a strip's window gives the whole resample's cells where the window asks
    /// for them (bit for bit), and 0 elsewhere: grids finer and coarser than the source, offset,
    /// clamped at the edges, box shares under 1 on every side.
    #[test]
    fn resample_over_a_window_matches_resample() {
        let mut rng = crate::rng::Rng::new(23.0);
        let mut checked = 0;
        for case in 0..60 {
            let b = Bounds {
                x0: rng.range(-30.0, 40.0) as i64,
                y0: rng.range(-30.0, 40.0) as i64,
                x1: rng.range(60.0, 400.0) as i64,
                y1: rng.range(60.0, 300.0) as i64,
            };
            let anchor = (rng.range(-3.0, 3.0) as f32, rng.range(-3.0, 3.0) as f32);
            let from = Grid::covering(b, 1 + case % 23, anchor);
            let to = Grid::covering(b, 1 + (case * 7) % 11, anchor);
            let p: Vec<f32> = (0..from.len())
                .map(|_| {
                    if rng.next() < 0.2 {
                        0.0
                    } else {
                        rng.next() as f32
                    }
                })
                .collect();
            let whole = resample(&p, &from, &to, b).unwrap();
            for win in test_windows(&to) {
                let got = resample_window(&p, &from, &to, b, &win).unwrap();
                for (i, (&gv, &wv)) in got.iter().zip(&whole).enumerate() {
                    let expect = if win.wants(i / to.gw, i % to.gw) {
                        wv
                    } else {
                        0.0
                    };
                    assert!(
                        gv.to_bits() == expect.to_bits(),
                        "case {case} cell {i}: {gv} against {expect}"
                    );
                }
                checked += 1;
            }
        }
        assert!(checked >= 300);
    }

    /// The nebula's own noise calls, at 1080p and 1179x2556, on the masks Fast makes for them.
    #[test]
    fn noise_planes_matches_the_reference_on_the_nebula() {
        for (w, h) in [(1920, 1080), (1179, 2556)] {
            let scene = crate::cmd::decode(&crate::scenes::nebula_violet(w, h).cmds).unwrap();
            let user = ts::Transform::from_translate(-scene.view_x, -scene.view_y);
            for op in scene.ops {
                let Op::NoiseLayers { opts, shape } = op else {
                    continue;
                };
                let b = crate::render::region_bounds(opts.region, user.own()).unwrap();
                let (blobs, _) = direct_shape(&shape, user.own()).unwrap();
                for (si, src) in opts.sources.iter().enumerate() {
                    let mut steps: Vec<usize> = opts
                        .layers
                        .iter()
                        .filter(|l| l.source as usize == si)
                        .map(|l| layer_step(l.blur))
                        .filter(|&s| s > 1)
                        .collect();
                    steps.sort_unstable();
                    steps.dedup();
                    for s in steps {
                        let g = Grid::covering(b, s, (0.0, 0.0));
                        let alpha = blob_alpha(&blobs, &g, 1, Some(b)).unwrap();
                        let layers: Vec<NoiseLayer> = opts
                            .layers
                            .iter()
                            .filter(|l| l.source as usize == si && layer_step(l.blur) == s)
                            .cloned()
                            .collect();
                        let what = format!("{w}x{h} source {si} step {s}");
                        check_noise_planes(src, &layers, &g, &alpha, b, user, &what);
                    }
                }
            }
        }
    }

    /// Random sources (both kinds, 0 to 4 octaves, lattices from finer than a cell to wider than
    /// the box, stitched or not, a seed with a gradient that is not finite), layers (one-channel
    /// tints, flat matrices with signed zeros, general matrices, all zeros), steps, transforms
    /// and masks (empty rows, tiny alphas).
    #[test]
    fn noise_planes_matches_the_reference_on_random_inputs() {
        let mut rng = crate::rng::Rng::new(23.0);
        let bad = nonfinite_seed();
        let mut r = |lo: f64, hi: f64| rng.range(lo, hi);
        for case in 0..240 {
            let x0 = r(-40.0, 40.0) as i64;
            let y0 = r(-40.0, 40.0) as i64;
            let b = Bounds {
                x0,
                y0,
                x1: x0 + r(8.0, 260.0) as i64,
                y1: y0 + r(8.0, 200.0) as i64,
            };
            let sc = [1.0f32, 0.5, 2.3, 1.7][case % 4];
            let user = ts::Transform::from_row(
                sc,
                0.0,
                0.0,
                sc * [1.0, 0.8][case / 4 % 2],
                r(-30.0, 30.0) as f32,
                r(-30.0, 30.0) as f32,
            );
            let kind = if r(0.0, 1.0) < 0.5 {
                NoiseKind::FractalNoise
            } else {
                NoiseKind::Turbulence
            };
            let freq = [0.003f32, 0.012, 0.04, 0.2, 0.9][(r(0.0, 5.0) as usize).min(4)];
            let src = NoiseSource {
                kind,
                base_frequency: [freq, freq * [1.0, 1.3][case % 2] as f32],
                octaves: (r(0.0, 5.0) as u32).min(4),
                seed: if case % 7 == 3 {
                    bad
                } else {
                    r(-1000.0, 100000.0) as i32
                },
                stitch: case % 9 == 4,
            };
            let s = [2usize, 3, 4, 6, 10][case % 5];
            let anchor = if case % 3 == 0 {
                (0.3, 0.7)
            } else {
                (0.0, 0.0)
            };
            let g = Grid::covering(b, s, anchor);
            let mut alpha = vec![0f32; g.len()];
            for j in 0..g.gh {
                if r(0.0, 1.0) < 0.15 {
                    continue;
                }
                for i in 0..g.gw {
                    let u = r(0.0, 1.0);
                    alpha[j * g.gw + i] = if u < 0.3 {
                        0.0
                    } else if u < 0.6 {
                        r(0.0, 0.05) as f32
                    } else {
                        r(0.0, 1.0) as f32
                    };
                }
            }
            let n = 1 + (r(0.0, 4.0) as usize).min(3);
            let mut layers = Vec::new();
            for _ in 0..n {
                let mut m = [0f32; 20];
                let kind = (r(0.0, 5.0) as usize).min(4);
                let z = |r: &mut dyn FnMut(f64, f64) -> f64| {
                    let u = r(0.0, 1.0);
                    if u < 0.4 {
                        0.0
                    } else if u < 0.55 {
                        -0.0
                    } else {
                        r(-6.0, 6.0) as f32
                    }
                };
                match kind {
                    // A one-channel tint, as the nebula's (or with -0 for every 0).
                    0 | 1 => {
                        if kind == 1 {
                            m = [-0.0; 20];
                        }
                        m[4] = r(0.0, 1.0) as f32;
                        m[9] = r(0.0, 1.0) as f32;
                        m[14] = r(0.0, 1.0) as f32;
                        m[15 + (r(0.0, 4.0) as usize).min(3)] = r(-6.0, 6.0) as f32;
                        m[19] = if kind == 1 {
                            -0.0
                        } else {
                            -r(-1.0, 3.0) as f32
                        };
                    }
                    // Flat, every alpha coefficient possibly a signed zero.
                    2 => {
                        for k in [4, 9, 14] {
                            m[k] = r(-0.5, 1.5) as f32;
                        }
                        for v in &mut m[15..20] {
                            *v = z(&mut r);
                        }
                    }
                    // A general matrix.
                    3 => {
                        for v in m.iter_mut() {
                            *v = z(&mut r);
                        }
                    }
                    // Nothing at all, or only signed zeros.
                    _ => {
                        for v in m.iter_mut() {
                            *v = if r(0.0, 1.0) < 0.5 { 0.0 } else { -0.0 };
                        }
                    }
                }
                layers.push(NoiseLayer {
                    source: 0,
                    matrix: m,
                    opacity: r(0.0, 1.0) as f32,
                    blur: 0.0,
                });
            }
            check_noise_planes(&src, &layers, &g, &alpha, b, user, &format!("case {case}"));
        }
    }

    /// `noise_planes` as of a8bf351: the reference the one in use must match to the bit.
    #[allow(clippy::too_many_arguments)]
    fn noise_planes_reference(
        src: &NoiseSource,
        layers: &[&NoiseLayer],
        g: &Grid,
        q: usize,
        gain: f32,
        alpha: &[f32],
        b: Bounds,
        user: ts::Transform,
    ) -> Result<Vec<Vec<Vec<f32>>>, Error> {
        let (sx, sy) = user.get_scale();
        let (sx, sy) = (f64::from(sx), f64::from(sy));
        let sf = g.s as f64;
        // Device positions of `n` cells' samples, `q` per cell spread evenly over it (the cell
        // centre when q = 1, the pixel centres when q = s), and the same in user space.
        let devs = |o: f64, n: usize, q: usize| -> Vec<f64> {
            (0..n * q)
                .map(|k| o + ((k / q) as f64 + ((k % q) as f64 + 0.5) / q as f64) * sf - 0.5)
                .collect()
        };
        let user_of = |d: &[f64], t: f32, sc: f64| -> Vec<f64> {
            d.iter().map(|&d| (d - f64::from(t)) / sc).collect()
        };
        let (cx, cy) = (devs(g.x0, g.gw, 1), devs(g.y0, g.gh, 1));
        let (qx, qy) = (devs(g.x0, g.gw, q), devs(g.y0, g.gh, q));
        let (ucx, ucy) = (user_of(&cx, user.tx, sx), user_of(&cy, user.ty, sy));
        let (uqx, uqy) = (user_of(&qx, user.tx, sx), user_of(&qy, user.ty, sy));
        let fractal = src.kind == NoiseKind::FractalNoise;
        // 8-bit levels (whole numbers held in f32), as resvg stores the turbulence.
        let value = |v: f32| {
            let n = if fractal {
                (v * 255.0 + 255.0) / 2.0
            } else {
                v * 255.0
            };
            (n.clamp(0.0, 255.0) + 0.5).floor()
        };
        // resvg's turbulence image is premultiplied 8-bit, and the colour matrix demultiplies it
        // again: where the noise's alpha is small that round trip moves the colour a long way (at
        // alpha 2/255 a colour can only come back as 0, 128 or 255), and the matrix, often a
        // threshold, turns that into specks a pixel wide. Skipping it left a 23-level hole in the
        // benchmark's noise texture at 4K. `round_trip` applies it: the same f32 steps as
        // `layer::multiply` and `layer::demultiply` (truncating casts), on levels. Cells where it
        // can move a colour by more than SPECK_LEVELS through the matrices are sampled at `q` x `q`
        // points with it; elsewhere the centre sample goes without (it moves less, and the moves
        // average out over a cell).
        let round_trip = |l: [f32; 4]| {
            let a = l[3] / 255.0;
            let rt = |c: f32| {
                let m = (c * a + 0.5).trunc();
                if a > 0.0 {
                    (m / a + 0.5).trunc().min(255.0)
                } else {
                    0.0
                }
            };
            [rt(l[0]), rt(l[1]), rt(l[2]), l[3]]
        };
        let unit = |l: [f32; 4]| l.map(|c| c / 255.0);
        let t = Turbulence::new(src.seed);
        let te = ExactTurbulence::new(src.seed);
        let (fx, fy) = (
            f64::from(src.base_frequency[0]),
            f64::from(src.base_frequency[1]),
        );
        let pe = ExactParams::new(
            (fx, fy),
            src.octaves,
            fractal,
            src.stitch,
            f64::from(b.width()),
            f64::from(b.height()),
        );
        let tables = |xs: &[f64], ys: &[f64]| {
            if src.stitch {
                (Vec::new(), Vec::new())
            } else {
                (
                    t.axis(xs, fx, src.octaves, true),
                    t.axis(ys, fy, src.octaves, false),
                )
            }
        };
        let (cxa, cya) = tables(&ucx, &ucy);
        // The turbulence sums at sample i, j of the positions (dx, dy) / (ux, uy) / tables
        // (xa, ya). Called through `dyn`, so its kernels are compiled once for both callers below.
        type Pos<'a> = (&'a [f64], &'a [f64], &'a [f64], &'a [f64]);
        type Sums<'a> =
            dyn Fn(&[crate::turb::Axis], &[crate::turb::Axis], Pos, usize, usize) -> [f32; 4] + 'a;
        let sums: &Sums = &|xa, ya, pos, i, j| {
            let (dx, dy, ux, uy) = pos;
            if src.stitch {
                // resvg's stitch wrap depends on the pixel's place in the region.
                let s = te.sums(ux[i], uy[j], dx[i] - b.x0 as f64, dy[j] - b.y0 as f64, &pe);
                s.map(|v| v as f32)
            } else if fractal {
                t.sum_at::<true>(xa, ya, i, j)
            } else {
                t.sum_at::<false>(xa, ya, i, j)
            }
        };
        let qq = q * q;
        // Where the noise's alpha is low enough for the round trip, through the matrices' gain, to
        // move a colour by more than SPECK_LEVELS, a cell takes `q` x `q` samples as well (the matrix
        // is applied to each and averaged).
        let a_min = gain * 128.0 / SPECK_LEVELS;
        let mut fine_cells = Vec::new();
        // The channels to sample: those a matrix reads, alpha when it picks the cells sampled `q` x
        // `q` times, and any whose gradients are not finite (a NaN times a 0 coefficient is NaN).
        // Every other channel reads as 0 at every cell: the matrices multiply it by 0 and so do
        // they the samples it stands for (0 or more), to the same signed zero.
        let mut chans = Vec::with_capacity(4);
        for c in 0..4 {
            let read = layers
                .iter()
                .any(|l| (0..4).any(|r| l.matrix[r * 5 + c] != 0.0));
            if read || (c == 3 && q > 1) || !t.finite(c) {
                chans.push(c);
            }
        }
        let flat: Vec<bool> = layers.iter().map(|l| flat_matrix(&l.matrix)).collect();
        let mut planes = Vec::with_capacity(layers.len());
        for &f in &flat {
            let n = if f { 1 } else { 4 };
            let mut p = Vec::with_capacity(n);
            for _ in 0..n {
                p.push(zeros::<f32>(g.len())?);
            }
            planes.push(p);
        }
        // One row: the turbulence sums, then in place its levels / 255, per channel; the alpha
        // levels; the shape's alpha; a flat layer's row. Padded to whole groups of four cells.
        let gw4 = g.gw.next_multiple_of(4);
        let mut v: [Vec<f32>; 4] = std::array::from_fn(|_| vec![0.0; gw4]);
        let (mut lev3, mut lev) = (vec![0f32; gw4], vec![0f32; gw4]);
        let frac = M4::splat(if fractal { !0 } else { 0 });
        let mut sa_row = vec![0f32; gw4];
        let mut out_row = vec![0f32; gw4];
        let poly = !src.stitch && poly_rows(src, g.s, user.own());
        let mut cache = crate::turb::RowCache::default();
        let (v255, v0, v1, half) = (
            V4::splat(255.0),
            V4::splat(0.0),
            V4::splat(1.0),
            V4::splat(0.5),
        );
        for j in 0..g.gh {
            let row = &alpha[j * g.gw..(j + 1) * g.gw];
            let (Some(i0), Some(i1)) = (
                row.iter().position(|&a| a > 0.0),
                row.iter().rposition(|&a| a > 0.0),
            ) else {
                continue;
            };
            if poly {
                let range = i0..i1 + 1;
                t.row_lanes(&cxa, &cya, j, range, &chans, &mut v, &mut cache, fractal);
            } else {
                for i in i0..=i1 {
                    if row[i] <= 0.0 {
                        continue;
                    }
                    let sum = sums(&cxa, &cya, (&cx, &cy, &ucx, &ucy), i, j);
                    for &c in &chans {
                        v[c][i] = sum[c];
                    }
                }
            }
            // `value` then `unit`, four cells at a time: `(x 255 + 255) / 2` as `(x 255 + 255) 0.5`
            // (both the nearest float to the same number).
            let (g0, g1) = (i0 / 4, (i1 + 1).div_ceil(4));
            for &c in &chans {
                let vc = &mut v[c].as_chunks_mut::<4>().0[g0..g1];
                // Alpha's levels are kept, for the cells sampled `q` x `q` times.
                let lv = if c == 3 { &mut lev3 } else { &mut lev };
                let lv = &mut lv.as_chunks_mut::<4>().0[g0..g1];
                for (x, lv) in vc.iter_mut().zip(lv) {
                    let s = V4::load(x).mul(v255);
                    let n = s.add(v255).mul(half).select(frac, s);
                    let l = n.clamp(v0, v255).add(half).floor();
                    l.store(lv);
                    l.div(v255).store(x);
                }
            }
            if q > 1 {
                for i in i0..=i1 {
                    if row[i] > 0.0 && lev3[i] < a_min {
                        fine_cells.push(j * g.gw + i);
                    }
                }
            }
            sa_row[..g.gw].copy_from_slice(row);
            let base = j * g.gw;
            for ((l, &f), p) in layers.iter().zip(&flat).zip(planes.iter_mut()) {
                let (m, k1) = (&l.matrix, l.opacity);
                if f {
                    // `trunc8(k1 row(v, 15) sa)` where the shape shows, as below.
                    let mv: [V4; 5] = std::array::from_fn(|k| V4::splat(m[15 + k]));
                    let k1v = V4::splat(k1);
                    let trunc8 = |x: V4| x.clamp(v0, v1).mul(v255).floor().div(v255);
                    let sa = sa_row.as_chunks::<4>().0;
                    let vs: [&[[f32; 4]]; 4] = std::array::from_fn(|c| v[c].as_chunks::<4>().0);
                    let out = out_row.as_chunks_mut::<4>().0;
                    for k in g0..g1 {
                        let r = V4::load(&vs[0][k])
                            .mul(mv[0])
                            .add(V4::load(&vs[1][k]).mul(mv[1]))
                            .add(V4::load(&vs[2][k]).mul(mv[2]))
                            .add(V4::load(&vs[3][k]).mul(mv[3]))
                            .add(mv[4]);
                        let sa = V4::load(&sa[k]);
                        trunc8(k1v.mul(trunc8(r)).mul(sa))
                            .keep(sa.gt0())
                            .store(&mut out[k]);
                    }
                    p[0][base + i0..=base + i1].copy_from_slice(&out_row[i0..=i1]);
                } else {
                    for i in i0..=i1 {
                        let sa = sa_row[i];
                        if sa > 0.0 {
                            let o = cell_matrix(m, k1, &[v[0][i], v[1][i], v[2][i], v[3][i]], sa);
                            for (pc, o) in p.iter_mut().zip(o) {
                                pc[base + i] = o;
                            }
                        }
                    }
                }
            }
        }
        if fine_cells.is_empty() {
            return Ok(planes);
        }
        let mut fine = Vec::new();
        fine.try_reserve_exact(fine_cells.len() * qq)
            .map_err(|_| Error::Size)?;
        let (qxa, qya) = tables(&uqx, &uqy);
        for &k in &fine_cells {
            let (i, j) = (k % g.gw, k / g.gw);
            for c in 0..q {
                for a in 0..q {
                    let l =
                        sums(&qxa, &qya, (&qx, &qy, &uqx, &uqy), i * q + a, j * q + c).map(value);
                    fine.push(unit(round_trip(l)));
                }
            }
        }
        // Cells sampled several times: the mean of the samples' results.
        for ((l, &f), p) in layers.iter().zip(&flat).zip(planes.iter_mut()) {
            let (m, k1) = (&l.matrix, l.opacity);
            for (&k, vs) in fine_cells.iter().zip(fine.chunks_exact(qq)) {
                let sa = alpha[k];
                if f {
                    let ca = |v: &[f32; 4]| {
                        trunc8(v[0] * m[15] + v[1] * m[16] + v[2] * m[17] + v[3] * m[18] + m[19])
                    };
                    let sum: f32 = vs.iter().map(|v| trunc8(k1 * ca(v) * sa)).sum();
                    p[0][k] = sum / vs.len() as f32;
                    continue;
                }
                let mut sum = [0f32; 4];
                for v in vs {
                    for (s, o) in sum.iter_mut().zip(cell_matrix(m, k1, v, sa)) {
                        *s += o;
                    }
                }
                let inv = 1.0 / vs.len() as f32;
                for (pc, v) in p.iter_mut().zip(sum) {
                    pc[k] = v * inv;
                }
            }
        }
        Ok(planes)
    }
}
