//! Turbo's own fills (round 19, track T1). `crate::draw` routes here only in `Quality::Turbo`;
//! Fast and Exact keep `crate::raster`'s copy of tiny-skia, byte for byte.
//!
//! - **Radial shading from a table.** A simple radial gradient ([`raster::Radial`]) is shaded
//!   from a table of its premultiplied colours at evenly spaced `t` ([`Table`]), each made as the
//!   lowp pipeline makes it at that `t`: per pixel, `t` (the transform and a square root, four
//!   pixels at once) picks the nearest entry. The table has 256 to 4,096 entries, enough that the
//!   colour moves by at most a level from one entry to the next, so by at most half a level to the
//!   nearest, and a pixel is within two levels of tiny-skia's (a level on the colour or alpha,
//!   which premultiplying can make two); a gradient too steep for 4,096 entries, or with a hard
//!   stop (the colour jumping between intervals), takes the exact path. Source-over onto the pixmap is the
//!   lowp arithmetic (`s + div255(d (255 - sa))`), two channels at a time in a `u32`. The covering
//!   rect ([`fill_cover`], the nebula's sky on the coarse grid) is drawn this way.
//! - **Large ellipses with a radial paint** ([`ellipse`], the nebula's core) take
//!   their coverage from the true ellipse, with tiny-skia's sampling model: 4 sub-scanlines per
//!   pixel row, each sampled at its centre, the span's ends rounded to quarter pixels, partial
//!   pixels in sixteenths of 256 and full pixels 64 per sub-scanline (63 on the last), blended
//!   with the lowp arithmetic (`crate::raster::blend`). Only the outline differs: tiny-skia
//!   flattens usvg's cubics into a few lines, so on edge pixels the two can be a few quarter
//!   pixels apart (up to 62 of 255 coverage on a small circle). So an ellipse is taken only when
//!   its paint is faint along its outline (each colour channel at most [`RIM_MAX`] there), which
//!   bounds that to a few levels: a core fading to transparent at its rim. Only a large one is
//!   taken (its box at least four times its table): a small one (a glow) measured no faster here
//!   than on the exact path, so it stays exact.
//! - **Small solid ellipses** ([`dot`], the stars) keep their exact bytes: their colour is not
//!   faint at the rim, so a quarter pixel there could move it by more than the Turbo margin
//!   allows. They keep tiny-skia's own edges (`crate::raster::outline_lines`) and skip only its
//!   general edge walk: each sub-scanline of a convex outline is crossed by two lines, so its
//!   span is read off directly. Anything else is declined to the exact path.

use crate::geom;
use crate::raster::{self, Radial};
use crate::simd::F4;

thread_local! {
    /// Set while a `Quality::Turbo` frame is drawn on this thread ([`Scope`]).
    static TURBO: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the frame being drawn on this thread is Turbo: `crate::draw` then routes here.
#[inline(always)]
pub(crate) fn on() -> bool {
    TURBO.get()
}

/// Marks this thread's frame as Turbo (or not) until dropped, then restores what it was.
/// `crate::render`'s entry points open one per frame.
#[must_use]
pub(crate) struct Scope(bool);

impl Scope {
    pub(crate) fn new(turbo: bool) -> Scope {
        Scope(TURBO.replace(turbo))
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        TURBO.set(self.0);
    }
}

/// The most entries a [`Table`] has.
const MAX_ENTRIES: usize = 4096;
/// The fewest entries a [`Table`] has.
const MIN_ENTRIES: usize = 256;

/// The largest premultiplied channel (0..255) an [`ellipse`]'s paint may have near its outline:
/// edge pixels then move by at most `RIM_MAX * 62 / 255`, 4 levels.
const RIM_MAX: u16 = 16;

/// A radial gradient's premultiplied colours (RGBA8, little-endian in a `u32`) at `t = i / (n -
/// 1)` for `i` in `0..n`, `t` from 0 to 1. Past 1 the gradient pads (every simple radial does:
/// `pad_x1` for evenly spaced stops, a last constant interval otherwise), so `t` is clamped.
struct Table {
    lut: Vec<u32>,
    /// `n - 1`, as an f32.
    scale: f32,
}

impl Table {
    /// The table of `g` with `n` entries (at least 2).
    fn new(g: &Radial, n: usize) -> Table {
        let scale = (n - 1) as f32;
        let lut = (0..n)
            .map(|i| {
                let c = shade(g, i as f32 / scale);
                u32::from_le_bytes(c.map(|v| v as u8))
            })
            .collect();
        Table { lut, scale }
    }

    /// The entry for each of four radii `t` (not negative).
    #[inline(always)]
    fn four(&self, t: F4) -> [u32; 4] {
        let i = t
            .min_num(F4::splat(1.0))
            .mul(F4::splat(self.scale))
            .add(F4::splat(0.5))
            .to_array();
        // `t` is at most 1 (a NaN takes 1), so each index is at most `n - 1`. Through `i32`: a
        // signed conversion is the cheaper one in WASM on x86.
        i.map(|v| self.lut[(v as i32 as usize).min(self.lut.len() - 1)])
    }

    /// The entry for `t` (not negative).
    #[inline(always)]
    fn one(&self, t: f32) -> u32 {
        let i = (t.min(1.0) * self.scale + 0.5) as i32 as usize;
        self.lut[i.min(self.lut.len() - 1)]
    }
}

/// The premultiplied colour (0..255) of `g` at radius `t`, as `Radial::color` makes it once it
/// has `t` (clamped to 0..1, which every simple radial pads to).
fn shade(g: &Radial, t: f32) -> [u16; 4] {
    let t = t.clamp(0.0, 1.0);
    let mut idx = 0;
    for &tt in &g.t[1..g.len] {
        idx += usize::from(t >= tt);
    }
    let v = F4::splat(t)
        .mul(F4::load(&g.f[idx]))
        .add(F4::load(&g.b[idx]))
        .max(F4::splat(0.0))
        .min(F4::splat(1.0))
        .mul(F4::splat(255.0))
        .add(F4::splat(0.5))
        .to_array();
    let mut c = v.map(|v| v as u16);
    let a = c[3];
    if g.premul {
        for v in &mut c[..3] {
            *v = raster::div255(v.wrapping_mul(a));
        }
    }
    c
}

/// The table size for `g`: enough entries that the colour moves by at most a level from one to
/// the next, so at most half a level to the nearest (each interval's change per unit `t`, the
/// largest colour channel's plus alpha's for the premultiplied value, times 255), a power of two
/// from [`MIN_ENTRIES`] to [`MAX_ENTRIES`]. `None` (the exact path) when that needs more (stops
/// very close together) or the colour jumps where one interval meets the next (a hard stop: the
/// nearest entry could be on the wrong side of it).
fn entries(g: &Radial) -> Option<usize> {
    let steep = g.f[..g.len]
        .iter()
        .map(|f| f[..3].iter().fold(0f32, |m, v| m.max(v.abs())) + f[3].abs())
        .fold(0f32, f32::max);
    let want = 255.0 * steep + 1.0;
    let jump = (1..g.len).any(|k| {
        let t = g.t[k];
        (0..4).any(|c| {
            let at = |i: usize| (t * g.f[i][c] + g.b[i][c]).clamp(0.0, 1.0);
            (at(k) - at(k - 1)).abs() * 255.0 > 0.5
        })
    });
    (want <= MAX_ENTRIES as f32 && !jump).then(|| {
        (want.ceil() as usize)
            .next_power_of_two()
            .clamp(MIN_ENTRIES, MAX_ENTRIES)
    })
}

/// Source-over of the premultiplied `s` onto `d` (RGBA8 in little-endian `u32`s) at full
/// coverage, as `crate::raster::blend` computes it: `s + div255(d (255 - sa))` per channel, the
/// sum taken to 8 bits. Two channels per 16-bit lane: `d (255 - sa) + 255` is at most 65,280.
#[inline(always)]
fn over(s: u32, d: u32) -> u32 {
    let a = 255 - (s >> 24);
    let rb = (((d & 0x00ff_00ff) * a + 0x00ff_00ff) >> 8) & 0x00ff_00ff;
    let ga = ((((d >> 8) & 0x00ff_00ff) * a + 0x00ff_00ff) >> 8) & 0x00ff_00ff;
    let lo = ((s & 0x00ff_00ff) + rb) & 0x00ff_00ff;
    let hi = (((s >> 8) & 0x00ff_00ff) + ga) & 0x00ff_00ff;
    lo | hi << 8
}

/// Shade `px`, device pixels from `x0` on the row whose centre is `y`, with `g`'s table at full
/// coverage: stored as they are (`store`, every pixel under an opaque colour already folded into
/// the table) or source-over.
#[inline(never)]
fn shade_span(px: &mut [[u8; 4]], x0: usize, y: f32, g: &Radial, table: &Table, store: bool) {
    let m = &g.ts;
    let (row_x, row_y) = (F4::splat(y * m.kx + m.tx), F4::splat(y * m.sy + m.ty));
    let (sx, ky) = (F4::splat(m.sx), F4::splat(m.ky));
    let x = x0 as f32;
    let mut xs = F4::load(&[x + 0.5, x + 1.5, x + 2.5, x + 3.5]);
    let four = F4::splat(4.0);
    let (quads, rest) = px.as_chunks_mut::<4>();
    let n_quads = quads.len();
    for q in quads {
        let nx = xs.mul(sx).add(row_x);
        let ny = xs.mul(ky).add(row_y);
        let c = table.four(nx.mul(nx).add(ny.mul(ny)).sqrt());
        for (p, c) in q.iter_mut().zip(c) {
            let d = u32::from_le_bytes(*p);
            *p = if store { c } else { over(c, d) }.to_le_bytes();
        }
        xs = xs.add(four);
    }
    let done = x0 + n_quads * 4;
    for (k, p) in rest.iter_mut().enumerate() {
        let x = (done + k) as f32 + 0.5;
        let (nx, ny) = (x * m.sx + (y * m.kx + m.tx), x * m.ky + (y * m.sy + m.ty));
        let c = table.one((nx * nx + ny * ny).sqrt());
        *p = if store {
            c
        } else {
            over(c, u32::from_le_bytes(*p))
        }
        .to_le_bytes();
    }
}

/// Turbo's [`raster::fill_cover`]: every pixel of `pm` source-over with `g` at full coverage,
/// shaded from its table. `under`: every pixel holds this opaque colour (premultiplied), so the
/// table holds each colour over it and the pixels are stored without being read.
pub(crate) fn fill_cover(pm: &mut geom::PixmapMut, g: &Radial, under: Option<[u8; 4]>) -> bool {
    let Some(n) = entries(g) else {
        return false;
    };
    let mut table = Table::new(g, n);
    if let Some(u) = under {
        let u = u32::from_le_bytes(u);
        for c in &mut table.lut {
            *c = over(*c, u);
        }
    }
    let w = pm.width() as usize;
    for (y, row) in pm.data_mut().chunks_exact_mut(w * 4).enumerate() {
        let px = row.as_chunks_mut::<4>().0;
        shade_span(px, 0, y as f32 + 0.5, g, &table, under.is_some());
    }
    true
}

/// Fill the ellipse at (`cx`, `cy`) with radii `rx`, `ry` (user space, both positive) mapped by
/// `ts` with the radial `g`, anti-aliased, source-over onto `pm`, when it is drawn here: `ts` a
/// scale and translate, the pixel box inside `pm`, and `g` faint along the outline (see the
/// module notes). `false` (nothing drawn) otherwise; the caller then takes the exact path.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ellipse(
    pm: &mut geom::PixmapMut,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    ts: geom::Transform,
    g: &Radial,
) -> bool {
    if ts.kx != 0.0 || ts.ky != 0.0 {
        return false;
    }
    let (ex, ey) = (cx * ts.sx + ts.tx, cy * ts.sy + ts.ty);
    let (ax, ay) = ((rx * ts.sx).abs(), (ry * ts.sy).abs());
    if !(ex.is_finite() && ey.is_finite() && ax.is_finite() && ay.is_finite()) {
        return false;
    }
    // Under a pixel either way: the exact path, whose rounding decides what little shows.
    if !(ax >= 0.5 && ay >= 0.5) {
        return false;
    }
    let (l, t) = ((ex - ax).floor(), (ey - ay).floor());
    let (r, b) = ((ex + ax).ceil(), (ey + ay).ceil());
    let (w, h) = (pm.width(), pm.height());
    if !(l >= 0.0 && t >= 0.0 && r <= w as f32 && b <= h as f32) {
        return false;
    }
    if !faint_rim(g, ex, ey, ax, ay) {
        return false;
    }
    let (l, t, r, b) = (l as usize, t as usize, r as usize, b as usize);
    let bw = r - l;
    // Only where a table pays for itself (the core): a small one (a glow) is no faster here
    // than on the exact path (measured), so it stays exact.
    let Some(table) = entries(g)
        .filter(|&n| bw * (b - t) >= 4 * n)
        .map(|n| Table::new(g, n))
    else {
        return false;
    };
    let shape = Shape {
        ex: ex - l as f32,
        ey,
        ax,
        inv_ay: 1.0 / ay,
    };
    let stride = w as usize;
    let px = pm.data_mut().as_chunks_mut::<4>().0;
    let mut small = [0u8; SMALL_RUNS];
    let mut large;
    let runs = if bw + 2 <= SMALL_RUNS {
        &mut small[..]
    } else {
        large = vec![0u8; bw + 2];
        &mut large[..]
    };
    let m = &g.ts;
    for py in t..b {
        let spans = shape.spans(py as u32);
        let full = full_range(&spans);
        let row_px = &mut px[py * stride + l..][..bw];
        let y = py as f32 + 0.5;
        let (lo, hi) = accumulate(runs, &spans, full);
        let hi = hi.min(bw);
        for (k, (p, a)) in row_px[lo..hi].iter_mut().zip(&mut runs[lo..hi]).enumerate() {
            if *a != 0 {
                let x = (l + lo + k) as f32 + 0.5;
                let (nx, ny) = (x * m.sx + (y * m.kx + m.tx), x * m.ky + (y * m.sy + m.ty));
                let s = table
                    .one((nx * nx + ny * ny).sqrt())
                    .to_le_bytes()
                    .map(u16::from);
                raster::blend(p, s, false, *a);
                *a = 0;
            }
        }
        runs[bw] = 0;
        runs[bw + 1] = 0;
        let (fl, fr) = full;
        if fl >= fr {
            continue;
        }
        shade_span(&mut row_px[fl..fr], l + fl, y, g, &table, false);
    }
    true
}

/// Rows up to this long (with the stop and a spare) keep their coverage on the stack.
const SMALL_RUNS: usize = 130;

/// Whether `g` is faint (each premultiplied channel at most [`RIM_MAX`]) wherever an edge pixel
/// of the ellipse at (`ex`, `ey`) with radii `ax`, `ay` (device pixels) can be. `t` is sampled at
/// 64 points on the outline; an edge pixel's centre is within `D` pixels of one of them (half the
/// arc between two, plus 1.5 for the pixel and tiny-skia's flattening), and `t` changes by at
/// most `L` per pixel (`L` the transform's Frobenius norm), so `t` there is at least the least
/// sample less `L D`. From that to 1 (the pad), each interval of the gradient is bounded by its
/// ends (the straight colour is linear in `t` there, so each channel's largest value is at an
/// end, and the premultiplied value is at most the largest colour times the largest alpha).
fn faint_rim(g: &Radial, ex: f32, ey: f32, ax: f32, ay: f32) -> bool {
    let m = &g.ts;
    let mut t_min = f32::INFINITY;
    // The unit vector turned by a 64th of a turn each step (no libm call in the WASM).
    let (step_c, step_s) = (0.995_184_7_f32, 0.098_017_14_f32);
    let (mut c, mut s) = (1.0f32, 0.0f32);
    for _ in 0..64 {
        (c, s) = (c * step_c - s * step_s, s * step_c + c * step_s);
        let (x, y) = (ex + c * ax, ey + s * ay);
        let (nx, ny) = (x * m.sx + (y * m.kx + m.tx), x * m.ky + (y * m.sy + m.ty));
        t_min = t_min.min((nx * nx + ny * ny).sqrt());
    }
    let lip = (m.sx * m.sx + m.kx * m.kx + m.ky * m.ky + m.sy * m.sy).sqrt();
    // A 64th of a turn of the larger radius is at most 0.099 of it; half that, with margin.
    let t_min = t_min - lip * (0.05 * ax.max(ay) + 1.5);
    if !t_min.is_finite() {
        return false;
    }
    let t_min = t_min.min(1.0);
    let limit = f32::from(RIM_MAX) / 255.0;
    (0..g.len).all(|k| {
        let start = g.t[k];
        let end = if k + 1 < g.len { g.t[k + 1] } else { 1.0 };
        if end < t_min {
            return true;
        }
        let at = |t: f32| -> [f32; 4] {
            std::array::from_fn(|c| (t * g.f[k][c] + g.b[k][c]).clamp(0.0, 1.0))
        };
        let (p, q) = (at(start.max(t_min)), at(end));
        let colour = p[..3].iter().chain(&q[..3]).fold(0f32, |a, &v| a.max(v));
        let alpha = if g.premul { p[3].max(q[3]) } else { 1.0 };
        colour * alpha <= limit
    })
}

/// The largest box side (pixels) [`dot`] takes: the nebula's star dots and dust (at most 22
/// pixels across at 4K), with room.
const DOT_SIDE: usize = 24;

/// Fill the ellipse outline `o` (`crate::raster::Outline`, inside the pixmap) with the solid
/// `color`, with exactly the bytes `crate::raster::fill` writes, when it is a convex outline in a
/// box at most [`DOT_SIDE`] a side: every sub-scanline crossed by exactly two of tiny-skia's line
/// pieces, of opposite winding, or by none. Then tiny-skia's walk makes one span per sub-scanline,
/// from the left piece's rounded x to the right one's, and that is all this computes: no edge
/// list, sorting or links. `false` (nothing drawn) otherwise.
pub(crate) fn dot(pm: &mut geom::PixmapMut, o: &raster::Outline, color: geom::Color) -> bool {
    let (l, t, bw, bh) = o.ir;
    let (bw, bh) = (bw as usize, bh as usize);
    if bw > DOT_SIDE || bh > DOT_SIDE {
        return false;
    }
    let rows = bh * 4;
    let top = (t as i32) << 2;
    // Each sub-scanline's two x (16.16 quarter pixels), the sum of their windings and how many.
    let mut xs = [[0i32; 2]; DOT_SIDE * 4];
    let mut wind = [0i8; DOT_SIDE * 4];
    let mut count = [0u8; DOT_SIDE * 4];
    let mut ok = true;
    raster::outline_lines(o, |x, dx, first_y, last_y, winding| {
        for j in first_y..=last_y {
            let k = j.wrapping_sub(top) as usize;
            if k >= rows || count[k] >= 2 {
                ok = false;
                return;
            }
            xs[k][usize::from(count[k])] = x.wrapping_add(dx.wrapping_mul(j - first_y));
            wind[k] += winding;
            count[k] += 1;
        }
    });
    // Every sub-scanline crossed twice with opposite windings, or not at all.
    if !ok || (0..rows).any(|k| count[k] == 1 || (count[k] == 2 && wind[k] != 0)) {
        return false;
    }
    // A span's ends in quarter pixels from the box's left (`fdot16::round_to_i32`, the smaller
    // first), or `None` past the box.
    let left = (l as i32) << 2;
    let right = left + ((bw as i32) << 2);
    let span = |k: usize| {
        if count[k] == 0 {
            return Some((0, 0));
        }
        let [a, b] = xs[k].map(|x| (x + (1 << 15)) >> 16);
        let (a, b) = (a.min(b), a.max(b));
        if b <= a {
            Some((0, 0))
        } else if a < left || b > right {
            None
        } else {
            Some((a - left, b - left))
        }
    };
    if (0..rows).any(|k| span(k).is_none()) {
        return false;
    }
    let s = color.premultiply().to_color_u8().map(u16::from);
    let opaque = color.is_opaque();
    let stride = pm.width() as usize;
    let px = pm.data_mut().as_chunks_mut::<4>().0;
    let mut runs = [0u8; DOT_SIDE + 2];
    for py in 0..bh {
        let four: [(i32, i32); 4] = std::array::from_fn(|k| span(py * 4 + k).unwrap_or((0, 0)));
        let (lo, hi) = accumulate(&mut runs, &four, (0, 0));
        let hi = hi.min(bw);
        let row = &mut px[(t as usize + py) * stride + l as usize..][..bw];
        for (p, a) in row[lo..hi].iter_mut().zip(&mut runs[lo..hi]) {
            if *a != 0 {
                raster::blend(p, s, opaque, *a);
                *a = 0;
            }
        }
        runs[bw] = 0;
    }
    true
}

/// An ellipse in box coordinates: its centre's x from the box's left, its centre's y (device),
/// its x radius and one over its y radius.
struct Shape {
    ex: f32,
    ey: f32,
    ax: f32,
    inv_ay: f32,
}

impl Shape {
    /// The four sub-scanlines of pixel row `py`: each span's ends in quarter pixels from the
    /// box's left, `(start, stop)`, empty when `stop <= start`.
    #[inline(always)]
    fn spans(&self, py: u32) -> [(i32, i32); 4] {
        let y = py as f32;
        // Sub-scanline centres, where tiny-skia samples its edges.
        let yc = F4::load(&[y + 0.125, y + 0.375, y + 0.625, y + 0.875]);
        let d = yc.sub(F4::splat(self.ey)).mul(F4::splat(self.inv_ay));
        let q = F4::splat(1.0).sub(d.mul(d)).max_num(F4::splat(0.0));
        let hw = q.sqrt().mul(F4::splat(self.ax * 4.0));
        let c = F4::splat(self.ex * 4.0 + 0.5);
        // `fdot16::round_to_i32`: half up.
        let lo = c.sub(hw).floor().to_array();
        let hi = c.add(hw).floor().to_array();
        let q = q.to_array();
        std::array::from_fn(|k| {
            if q[k] > 0.0 {
                (lo[k].max(0.0) as i32, hi[k].max(0.0) as i32)
            } else {
                (0, 0)
            }
        })
    }
}

/// The pixels (from the box's left) every sub-scanline of the row covers fully: `l..r`, empty
/// when some sub-scanline has no span.
#[inline(never)]
fn full_range(spans: &[(i32, i32); 4]) -> (usize, usize) {
    let (mut l, mut r) = (0i32, i32::MAX);
    for &(start, stop) in spans {
        if stop <= start {
            return (0, 0);
        }
        l = l.max((start + 3) >> 2);
        r = r.min(stop >> 2);
    }
    if l < r {
        (l as usize, r as usize)
    } else {
        (0, 0)
    }
}

/// `AlphaRuns::add` of each sub-scanline's span (`spans[k]` on sub-scanline `k` of the row) into
/// `runs` (all 0 before), except the pixels of `skip`, which every span covers fully (they would
/// get 255). Returns the pixels touched, `lo..hi`.
#[inline(never)]
fn accumulate(runs: &mut [u8], spans: &[(i32, i32); 4], skip: (usize, usize)) -> (usize, usize) {
    let (mut lo, mut hi) = (usize::MAX, 0);
    for (k, &(start, stop)) in spans.iter().enumerate() {
        if stop <= start {
            continue;
        }
        let (start, stop) = (start as u32, stop as u32);
        let mut fb = start & 3;
        let mut fe = stop & 3;
        let mut n = (stop >> 2) as i32 - (start >> 2) as i32 - 1;
        if n < 0 {
            fb = fe - fb;
            n = 0;
            fe = 0;
        } else if fb == 0 {
            n += 1;
        } else {
            fb = 4 - fb;
        }
        let max_value: u16 = if k == 3 { 63 } else { 64 };
        let mut i = (start >> 2) as usize;
        lo = lo.min(i);
        if fb != 0 {
            let tmp = u16::from(runs[i]) + (fb << 4) as u16;
            runs[i] = (tmp - (tmp >> 8)) as u8;
            i += 1;
        }
        let end = i + n as usize;
        let mut add = |a: &mut u8| {
            let tmp = u16::from(*a) + max_value;
            *a = (tmp - (tmp >> 8)) as u8;
        };
        let (sl, sr) = skip;
        if sl < sr {
            runs[i..end.min(sl).max(i)].iter_mut().for_each(&mut add);
            runs[sr.max(i).min(end)..end].iter_mut().for_each(&mut add);
        } else {
            runs[i..end].iter_mut().for_each(add);
        }
        i = end;
        if fe != 0 {
            runs[i] = runs[i].wrapping_add((fe << 4) as u8);
            i += 1;
        }
        hi = hi.max(i);
    }
    (lo.min(hi), hi)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    /// The largest channel difference between two RGBA8 buffers, and how many pixels differ.
    fn diff(a: &[u8], b: &[u8]) -> (u8, usize) {
        let mut max = 0;
        let mut n = 0;
        for (p, q) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
            let d = p.iter().zip(q).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
            max = max.max(d);
            n += usize::from(d != 0);
        }
        (max, n)
    }

    /// A random simple radial (2 to 5 stops, translucent or opaque, some coinciding: hard stops)
    /// centred near (`cx`, `cy`) with radius `r` in device pixels.
    fn random_radial(rng: &mut Rng, cx: f32, cy: f32, r: f32, fade: bool) -> Option<Radial> {
        let n = 2 + (rng.next() * 4.0) as usize;
        let mut stops: Vec<(f32, geom::Color)> = Vec::new();
        for i in 0..n {
            let off = if i == 0 {
                0.0
            } else if i == n - 1 {
                1.0
            } else if rng.next() < 0.3 {
                stops[i - 1].0
            } else {
                rng.next() as f32
            };
            let a = if fade && i == n - 1 {
                0.0
            } else if rng.next() < 0.5 {
                1.0
            } else {
                rng.next() as f32
            };
            let c =
                geom::Color::from_rgba(rng.next() as f32, rng.next() as f32, rng.next() as f32, a)?;
            stops.push((off, c));
        }
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        let p = geom::Point::from_xy(cx, cy);
        Radial::new(
            p,
            p,
            r,
            geom::Transform::identity(),
            &stops,
            geom::Transform::identity(),
        )
    }

    /// Small solid ellipses under random transforms: wherever [`dot`] takes one, its bytes are
    /// `crate::raster::fill`'s; where it declines it draws nothing.
    #[test]
    fn dots_match_the_exact_path() {
        let mut rng = Rng::new(1.9);
        let (w, h) = (48u32, 48u32);
        let (mut taken, mut declined) = (0, 0);
        for i in 0..20_000 {
            let rx = 0.05 + 14.0 * rng.next().powi(3) as f32;
            let ry = if i % 3 == 0 {
                rx * rng.range(0.3, 2.0) as f32
            } else {
                rx
            };
            let (cx, cy) = (rng.range(4.0, 44.0) as f32, rng.range(4.0, 44.0) as f32);
            let ts = match i % 5 {
                0 | 1 => geom::Transform::identity(),
                2 => geom::Transform::from_translate(rng.range(-2.0, 2.0) as f32, 0.37),
                3 => geom::Transform::from_row(
                    rng.range(0.5, 1.5) as f32,
                    0.0,
                    0.0,
                    rng.range(0.5, 1.5) as f32,
                    rng.range(-3.0, 3.0) as f32,
                    rng.range(-3.0, 3.0) as f32,
                ),
                _ => {
                    let (s, c) = (rng.range(0.0, 6.3) as f32).sin_cos();
                    geom::Transform::from_row(c, s, -s, c, 0.0, 0.0)
                        .post_concat(geom::Transform::from_translate(cx * 0.1, -cy * 0.1))
                }
            };
            let a = if i % 2 == 0 { 1.0 } else { rng.next() as f32 };
            let color =
                geom::Color::from_rgba(rng.next() as f32, rng.next() as f32, 0.9, a).unwrap();
            let Some(o) =
                raster::Outline::ellipse_within(cx, cy, rx, ry, ts, w, h, raster::MAX_SOLID_SIDE)
            else {
                continue;
            };
            let mut want = vec![0u8; (w * h * 4) as usize];
            for (k, p) in want.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *p = [(k % 5) as u8 * 20, 30, 60, 255];
            }
            let mut got = want.clone();
            raster::fill(
                &mut geom::PixmapMut::from_bytes(&mut want, w, h).unwrap(),
                &o,
                &raster::Paint::Solid(color),
            );
            let before = got.clone();
            if dot(
                &mut geom::PixmapMut::from_bytes(&mut got, w, h).unwrap(),
                &o,
                color,
            ) {
                taken += 1;
                assert!(got == want, "case {i}: rx {rx} ry {ry} at {cx},{cy}");
            } else {
                declined += 1;
                assert!(got == before, "case {i} declined but drew");
            }
        }
        println!("{taken} dots byte-identical, {declined} declined");
        assert!(taken > 12_000 && declined < taken / 20);
    }

    /// The covering radial from the table stays within two levels of tiny-skia's (`raster`'s
    /// copy: a level on the colour or alpha, which premultiplying can make two), with and
    /// without an opaque colour under it. Gradients too steep for the table are declined.
    #[test]
    fn table_cover_is_within_two_levels() {
        let mut rng = Rng::new(19.0);
        let (w, h) = (97u32, 61u32);
        let (mut worst, mut cases) = (0, 0);
        for i in 0..600 {
            let r = 5.0 + 400.0 * rng.next() as f32;
            let (cx, cy) = (
                rng.range(-50.0, 150.0) as f32,
                rng.range(-50.0, 110.0) as f32,
            );
            let Some(g) = random_radial(&mut rng, cx, cy, r, false) else {
                continue;
            };
            let under = (i % 2 == 0).then_some([6u8, 4, 15, 255]);
            let mut a = vec![0u8; (w * h * 4) as usize];
            for (k, p) in a.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *p = under.unwrap_or([(k % 7) as u8 * 30, 40, 90, 200]);
            }
            let mut b = a.clone();
            raster::fill_cover(
                &mut geom::PixmapMut::from_bytes(&mut a, w, h).unwrap(),
                &g,
                None,
            );
            if !fill_cover(
                &mut geom::PixmapMut::from_bytes(&mut b, w, h).unwrap(),
                &g,
                under,
            ) {
                continue;
            }
            worst = worst.max(diff(&a, &b).0);
            cases += 1;
        }
        println!("{cases} covering radials, worst {worst}");
        assert!(cases > 250);
        assert!(worst <= 2, "worst {worst}");
    }

    /// Radial ellipses fading at the rim: within a few levels of the exact path everywhere.
    /// Those not faint at the rim are declined, and draw nothing.
    #[test]
    fn faint_radial_ellipses_stay_close_to_the_exact_path() {
        let mut rng = Rng::new(7.0);
        let (w, h) = (160u32, 160u32);
        let (mut drawn, mut declined, mut worst, mut off) = (0, 0, 0, 0);
        for i in 0..3000 {
            let r = 0.4 + 70.0 * rng.next().powi(2) as f32;
            let ry = if i % 3 == 0 {
                r * rng.range(0.5, 1.5) as f32
            } else {
                r
            };
            let (cx, cy) = (rng.range(75.0, 85.0) as f32, rng.range(75.0, 85.0) as f32);
            // Every fifth gradient smaller and off the ellipse's centre (up to its rim and past
            // it): faint on the rim only where the pad reaches it.
            let (gx, gy, gr) = if i % 5 == 0 {
                let k = r.max(ry) * rng.range(0.0, 1.2) as f32;
                let (s, c) = (rng.range(0.0, 6.3) as f32).sin_cos();
                (
                    cx + c * k,
                    cy + s * k,
                    r.max(ry) * rng.range(0.2, 0.8) as f32,
                )
            } else {
                (cx, cy, r.max(ry))
            };
            let Some(g) = random_radial(&mut rng, gx, gy, gr, i % 4 != 0) else {
                continue;
            };
            let paint = raster::Paint::Radial(g);
            let raster::Paint::Radial(g) = &paint else {
                unreachable!()
            };
            let mut a = vec![0u8; (w * h * 4) as usize];
            for p in a.as_chunks_mut::<4>().0 {
                *p = [6, 4, 15, 255];
            }
            let mut b = a.clone();
            let ts = geom::Transform::identity();
            let Some(o) = raster::Outline::ellipse_within(cx, cy, r, ry, ts, w, h, 8191) else {
                continue;
            };
            raster::fill(
                &mut geom::PixmapMut::from_bytes(&mut a, w, h).unwrap(),
                &o,
                &paint,
            );
            let before = b.clone();
            let mut pb = geom::PixmapMut::from_bytes(&mut b, w, h).unwrap();
            if ellipse(&mut pb, cx, cy, r, ry, ts, g) {
                drawn += 1;
                off += usize::from(i % 5 == 0);
                worst = worst.max(diff(&a, &b).0);
            } else {
                declined += 1;
                assert!(b == before, "a declined ellipse drew");
            }
        }
        println!(
            "{drawn} radial ellipses drawn ({off} off-centre, worst {worst}), {declined} declined"
        );
        assert!(drawn > 60 && off > 5 && declined > 50);
        assert!(worst <= 4, "worst {worst}");
    }
}
