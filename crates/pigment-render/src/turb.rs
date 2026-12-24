//! SVG feTurbulence (the spec's reference algorithm, as resvg implements it), evaluated for all four
//! colour channels at once. The four channels share the lattice lookups and differ only in their
//! gradient tables, so one call does the work of four with `[f32; 4]` lanes the compiler vectorises.

const RAND_M: i32 = 2147483647;
const RAND_A: i32 = 16807;
const B_SIZE: usize = 0x100;
const B_LEN: usize = B_SIZE + B_SIZE + 2;
const BM: i32 = 0xff;
const PERLIN_N: f64 = 4096.0;

/// The spec's generator step, `RAND_A seed mod RAND_M`, for `seed` in `1..RAND_M` (the only seeds
/// `lattice` makes). The spec computes it with Schrage's method (`seed % 127773` and
/// `seed / 127773`); since `RAND_M` is `2^31 - 1`, folding the 46-bit product's high bits onto its
/// low 31 gives the same value without a division (the test below checks every seed).
fn random(seed: i32) -> i32 {
    debug_assert!((1..RAND_M).contains(&seed), "seed {seed}");
    let x = RAND_A as u64 * seed as u64;
    let r = (x & RAND_M as u64) + (x >> 31);
    (if r >= RAND_M as u64 {
        r - RAND_M as u64
    } else {
        r
    }) as i32
}

#[derive(Clone, Copy)]
pub struct Stitch {
    pub width: i32,
    pub height: i32,
    pub wrap_x: i32,
    pub wrap_y: i32,
}

pub struct Axis {
    lo: Vec<u16>,
    hi: Vec<u16>,
    r: Vec<f32>,
    s: Vec<f32>,
    /// x only: where each run of samples in one lattice column (the same `lo` and `hi`) starts,
    /// in order, from 0. For [`Turbulence::row_sums`].
    starts: Vec<u32>,
}

/// What [`Turbulence::row_lanes`] keeps between rows that share a lattice row: per channel and
/// octave, the lattice row it was made for and, per run of samples in one lattice column, the
/// gradients at the run's four corners and the differences made from them. One per set of
/// x tables.
#[derive(Default)]
pub struct RowCache {
    /// Index `c * octaves + o`.
    per: Vec<Option<Slot>>,
}

/// The lattice row `(by0, by1)` and each run's [`Corners`] there.
type Slot = ((u16, u16), Vec<Corners>);

/// One run's corner values in f64, as `row_sums` makes them: `gx00`, `gx01 - gx00`, `gx10`,
/// `gx11`, `gy00`, `gy01`, `gy10`, `gy11`, `d0 = gx10 - gx00` and `d1 - d0`.
type Corners = [f64; 10];

/// `row_sums`' coefficients `p0`, `p1`, `q0` and `q1` for one channel and run, from its
/// [`Corners`] in a row at `ry0`, `ry1 = ry0 - 1` and fade `sy`, with the octave's weight `inv`:
/// the same operations on the same values. `None` (not met: the corners are made for every run)
/// gives zeros.
#[inline(always)]
fn coefs(c: Option<&Corners>, (ry0, ry1, sy, inv): (f64, f64, f64, f64)) -> [f32; 4] {
    let [gx00, dgx, gx10, gx11, gy00, gy01, gy10, gy11, d0, dd] = c.copied().unwrap_or_default();
    let (u0, u1) = (ry0 * gy00, ry1 * gy01);
    let (e0, e1) = (ry0 * gy10 - gx10 - u0, ry1 * gy11 - gx11 - u1);
    [
        ((u0 + sy * (u1 - u0)) * inv) as f32,
        ((gx00 + sy * dgx) * inv) as f32,
        ((e0 + sy * (e1 - e0)) * inv) as f32,
        ((d0 + sy * dd) * inv) as f32,
    ]
}

pub struct Turbulence {
    sel: [u16; B_LEN],
    gx: [[f32; 4]; B_LEN],
    gy: [[f32; 4]; B_LEN],
}

/// The permutation table and the four channels' f64 gradient tables, as the spec builds them.
type Lattice = ([u16; B_LEN], Vec<[[f64; 2]; B_LEN]>);

// Indexed loops kept to mirror the spec's reference code.
#[allow(clippy::needless_range_loop)]
fn lattice(seed: i32) -> Lattice {
    let mut seed = seed;
    if seed <= 0 {
        seed = -seed % (RAND_M - 1) + 1;
    }
    if seed > RAND_M - 1 {
        seed = RAND_M - 1;
    }
    let mut sel = [0u16; B_LEN];
    let mut g = vec![[[0f64; 2]; B_LEN]; 4];
    for k in 0..4 {
        for i in 0..B_SIZE {
            sel[i] = i as u16;
            for j in 0..2 {
                seed = random(seed);
                g[k][i][j] = ((seed % (2 * B_SIZE as i32)) - B_SIZE as i32) as f64 / B_SIZE as f64;
            }
            let s = (g[k][i][0] * g[k][i][0] + g[k][i][1] * g[k][i][1]).sqrt();
            g[k][i][0] /= s;
            g[k][i][1] /= s;
        }
    }
    for i in (1..B_SIZE).rev() {
        let k = sel[i];
        seed = random(seed);
        let j = (seed % B_SIZE as i32) as usize;
        sel[i] = sel[j];
        sel[j] = k;
    }
    for i in 0..B_SIZE + 2 {
        sel[B_SIZE + i] = sel[i];
        for gk in g.iter_mut() {
            gk[B_SIZE + i] = gk[i];
        }
    }
    (sel, g)
}

impl Turbulence {
    pub fn new(seed: i32) -> Self {
        let (sel, g) = lattice(seed);
        let mut gx = [[0f32; 4]; B_LEN];
        let mut gy = [[0f32; 4]; B_LEN];
        for i in 0..B_LEN {
            for k in 0..4 {
                gx[i][k] = g[k][i][0] as f32;
                gy[i][k] = g[k][i][1] as f32;
            }
        }
        Turbulence { sel, gx, gy }
    }

    /// Whether channel `c`'s gradients are all finite (a lattice point whose two random
    /// components are both 0 normalises to NaN).
    pub fn finite(&self, c: usize) -> bool {
        self.gx
            .iter()
            .zip(&self.gy)
            .all(|(x, y)| x[c].is_finite() && y[c].is_finite())
    }

    #[inline(always)]
    fn noise4(&self, x: f64, y: f64, stitch: &Option<Stitch>) -> [f32; 4] {
        let t = x + PERLIN_N;
        let mut bx0 = t as i32;
        let mut bx1 = bx0.wrapping_add(1);
        let rx0 = (t - bx0 as f64) as f32;
        let rx1 = rx0 - 1.0;
        let t = y + PERLIN_N;
        let mut by0 = t as i32;
        let mut by1 = by0.wrapping_add(1);
        let ry0 = (t - by0 as f64) as f32;
        let ry1 = ry0 - 1.0;
        if let Some(s) = stitch {
            if bx0 >= s.wrap_x {
                bx0 = bx0.wrapping_sub(s.width);
            }
            if bx1 >= s.wrap_x {
                bx1 = bx1.wrapping_sub(s.width);
            }
            if by0 >= s.wrap_y {
                by0 = by0.wrapping_sub(s.height);
            }
            if by1 >= s.wrap_y {
                by1 = by1.wrapping_sub(s.height);
            }
        }
        let (bx0, bx1, by0, by1) = (
            (bx0 & BM) as usize,
            (bx1 & BM) as usize,
            (by0 & BM) as usize,
            (by1 & BM) as usize,
        );
        // bx*, by* are masked to 0..=255 and `sel` holds values 0..=255, so every index below is
        // at most 510 < B_LEN.
        let sel = |k: usize| self.sel[k] as usize;
        let i = sel(bx0);
        let j = sel(bx1);
        let (b00, b10, b01, b11) = (sel(i + by0), sel(j + by0), sel(i + by1), sel(j + by1));
        let sx = rx0 * rx0 * (3.0 - 2.0 * rx0);
        let sy = ry0 * ry0 * (3.0 - 2.0 * ry0);
        let g = |b: usize| (&self.gx[b], &self.gy[b]);
        let (gx00, gy00) = g(b00);
        let (gx10, gy10) = g(b10);
        let (gx01, gy01) = g(b01);
        let (gx11, gy11) = g(b11);
        let mut out = [0f32; 4];
        for k in 0..4 {
            let u = rx0 * gx00[k] + ry0 * gy00[k];
            let v = rx1 * gx10[k] + ry0 * gy10[k];
            let a = u + sx * (v - u);
            let u = rx0 * gx01[k] + ry1 * gy01[k];
            let v = rx1 * gx11[k] + ry1 * gy11[k];
            let b = u + sx * (v - u);
            out[k] = a + sy * (b - a);
        }
        out
    }

    /// Turbulence sum for all four channels at user-space point (x, y): `turb4` with f32 inputs,
    /// widened to f64 for the lattice arithmetic.
    #[inline]
    pub fn sample(
        &self,
        x: f32,
        y: f32,
        freq: [f32; 2],
        octaves: u32,
        fractal: bool,
        stitch: Option<Stitch>,
    ) -> [f32; 4] {
        self.turb4(
            x as f64,
            y as f64,
            (freq[0] as f64, freq[1] as f64),
            octaves,
            fractal,
            stitch,
        )
    }

    /// Turbulence sum for all four channels at user-space point (x, y).
    #[inline]
    pub fn turb4(
        &self,
        x: f64,
        y: f64,
        freq: (f64, f64),
        octaves: u32,
        fractal: bool,
        stitch: Option<Stitch>,
    ) -> [f32; 4] {
        let mut stitch = stitch;
        let mut x = x * freq.0;
        let mut y = y * freq.1;
        let mut ratio = 1.0f32;
        let mut sum = [0f32; 4];
        for _ in 0..octaves {
            let n = self.noise4(x, y, &stitch);
            let inv = 1.0 / ratio;
            for k in 0..4 {
                sum[k] += if fractal { n[k] } else { n[k].abs() } * inv;
            }
            x *= 2.0;
            y *= 2.0;
            ratio *= 2.0;
            if let Some(s) = stitch.as_mut() {
                s.width = s.width.wrapping_mul(2);
                s.wrap_x = s.wrap_x.wrapping_mul(2).wrapping_sub(PERLIN_N as i32);
                s.height = s.height.wrapping_mul(2);
                s.wrap_y = s.wrap_y.wrapping_mul(2).wrapping_sub(PERLIN_N as i32);
            }
        }
        sum
    }

    /// The u8 RGBA that resvg's feTurbulence writes for one pixel (before premultiplying).
    #[inline]
    pub fn pixel(
        &self,
        x: f64,
        y: f64,
        freq: (f64, f64),
        octaves: u32,
        fractal: bool,
        stitch: Option<Stitch>,
    ) -> [u8; 4] {
        let s = self.turb4(x, y, freq, octaves, fractal, stitch);
        let mut out = [0u8; 4];
        for k in 0..4 {
            let n = if fractal {
                (s[k] * 255.0 + 255.0) / 2.0
            } else {
                s[k] * 255.0
            };
            out[k] = (n.clamp(0.0, 255.0) + 0.5) as u8;
        }
        out
    }

    /// Precomputes, for one axis and every octave, the lattice cell and fade weights of each sample
    /// coordinate. On a grid, x terms repeat down every column and y terms along every row, so the
    /// per-sample work drops to the lattice hashes and the gradient dot products.
    /// For x the stored cell is already `sel[bx]`; for y it is the raw `by`.
    pub fn axis(&self, coords: &[f64], freq: f64, octaves: u32, is_x: bool) -> Vec<Axis> {
        (0..octaves)
            .map(|o| {
                let f = freq * 1u64.wrapping_shl(o) as f64;
                let mut a = Axis {
                    lo: Vec::with_capacity(coords.len()),
                    hi: Vec::with_capacity(coords.len()),
                    r: Vec::with_capacity(coords.len() + 3),
                    s: Vec::with_capacity(coords.len() + 3),
                    starts: Vec::new(),
                };
                for &c in coords {
                    let t = c * f + PERLIN_N;
                    let b0 = t as i32;
                    let r = (t - b0 as f64) as f32;
                    let (b0, b1) = ((b0 & BM) as usize, (b0.wrapping_add(1) & BM) as usize);
                    if is_x {
                        a.lo.push(self.sel[b0]);
                        a.hi.push(self.sel[b1]);
                    } else {
                        a.lo.push(b0 as u16);
                        a.hi.push(b1 as u16);
                    }
                    a.r.push(r);
                    a.s.push(r * r * (3.0 - 2.0 * r));
                }
                // Room for whole groups of four samples: `row_lanes` reads `r` and `s` four at a
                // time.
                a.r.extend_from_slice(&[0.0; 3]);
                a.s.extend_from_slice(&[0.0; 3]);
                if is_x {
                    for k in 0..a.lo.len() {
                        if k == 0 || (a.lo[k], a.hi[k]) != (a.lo[k - 1], a.hi[k - 1]) {
                            a.starts.push(k as u32);
                        }
                    }
                }
                a
            })
            .collect()
    }

    /// Turbulence sum for all four channels at grid sample (xi, yj), from `axis` tables.
    #[inline(always)]
    pub fn sum_at<const FRACTAL: bool>(
        &self,
        xa: &[Axis],
        ya: &[Axis],
        xi: usize,
        yj: usize,
    ) -> [f32; 4] {
        use crate::simd::F4;
        let mut sum = F4::splat(0.0);
        let mut inv = 1.0f32;
        for (xo, yo) in xa.iter().zip(ya) {
            // Tables are built for these xi/yj; lattice indices are < 511 < B_LEN.
            let i = xo.lo[xi] as usize;
            let j = xo.hi[xi] as usize;
            let by0 = yo.lo[yj] as usize;
            let by1 = yo.hi[yj] as usize;
            let rx0 = xo.r[xi];
            let ry0 = yo.r[yj];
            let sx = F4::splat(xo.s[xi]);
            let sy = F4::splat(yo.s[yj]);
            let (vrx0, vrx1, vry0, vry1) = (
                F4::splat(rx0),
                F4::splat(rx0 - 1.0),
                F4::splat(ry0),
                F4::splat(ry0 - 1.0),
            );
            let sel = |k: usize| self.sel[k] as usize;
            let (b00, b10, b01, b11) = (sel(i + by0), sel(j + by0), sel(i + by1), sel(j + by1));
            let gx = |b: usize| F4::load(&self.gx[b]);
            let gy = |b: usize| F4::load(&self.gy[b]);
            let u = vrx0.mul(gx(b00)).add(vry0.mul(gy(b00)));
            let v = vrx1.mul(gx(b10)).add(vry0.mul(gy(b10)));
            let a = u.add(sx.mul(v.sub(u)));
            let u = vrx0.mul(gx(b01)).add(vry1.mul(gy(b01)));
            let v = vrx1.mul(gx(b11)).add(vry1.mul(gy(b11)));
            let b = u.add(sx.mul(v.sub(u)));
            let n = a.add(sy.mul(b.sub(a)));
            let n = if FRACTAL { n } else { n.abs() };
            sum = sum.add(n.mul(F4::splat(inv)));
            inv *= 0.5;
        }
        sum.to_array()
    }

    /// [`Self::sum_at`] for grid samples `range` of row `yj`, into `out[range]` (the rest of
    /// `out` is left alone): the same function to f32 rounding (within 1e-5, checked by
    /// `tests/turb_rows.rs`), evaluated as a piecewise polynomial along the row.
    ///
    /// Inside one lattice cell, with the row's `ry0` and fade `sy` fixed, the noise along x is
    /// `n = P(rx) + sx Q(rx)`, `P` and `Q` linear in `rx` (the lerp across y of the two dot
    /// products' lerp across x, regrouped): four coefficients per channel that stay the same over
    /// the run of samples in that cell. They are made once per run and octave (in f64, with the
    /// octave's weight `1 / 2^o` folded in, exact as a power of two), from the lattice hashes and
    /// gradients `sum_at` looks up at every sample; then each sample costs three multiplies and
    /// three adds for the four channels at once. Worth it where a lattice cell spans several
    /// samples; where it spans about one the per-run setup costs more than it saves.
    pub fn row_sums<const FRACTAL: bool>(
        &self,
        xa: &[Axis],
        ya: &[Axis],
        yj: usize,
        range: std::ops::Range<usize>,
        out: &mut [[f32; 4]],
    ) {
        use crate::simd::F4;
        if range.is_empty() {
            return;
        }
        out[range.clone()].fill([0.0; 4]);
        let mut inv = 1.0f64;
        for (xo, yo) in xa.iter().zip(ya) {
            // Tables are built for these samples; lattice indices are < 511 < B_LEN.
            let (by0, by1) = (yo.lo[yj] as usize, yo.hi[yj] as usize);
            let ry0 = yo.r[yj];
            let (ry1, ry0, sy) = (f64::from(ry0 - 1.0), f64::from(ry0), f64::from(yo.s[yj]));
            let starts = &xo.starts;
            // The run holding the range's first sample, and those after it.
            let first = starts.partition_point(|&s| s as usize <= range.start) - 1;
            for (k, &s0) in starts.iter().enumerate().skip(first) {
                let s0 = (s0 as usize).max(range.start);
                if s0 >= range.end {
                    break;
                }
                let s1 = starts
                    .get(k + 1)
                    .map_or(range.end, |&e| (e as usize).min(range.end));
                let (i, j) = (xo.lo[s0] as usize, xo.hi[s0] as usize);
                let sel = |k: usize| self.sel[k] as usize;
                let (b00, b10, b01, b11) = (sel(i + by0), sel(j + by0), sel(i + by1), sel(j + by1));
                let (mut p0, mut p1, mut q0, mut q1) = ([0f32; 4], [0f32; 4], [0f32; 4], [0f32; 4]);
                for c in 0..4 {
                    let gx = |b: usize| f64::from(self.gx[b][c]);
                    let gy = |b: usize| f64::from(self.gy[b][c]);
                    let (gx00, gx10, gx01, gx11) = (gx(b00), gx(b10), gx(b01), gx(b11));
                    let (gy00, gy10, gy01, gy11) = (gy(b00), gy(b10), gy(b01), gy(b11));
                    // u = rx gx + ry gy at the cell's left corners, v at its right ones (rx - 1).
                    let (d0, d1) = (gx10 - gx00, gx11 - gx01);
                    let (e0, e1) = (
                        ry0 * gy10 - gx10 - ry0 * gy00,
                        ry1 * gy11 - gx11 - ry1 * gy01,
                    );
                    let (u0, u1) = (ry0 * gy00, ry1 * gy01);
                    p1[c] = ((gx00 + sy * (gx01 - gx00)) * inv) as f32;
                    p0[c] = ((u0 + sy * (u1 - u0)) * inv) as f32;
                    q1[c] = ((d0 + sy * (d1 - d0)) * inv) as f32;
                    q0[c] = ((e0 + sy * (e1 - e0)) * inv) as f32;
                }
                let (p0, p1, q0, q1) = (F4::load(&p0), F4::load(&p1), F4::load(&q0), F4::load(&q1));
                let (r, s) = (&xo.r[s0..s1], &xo.s[s0..s1]);
                for ((o, &rx), &sx) in out[s0..s1].iter_mut().zip(r).zip(s) {
                    let (rx, sx) = (F4::splat(rx), F4::splat(sx));
                    let n = p0.add(p1.mul(rx)).add(sx.mul(q0.add(q1.mul(rx))));
                    let n = if FRACTAL { n } else { n.abs() };
                    *o = F4::load(o).add(n).to_array();
                }
            }
            inv *= 0.5;
        }
    }

    /// [`Self::row_sums`] for the channels `chans` only, with four neighbouring samples of one
    /// channel in the SIMD lanes instead of the four channels of one sample: into `out[c][range]`
    /// for each `c` in `chans`, the same bits as `row_sums` (the same coefficients, made the same
    /// way, and the same products and sums per sample; `tests/turb_rows.rs`). Every other value
    /// of `out` is left alone. Each `out[c]` of `chans` must hold `range.end` rounded up to a
    /// multiple of 4 values, and the tables come from [`Self::axis`], which pads them to that.
    ///
    /// Channels are 0 to 3; the first four of `chans` are made. A run of samples in one lattice
    /// cell covers the whole groups of four inside it with its own coefficients. A group that
    /// several runs share is evaluated once, each lane with its own run's coefficients (picked
    /// lane by lane), and only its lanes inside `range` are written. The first octave adds to 0,
    /// so what `out` held before never enters the arithmetic (a shared group's row is loaded only
    /// to keep its lanes outside `range`). With no octaves the range is set to 0. One copy for both kinds of noise (`fractal`):
    /// turbulence's `abs` is the sign bit cleared, fractal noise keeps every bit.
    #[allow(clippy::too_many_arguments)]
    pub fn row_lanes(
        &self,
        xa: &[Axis],
        ya: &[Axis],
        yj: usize,
        range: std::ops::Range<usize>,
        chans: &[usize],
        out: &mut [Vec<f32>; 4],
        cache: &mut RowCache,
        fractal: bool,
    ) {
        use crate::simd::lanes::M4;
        let fold = M4::splat(if fractal { !0 } else { 0x7fff_ffff });
        if range.is_empty() || chans.is_empty() {
            return;
        }
        let octaves = xa.len().min(ya.len());
        if octaves == 0 {
            // No octaves: the sums are 0, as `row_sums` gives.
            for &c in chans.iter().take(4) {
                out[c][range.clone()].fill(0.0);
            }
            return;
        }
        if cache.per.len() < 4 * octaves {
            cache.per.resize_with(4 * octaves, || None);
        }
        for &c in chans.iter().take(4) {
            debug_assert!(c < 4, "channel {c}");
            self.lanes(xa, ya, yj, range.clone(), c, &mut out[c], cache, fold);
        }
    }

    /// Fills `slot` with channel `c`'s [`Corners`] for every run of `xo` in lattice row `key`,
    /// unless it holds them already.
    #[inline(never)]
    fn corners(&self, xo: &Axis, key: (u16, u16), c: usize, slot: &mut Option<Slot>) {
        let starts = &xo.starts;
        if slot
            .as_ref()
            .is_some_and(|(k, v)| *k == key && v.len() == starts.len())
        {
            return;
        }
        let (by0, by1) = (key.0 as usize, key.1 as usize);
        let sel = |k: usize| self.sel[k] as usize;
        let runs = starts
            .iter()
            .map(|&s0| {
                let (i, j) = (xo.lo[s0 as usize] as usize, xo.hi[s0 as usize] as usize);
                let (b00, b10, b01, b11) = (sel(i + by0), sel(j + by0), sel(i + by1), sel(j + by1));
                let gx = |b: usize| f64::from(self.gx[b][c]);
                let gy = |b: usize| f64::from(self.gy[b][c]);
                let (gx00, gx10, gx01, gx11) = (gx(b00), gx(b10), gx(b01), gx(b11));
                let (d0, d1) = (gx10 - gx00, gx11 - gx01);
                [
                    gx00,
                    gx01 - gx00,
                    gx10,
                    gx11,
                    gy(b00),
                    gy(b01),
                    gy(b10),
                    gy(b11),
                    d0,
                    d1 - d0,
                ]
            })
            .collect();
        *slot = Some((key, runs));
    }

    /// [`Self::row_lanes`] for channel `c`, into its row `out`.
    #[allow(clippy::too_many_arguments)]
    fn lanes(
        &self,
        xa: &[Axis],
        ya: &[Axis],
        yj: usize,
        range: std::ops::Range<usize>,
        c: usize,
        out: &mut [f32],
        cache: &mut RowCache,
        fold: crate::simd::lanes::M4,
    ) {
        use crate::simd::lanes::{M4, V4};
        let octaves = xa.len().min(ya.len());
        let out = out.as_chunks_mut::<4>().0;
        let zero = V4::splat(0.0);
        let mut inv = 1.0f64;
        for (o, (xo, yo)) in xa.iter().zip(ya).enumerate() {
            // Tables are built for these samples; lattice indices are < 511 < B_LEN.
            let key = (yo.lo[yj], yo.hi[yj]);
            let ry0 = yo.r[yj];
            let (ry1, ry0, sy) = (f64::from(ry0 - 1.0), f64::from(ry0), f64::from(yo.s[yj]));
            let starts = &xo.starts;
            let slot = &mut cache.per[c * octaves + o];
            self.corners(xo, key, c, slot);
            let corners = slot.as_ref().map_or(&[][..], |(_, v)| &v[..]);
            // The first octave adds to 0 instead of to what the row held.
            let first = o == 0;
            let (rs, ss) = (xo.r.as_chunks::<4>().0, xo.s.as_chunks::<4>().0);
            let n = |c: &[V4; 4], rx: V4, sx: V4| {
                c[0].add(c[1].mul(rx))
                    .add(sx.mul(c[2].add(c[3].mul(rx))))
                    .keep(fold)
            };
            // Group `g` with each lane's coefficients `cf`, into the lanes of `range` only.
            let flush = |out: &mut [[f32; 4]], g: usize, cf: &[V4; 4]| {
                let m = M4::within(
                    range.start as i32 - (g * 4) as i32,
                    range.end as i32 - (g * 4) as i32,
                );
                let (rx, sx) = (V4::load(&rs[g]), V4::load(&ss[g]));
                let old = V4::load(&out[g]);
                let base = if first { zero } else { old };
                base.add(n(cf, rx, sx)).select(m, old).store(&mut out[g]);
            };
            // A group that runs share, while one is open: each lane's coefficients so far.
            let mut pend = [zero; 4];
            let mut open = false;
            let k0 = starts.partition_point(|&s| s as usize <= range.start) - 1;
            for (k, &s0) in starts.iter().enumerate().skip(k0) {
                let s0 = (s0 as usize).max(range.start);
                if s0 >= range.end {
                    break;
                }
                let s1 = starts
                    .get(k + 1)
                    .map_or(range.end, |&e| (e as usize).min(range.end));
                // The run's coefficients. Made through `array::from_fn`: with rustc 1.99.1, the
                // same values made in place measured about 0.3 ms slower per nebula frame in WASM
                // (V8), with the same group loop, so this form stays. Re-measure after a
                // toolchain change.
                let cf: [[V4; 4]; 1] = std::array::from_fn(|_| {
                    coefs(corners.get(k), (ry0, ry1, sy, inv)).map(V4::splat)
                });
                let cf = cf[0];
                let mut a = s0 / 4;
                if !s0.is_multiple_of(4) {
                    // The run starts inside group `a`: the group's lanes from `s0` on are the
                    // run's. It is written once the run that ends it is in.
                    if open {
                        let m = M4::within(s0 as i32 - (a * 4) as i32, 4);
                        for (p, &c) in pend.iter_mut().zip(&cf) {
                            *p = c.select(m, *p);
                        }
                    } else {
                        pend = cf;
                        open = true;
                    }
                    if s1 < (a + 1) * 4 {
                        continue;
                    }
                    flush(out, a, &pend);
                    open = false;
                    a += 1;
                }
                // Whole groups `a..z`.
                let z = s1 / 4;
                let (rz, sz) = (&rs[a.min(z)..z], &ss[a.min(z)..z]);
                let os = &mut out[a.min(z)..z];
                for g in 0..rz.len().min(sz.len()) {
                    let (rx, sx) = (V4::load(&rz[g]), V4::load(&sz[g]));
                    let Some(o) = os.get_mut(g) else { continue };
                    let base = if first { zero } else { V4::load(o) };
                    base.add(n(&cf, rx, sx)).store(o);
                }
                // The run ends inside group `z`: it starts the next shared group.
                if !s1.is_multiple_of(4) {
                    pend = cf;
                    open = true;
                }
            }
            if open {
                flush(out, (range.end - 1) / 4, &pend);
            }
            inv *= 0.5;
        }
    }

    /// Stitch setup and adjusted base frequency for a stitched tile, exactly as resvg does it.
    pub fn stitch_for(tile_w: f64, tile_h: f64, freq: (f64, f64)) -> ((f64, f64), Stitch) {
        let adj = |f: f64, size: f64| {
            if f == 0.0 {
                return f;
            }
            let lo = (size * f).floor() / size;
            let hi = (size * f).ceil() / size;
            if f / lo < hi / f { lo } else { hi }
        };
        let fx = adj(freq.0, tile_w);
        let fy = adj(freq.1, tile_h);
        let width = (tile_w * fx + 0.5) as i32;
        let height = (tile_h * fy + 0.5) as i32;
        // The tile starts at (0, 0) here.
        let wrap_x = (PERLIN_N + width as f64) as i32;
        let wrap_y = (PERLIN_N + height as f64) as i32;
        (
            (fx, fy),
            Stitch {
                width,
                height,
                wrap_x,
                wrap_y,
            },
        )
    }
}

/// Straight f64 port of resvg's per-channel turbulence (no stitching). The reference the
/// four-lane f32 kernel is tested against; not meant for rendering.
#[doc(hidden)]
pub struct ReferenceTurbulence {
    sel: [u16; B_LEN],
    g: Vec<[[f64; 2]; B_LEN]>,
}

impl ReferenceTurbulence {
    pub fn new(seed: i32) -> Self {
        let (sel, g) = lattice(seed);
        ReferenceTurbulence { sel, g }
    }

    /// Turbulence sum for one channel at user-space point (x, y), all in f64.
    pub fn sample(&self, ch: usize, x: f64, y: f64, freq: f64, octaves: u32, fractal: bool) -> f64 {
        let noise2 = |x: f64, y: f64| -> f64 {
            let t = x + PERLIN_N;
            let bx0 = (t as i32 & BM) as usize;
            let bx1 = ((t as i32 + 1) & BM) as usize;
            let rx0 = t - t as i64 as f64;
            let rx1 = rx0 - 1.0;
            let t = y + PERLIN_N;
            let by0 = (t as i32 & BM) as usize;
            let by1 = ((t as i32 + 1) & BM) as usize;
            let ry0 = t - t as i64 as f64;
            let ry1 = ry0 - 1.0;
            let i = self.sel[bx0] as usize;
            let j = self.sel[bx1] as usize;
            let g = &self.g[ch];
            let sc = |t: f64| t * t * (3.0 - 2.0 * t);
            let lerp = |t: f64, a: f64, b: f64| a + t * (b - a);
            let (sx, sy) = (sc(rx0), sc(ry0));
            let q = g[self.sel[i + by0] as usize];
            let u = rx0 * q[0] + ry0 * q[1];
            let q = g[self.sel[j + by0] as usize];
            let v = rx1 * q[0] + ry0 * q[1];
            let a = lerp(sx, u, v);
            let q = g[self.sel[i + by1] as usize];
            let u = rx0 * q[0] + ry1 * q[1];
            let q = g[self.sel[j + by1] as usize];
            let v = rx1 * q[0] + ry1 * q[1];
            let b = lerp(sx, u, v);
            lerp(sy, a, b)
        };
        let (mut x, mut y, mut ratio, mut sum) = (x * freq, y * freq, 1.0, 0.0);
        for _ in 0..octaves {
            let n = noise2(x, y);
            sum += if fractal { n } else { n.abs() } / ratio;
            x *= 2.0;
            y *= 2.0;
            ratio *= 2.0;
        }
        sum
    }
}

/// resvg's feTurbulence in its own f64 arithmetic, all four channels per call (they share the
/// lattice lookups; each channel's arithmetic is exactly resvg's). Used where a render must match
/// resvg to the bit (Exact noise layers and grain tiles).
pub struct ExactTurbulence {
    sel: [u16; B_LEN],
    /// `g[lattice][channel] = [gx, gy]`.
    g: Vec<[[f64; 2]; 4]>,
}

/// One feTurbulence primitive as resvg evaluates it over a `tile_w` x `tile_h` pixel region.
#[derive(Clone, Copy, Debug)]
pub struct ExactParams {
    /// Base frequency, already adjusted for stitching when `stitch` is set.
    pub freq: (f64, f64),
    pub octaves: u32,
    pub fractal: bool,
    pub stitch: bool,
    /// Width and height of the filter region in pixels (resvg's stitch tile).
    pub tile_w: f64,
    pub tile_h: f64,
}

impl ExactParams {
    /// resvg's setup: with `stitch`, each base frequency moves to the nearer of the two that fit a
    /// whole number of lattice cells into the region (`tile_w` x `tile_h` pixels).
    pub fn new(
        freq: (f64, f64),
        octaves: u32,
        fractal: bool,
        stitch: bool,
        tile_w: f64,
        tile_h: f64,
    ) -> Self {
        let adj = |f: f64, size: f64| {
            if !stitch || f == 0.0 {
                return f;
            }
            let lo = (size * f).floor() / size;
            let hi = (size * f).ceil() / size;
            if f / lo < hi / f { lo } else { hi }
        };
        ExactParams {
            freq: (adj(freq.0, tile_w), adj(freq.1, tile_h)),
            octaves,
            fractal,
            stitch,
            tile_w,
            tile_h,
        }
    }
}

impl ExactTurbulence {
    pub fn new(seed: i32) -> Self {
        let (sel, g) = lattice(seed);
        let g = (0..B_LEN)
            .map(|i| [g[0][i], g[1][i], g[2][i], g[3][i]])
            .collect();
        ExactTurbulence { sel, g }
    }

    /// The four turbulence sums at noise point (`x`, `y`) for the pixel at (`px`, `py`) of the
    /// filter region (resvg derives its stitch wrap from the pixel position, not the point).
    pub fn sums(&self, x: f64, y: f64, px: f64, py: f64, p: &ExactParams) -> [f64; 4] {
        let (fx, fy) = p.freq;
        let mut stitch = p.stitch.then(|| {
            let width = (p.tile_w * fx + 0.5) as i32;
            let height = (p.tile_h * fy + 0.5) as i32;
            Stitch {
                width,
                height,
                wrap_x: (px * fx + PERLIN_N + width as f64) as i32,
                wrap_y: (py * fy + PERLIN_N + height as f64) as i32,
            }
        });
        let (mut x, mut y) = (x * fx, y * fy);
        let mut ratio = 1.0;
        let mut sum = [0f64; 4];
        for _ in 0..p.octaves {
            let n = self.noise4(x, y, &stitch);
            for k in 0..4 {
                sum[k] += if p.fractal { n[k] } else { n[k].abs() } / ratio;
            }
            x *= 2.0;
            y *= 2.0;
            ratio *= 2.0;
            if let Some(s) = stitch.as_mut() {
                s.width = s.width.wrapping_mul(2);
                s.wrap_x = s.wrap_x.wrapping_mul(2).wrapping_sub(PERLIN_N as i32);
                s.height = s.height.wrapping_mul(2);
                s.wrap_y = s.wrap_y.wrapping_mul(2).wrapping_sub(PERLIN_N as i32);
            }
        }
        sum
    }

    /// One axis of [`ExactTurbulence::sums`]'s lattice for a row or a column of pixels: per
    /// octave, each sample's lattice indices (stitch wrap applied, masked), fraction and smoothstep,
    /// computed with exactly the f64 steps `sums` takes, so [`ExactTurbulence::pixel_at`] gives
    /// `pixel`'s bytes. Sample `k` of `n` has noise point `(k + off) / scale` and its pixel's
    /// place in the region is `k + place`; `horizontal` picks the frequency and tile size. It
    /// holds 32 bytes per sample and octave: callers keep it to [`AXIS_OCTAVES`].
    #[allow(clippy::too_many_arguments)]
    pub fn axis(
        &self,
        n: usize,
        off: f64,
        scale: f64,
        place: f64,
        horizontal: bool,
        p: &ExactParams,
    ) -> Vec<ExactOctave> {
        let (f, tile) = if horizontal {
            (p.freq.0, p.tile_w)
        } else {
            (p.freq.1, p.tile_h)
        };
        let mut out: Vec<ExactOctave> = (0..p.octaves).map(|_| ExactOctave::default()).collect();
        for k in 0..n {
            let (pt, px) = ((k as f64 + off) / scale, k as f64 + place);
            let mut stitch = p.stitch.then(|| {
                let width = (tile * f + 0.5) as i32;
                (width, (px * f + PERLIN_N + width as f64) as i32)
            });
            let mut x = pt * f;
            for o in out.iter_mut() {
                let t = x + PERLIN_N;
                let mut b0 = t as i32;
                let mut b1 = b0.wrapping_add(1);
                let r0 = t - t as i64 as f64;
                if let Some((width, wrap)) = stitch {
                    if b0 >= wrap {
                        b0 = b0.wrapping_sub(width);
                    }
                    if b1 >= wrap {
                        b1 = b1.wrapping_sub(width);
                    }
                }
                // Along x, the first lattice lookups too (`sel` holds 0..=255).
                let (b0, b1) = ((b0 & BM) as usize, (b1 & BM) as usize);
                let (b0, b1) = if horizontal {
                    (self.sel[b0] as usize, self.sel[b1] as usize)
                } else {
                    (b0, b1)
                };
                o.0.push(AxisPoint {
                    r0,
                    r1: r0 - 1.0,
                    s: r0 * r0 * (3.0 - 2.0 * r0),
                    b0: b0 as u8,
                    b1: b1 as u8,
                });
                x *= 2.0;
                if let Some((width, wrap)) = stitch.as_mut() {
                    *width = width.wrapping_mul(2);
                    *wrap = wrap.wrapping_mul(2).wrapping_sub(PERLIN_N as i32);
                }
            }
        }
        out
    }

    /// [`ExactTurbulence::pixel`] at column `i` of `xa` and row `j` of `ya` (made by
    /// [`ExactTurbulence::axis`]), for the channels in `chans` only: the others come out 0.
    pub fn pixel_at(
        &self,
        xa: &[ExactOctave],
        i: usize,
        ya: &[ExactOctave],
        j: usize,
        p: &ExactParams,
        chans: [bool; 4],
    ) -> [u8; 4] {
        let mut out = [0u8; 4];
        self.grid(
            xa,
            i..i + 1,
            ya,
            j..j + 1,
            p,
            chans,
            |_, _| true,
            |_, _, v| out = v,
        );
        out
    }

    /// [`ExactTurbulence::pixel_at`] at every column in `cols` of every row in `rows` where
    /// `want(i, j)`, passed to `f(i, j, pixel)` row by row.
    #[allow(clippy::too_many_arguments)]
    pub fn grid(
        &self,
        xa: &[ExactOctave],
        cols: std::ops::Range<usize>,
        ya: &[ExactOctave],
        rows: std::ops::Range<usize>,
        p: &ExactParams,
        chans: [bool; 4],
        want: impl Fn(usize, usize) -> bool,
        mut f: impl FnMut(usize, usize, [u8; 4]),
    ) {
        let sel = |k: usize| self.sel[k] as usize;
        let lerp = |t: f64, a: f64, b: f64| a + t * (b - a);
        for j in rows {
            for i in cols.clone() {
                if !want(i, j) {
                    continue;
                }
                let mut ratio = 1.0;
                let mut sum = [0f64; 4];
                for (x, y) in xa.iter().zip(ya) {
                    let (x, y) = (&x.0[i], &y.0[j]);
                    let (ii, jj) = (x.b0 as usize, x.b1 as usize);
                    let (rx0, rx1, sx) = (x.r0, x.r1, x.s);
                    let (by0, by1) = (y.b0 as usize, y.b1 as usize);
                    let (ry0, ry1, sy) = (y.r0, y.r1, y.s);
                    let (b00, b10) = (sel(ii + by0), sel(jj + by0));
                    let (b01, b11) = (sel(ii + by1), sel(jj + by1));
                    for k in 0..4 {
                        if !chans[k] {
                            continue;
                        }
                        let q = self.g[b00][k];
                        let u = rx0 * q[0] + ry0 * q[1];
                        let q = self.g[b10][k];
                        let v = rx1 * q[0] + ry0 * q[1];
                        let a = lerp(sx, u, v);
                        let q = self.g[b01][k];
                        let u = rx0 * q[0] + ry1 * q[1];
                        let q = self.g[b11][k];
                        let v = rx1 * q[0] + ry1 * q[1];
                        let b = lerp(sx, u, v);
                        let n = lerp(sy, a, b);
                        sum[k] += if p.fractal { n } else { n.abs() } / ratio;
                    }
                    ratio *= 2.0;
                }
                let mut out = [0u8; 4];
                for k in 0..4 {
                    if chans[k] {
                        out[k] = level(sum[k], p.fractal);
                    }
                }
                f(i, j, out);
            }
        }
    }

    /// The RGBA8 resvg's feTurbulence writes (not premultiplied). Not inlined: its callers are
    /// per-pixel loops that share one copy.
    #[inline(never)]
    pub fn pixel(&self, x: f64, y: f64, px: f64, py: f64, p: &ExactParams) -> [u8; 4] {
        let s = self.sums(x, y, px, py, p);
        s.map(|v| level(v, p.fractal))
    }

    #[inline(always)]
    fn noise4(&self, x: f64, y: f64, stitch: &Option<Stitch>) -> [f64; 4] {
        let t = x + PERLIN_N;
        let mut bx0 = t as i32;
        let mut bx1 = bx0.wrapping_add(1);
        let rx0 = t - t as i64 as f64;
        let rx1 = rx0 - 1.0;
        let t = y + PERLIN_N;
        let mut by0 = t as i32;
        let mut by1 = by0.wrapping_add(1);
        let ry0 = t - t as i64 as f64;
        let ry1 = ry0 - 1.0;
        if let Some(s) = stitch {
            if bx0 >= s.wrap_x {
                bx0 = bx0.wrapping_sub(s.width);
            }
            if bx1 >= s.wrap_x {
                bx1 = bx1.wrapping_sub(s.width);
            }
            if by0 >= s.wrap_y {
                by0 = by0.wrapping_sub(s.height);
            }
            if by1 >= s.wrap_y {
                by1 = by1.wrapping_sub(s.height);
            }
        }
        let (bx0, bx1, by0, by1) = (
            (bx0 & BM) as usize,
            (bx1 & BM) as usize,
            (by0 & BM) as usize,
            (by1 & BM) as usize,
        );
        // Masked to 0..=255 and `sel` holds 0..=255, so every index is below B_LEN.
        let sel = |k: usize| self.sel[k] as usize;
        let i = sel(bx0);
        let j = sel(bx1);
        let (b00, b10, b01, b11) = (sel(i + by0), sel(j + by0), sel(i + by1), sel(j + by1));
        let sx = rx0 * rx0 * (3.0 - 2.0 * rx0);
        let sy = ry0 * ry0 * (3.0 - 2.0 * ry0);
        let lerp = |t: f64, a: f64, b: f64| a + t * (b - a);
        let mut out = [0f64; 4];
        for (k, o) in out.iter_mut().enumerate() {
            let q = self.g[b00][k];
            let u = rx0 * q[0] + ry0 * q[1];
            let q = self.g[b10][k];
            let v = rx1 * q[0] + ry0 * q[1];
            let a = lerp(sx, u, v);
            let q = self.g[b01][k];
            let u = rx0 * q[0] + ry1 * q[1];
            let q = self.g[b11][k];
            let v = rx1 * q[0] + ry1 * q[1];
            let b = lerp(sx, u, v);
            *o = lerp(sy, a, b);
        }
        out
    }
}

/// A turbulence sum as the 8-bit level resvg writes.
fn level(v: f64, fractal: bool) -> u8 {
    let n = if fractal {
        (v * 255.0 + 255.0) / 2.0
    } else {
        v * 255.0
    };
    // resvg: f32_bound(0, n as f32, 255) + 0.5, truncated.
    let n = n as f32;
    let n = if n > 255.0 {
        255.0
    } else if n >= 0.0 {
        n
    } else {
        0.0
    };
    (n + 0.5) as u8
}

/// Most octaves [`ExactTurbulence::axis`] is used for (its tables grow with them: 16 octaves of a
/// 4K canvas's columns and rows are 3 MB). More than any filter needs, well under Skia's 255.
pub const AXIS_OCTAVES: u32 = 16;

/// One octave of an [`ExactTurbulence::axis`]: per sample, its [`AxisPoint`].
#[derive(Default)]
pub struct ExactOctave(Vec<AxisPoint>);

/// A sample's place on one axis of the lattice: its two lattice indices (after the stitch wrap,
/// masked; along x, already through `sel`), its fraction from each and its smoothstep.
struct AxisPoint {
    r0: f64,
    r1: f64,
    s: f64,
    b0: u8,
    b1: u8,
}

#[cfg(test)]
mod tests {
    use super::{RAND_M, random};

    /// The spec's `random`, as resvg writes it (Schrage's method).
    fn schrage(seed: i32) -> i32 {
        let mut r = 16807 * (seed % 127773) - 2836 * (seed / 127773);
        if r <= 0 {
            r += RAND_M;
        }
        r
    }

    /// `random` is the spec's step for seeds spread over `1..RAND_M`, both ends included.
    #[test]
    fn random_is_the_spec_step() {
        let seeds = (1..RAND_M)
            .step_by(9_973)
            .chain((1..=1000).flat_map(|k| [k, RAND_M - k]));
        for seed in seeds {
            assert_eq!(random(seed), schrage(seed), "seed {seed}");
        }
    }

    /// The same for every seed (a few seconds in release: `cargo test --release -- --ignored`).
    #[test]
    #[ignore]
    fn random_is_the_spec_step_for_every_seed() {
        for seed in 1..RAND_M {
            assert_eq!(random(seed), schrage(seed), "seed {seed}");
        }
    }
}

#[cfg(test)]
mod exact_axis_tests {
    use super::{ExactParams, ExactTurbulence};

    /// `pixel_at` over axis tables gives `pixel`'s bytes in every channel it computes, for
    /// stitched and plain noise, both kinds, offsets, scales and strip offsets.
    #[test]
    fn pixel_at_is_pixel() {
        let cases = [
            (3, (0.85, 0.85), 2, true, true, (0.0, 0.0), (1.0, 1.0), 0.0),
            (
                3,
                (0.85, 0.85),
                2,
                true,
                true,
                (12.5, -7.0),
                (1.6, 1.6),
                40.0,
            ),
            (
                -7,
                (0.02, 0.031),
                4,
                false,
                true,
                (0.0, 0.0),
                (1.0, 1.0),
                0.0,
            ),
            (
                1234,
                (0.013, 0.013),
                3,
                true,
                false,
                (-3.0, 5.0),
                (0.75, 1.25),
                17.0,
            ),
            (
                9,
                (0.5, 0.2),
                1,
                false,
                false,
                (100.0, 0.0),
                (2.0, 2.0),
                0.0,
            ),
        ];
        for (seed, freq, octaves, fractal, stitch, off, sc, dy) in cases {
            let (w, h) = (97usize, 61usize);
            let t = ExactTurbulence::new(seed);
            let p = ExactParams::new(freq, octaves, fractal, stitch, w as f64, h as f64 + dy);
            let xa = t.axis(w, off.0, sc.0, 0.0, true, &p);
            let ya = t.axis(h, off.1, sc.1, dy, false, &p);
            for y in 0..h {
                for x in 0..w {
                    let want = t.pixel(
                        (x as f64 + off.0) / sc.0,
                        (y as f64 + off.1) / sc.1,
                        x as f64,
                        y as f64 + dy,
                        &p,
                    );
                    assert_eq!(
                        t.pixel_at(&xa, x, &ya, y, &p, [true; 4]),
                        want,
                        "seed {seed} at {x},{y}"
                    );
                    let got = t.pixel_at(&xa, x, &ya, y, &p, [true, false, false, true]);
                    assert_eq!(got, [want[0], 0, 0, want[3]]);
                }
            }
        }
    }
}
