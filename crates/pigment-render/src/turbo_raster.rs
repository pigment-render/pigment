//! Turbo's own fills (round 19, track T1; stars and glows, round 20, track U3). `crate::draw`
//! routes here only in `Quality::Turbo`; Fast and Exact keep `crate::raster`'s copy of
//! tiny-skia, byte for byte.
//!
//! - **Radial shading from a table.** A simple radial gradient ([`raster::Radial`]) is shaded
//!   from a table of its premultiplied colours at evenly spaced `t` ([`Table`]), each made as the
//!   lowp pipeline makes it at that `t`: per pixel, `t` (the transform and a square root, four
//!   pixels at once) picks the nearest entry. The table has 256 to 4,096 entries, enough that the
//!   colour moves by at most a level from one entry to the next, so by at most half a level to the
//!   nearest, and a pixel is within two levels of tiny-skia's (a level on the colour or alpha,
//!   which premultiplying can make two); a gradient too steep for 4,096 entries, or with a hard
//!   stop (the colour jumping between intervals), takes the exact path. Source-over onto the
//!   pixmap is the lowp arithmetic (`s + div255(d (255 - sa))`), two channels at a time in a
//!   `u32`. The covering rect ([`fill_cover`], the nebula's sky on the coarse grid) is drawn
//!   this way.
//! - **Ellipses with a radial paint** ([`ellipse`], the nebula's core and its stars' glows) take
//!   their coverage from the true ellipse, with tiny-skia's sampling model: 4 sub-scanlines per
//!   pixel row, each sampled at its centre, the span's ends rounded to quarter pixels, partial
//!   pixels in sixteenths of 256 and full pixels 64 per sub-scanline (63 on the last), blended
//!   with the lowp arithmetic (`crate::raster::blend`). Only the outline differs: tiny-skia
//!   flattens usvg's cubics into a few lines, so on edge pixels the two can be a few quarter
//!   pixels apart (up to 62 of 255 coverage on a small circle). So an ellipse is taken only when
//!   its paint is faint along its outline (each colour channel at most [`RIM_MAX`] there), which
//!   bounds that to a few levels: a core or a glow fading to transparent at its rim. Its table
//!   ([`Unit`]) is of the paint at opacity 1, kept between draws, with each entry's alpha scaled
//!   by the opacity and the colour premultiplied per pixel (a large ellipse has that done to the
//!   table first): the glows share one gradient at many opacities, and a table of their own each
//!   cost more than drawing them. Each of the colour and the alpha is then within a level of
//!   tiny-skia's, and the premultiplied colour within three (measured: at most 3 with the rim).
//! - **Small solid ellipses** ([`star`], the stars and dust) keep their exact bytes: their
//!   colour is not faint at the rim, so a quarter pixel there could move it by more than the
//!   Turbo margin allows. They keep usvg's outline and tiny-skia's own edges, made as
//!   `crate::raster` makes them, and skip the rest: the edge list, its sort and its walk. Each
//!   sub-scanline of a convex outline is crossed by two lines, so its span is read off directly
//!   ([`spans`]). Anything else is declined to the exact path ([`dot`] takes what [`star`]
//!   declines for a degenerate arc).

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
    let rows = crate::render::cover_rows(pm.height() as usize);
    let data = &mut pm.data_mut()[rows.start * w * 4..rows.end * w * 4];
    for (y, row) in (rows.start..).zip(data.chunks_exact_mut(w * 4)) {
        let px = row.as_chunks_mut::<4>().0;
        shade_span(px, 0, y as f32 + 0.5, g, &table, under.is_some());
    }
    true
}

/// A radial gradient's straight colours at opacity 1 (`g` drawn with no opacity) at evenly
/// spaced `t`, as [`Table`] spaces them, for any opacity: an [`ellipse`] at opacity `o` scales
/// each entry's alpha by `o` and premultiplies per pixel ([`Unit::shade`]). The nebula's glows
/// share one gradient at many opacities, so one table serves them all ([`UNITS`]).
struct Unit {
    /// The gradient's intervals at opacity 1, which pick the table ([`Unit::is`]).
    len: usize,
    t: [f32; raster::MAX_STOPS + 1],
    f: [[f32; 4]; raster::MAX_STOPS + 1],
    b: [[f32; 4]; raster::MAX_STOPS + 1],
    /// Per entry the straight colour (RGB8 in a little-endian `u32`, alpha byte 0) and the
    /// alpha times 255 x 256 (0..=65,280).
    lut: Vec<(u32, u32)>,
    /// `n - 1`, as an f32.
    scale: f32,
}

thread_local! {
    /// The last two [`Unit`] tables made on this thread, the most recent first: the nebula's
    /// core and its glows each keep theirs from frame to frame.
    static UNITS: std::cell::RefCell<Vec<Unit>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl Unit {
    /// The table of `g` (at opacity 1) with `n` entries (at least 2).
    fn new(g: &Radial, n: usize) -> Unit {
        let scale = (n - 1) as f32;
        let lut = (0..n)
            .map(|i| {
                let t = i as f32 / scale;
                let mut idx = 0;
                for &tt in &g.t[1..g.len] {
                    idx += usize::from(t >= tt);
                }
                // As `Radial::color`, unpremultiplied; alpha kept to a 256th of a level.
                let v = F4::splat(t)
                    .mul(F4::load(&g.f[idx]))
                    .add(F4::load(&g.b[idx]))
                    .max(F4::splat(0.0))
                    .min(F4::splat(1.0))
                    .mul(F4::splat(255.0))
                    .to_array();
                let c = u32::from_le_bytes([0, 1, 2, 3].map(|k| (v[k] + 0.5) as u8)) & 0xff_ffff;
                (c, (v[3] * 256.0 + 0.5) as u32)
            })
            .collect();
        Unit {
            len: g.len,
            t: g.t,
            f: g.f,
            b: g.b,
            lut,
            scale,
        }
    }

    /// Whether this is the table of `g` (at opacity 1): the same intervals, bit for bit.
    fn is(&self, g: &Radial) -> bool {
        let same = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits());
        self.len == g.len
            && same(&self.t, &g.t)
            && same(self.f.as_flattened(), g.f.as_flattened())
            && same(self.b.as_flattened(), g.b.as_flattened())
    }

    /// The entry for radius `t` (not negative; a NaN takes the last).
    #[inline(always)]
    fn index(&self, t: f32) -> usize {
        ((t.min(1.0) * self.scale + 0.5) as i32 as usize).min(self.lut.len() - 1)
    }

    /// Entry `i` at opacity `op` (a 65,536th, at most 65,536), premultiplied (RGBA8 in a
    /// little-endian `u32`): alpha `(A op + 2^23) >> 24`, the colour `div255(c a)` per channel,
    /// red and blue together in one `u32`'s 16-bit lanes.
    #[inline(always)]
    fn shade(&self, i: usize, op: u32) -> u32 {
        let (c, a1) = self.lut[i];
        let a = (a1 * op + (1 << 23)) >> 24;
        let rb = (((c & 0x00ff_00ff) * a + 0x00ff_00ff) >> 8) & 0x00ff_00ff;
        let g = (((c >> 8) & 0xff) * a + 0xff) >> 8;
        rb | g << 8 | a << 24
    }
}

/// Fill the ellipse at (`cx`, `cy`) with radii `rx`, `ry` (user space, both positive) mapped by
/// `ts` with the radial `g`, anti-aliased, source-over onto `pm`, when it is drawn here: `ts` a
/// scale and translate, the pixel box inside `pm`, and `g` faint along the outline (see the
/// module notes). `unit` gives `g` at opacity 1 and the opacity it is drawn at, for the table
/// ([`Unit`]). `false` (nothing drawn) otherwise; the caller then takes the exact path.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ellipse(
    pm: &mut geom::PixmapMut,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    ts: geom::Transform,
    g: &Radial,
    unit: impl FnOnce() -> Option<(Radial, f32)>,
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
    let Some((g1, op)) = unit() else {
        return false;
    };
    // The opacity in 65,536ths: `unit` folds it into the stops' alphas as `g` has it.
    let op = (op.clamp(0.0, 1.0) * 65536.0 + 0.5) as u32;
    UNITS.with_borrow_mut(|units| {
        match units.iter().position(|u| u.is(&g1)) {
            Some(k) => units[..=k].rotate_right(1),
            None => {
                let Some(n) = entries(&g1) else {
                    return false;
                };
                units.truncate(1);
                units.insert(0, Unit::new(&g1, n));
            }
        }
        let table = &units[0];
        let (l, t, r, b) = (l as usize, t as usize, r as usize, b as usize);
        let bw = r - l;
        // A large one (the core) has the table made at its opacity first, where that costs less
        // than scaling per pixel: the same entries, so the same bytes.
        let n = table.lut.len();
        let baked = (bw * (b - t) >= 4 * n).then(|| Table {
            lut: (0..n).map(|i| table.shade(i, op)).collect(),
            scale: table.scale,
        });
        let shape = Shape {
            ex: ex - l as f32,
            ey,
            ax,
            inv_ay: 1.0 / ay,
        };
        rows(pm, (l, t, bw, b), &shape, g, table, baked.as_ref(), op);
        true
    })
}

/// [`ellipse`]'s rows `t..b` of the box from pixel column `l`, `bw` wide: the coverage of
/// `shape` (box coordinates), shaded from `table` at opacity `op` (or from `baked`, the table
/// made at that opacity), source-over. Out of line, with its values in arguments: inside
/// [`ellipse`]'s closure they were read back from memory on every pixel.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn rows(
    pm: &mut geom::PixmapMut,
    (l, t, bw, b): (usize, usize, usize, usize),
    shape: &Shape,
    g: &Radial,
    table: &Unit,
    baked: Option<&Table>,
    op: u32,
) {
    let one = |t: f32| match baked {
        Some(baked) => baked.one(t),
        None => table.shade(table.index(t), op),
    };
    let stride = pm.width() as usize;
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
        let (row_x, row_y) = (y * m.kx + m.tx, y * m.sy + m.ty);
        let (lo, hi) = accumulate(runs, &spans, full);
        let hi = hi.min(bw);
        for (k, (p, a)) in row_px[lo..hi].iter_mut().zip(&mut runs[lo..hi]).enumerate() {
            if *a != 0 {
                let x = (l + lo + k) as f32 + 0.5;
                let (nx, ny) = (x * m.sx + row_x, x * m.ky + row_y);
                let s = one((nx * nx + ny * ny).sqrt());
                *p = blend_solid(u32::from_le_bytes(*p), s, false, u32::from(*a)).to_le_bytes();
                *a = 0;
            }
        }
        runs[bw] = 0;
        runs[bw + 1] = 0;
        let (fl, fr) = full;
        if fl >= fr {
            continue;
        }
        if let Some(baked) = baked {
            shade_span(&mut row_px[fl..fr], l + fl, y, g, baked, false);
            continue;
        }
        // Full coverage, four pixels at a time (as `shade_span`).
        let done = fl + (fr - fl) / 4 * 4;
        unit_span(
            &mut row_px[fl..done],
            l + fl,
            (row_x, row_y),
            m,
            &table.lut,
            table.scale,
            op,
        );
        let rest = &mut row_px[done..fr];
        for (k, p) in rest.iter_mut().enumerate() {
            let x = (l + done + k) as f32 + 0.5;
            let (nx, ny) = (x * m.sx + row_x, x * m.ky + row_y);
            *p = over(one((nx * nx + ny * ny).sqrt()), u32::from_le_bytes(*p)).to_le_bytes();
        }
    }
}

/// [`ellipse`]'s pixels at full coverage, four at a time (`px` a whole number of fours from
/// device pixel `x0`, on the row where the gradient's `m` gives `row_x`, `row_y` at x = 0):
/// each [`Unit::shade`] of `lut` (`scale` its `n - 1`) at opacity `op`, then [`over`], the
/// two fused (the same integers).
#[inline(never)]
fn unit_span(
    px: &mut [[u8; 4]],
    x0: usize,
    (row_x, row_y): (f32, f32),
    m: &geom::Transform,
    lut: &[(u32, u32)],
    scale: f32,
    op: u32,
) {
    const M: u32 = 0x00ff_00ff;
    let (sx, ky) = (F4::splat(m.sx), F4::splat(m.ky));
    let (rx4, ry4) = (F4::splat(row_x), F4::splat(row_y));
    let x = x0 as f32;
    let mut xs = F4::load(&[x + 0.5, x + 1.5, x + 2.5, x + 3.5]);
    let last = lut.len() - 1;
    for q in px.as_chunks_mut::<4>().0 {
        let (nx, ny) = (xs.mul(sx).add(rx4), xs.mul(ky).add(ry4));
        let i = nx
            .mul(nx)
            .add(ny.mul(ny))
            .sqrt()
            .min_num(F4::splat(1.0))
            .mul(F4::splat(scale))
            .add(F4::splat(0.5))
            .to_array();
        for (p, i) in q.iter_mut().zip(i) {
            let (c, a1) = lut[(i as i32 as usize).min(last)];
            // `Unit::shade`: the alpha, and the colour times it in two lanes.
            let a = (a1 * op + (1 << 23)) >> 24;
            let rb = (((c & M) * a + M) >> 8) & M;
            let g = (((c >> 8) & 0xff) * a + 0xff) >> 8;
            // `over`: the destination times `255 - a`, plus the source.
            let (d, ia) = (u32::from_le_bytes(*p), 255 - a);
            let drb = (((d & M) * ia + M) >> 8) & M;
            let dga = ((((d >> 8) & M) * ia + M) >> 8) & M;
            let lo = (rb + drb) & M;
            let hi = ((g | a << 16) + dga) & M;
            *p = (lo | hi << 8).to_le_bytes();
        }
        xs = xs.add(F4::splat(4.0));
    }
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

/// The largest box side (pixels) [`star`] and [`dot`] take: the nebula's star dots and dust (at
/// most 22 pixels across at 4K), with room.
const DOT_SIDE: usize = 24;

/// The sub-scanlines of a dot's box and where tiny-skia's line pieces cross each: the x (16.16
/// quarter pixels) of the piece going down (winding 1) and of the one going up (-1), and which
/// of the two each has.
struct Crossings {
    top: i32,
    rows: usize,
    down: [i32; DOT_SIDE * 4],
    up: [i32; DOT_SIDE * 4],
    /// Per sub-scanline: bit 0 crossed going down, bit 1 going up.
    has: [u8; DOT_SIDE * 4],
    ok: bool,
}

impl Crossings {
    /// The `4 bh` sub-scanlines from pixel row `t`, none crossed yet.
    fn new(t: u32, bh: usize) -> Crossings {
        Crossings {
            top: (t as i32) << 2,
            rows: bh * 4,
            down: [0; DOT_SIDE * 4],
            up: [0; DOT_SIDE * 4],
            has: [0; DOT_SIDE * 4],
            ok: true,
        }
    }

    /// A line piece of tiny-skia's walk: `x` on sub-scanline `first_y`, `dx` per sub-scanline,
    /// through `last_y`. A second crossing of the same winding on a sub-scanline (so a third in
    /// all, or two of one winding), or one past the box, spoils the lot (`ok`).
    #[inline(always)]
    fn line(&mut self, x: i32, dx: i32, first_y: i32, last_y: i32, winding: i8) {
        let (bit, xs) = if winding > 0 {
            (1, &mut self.down)
        } else {
            (2, &mut self.up)
        };
        let mut x = x;
        for j in first_y..=last_y {
            let k = j.wrapping_sub(self.top) as usize;
            if k >= self.rows || self.has[k] & bit != 0 {
                self.ok = false;
                return;
            }
            xs[k] = x;
            self.has[k] |= bit;
            x = x.wrapping_add(dx);
        }
    }
}

/// Fill the ellipse outline `o` (`crate::raster::Outline`, inside the pixmap) with the solid
/// `color`, with exactly the bytes `crate::raster::fill` writes, when it is a convex outline in a
/// box at most [`DOT_SIDE`] a side (see [`spans`]). `false` (nothing drawn) otherwise.
pub(crate) fn dot(pm: &mut geom::PixmapMut, o: &raster::Outline, color: geom::Color) -> bool {
    let (l, t, bw, bh) = o.ir;
    let (bw, bh) = (bw as usize, bh as usize);
    if bw > DOT_SIDE || bh > DOT_SIDE {
        return false;
    }
    let mut cr = Crossings::new(t, bh);
    raster::outline_lines(o, |x, dx, first_y, last_y, winding| {
        cr.line(x, dx, first_y, last_y, winding)
    });
    spans(pm, (l, t, bw, bh), &cr, color)
}

/// `crate::raster::fill` of the solid `color` in the pixel box `ir` (inside `pm`, at most
/// [`DOT_SIDE`] a side) from the crossings of its outline's line pieces, when every sub-scanline
/// is crossed by exactly two pieces of opposite winding, or by none: tiny-skia's walk then makes
/// one span per sub-scanline, from the left piece's rounded x to the right one's, and that is
/// all this computes (no edge list, sorting or links). `false` (nothing drawn) otherwise.
fn spans(
    pm: &mut geom::PixmapMut,
    (l, t, bw, bh): (u32, u32, usize, usize),
    cr: &Crossings,
    color: geom::Color,
) -> bool {
    if !cr.ok {
        return false;
    }
    // Each span's ends in quarter pixels from the box's left (`fdot16::round_to_i32`, the
    // smaller first); past the box declines.
    let left = (l as i32) << 2;
    let right = left + ((bw as i32) << 2);
    let mut span = [(0i32, 0i32); DOT_SIDE * 4];
    for (k, span) in span.iter_mut().enumerate().take(cr.rows) {
        match cr.has[k] {
            0 => {}
            3 => {
                let [a, b] = [cr.down[k], cr.up[k]].map(|x| (x + (1 << 15)) >> 16);
                let (a, b) = (a.min(b), a.max(b));
                if b > a {
                    if a < left || b > right {
                        return false;
                    }
                    *span = (a - left, b - left);
                }
            }
            _ => return false,
        }
    }
    let s = u32::from_le_bytes(color.premultiply().to_color_u8());
    let opaque = color.is_opaque();
    let stride = pm.width() as usize;
    let px = pm.data_mut().as_chunks_mut::<4>().0;
    let mut runs = [0u8; DOT_SIDE + 2];
    for (py, four) in span[..bh * 4].as_chunks::<4>().0.iter().enumerate() {
        let (lo, hi) = add_spans(&mut runs, four, (0, 0));
        let hi = hi.min(bw);
        let row = &mut px[(t as usize + py) * stride + l as usize..][..bw];
        for (p, a) in row[lo..hi].iter_mut().zip(&mut runs[lo..hi]) {
            if *a != 0 {
                *p = blend_solid(u32::from_le_bytes(*p), s, opaque, u32::from(*a)).to_le_bytes();
                *a = 0;
            }
        }
        runs[bw] = 0;
    }
    true
}

/// `crate::raster::blend` of the solid premultiplied `s` onto `d` (RGBA8 in little-endian
/// `u32`s) at coverage `a` (1 to 255), the same integers two channels at a time in a `u32`'s
/// 16-bit lanes (no lane passes 65,280): an opaque colour stored at full coverage, else
/// `div255(d (255 - a) + s a)`; any other `div255(s a)` (`s` itself at full coverage), then
/// source-over ([`over`]). The pipeline's coverage of `a` is `a`.
#[inline(always)]
fn blend_solid(d: u32, s: u32, opaque: bool, a: u32) -> u32 {
    const M: u32 = 0x00ff_00ff;
    if opaque {
        if a == 255 {
            return s;
        }
        let b = 255 - a;
        let rb = (((d & M) * b + (s & M) * a + M) >> 8) & M;
        let ga = ((((d >> 8) & M) * b + ((s >> 8) & M) * a + M) >> 8) & M;
        return rb | ga << 8;
    }
    let s = if a == 255 {
        s
    } else {
        ((((s & M) * a + M) >> 8) & M) | (((((s >> 8) & M) * a + M) >> 8) & M) << 8
    };
    over(s, d)
}

/// Fill the ellipse at (`cx`, `cy`) with radii `rx`, `ry` (user space, both positive) mapped by
/// `ts` with the solid `color`, with exactly the bytes `crate::raster::fill` writes for
/// `crate::raster::Outline::ellipse_within`'s outline, when that outline is a small dot inside the
/// pixmap that [`spans`] takes. The outline is usvg's, made as `ellipse_within` makes it (four
/// arcs through `crate::arc`, mapped by `ts`, the same box); its line pieces are tiny-skia's,
/// made as `crate::raster`'s edge builder makes them (each cubic chopped at its y extrema, set up
/// and stepped in the same fixed point, then the closing line), but read straight into the
/// sub-scanlines' crossings, with no edge list. `false` (nothing drawn) otherwise, and for any
/// outline `ellipse_within` would not make or would make with a line (a degenerate arc): the
/// caller then takes the exact path.
pub(crate) fn star(
    pm: &mut geom::PixmapMut,
    (cx, cy, rx, ry): (f32, f32, f32, f32),
    ts: geom::Transform,
    color: geom::Color,
) -> bool {
    use geom::Point;
    let (w, h) = (pm.width(), pm.height());
    if w > raster::MAX_SOLID_SIDE || h > raster::MAX_SOLID_SIDE {
        return false;
    }
    // A gate before the arcs are made: a box wider or taller than [`DOT_SIDE`] (the radii
    // through the transform's columns bound it), or anything not finite, is declined. The
    // outline's own box is checked below; this only saves the arcs of a large ellipse.
    // Round 22 made this bound the ellipse's true half-extent (`hx`, `hy`, from the radii
    // through the transform) where it was the mapped ends' box: stricter only for ellipses
    // that the outline's own box check below declines anyway, so no star changes way.
    let side = DOT_SIDE as f32;
    let (hx, hy) = (
        rx * ts.sx.abs() + ry * ts.kx.abs(),
        rx * ts.ky.abs() + ry * ts.sy.abs(),
    );
    if !(hx + hx <= side && hy + hy <= side && (cx + cy) * 0.0 == 0.0) {
        return false;
    }
    // The start, then each cubic's three points (`ellipse_within`'s arcs): `crate::arc::to_cubics`'
    // points in f32, mostly with no trig (`crate::arc::quarter`).
    let mut xy = [(0.0f32, 0.0f32); 1 + 3 * 8];
    xy[0] = (cx + rx, cy);
    let mut n = 1;
    for to in [(cx, cy + ry), (cx - rx, cy), (cx, cy - ry), (cx + rx, cy)] {
        let Some(k) = crate::arc::quarter(xy[n - 1], to, (rx, ry), &mut xy[n..]) else {
            return false;
        };
        n += k;
        if n > xy.len() {
            return false;
        }
    }
    // Mapped by `ts` (`map_points`' arithmetic: with no scale or skew, the translation added;
    // else the full product, which gives the same values bar the sign of a zero), with their
    // box. Any point not finite declines (`bad` is then NaN; so does one whose `x + y` overflows,
    // far off any pixmap).
    let mut pts = [Point::zero(); 1 + 3 * 8];
    let (mut l, mut t, mut r, mut b) =
        (f32::INFINITY, f32::INFINITY, -f32::INFINITY, -f32::INFINITY);
    let mut bad = 0.0f32;
    let moved = ts.sx == 1.0 && ts.sy == 1.0 && ts.kx == 0.0 && ts.ky == 0.0;
    for (p, &(x, y)) in pts.iter_mut().zip(&xy[..n]) {
        let (x, y) = if moved {
            (x + ts.tx, y + ts.ty)
        } else {
            (x * ts.sx + y * ts.kx + ts.tx, x * ts.ky + y * ts.sy + ts.ty)
        };
        *p = Point::from_xy(x, y);
        if x < l {
            l = x;
        }
        if x > r {
            r = x;
        }
        if y < t {
            t = y;
        }
        if y > b {
            b = y;
        }
        bad += (x + y) * 0.0;
    }
    if bad != 0.0 {
        return false;
    }
    let pts = &mut pts[..n];
    if !(r - l > raster::NEARLY_ZERO && b - t > raster::NEARLY_ZERO) {
        return false;
    }
    // path_aa's `ir`, inside the pixmap.
    let (il, it, ir_, ib) = (l.floor(), t.floor(), r.ceil(), b.ceil());
    if !(il >= 0.0 && it >= 0.0 && ir_ <= w as f32 && ib <= h as f32) {
        return false;
    }
    let (il, it) = (il as u32, it as u32);
    let bw = (ir_ as u32).saturating_sub(il).max(1) as usize;
    let bh = (ib as u32).saturating_sub(it).max(1) as usize;
    if bw > DOT_SIDE
        || bh > DOT_SIDE
        || il as usize + bw > w as usize
        || it as usize + bh > h as usize
    {
        return false;
    }
    let mut cr = Crossings::new(it, bh);
    let mut mono = [Point::zero(); 10];
    for c in pts[..n].windows(4).step_by(3) {
        let k = raster::chop_cubic_at_y_extrema(&[c[0], c[1], c[2], c[3]], &mut mono);
        for i in 0..=k {
            cubic_lines(&mono[i * 3..i * 3 + 4], &mut cr);
        }
    }
    // The edge iterator closes the contour with a line back to the start.
    let (p0, p1) = (pts[n - 1], pts[0]);
    let fx = |v: f32| (v * 256.0) as i32;
    let (mut x0, mut y0, mut x1, mut y1) = (fx(p0.x), fx(p0.y), fx(p1.x), fx(p1.y));
    let mut winding = 1;
    if y0 > y1 {
        (x0, y0, x1, y1) = (x1, y1, x0, y0);
        winding = -1;
    }
    if let Some((x, dx, first, last)) = line_piece(x0, y0, x1, y1) {
        cr.line(x, dx, first, last, winding);
    }
    spans(pm, (il, it, bw, bh), &cr, color)
}

/// tiny-skia's `LineEdge::new` and `update` (at the supersampled shift) from `(x0, y0)` to
/// `(x1, y1)` (26.6 quarter pixels, `y0 <= y1`): `x` (16.16) on its first sub-scanline, `dx` per
/// sub-scanline, and its first and last sub-scanlines; `None` when it crosses none.
#[inline(always)]
fn line_piece(x0: i32, y0: i32, x1: i32, y1: i32) -> Option<(i32, i32, i32, i32)> {
    let (top, bottom) = ((y0 + 32) >> 6, (y1 + 32) >> 6);
    if top == bottom {
        return None;
    }
    // `fdot6::div`.
    let (a, d) = (x1 - x0, y1 - y0);
    let slope = if i16::try_from(a).is_ok() {
        ((a as u32) << 16) as i32 / d
    } else {
        ((i64::from(a) << 16) / i64::from(d)).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    };
    let dy = ((top as u32) << 6) as i32 + 32 - y0;
    let x = x0 + ((i64::from(slope) * i64::from(dy)) >> 16) as i32;
    Some((((x as u32) << 10) as i32, slope, top, bottom - 1))
}

/// tiny-skia's `CubicEdge::new` and `update` (at the supersampled shift) for the y-monotone
/// cubic `p`: each line of its forward differencing that crosses a sub-scanline, into `cr`, as
/// `crate::raster`'s edge builder and walk make them.
fn cubic_lines(p: &[geom::Point], cr: &mut Crossings) {
    let fx = |v: f32| (v * 256.0) as i32;
    let [mut x0, mut x1, mut x2, mut x3] = [0, 1, 2, 3].map(|i| fx(p[i].x));
    let [mut y0, mut y1, mut y2, mut y3] = [0, 1, 2, 3].map(|i| fx(p[i].y));
    let mut winding = 1;
    if y0 > y3 {
        (x0, x1, x2, x3) = (x3, x2, x1, x0);
        (y0, y1, y2, y3) = (y3, y2, y1, y0);
        winding = -1;
    }
    if (y0 + 32) >> 6 == (y3 + 32) >> 6 {
        return;
    }
    // `cubic_delta_from_line`, then `diff_to_shift`.
    let delta = |a: i32, b: i32, c: i32, d: i32| {
        let one = ((a * 8 - b * 15 + 6 * c + d) * 19) >> 9;
        let two = ((a + 6 * b - c * 15 + d * 8) * 19) >> 9;
        one.abs().max(two.abs())
    };
    let (dx, dy) = (delta(x0, x1, x2, x3), delta(y0, y1, y2, y3));
    let mut dist = if dx > dy {
        dx + (dy >> 1)
    } else {
        dy + (dx >> 1)
    };
    dist = (dist + (1 << 4)) >> 5;
    let shift = (((32 - dist.leading_zeros() as i32) >> 1) + 1).min(6);
    let (mut up, mut down) = (6, shift - 4);
    if down < 0 {
        down = 0;
        up = 10 - shift;
    }
    let ls = |v: i32, s: i32| ((v as u32) << s) as i32;
    let coeffs = |a: i32, b: i32, c: i32, d: i32| {
        let (b1, c1, d1) = (
            ls(3 * (b - a), up),
            ls(3 * (a - b - b + c), up),
            ls(d + 3 * (b - c) - a, up),
        );
        (
            b1 + (c1 >> shift) + (d1 >> (2 * shift)),
            2 * c1 + ((3 * d1) >> (shift - 1)),
            (3 * d1) >> (shift - 1),
        )
    };
    let (mut cdx, mut cddx, cdddx) = coeffs(x0, x1, x2, x3);
    let (mut cdy, mut cddy, cdddy) = coeffs(y0, y1, y2, y3);
    let (last_x, last_y) = (ls(x3, 10), ls(y3, 10));
    let (mut oldx, mut oldy) = (ls(x0, 10), ls(y0, 10));
    let mut count = ls(-1, shift);
    loop {
        // `CubicEdge::update`: the next line that crosses a sub-scanline, or none.
        let piece = loop {
            count += 1;
            let (newx, mut newy) = if count < 0 {
                let new = (oldx + (cdx >> down), oldy + (cdy >> down));
                cdx += cddx >> shift;
                cddx += cdddx;
                cdy += cddy >> shift;
                cddy += cdddy;
                new
            } else {
                (last_x, last_y)
            };
            if newy < oldy {
                newy = oldy;
            }
            let piece = line_piece(oldx >> 10, oldy >> 10, newx >> 10, newy >> 10);
            (oldx, oldy) = (newx, newy);
            if count == 0 || piece.is_some() {
                break piece;
            }
        };
        let Some((x, dx, first, last)) = piece else {
            return;
        };
        cr.line(x, dx, first, last, winding);
        if count >= 0 {
            return;
        }
    }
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
    add_spans(runs, spans, skip)
}

/// [`accumulate`] inline: a dot's rows are a few pixels, where the call costs as much as the
/// work under V8's baseline compiler.
#[inline(always)]
fn add_spans(runs: &mut [u8], spans: &[(i32, i32); 4], skip: (usize, usize)) -> (usize, usize) {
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

    /// Random stops for a simple radial (2 to 5, translucent or opaque, some coinciding: hard
    /// stops), fading to transparent at the last when `fade`.
    fn random_stops(rng: &mut Rng, fade: bool) -> Option<Vec<(f32, geom::Color)>> {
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
        Some(stops)
    }

    /// The simple radial of `stops`, each alpha times `op` (as `crate::draw` folds an
    /// opacity), centred on (`cx`, `cy`) with radius `r` in device pixels.
    fn radial(stops: &[(f32, geom::Color)], op: f32, cx: f32, cy: f32, r: f32) -> Option<Radial> {
        let stops: Vec<_> = stops
            .iter()
            .map(|&(t, c)| {
                let c = geom::Color::from_rgba(c.red(), c.green(), c.blue(), c.alpha() * op);
                (t, c.unwrap())
            })
            .collect();
        let p = geom::Point::from_xy(cx, cy);
        let id = geom::Transform::identity();
        Radial::new(p, p, r, id, &stops, id)
    }

    /// A random simple radial (see [`random_stops`]) centred near (`cx`, `cy`) with radius `r`
    /// in device pixels.
    fn random_radial(rng: &mut Rng, cx: f32, cy: f32, r: f32, fade: bool) -> Option<Radial> {
        radial(&random_stops(rng, fade)?, 1.0, cx, cy, r)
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

    /// Small solid ellipses under random transforms, as [`dots_match_the_exact_path`]: wherever
    /// [`star`] takes one, its bytes are `crate::raster::fill`'s of `ellipse_within`'s outline;
    /// where it declines it draws nothing. Half the centres are far from the origin with two
    /// decimals (as the nebula's), where the arcs' rounding splits quarter arcs in two.
    #[test]
    fn stars_match_the_exact_path() {
        let mut rng = Rng::new(20.3);
        let (w, h) = (64u32, 48u32);
        let (mut taken, mut declined) = (0, 0);
        crate::arc::FAST.set((0, 0));
        for i in 0..40_000 {
            let rx = 0.02 + 14.0 * rng.next().powi(3) as f32;
            let ry = if i % 3 == 0 {
                rx * rng.range(0.3, 2.0) as f32
            } else {
                rx
            };
            let (mut cx, mut cy) = (rng.range(2.0, 62.0) as f32, rng.range(2.0, 46.0) as f32);
            let mut ts = match i % 5 {
                0 | 1 => geom::Transform::identity(),
                2 => geom::Transform::from_translate(rng.range(-2.0, 2.0) as f32, 0.37),
                3 => geom::Transform::from_row(
                    rng.range(0.5, 1.5) as f32,
                    rng.range(-0.6, 0.6) as f32,
                    rng.range(-0.6, 0.6) as f32,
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
            if i % 2 == 0 {
                // Far out in user space, moved back onto the pixmap.
                let (ox, oy) = (
                    (rng.range(0.0, 3800.0) as f32).floor(),
                    (rng.range(0.0, 2100.0) as f32).floor(),
                );
                cx = ((cx + ox) * 100.0).round() / 100.0;
                cy = ((cy + oy) * 100.0).round() / 100.0;
                ts = ts.pre_concat(geom::Transform::from_translate(-ox, -oy));
            }
            let a = if i % 2 == 0 { 1.0 } else { rng.next() as f32 };
            let color =
                geom::Color::from_rgba(rng.next() as f32, rng.next() as f32, 0.9, a).unwrap();
            let mut want = vec![0u8; (w * h * 4) as usize];
            for (k, p) in want.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *p = [(k % 5) as u8 * 20, 30, 60, 255];
            }
            let before = want.clone();
            let mut got = want.clone();
            let o =
                raster::Outline::ellipse_within(cx, cy, rx, ry, ts, w, h, raster::MAX_SOLID_SIDE);
            if let Some(o) = &o {
                raster::fill(
                    &mut geom::PixmapMut::from_bytes(&mut want, w, h).unwrap(),
                    o,
                    &raster::Paint::Solid(color),
                );
            }
            let mut pm = geom::PixmapMut::from_bytes(&mut got, w, h).unwrap();
            if star(&mut pm, (cx, cy, rx, ry), ts, color) {
                taken += 1;
                assert!(
                    o.is_some(),
                    "case {i}: drawn where the exact path takes another way"
                );
                assert!(got == want, "case {i}: rx {rx} ry {ry} at {cx},{cy}");
            } else {
                // Declined where the exact path draws (a box past [`DOT_SIDE`]), or where it
                // takes another way (off the pixmap).
                declined += usize::from(o.is_some());
                assert!(got == before, "case {i} declined but drew");
            }
        }
        println!("{taken} stars byte-identical, {declined} declined");
        assert!(taken > 20_000 && declined < taken / 20);
        // The circles' quarters mostly come from `crate::arc::quarter`'s own (trig-free) path.
        let (fast, slow) = crate::arc::FAST.get();
        println!("{fast} quarters trig-free, {slow} from to_cubics");
        assert!(fast > 60_000 && slow < fast / 2, "{fast} {slow}");
    }

    /// [`blend_solid`] is `crate::raster::blend` bit for bit: every coverage, opaque and
    /// translucent premultiplied colours (alpha 0 to 255 with every channel at most it, the
    /// extremes included), over random destinations.
    #[test]
    fn blend_solid_is_the_raster_blend() {
        let mut rng = Rng::new(22.5);
        let mut byte = || (rng.next() * 256.0) as u8;
        for a in 1..=255u8 {
            for k in 0..400 {
                let sa = match k % 4 {
                    0 => 255,
                    1 => 0,
                    _ => byte(),
                };
                let ch = |v: u8| if k % 7 == 0 { sa } else { v.min(sa) };
                let s = [ch(byte()), ch(byte()), ch(byte()), sa];
                let d = [byte(), byte(), byte(), byte()];
                let mut want = d;
                raster::blend(&mut want, s.map(u16::from), sa == 255, a);
                let got = blend_solid(
                    u32::from_le_bytes(d),
                    u32::from_le_bytes(s),
                    sa == 255,
                    u32::from(a),
                );
                assert_eq!(got.to_le_bytes(), want, "{s:?} over {d:?} at {a}");
            }
        }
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

    /// Radial ellipses fading at the rim, at random opacities (the table is the paint's at
    /// opacity 1, scaled per pixel), some with the nebula's glow: within a few levels of the
    /// exact path everywhere. Those not faint at the rim are declined, and draw nothing.
    #[test]
    fn faint_radial_ellipses_stay_close_to_the_exact_path() {
        let mut rng = Rng::new(7.0);
        let (w, h) = (160u32, 160u32);
        let (mut drawn, mut declined, mut worst, mut off) = (0, 0, 0, 0);
        let white = geom::Color::from_rgba(1.0, 1.0, 1.0, 0.9).unwrap();
        let star = |a: f32| geom::Color::from_rgba(1.0, 0.957, 0.91, a).unwrap();
        let glow = vec![(0.0, white), (0.12, star(0.35)), (1.0, star(0.0))];
        for i in 0..4000 {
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
            let stops = if i % 3 == 1 {
                glow.clone()
            } else {
                let Some(s) = random_stops(&mut rng, i % 4 != 0) else {
                    continue;
                };
                s
            };
            let op = if i % 2 == 0 {
                1.0
            } else {
                rng.range(0.05, 1.0) as f32
            };
            let (Some(g), Some(g1)) = (
                radial(&stops, op, gx, gy, gr),
                radial(&stops, 1.0, gx, gy, gr),
            ) else {
                continue;
            };
            let paint = raster::Paint::Radial(g);
            let raster::Paint::Radial(g) = &paint else {
                unreachable!()
            };
            let mut a = vec![0u8; (w * h * 4) as usize];
            for (k, p) in a.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *p = [6 + (k % 3) as u8 * 40, 4, 15, 255];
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
            if ellipse(&mut pb, cx, cy, r, ry, ts, g, || Some((g1, op))) {
                drawn += 1;
                off += usize::from(i % 5 == 0);
                let d = diff(&a, &b).0;
                assert!(d <= 4, "case {i}: worst {d}, r {r} ry {ry} op {op}");
                worst = worst.max(d);
            } else {
                declined += 1;
                assert!(b == before, "a declined ellipse drew");
            }
        }
        println!(
            "{drawn} radial ellipses drawn ({off} off-centre, worst {worst}), {declined} declined"
        );
        assert!(drawn > 400 && off > 20 && declined > 50);
    }

    /// The glow rows as they were before round 22 (the per-pixel `raster::blend` at the edges,
    /// `Unit::shade` then `over` inside, in `ellipse`'s closure): the reference [`rows`] and
    /// [`unit_span`] must match byte for byte.
    fn rows_reference(
        pm: &mut geom::PixmapMut,
        (l, t, bw, b): (usize, usize, usize, usize),
        shape: &Shape,
        g: &Radial,
        table: &Unit,
        baked: Option<&Table>,
        op: u32,
    ) {
        let one = |t: f32| match baked {
            Some(baked) => baked.one(t),
            None => table.shade(table.index(t), op),
        };
        let stride = pm.width() as usize;
        let px = pm.data_mut().as_chunks_mut::<4>().0;
        let mut runs = vec![0u8; bw + 2];
        let m = &g.ts;
        let (sx, ky) = (F4::splat(m.sx), F4::splat(m.ky));
        for py in t..b {
            let spans = shape.spans(py as u32);
            let full = full_range(&spans);
            let row_px = &mut px[py * stride + l..][..bw];
            let y = py as f32 + 0.5;
            let (row_x, row_y) = (y * m.kx + m.tx, y * m.sy + m.ty);
            let (lo, hi) = accumulate(&mut runs, &spans, full);
            let hi = hi.min(bw);
            for (k, (p, a)) in row_px[lo..hi].iter_mut().zip(&mut runs[lo..hi]).enumerate() {
                if *a != 0 {
                    let x = (l + lo + k) as f32 + 0.5;
                    let (nx, ny) = (x * m.sx + row_x, x * m.ky + row_y);
                    let s = one((nx * nx + ny * ny).sqrt());
                    raster::blend(p, s.to_le_bytes().map(u16::from), false, *a);
                    *a = 0;
                }
            }
            runs[bw] = 0;
            runs[bw + 1] = 0;
            let (fl, fr) = full;
            if fl >= fr {
                continue;
            }
            if let Some(baked) = baked {
                shade_span(&mut row_px[fl..fr], l + fl, y, g, baked, false);
                continue;
            }
            let x = (l + fl) as f32;
            let mut xs = F4::load(&[x + 0.5, x + 1.5, x + 2.5, x + 3.5]);
            let (rx4, ry4) = (F4::splat(row_x), F4::splat(row_y));
            let (quads, rest) = row_px[fl..fr].as_chunks_mut::<4>();
            let done = fl + quads.len() * 4;
            for q in quads {
                let (nx, ny) = (xs.mul(sx).add(rx4), xs.mul(ky).add(ry4));
                let i = nx
                    .mul(nx)
                    .add(ny.mul(ny))
                    .sqrt()
                    .min_num(F4::splat(1.0))
                    .mul(F4::splat(table.scale))
                    .add(F4::splat(0.5))
                    .to_array();
                for (p, i) in q.iter_mut().zip(i) {
                    let i = (i as i32 as usize).min(table.lut.len() - 1);
                    *p = over(table.shade(i, op), u32::from_le_bytes(*p)).to_le_bytes();
                }
                xs = xs.add(F4::splat(4.0));
            }
            for (k, p) in rest.iter_mut().enumerate() {
                let x = (l + done + k) as f32 + 0.5;
                let (nx, ny) = (x * m.sx + row_x, x * m.ky + row_y);
                *p = over(one((nx * nx + ny * ny).sqrt()), u32::from_le_bytes(*p)).to_le_bytes();
            }
        }
    }

    /// A pixmap's bytes: opaque (`alpha` off) or translucent premultiplied (each channel at
    /// most its alpha, zero alpha included).
    fn backdrop(rng: &mut Rng, w: u32, h: u32, opaque: bool) -> Vec<u8> {
        let mut v = vec![0u8; (w * h * 4) as usize];
        for p in v.as_chunks_mut::<4>().0 {
            let a = if opaque {
                255
            } else {
                (rng.next() * 256.0) as u8
            };
            let mut c = || ((rng.next() * 256.0) as u8).min(a);
            *p = [c(), c(), c(), a];
        }
        v
    }

    /// The pixmap sizes of the edge cases: 1 x 1, odd widths and heights, a phone's width.
    const SIZES: [(u32, u32); 9] = [
        (1, 1),
        (1, 5),
        (3, 1),
        (3, 3),
        (5, 7),
        (7, 5),
        (7, 9),
        (33, 17),
        (1179, 3),
    ];

    /// [`rows`] (with [`unit_span`] and the edge `blend_solid`) writes what the old per-pixel
    /// path ([`rows_reference`]) wrote, byte for byte: boxes from one pixel to the whole pixmap,
    /// touching each edge, on the sizes of [`SIZES`] and larger, below and above the size at
    /// which the table is made at the opacity (`baked`), over opaque and translucent pixels.
    #[test]
    fn glow_rows_match_the_old_path() {
        let mut rng = Rng::new(22.9);
        let mut cases = 0;
        let mut unbaked = 0;
        for i in 0..12_000 {
            let (w, h) = match i % 12 {
                k @ 0..9 => SIZES[k],
                9 => (64, 48),
                10 => (131, 70),
                _ => (97, 129),
            };
            let opaque = i % 2 == 0;
            // The box: anywhere inside, or flush with an edge (or two).
            let bw = 1 + (rng.next() * w as f64) as usize % w as usize;
            let bh = 1 + (rng.next() * h as f64) as usize % h as usize;
            let l = match i % 3 {
                0 => 0,
                1 => w as usize - bw,
                _ => (rng.next() * (w as usize - bw + 1) as f64) as usize,
            };
            let t = match i / 3 % 3 {
                0 => 0,
                1 => h as usize - bh,
                _ => (rng.next() * (h as usize - bh + 1) as f64) as usize,
            };
            // The ellipse within the box (its radii at least half a pixel, as `ellipse`'s).
            let ax = (bw as f32 * 0.5 * rng.range(0.6, 1.0) as f32).max(0.5);
            let ay = (bh as f32 * 0.5 * rng.range(0.6, 1.0) as f32).max(0.5);
            let (ex, ey) = (l as f32 + bw as f32 * 0.5, t as f32 + bh as f32 * 0.5);
            let Some(stops) = random_stops(&mut rng, i % 4 != 3) else {
                continue;
            };
            let gr = ax.max(ay) * rng.range(0.7, 1.4) as f32;
            let Some(g1) = radial(&stops, 1.0, ex, ey, gr) else {
                continue;
            };
            let Some(n) = entries(&g1) else { continue };
            let table = Unit::new(&g1, n);
            let op = match i % 5 {
                0 => 65536,
                1 => 0,
                _ => (rng.next() * 65536.0) as u32,
            };
            let baked = (i % 7 != 0).then(|| Table {
                lut: (0..n).map(|k| table.shade(k, op)).collect(),
                scale: table.scale,
            });
            // Mostly the unbaked path, which `unit_span` serves.
            let baked = if i % 3 == 0 { baked } else { None };
            unbaked += usize::from(baked.is_none());
            let shape = Shape {
                ex: ex - l as f32,
                ey,
                ax,
                inv_ay: 1.0 / ay,
            };
            let start = backdrop(&mut rng, w, h, opaque);
            let (mut got, mut want) = (start.clone(), start);
            let b = t + bh;
            rows(
                &mut geom::PixmapMut::from_bytes(&mut got, w, h).unwrap(),
                (l, t, bw, b),
                &shape,
                &g1,
                &table,
                baked.as_ref(),
                op,
            );
            rows_reference(
                &mut geom::PixmapMut::from_bytes(&mut want, w, h).unwrap(),
                (l, t, bw, b),
                &shape,
                &g1,
                &table,
                baked.as_ref(),
                op,
            );
            assert!(
                got == want,
                "case {i}: {w}x{h}, box {l},{t} {bw}x{bh}, op {op}, opaque {opaque}"
            );
            cases += 1;
        }
        assert!(cases > 5_000 && unbaked > 3_000, "{cases} {unbaked}");
    }

    /// [`ellipse`] on the edge-case sizes: where it draws, its bytes are the old path's (the
    /// same table, opacity and box through [`rows_reference`]); a box touching an edge is
    /// drawn, one crossing an edge is declined and leaves every byte as it was.
    #[test]
    fn glow_ellipses_at_the_edges() {
        let mut rng = Rng::new(22.11);
        let (mut drawn, mut declined, mut flush) = (0, 0, 0);
        for i in 0..40_000 {
            let (w, h) = match i % 11 {
                k @ 0..9 => SIZES[k],
                9 => (40, 31),
                _ => (64, 64),
            };
            let opaque = i % 2 == 0;
            let r = rng.range(0.5, 0.5 * w.min(h) as f64 + 2.0) as f32;
            let ry = if i % 3 == 0 {
                r * rng.range(0.6, 1.4) as f32
            } else {
                r
            };
            // Centred so the box touches the left, right, top or bottom edge, or is a little
            // past it, or is anywhere.
            let along = |rng: &mut Rng, n: u32, rad: f32| match (rng.next() * 5.0) as u32 {
                0 => rad,
                1 => n as f32 - rad,
                2 => rad - rng.range(0.05, 1.5) as f32,
                3 => n as f32 - rad + rng.range(0.05, 1.5) as f32,
                _ => rng.range(0.0, f64::from(n)) as f32,
            };
            let (cx, cy) = (along(&mut rng, w, r), along(&mut rng, h, ry));
            // A gradient gone to nothing before the rim (as the nebula's glows, which
            // `ellipse` needs): a colour at the centre, another part way, transparent from 0.7.
            let mut colour = |a: f32| {
                geom::Color::from_rgba(rng.next() as f32, rng.next() as f32, rng.next() as f32, a)
                    .unwrap()
            };
            let (a0, a1) = (if i % 2 == 0 { 1.0 } else { 0.6 }, 0.3);
            let stops = vec![
                (0.0, colour(a0)),
                (0.35, colour(a1)),
                (0.7, colour(0.0)),
                (1.0, colour(0.0)),
            ];
            let op = if i % 4 == 0 {
                1.0
            } else {
                rng.range(0.05, 1.0) as f32
            };
            let gr = r.max(ry) * 1.1;
            let (Some(g), Some(g1)) = (
                radial(&stops, op, cx, cy, gr),
                radial(&stops, 1.0, cx, cy, gr),
            ) else {
                continue;
            };
            let start = backdrop(&mut rng, w, h, opaque);
            let mut got = start.clone();
            let ts = geom::Transform::identity();
            let mut pm = geom::PixmapMut::from_bytes(&mut got, w, h).unwrap();
            let g1c = radial(&stops, 1.0, cx, cy, gr);
            if !ellipse(&mut pm, cx, cy, r, ry, ts, &g, || g1c.map(|g1| (g1, op))) {
                declined += 1;
                assert!(got == start, "case {i}: declined but drew");
                continue;
            }
            drawn += 1;
            let (l, t) = ((cx - r).floor() as usize, (cy - ry).floor() as usize);
            let (rr, b) = ((cx + r).ceil() as usize, (cy + ry).ceil() as usize);
            assert!(
                rr <= w as usize && b <= h as usize,
                "case {i}: drew past the pixmap"
            );
            flush += usize::from(l == 0 || t == 0 || rr == w as usize || b == h as usize);
            let n = entries(&g1).unwrap();
            let table = Unit::new(&g1, n);
            let op = (op.clamp(0.0, 1.0) * 65536.0 + 0.5) as u32;
            let bw = rr - l;
            let baked = (bw * (b - t) >= 4 * table.lut.len()).then(|| Table {
                lut: (0..table.lut.len()).map(|k| table.shade(k, op)).collect(),
                scale: table.scale,
            });
            let shape = Shape {
                ex: cx - l as f32,
                ey: cy,
                ax: r,
                inv_ay: 1.0 / ry,
            };
            let mut want = start;
            rows_reference(
                &mut geom::PixmapMut::from_bytes(&mut want, w, h).unwrap(),
                (l, t, bw, b),
                &shape,
                &g,
                &table,
                baked.as_ref(),
                op,
            );
            assert!(got == want, "case {i}: {w}x{h}, r {r} ry {ry} at {cx},{cy}");
        }
        println!("{drawn} glows drawn ({flush} flush with an edge), {declined} declined");
        assert!(
            drawn > 500 && flush > 200 && declined > 500,
            "{drawn} {flush} {declined}"
        );
    }

    /// [`star`] on the edge-case sizes: a star at each corner, flush with or past an edge, and
    /// one wider than the pixmap. Where it draws, the bytes are `crate::raster::fill`'s of
    /// `ellipse_within`'s outline; where it declines, nothing changes.
    #[test]
    fn stars_at_the_edges() {
        let mut rng = Rng::new(22.13);
        let (mut taken, mut declined, mut wide) = (0, 0, 0);
        for i in 0..40_000 {
            let (w, h) = match i % 10 {
                k @ 0..9 => SIZES[k],
                _ => (24, 23),
            };
            let opaque = i % 2 == 0;
            let r = match i % 4 {
                // Wider than the pixmap.
                0 => w.max(h) as f32 * rng.range(0.55, 1.5) as f32,
                _ => 0.05 + 3.0 * rng.next() as f32,
            };
            let ry = if i % 3 == 0 {
                r * rng.range(0.5, 1.5) as f32
            } else {
                r
            };
            let (cx, cy) = match i / 4 % 3 {
                // A corner.
                0 => (
                    if rng.next() < 0.5 { 0.0 } else { w as f32 },
                    if rng.next() < 0.5 { 0.0 } else { h as f32 },
                ),
                // Near a corner, a little in or out.
                1 => (
                    rng.range(-1.0, 1.0) as f32 + if i % 2 == 0 { 0.0 } else { w as f32 },
                    rng.range(-1.0, 1.0) as f32 + if i % 3 == 0 { 0.0 } else { h as f32 },
                ),
                _ => (
                    rng.range(-0.5, f64::from(w) + 0.5) as f32,
                    rng.range(-0.5, f64::from(h) + 0.5) as f32,
                ),
            };
            let (cx, cy) = ((cx * 100.0).round() / 100.0, (cy * 100.0).round() / 100.0);
            let a = if i % 3 == 0 { 1.0 } else { rng.next() as f32 };
            let color =
                geom::Color::from_rgba(rng.next() as f32, rng.next() as f32, 0.9, a).unwrap();
            let ts = geom::Transform::identity();
            let start = backdrop(&mut rng, w, h, opaque);
            let mut want = start.clone();
            let o =
                raster::Outline::ellipse_within(cx, cy, r, ry, ts, w, h, raster::MAX_SOLID_SIDE);
            if let Some(o) = &o {
                raster::fill(
                    &mut geom::PixmapMut::from_bytes(&mut want, w, h).unwrap(),
                    o,
                    &raster::Paint::Solid(color),
                );
            }
            let mut got = start.clone();
            let mut pm = geom::PixmapMut::from_bytes(&mut got, w, h).unwrap();
            wide += usize::from(2.0 * r > w as f32);
            if star(&mut pm, (cx, cy, r, ry), ts, color) {
                taken += 1;
                assert!(
                    o.is_some(),
                    "case {i}: drawn where the exact path takes another way"
                );
                assert!(got == want, "case {i}: {w}x{h}, r {r} ry {ry} at {cx},{cy}");
            } else {
                declined += 1;
                assert!(got == start, "case {i}: declined but drew");
            }
        }
        println!(
            "{taken} stars at the edges byte-identical, {declined} declined ({wide} wider than the pixmap)"
        );
        assert!(
            taken > 2_000 && declined > 2_000 && wide > 5_000,
            "{taken} {declined} {wide}"
        );
    }

    /// [`blend_solid`] with a translucent destination rule (`opaque` false) and an opaque
    /// source (alpha 255), as [`rows`] calls it on a glow's edge pixels when the shaded colour
    /// is opaque: `crate::raster::blend` bit for bit at every coverage.
    #[test]
    fn blend_solid_opaque_source_not_flagged() {
        let mut rng = Rng::new(22.17);
        let mut byte = || (rng.next() * 256.0) as u8;
        for a in 0..=255u8 {
            for _ in 0..300 {
                let s = [byte(), byte(), byte(), 255];
                let d = [byte(), byte(), byte(), byte()];
                let mut want = d;
                raster::blend(&mut want, s.map(u16::from), false, a);
                let got = blend_solid(
                    u32::from_le_bytes(d),
                    u32::from_le_bytes(s),
                    false,
                    u32::from(a),
                );
                assert_eq!(got.to_le_bytes(), want, "{s:?} over {d:?} at {a}");
            }
        }
    }
}
