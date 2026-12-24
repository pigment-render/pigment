//! Gaussian blur the way resvg approximates it. Single channel, f32, so one call per alpha mask
//! instead of four channels of RGBA.
//!
//! - sigma >= 2: five box passes per axis, sizes from resvg's `create_box_gauss`, transparent (zero)
//!   outside the buffer ([`box_radii`]).
//! - 0.05 <= sigma < 2: a cascade of first-order recursive (IIR) filters ([`iir`]), the method
//!   resvg uses for small deviations.
//! - sigma < 0.05: no blur (resvg ignores such tiny deviations).
//!
//! [`gaussian`] is the single entry point and picks the method.

use crate::simd::F4;

const STEPS: usize = 5;

/// Box radii for a sigma, identical to resvg's `create_box_gauss`.
pub fn box_radii(sigma: f32) -> [usize; STEPS] {
    if sigma <= 0.0 {
        return [0; STEPS];
    }
    let n = STEPS as f32;
    let w_ideal = (12.0 * sigma * sigma / n).sqrt() + 1.0;
    let mut wl = w_ideal.floor() as i32;
    if wl % 2 == 0 {
        wl -= 1;
    }
    // `wl` is a saturated cast for a huge sigma; release wraps, so say so.
    let wu = wl.wrapping_add(2);
    let wlf = wl as f32;
    let m_ideal =
        (12.0 * sigma * sigma - n * wlf * wlf - 4.0 * n * wlf - 3.0 * n) / (-4.0 * wlf - 4.0);
    let m = m_ideal.round() as usize;
    let mut out = [0; STEPS];
    for (i, o) in out.iter_mut().enumerate() {
        let size = if i < m { wl } else { wu };
        *o = (size.wrapping_sub(1) / 2) as usize;
    }
    out
}

/// The box width `2 r + 1`. A huge sigma gives a radius that wraps (to near `usize::MAX`), and
/// the width wraps with it; release always did, so this says so.
fn box_width(r: usize) -> usize {
    r.wrapping_mul(2).wrapping_add(1)
}

/// The radii's sum, wrapping as it always has for a huge sigma.
pub fn box_reach(sigma: f32) -> usize {
    box_radii(sigma)
        .iter()
        .fold(0usize, |a, &r| a.wrapping_add(r))
}

fn horz(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    let inv = 1.0 / box_width(r) as f32;
    for y in 0..h {
        let row = &src[y * w..(y + 1) * w];
        let out = &mut dst[y * w..(y + 1) * w];
        let mut acc = 0f32;
        for &v in row.iter().take(r.min(w)) {
            acc += v;
        }
        for x in 0..w {
            if x.wrapping_add(r) < w {
                acc += row[x.wrapping_add(r)];
            }
            out[x] = acc * inv;
            if x >= r {
                acc -= row[x - r];
            }
        }
    }
}

/// [`horz`] with [`ROWS`] rows side by side: a row's running sum is a chain of dependent adds as
/// long as the row, and rows are independent, so several run interleaved (each with its own sum,
/// in the same order as alone: the same bits), which the processor overlaps.
fn horz_rows(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    let inv = 1.0 / box_width(r) as f32;
    let mut y = 0;
    while y + ROWS <= h {
        let src = &src[y * w..(y + ROWS) * w];
        let dst = &mut dst[y * w..(y + ROWS) * w];
        let mut acc = [0f32; ROWS];
        for x in 0..r.min(w) {
            for (l, a) in acc.iter_mut().enumerate() {
                *a += src[l * w + x];
            }
        }
        for x in 0..w {
            if x.wrapping_add(r) < w {
                let at = x.wrapping_add(r);
                for (l, a) in acc.iter_mut().enumerate() {
                    *a += src[l * w + at];
                }
            }
            for (l, a) in acc.iter().enumerate() {
                dst[l * w + x] = a * inv;
            }
            if x >= r {
                for (l, a) in acc.iter_mut().enumerate() {
                    *a -= src[l * w + x - r];
                }
            }
        }
        y += ROWS;
    }
    horz(&src[y * w..], &mut dst[y * w..], w, h - y, r);
}

/// Rows [`horz_rows`] runs side by side.
const ROWS: usize = 8;

/// `src` (`h` rows of `w`) to `dst` as `w` rows of `h`, in tiles of 16 x 16 values.
fn transpose<T: Copy>(src: &[T], dst: &mut [T], w: usize, h: usize) {
    const T: usize = 16;
    for y0 in (0..h).step_by(T) {
        for x0 in (0..w).step_by(T) {
            for y in y0..(y0 + T).min(h) {
                for x in x0..(x0 + T).min(w) {
                    dst[x * h + y] = src[y * w + x];
                }
            }
        }
    }
}

fn vert(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize, acc: &mut [f32]) {
    let inv = 1.0 / box_width(r) as f32;
    acc.fill(0.0);
    for y in 0..r.min(h) {
        for (a, v) in acc.iter_mut().zip(&src[y * w..(y + 1) * w]) {
            *a += v;
        }
    }
    for y in 0..h {
        if y.wrapping_add(r) < h {
            let at = y.wrapping_add(r);
            let add = &src[at * w..(at + 1) * w];
            for (a, v) in acc.iter_mut().zip(add) {
                *a += v;
            }
        }
        for (o, a) in dst[y * w..(y + 1) * w].iter_mut().zip(acc.iter()) {
            *o = a * inv;
        }
        if y >= r {
            let sub = &src[(y - r) * w..(y - r + 1) * w];
            for (a, v) in acc.iter_mut().zip(sub) {
                *a -= v;
            }
        }
    }
}

/// Turbo (Task 11 round 19, T4): a grid blur's per-pass variances (cells squared, one per box
/// pass, as Fast's grid blur makes its three-tap pass kernels from them) merged into as few
/// passes of equal variance as keep each a three-tap kernel, at most [`TURBO_PASS_VARIANCE`],
/// and two at least. The total variance, which sets the blur's width, stays; the shape moves a
/// little (the nebula's filaments: five passes at 1080p become two, whose five-tap result is
/// within 0.01 of a sampled Gaussian of the same variance). Passes that are already wider (the
/// haze's) or outside `0..=TURBO_PASS_VARIANCE`, or fewer than two, come back unchanged.
pub fn turbo_passes(v: &[f32]) -> Vec<f32> {
    let n = v.len();
    if n < 2 || v.iter().any(|x| !(0.0..=TURBO_PASS_VARIANCE).contains(x)) {
        return v.to_vec();
    }
    let total: f32 = v.iter().sum();
    let p = ((total / TURBO_PASS_VARIANCE).ceil() as usize).clamp(2, n);
    vec![total / p as f32; p]
}

/// The largest variance (cells squared) of a three-tap pass: `[1, 1, 1] / 3`.
pub const TURBO_PASS_VARIANCE: f32 = 2.0 / 3.0;

/// Sigma at and above which the box approximation is used; below it, [`iir`]. Same as resvg.
pub const BOX_THRESHOLD: f32 = 2.0;

/// Sigmas below this are treated as no blur, as resvg does.
pub const MIN_SIGMA: f32 = 0.05;

/// Blurs `buf` (w x h) in place with the given sigma (in buffer pixels), choosing the box
/// approximation or the IIR cascade the way resvg does. `tmp` is scratch for the box passes.
pub fn gaussian(buf: &mut [f32], w: usize, h: usize, sigma: f32, tmp: &mut Vec<f32>) {
    if sigma >= BOX_THRESHOLD {
        box_blur(buf, w, h, sigma, tmp);
    } else if sigma >= MIN_SIGMA {
        iir(buf, w, h, sigma);
    }
}

/// The box approximation alone (five passes per axis), whatever the sigma.
pub fn box_blur(buf: &mut [f32], w: usize, h: usize, sigma: f32, tmp: &mut Vec<f32>) {
    let radii = box_radii(sigma);
    tmp.resize(w * h, 0.0);
    let mut acc = vec![0f32; w];
    for &r in &radii {
        if r == 0 {
            continue;
        }
        vert(buf, tmp, w, h, r, &mut acc);
        horz(tmp, buf, w, h, r);
    }
}

/// The box approximation's passes along one axis applied to a line of `n` ones with zeros past
/// its ends: how much of a constant survives at each position next to the buffer's edges (1 away
/// from them). A rectangle's blur is the product of its two axes' profiles.
pub fn box_profile(n: usize, sigma: f32) -> Vec<f32> {
    box_profile_to(n, sigma, n)
}

/// The first `end` values of [`box_profile`]`(n, sigma)` (all `n` when `end >= n`), bit for bit,
/// at the cost of about `end` plus the passes' reach values per pass instead of `n` (a strip
/// reads only the rows down to its last one). Each pass's running sum makes a value from the
/// values before it and those within its radius after: a line cut short is wrong only within
/// that radius of the cut, so with the cut a whole reach (the radii's sum) past `end`, every
/// pass is right up to `end`.
pub fn box_profile_to(n: usize, sigma: f32, end: usize) -> Vec<f32> {
    let reach = box_radii(sigma)
        .iter()
        .fold(0usize, |a, &r| a.saturating_add(r));
    let n_cut = end.saturating_add(reach).min(n);
    let mut a = box_profile_line(n_cut, sigma);
    a.truncate(end.min(n));
    a
}

/// [`box_profile`] of a line of `n` ones.
fn box_profile_line(n: usize, sigma: f32) -> Vec<f32> {
    let mut a = vec![1f32; n];
    let mut b = vec![0f32; n];
    for &r in &box_radii(sigma) {
        if r == 0 {
            continue;
        }
        horz(&a, &mut b, n, 1, r);
        std::mem::swap(&mut a, &mut b);
    }
    a
}

/// [`box_blur`] on 8-bit values (0..=255 held in f32), rounding to whole numbers after every
/// pass, ties to even, as resvg's RGBA8 box blur does. Used where a layer must match resvg's
/// 8-bit filter pipeline.
/// `tmp` must hold `w * h` values and `acc` `w` (the caller allocates them, so it can account for
/// the memory).
pub fn box_blur_8bit(
    buf: &mut [f32],
    w: usize,
    h: usize,
    sigma: f32,
    tmp: &mut [f32],
    acc: &mut [f32],
) {
    let radii = box_radii(sigma);
    for &r in &radii {
        if r == 0 {
            continue;
        }
        vert(buf, tmp, w, h, r, acc);
        tmp.iter_mut().for_each(|v| *v = v.round_ties_even());
        horz_rows(tmp, buf, w, h, r);
        buf.iter_mut().for_each(|v| *v = v.round_ties_even());
    }
}

/// The masked passes of Fast's grid blur (`fast::grid_blur`) when every kernel has three taps
/// (every blur of the nebula): each pass a column convolution (rows `y - 1..=y + 1`, zeros past
/// the plane, times the row's share `wy[y]`), then a row convolution of that (zeros past the row,
/// the columns of `wx` times their share). Every value is the same sum, in the same order, as
/// that pass by pass over whole planes (the reference), except as below for the scaled
/// binomial; a cell left out (outside every row's span) is zero either way.
///
/// All the passes run a row at a time, each pass a row behind the one before, so the rows in
/// flight stay in cache; each pass keeps its last three rows in `ring` and the last pass writes
/// into `buf`, at least a row behind the rows the first one still reads. Each row is only worked
/// over the columns where it, or the rows it reads, are not zero, growing by a cell per pass.
///
/// When every kernel is the binomial `[1/4, 1/2, 1/4]` (each of resvg's boxes of width 5 on a
/// step 2 grid: the nebula's filaments), each convolution sums `(a + 2 b) + c` and leaves its
/// `/ 4` out; the last pass scales its rows back by `4^-2n` at once. Scaling by a power of two
/// commutes with rounding as long as no value is subnormal (nor overflows), so the bits are the
/// same as the one-pass-at-a-time sums; [`scale_limits`] and [`Bits`] check that up front, and
/// otherwise every pass uses the plain sums `0 + k0 a + k1 b + k2 c` (the reference arithmetic
/// itself). Negative zero is the one difference from the reference, as in round 9 (2c18e3b): on
/// the scaled path a neighbourhood of `-0` sums to `-0`, where the reference's leading `0 +`
/// gives `+0`; and on either path an input cell of `-0` that no span reaches is left as it is.
/// Otherwise the declined path, like [`rows`] and [`cols`], follows the reference, which differs
/// from 2c18e3b only in the sign of zero and in values at subnormal scale; neither can reach an
/// 8-bit output.
pub(crate) fn rows3(
    buf: &mut [f32],
    w: usize,
    h: usize,
    kernels: &[Vec<f32>],
    wy: &[f32],
    wx: &[(usize, f32)],
    ring: &mut Vec<f32>,
) {
    let n = kernels.len();
    debug_assert!(n >= 2 && kernels.iter().all(|k| k.len() == 3));
    // The input rows' spans, before the last pass overwrites them, and for the binomial whether
    // its quarters may wait until the end (in the same sweep of the rows).
    let limits = if kernels.iter().all(|k| binomial(k)) {
        scale_limits(n, wy, wx)
    } else {
        None
    };
    let mut bits = Bits::default();
    let input: Vec<(usize, usize)> = buf
        .chunks_exact(w)
        .map(|row| {
            if limits.is_some() {
                bits.add(row);
            }
            nonzero(row)
        })
        .collect();
    let unit = limits.is_some_and(|l| bits.within(l));
    // `4^-2n`: two of the binomial's quarters per pass.
    let post = if unit {
        f32::from_bits((127 - 4 * n as u32) << 23)
    } else {
        1.0
    };
    let kernels: Vec<[f32; 3]> = kernels
        .iter()
        .map(|k| if unit { UNIT } else { [k[0], k[1], k[2]] })
        .collect();
    // Pass p's row y lives in ring row `p * 3 + y % 3` (the last pass writes `buf`), zero
    // outside its span in `spans`.
    ring.clear();
    ring.resize((n - 1) * 3 * w, 0.0);
    let mut spans = vec![(0usize, 0usize); (n - 1) * 3];
    // One column result.
    let mut v = vec![0f32; w];
    let union = |a: (usize, usize), b: (usize, usize)| match (a.0 < a.1, b.0 < b.1) {
        (false, _) => b,
        (_, false) => a,
        _ => (a.0.min(b.0), a.1.max(b.1)),
    };
    for step in 0..h + n - 1 {
        for (p, k) in kernels.iter().enumerate() {
            let Some(y) = step.checked_sub(p).filter(|&y| y < h) else {
                continue;
            };
            let (lo, hi) = (y.saturating_sub(1), (y + 1).min(h - 1));
            let taps = &k[lo + 1 - y..=hi + 1 - y];
            let span_of = |yi: usize| {
                if p == 0 {
                    input[yi]
                } else {
                    spans[(p - 1) * 3 + yi % 3]
                }
            };
            let cs = (lo..=hi).map(span_of).fold((0, 0), union);
            // The row convolution reaches a cell past the column result's span on each side.
            let rs = if cs.0 < cs.1 {
                (cs.0.saturating_sub(1), (cs.1 + 1).min(w))
            } else {
                cs
            };
            {
                let row = |yi: usize| -> &[f32] {
                    if p == 0 {
                        &buf[yi * w..(yi + 1) * w]
                    } else {
                        let at = ((p - 1) * 3 + yi % 3) * w;
                        &ring[at..at + w]
                    }
                };
                let src = [row(lo), row((lo + 1).min(hi)), row(hi)];
                col_line(&src[..=hi - lo], taps, wy[y], &mut v, cs.0, cs.1);
                // The row pass reads one cell past `rs`, two past `cs`: zero there.
                if cs.0 < cs.1 {
                    v[cs.0.saturating_sub(2)..cs.0].fill(0.0);
                    v[cs.1..(cs.1 + 2).min(w)].fill(0.0);
                }
            }
            let last = p + 1 == n;
            let (out, old) = if last {
                (&mut buf[y * w..(y + 1) * w], input[y])
            } else {
                let slot = p * 3 + y % 3;
                let old = std::mem::replace(&mut spans[slot], rs);
                (&mut ring[slot * w..(slot + 1) * w], old)
            };
            // Whatever the row held outside its new span goes back to zero.
            if rs.0 >= rs.1 {
                out[old.0..old.1].fill(0.0);
                continue;
            }
            if old.0 < old.1 {
                if old.0 < rs.0 {
                    out[old.0..old.1.min(rs.0)].fill(0.0);
                }
                if old.1 > rs.1 {
                    out[old.0.max(rs.1)..old.1].fill(0.0);
                }
            }
            let post = if unit && last { post } else { 1.0 };
            row_line(&v, out, k, post, rs.0, rs.1);
            for &(i, f) in wx {
                if (rs.0..rs.1).contains(&i) {
                    out[i] *= f;
                }
            }
        }
    }
}

/// The limits (as magnitude bits, see [`Bits`]) on the input values within which [`rows3`] may
/// leave the binomial's quarters out and scale back at the end with the same bits as summing
/// `0 + a / 4 + b / 2 + c / 4` pass by pass; `None` when the weights alone rule it out. That
/// holds when no product or sum of the plain arithmetic is subnormal and no scaled value
/// overflows, which follows from: at most 6 passes (`n <= 6`), every input value is zero or in
/// `[t, 2^100]` (no negative values, so sums never cancel, and nothing infinite or NaN), every
/// weight in `wy` and `wx` is zero or in `[wmin, 1]`, and `t (wmin^2 / 16)^n >= 2^-125`: each
/// pass multiplies a value by at least a quarter and a weight on each axis, and a sum of
/// non-negative terms is at least each of them; the factor 2 over the least normal value covers
/// the roundings along the way (at most `4 n` of them, each losing under 2^-24 of the value).
/// The scaled values grow by at most 16 per pass, so stay under `2^100 16^6 = 2^124`; the final
/// `4^-2n` also needs `n <= 31`. Zero weights give zero both ways. On the nebula (1080p, 4K,
/// phone and thumbnail sizes) every binomial plane passes with room to spare: edge shares at
/// least a half give `t = 2^-95`, and the smallest non-zero input is about `1 / 1020`.
fn scale_limits(n: usize, wy: &[f32], wx: &[(usize, f32)]) -> Option<(u32, u32)> {
    if n > 6 {
        return None;
    }
    let weights = wy.iter().chain(wx.iter().map(|(_, f)| f));
    let mut wmin = 1f64;
    for &f in weights {
        if !(0.0..=1.0).contains(&f) {
            return None;
        }
        if f > 0.0 {
            wmin = wmin.min(f64::from(f));
        }
    }
    // Powers of two from their bits (no `powi`: see docs/rustc-wasm-crash.md).
    let mut t = f64::from_bits((1023 - 125) << 52);
    for _ in 0..n {
        t /= wmin * wmin / 16.0;
    }
    if t > 1.0 {
        return None;
    }
    // `t` rounded up to an f32, and 2^100, as magnitude bits (see [`Bits`]).
    let lo = (t as f32).to_bits() + u32::from(f64::from(t as f32) < t);
    Some((lo << 1, ((127 + 100) << 23) << 1))
}

/// [`scale_limits`] and [`Bits`] over a whole plane.
#[cfg(test)]
fn scale_safe(buf: &[f32], n: usize, wy: &[f32], wx: &[(usize, f32)]) -> bool {
    scale_limits(n, wy, wx).is_some_and(|limits| {
        let mut bits = Bits::default();
        bits.add(buf);
        bits.within(limits)
    })
}

/// What [`rows3`] needs to know of its input values, gathered on their bits sixteen at a time
/// with no branch (so it vectorises). A value's magnitude bits `m` (sign dropped) order as its
/// magnitude, and zero of either sign has `m = 0`. So the largest bits overall must be at most
/// negative zero's (nothing negative), the largest `m` at most the top limit (nothing larger,
/// infinite or NaN), and the least `m - 1` (zero wraps to the top) at least the low limit's
/// minus one (nothing between zero and it).
struct Bits {
    sign: [u32; 16],
    high: [u32; 16],
    low: [u32; 16],
}

impl Default for Bits {
    fn default() -> Bits {
        Bits {
            sign: [0; 16],
            high: [0; 16],
            low: [u32::MAX; 16],
        }
    }
}

impl Bits {
    fn add(&mut self, vals: &[f32]) {
        let (chunks, rest) = vals.as_chunks::<16>();
        for c in chunks {
            for (i, v) in c.iter().enumerate() {
                let b = v.to_bits();
                let m = b << 1;
                self.sign[i] = self.sign[i].max(b);
                self.high[i] = self.high[i].max(m);
                self.low[i] = self.low[i].min(m.wrapping_sub(1));
            }
        }
        for v in rest {
            let b = v.to_bits();
            self.sign[0] = self.sign[0].max(b);
            self.high[0] = self.high[0].max(b << 1);
            self.low[0] = self.low[0].min((b << 1).wrapping_sub(1));
        }
    }

    fn within(&self, (lo, top): (u32, u32)) -> bool {
        self.sign.iter().all(|&b| b <= 1 << 31)
            && self.high.iter().all(|&m| m <= top)
            && self.low.iter().all(|&m| m >= lo - 1)
    }
}

/// The binomial `[1/4, 1/2, 1/4]` times 4.
const UNIT: [f32; 3] = [1.0, 2.0, 1.0];

/// Each row of `src` (`w` wide) convolved with the odd kernel `k` into `dst`, zeros outside,
/// then the columns in `wx` scaled by their weight. Each output is `0 + k[0] s[x - r] + ...`
/// over the taps whose source exists, in tap order.
pub(crate) fn rows(src: &[f32], dst: &mut [f32], w: usize, k: &[f32], wx: &[(usize, f32)]) {
    let r = k.len() / 2;
    for (s, d) in src.chunks_exact(w).zip(dst.chunks_exact_mut(w)) {
        if k.len() != 3 && s.iter().all(|&v| v == 0.0) {
            // A long kernel costs far more than a look for an empty row.
            d.fill(0.0);
            continue;
        }
        d.fill(0.0);
        for (j, &kv) in k.iter().enumerate() {
            // d[x] += kv * s[x + j - r], for the x where that source exists.
            let x0 = r.saturating_sub(j);
            let x1 = w.min((w + r).saturating_sub(j));
            if x0 < x1 {
                for (dv, sv) in d[x0..x1].iter_mut().zip(&s[x0 + j - r..]) {
                    *dv += kv * sv;
                }
            }
        }
        for &(i, f) in wx {
            d[i] *= f;
        }
    }
}

/// Each column of `src` (`w` x `h`) convolved with the odd kernel `k` into `dst`, zeros outside,
/// then each row scaled by its weight in `wy`: `0 + src[y - r] k[0] + ...` over the rows that
/// exist, in tap order, times the weight where it is not 1.
pub(crate) fn cols(
    src: &[f32],
    dst: &mut [f32],
    w: usize,
    h: usize,
    k: &[f32],
    wy: Option<&[f32]>,
) {
    let r = k.len() / 2;
    for y in 0..h {
        let lo = y.saturating_sub(r);
        let hi = (y + r).min(h - 1);
        let taps = &k[lo + r - y..=hi + r - y];
        let f = wy.map_or(1.0, |wy| wy[y]);
        let out = &mut dst[y * w..(y + 1) * w];
        out.fill(0.0);
        for (row, &kv) in src[lo * w..(hi + 1) * w].chunks_exact(w).zip(taps) {
            for (o, v) in out.iter_mut().zip(row) {
                *o += v * kv;
            }
        }
        if f != 1.0 {
            out.iter_mut().for_each(|v| *v *= f);
        }
    }
}

/// Columns `lo..hi` of one output row of [`rows3`]'s column convolution: `0 + src[0] taps[0] +
/// src[1] taps[1] + ...` (the source rows that exist and their taps, in order), times `f` where
/// it is not 1. Three taps four columns at a time (taps [`UNIT`] as `(a + 2 b) + c`), the last
/// few as one more group of four ending at `hi` (the same values again where it overlaps);
/// otherwise one at a time.
fn col_line(src: &[&[f32]], taps: &[f32], f: f32, out: &mut [f32], lo: usize, hi: usize) {
    let out = &mut out[lo..hi];
    let m = out.len();
    if let ([k0, k1, k2], [r0, r1, r2], true) = (taps, src, m >= 4) {
        let (r0, r1, r2) = (&r0[lo..hi], &r1[lo..hi], &r2[lo..hi]);
        let unit = taps == UNIT;
        let (z, fv) = (F4::splat(0.0), F4::splat(f));
        let (f0, f1, f2) = (F4::splat(*k0), F4::splat(*k1), F4::splat(*k2));
        let quads = |out: &mut [f32], at: usize, n: usize| {
            let quads = out[at..at + n]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(r0[at..].as_chunks::<4>().0)
                .zip(r1[at..].as_chunks::<4>().0)
                .zip(r2[at..].as_chunks::<4>().0);
            match (unit, f != 1.0) {
                (true, false) => {
                    for (((o, a), b), c) in quads {
                        let b = F4::load(b);
                        *o = F4::load(a).add(b.add(b)).add(F4::load(c)).to_array();
                    }
                }
                (unit, scale) => {
                    for (((o, a), b), c) in quads {
                        let mut v = if unit {
                            let b = F4::load(b);
                            F4::load(a).add(b.add(b)).add(F4::load(c))
                        } else {
                            z.add(F4::load(a).mul(f0))
                                .add(F4::load(b).mul(f1))
                                .add(F4::load(c).mul(f2))
                        };
                        if scale {
                            v = v.mul(fv);
                        }
                        *o = v.to_array();
                    }
                }
            }
        };
        let n = m / 4 * 4;
        quads(out, 0, n);
        if n < m {
            quads(out, m - 4, 4);
        }
    } else {
        for (x, o) in out.iter_mut().enumerate() {
            let v = src
                .iter()
                .zip(taps)
                .fold(0.0, |a, (row, &kv)| a + row[lo + x] * kv);
            *o = if f != 1.0 { v * f } else { v };
        }
    }
}

/// Outputs `lo..hi` of one row `s` convolved with the three-tap kernel `k` into `d`, zeros
/// outside the row: `0 + k0 s[x - 1] + k1 s[x] + k2 s[x + 1]` (`(l + 2 m) + r` for [`UNIT`]), the
/// taps past the row left out, times `post` where it is not 1; four outputs at a time inside the
/// row, the last few as one more group of four ending at the last (the same values again where
/// it overlaps).
fn row_line(s: &[f32], d: &mut [f32], k: &[f32; 3], post: f32, lo: usize, hi: usize) {
    let w = s.len();
    let [k0, k1, k2] = *k;
    let scale = |v: f32| if post != 1.0 { v * post } else { v };
    if w < 2 {
        d[0] = scale(0.0 + k1 * s[0]);
        return;
    }
    // Outputs with both neighbours inside the row: `a..b`.
    let (a, b) = (lo.max(1), hi.min(w - 1));
    if b >= a + 4 {
        let unit = *k == UNIT;
        let (z, pv) = (F4::splat(0.0), F4::splat(post));
        let (f0, f1, f2) = (F4::splat(k0), F4::splat(k1), F4::splat(k2));
        let quads = |d: &mut [f32], at: usize, n: usize| {
            let quads = d[at..at + n]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(s[at - 1..].as_chunks::<4>().0)
                .zip(s[at..].as_chunks::<4>().0)
                .zip(s[at + 1..].as_chunks::<4>().0);
            match (unit, post != 1.0) {
                (true, false) => {
                    for (((o, l), m), r) in quads {
                        let m = F4::load(m);
                        *o = F4::load(l).add(m.add(m)).add(F4::load(r)).to_array();
                    }
                }
                (true, true) => {
                    for (((o, l), m), r) in quads {
                        let m = F4::load(m);
                        *o = pv
                            .mul(F4::load(l).add(m.add(m)).add(F4::load(r)))
                            .to_array();
                    }
                }
                (false, _) => {
                    for (((o, l), m), r) in quads {
                        *o = z
                            .add(f0.mul(F4::load(l)))
                            .add(f1.mul(F4::load(m)))
                            .add(f2.mul(F4::load(r)))
                            .to_array();
                    }
                }
            }
        };
        let n = (b - a) / 4 * 4;
        quads(d, a, n);
        if a + n < b {
            quads(d, b - 4, 4);
        }
    } else {
        for x in a..b {
            d[x] = scale(0.0 + k0 * s[x - 1] + k1 * s[x] + k2 * s[x + 1]);
        }
    }
    if lo == 0 {
        d[0] = scale(0.0 + k1 * s[0] + k2 * s[1]);
    }
    if hi == w {
        d[w - 1] = scale(0.0 + k0 * s[w - 2] + k1 * s[w - 1]);
    }
}

/// Whether `k` is `[1/4, 1/2, 1/4]`.
fn binomial(k: &[f32]) -> bool {
    k == [0.25, 0.5, 0.25]
}

/// The columns `lo..hi` of `row` outside of which it is zero (an empty range for a zero row).
fn nonzero(row: &[f32]) -> (usize, usize) {
    // Eight cells at a time: any bit but the sign set is a value other than zero.
    let any = |c: &[f32; 8]| c.iter().fold(0u32, |a, v| a | v.to_bits()) << 1 != 0;
    let (chunks, _) = row.as_chunks::<8>();
    let first = chunks
        .iter()
        .position(any)
        .map_or(chunks.len() * 8, |i| i * 8);
    let Some(a) = row[first..]
        .iter()
        .position(|&v| v != 0.0)
        .map(|i| i + first)
    else {
        return (0, 0);
    };
    // From the end: whole chunks of eight past the last one with a value, then cell by cell.
    let n8 = row.len() / 8 * 8;
    let tail = row[n8..].iter().rposition(|&v| v != 0.0).map(|i| i + n8);
    let b = tail.unwrap_or_else(|| {
        let c = chunks.iter().rposition(any).unwrap_or(0);
        row[..(c + 1) * 8]
            .iter()
            .rposition(|&v| v != 0.0)
            .unwrap_or(a)
    });
    (a, b + 1)
}

// ---------------------------------------------------------------------------------------------
// IIR blur attribution.
//
// The recursive (IIR) Gaussian below follows resvg's `filter/iir_blur.rs`
// (https://github.com/linebender/resvg, Copyright 2020 the Resvg Authors, licensed Apache-2.0 OR
// MIT), which is in turn based on Pascal Getreuer's gaussianiir
// (http://www.getreuer.info/home/gaussianiir), an implementation of the method of Alvarez and
// Mazorra, "Signal and Image Restoration using Shock Filters and Anisotropic Diffusion,"
// SIAM J. on Numerical Analysis, vol. 31, no. 2, pp. 590-605, 1994. gaussianiir is distributed
// under the Simplified BSD License, reproduced here as it requires:
//
// Copyright (c) 2011, Pascal Getreuer
// All rights reserved.
//
// Redistribution and use in source and binary forms, with or without modification, are permitted
// provided that the following conditions are met:
//
// * Redistributions of source code must retain the above copyright notice, this list of
//   conditions and the following disclaimer.
// * Redistributions in binary form must reproduce the above copyright notice, this list of
//   conditions and the following disclaimer in the documentation and/or other materials provided
//   with the distribution.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR
// IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND
// FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR
// CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
// DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
// WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY
// WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
// ---------------------------------------------------------------------------------------------

/// Number of causal/anti-causal filter pairs per axis in [`iir`].
const IIR_STEPS: i32 = 4;

/// Recursive Gaussian approximation: per axis, `IIR_STEPS` passes of a first-order filter run
/// forwards then backwards (Alvarez and Mazorra's discretisation of the heat equation, the scheme
/// resvg uses for small deviations), then one gain correction. The recursion starts from zero at
/// each edge, with no boundary extension, which is what resvg does, so results agree with it.
/// Blurs `buf` (w x h) in place; a sigma <= 0 leaves it unchanged.
pub fn iir(buf: &mut [f32], w: usize, h: usize, sigma: f32) {
    if sigma <= 0.0 || w == 0 || h == 0 {
        return;
    }
    let buf = &mut buf[..w * h];
    // One heat-equation time step per pass: lambda = t / steps with t = sigma^2 / 2, and nu the
    // pole of the first-order filter that solves that implicit step.
    let sigma = sigma as f64;
    let lambda = sigma * sigma / (2.0 * IIR_STEPS as f64);
    let nu = (1.0 + 2.0 * lambda - (1.0 + 4.0 * lambda).sqrt()) / (2.0 * lambda);
    let gain = (nu / lambda).powi(IIR_STEPS);
    let (nu, gain) = (nu as f32, gain as f32);

    for row in buf.chunks_exact_mut(w) {
        for _ in 0..IIR_STEPS {
            for x in 1..w {
                row[x] += nu * row[x - 1];
            }
            for x in (1..w).rev() {
                row[x - 1] += nu * row[x];
            }
        }
    }
    // Columns are independent, so run each pass across whole rows at a time.
    for _ in 0..IIR_STEPS {
        for y in 1..h {
            let (done, rest) = buf.split_at_mut(y * w);
            let prev = &done[(y - 1) * w..];
            for (c, p) in rest[..w].iter_mut().zip(prev) {
                *c += nu * p;
            }
        }
        for y in (1..h).rev() {
            let (head, tail) = buf.split_at_mut(y * w);
            let above = &mut head[(y - 1) * w..];
            for (a, c) in above.iter_mut().zip(&tail[..w]) {
                *a += nu * c;
            }
        }
    }
    let gain = gain * gain;
    for v in buf.iter_mut() {
        *v *= gain;
    }
}

/// resvg's IIR blur for one channel, in its exact arithmetic: `buf` holds the channel as
/// `value / 255` in f64, rows are filtered (`IIR_STEPS` rightward then leftward passes each),
/// then columns, then one gain `(nu / lambda)^(2 * steps)` for both axes together. The caller
/// truncates `value * 255` back to 8 bits, as resvg does. A sigma below [`MIN_SIGMA`] leaves
/// `buf` unchanged.
pub fn iir_8bit(buf: &mut [f64], w: usize, h: usize, sigma: f32, turned: &mut [f64]) {
    if sigma < MIN_SIGMA || w == 0 || h == 0 {
        return;
    }
    let buf = &mut buf[..w * h];
    let sigma = f64::from(sigma);
    let steps = IIR_STEPS as usize;
    let lambda = (sigma * sigma) / (2.0 * steps as f64);
    let dnu = (1.0 + 2.0 * lambda - (1.0 + 4.0 * lambda).sqrt()) / (2.0 * lambda);
    // The row pass is the column pass on the plane turned on its side (`turned`, `w * h` values):
    // each row's steps in the same order (the same bits), every row's side by side.
    let turned = &mut turned[..w * h];
    transpose(buf, turned, w, h);
    iir_cols(turned, h, w, steps, dnu);
    transpose(turned, buf, h, w);
    iir_cols(buf, w, h, steps, dnu);
    let post_scale = ((dnu * dnu).sqrt() / (lambda * lambda).sqrt()).powi(2 * steps as i32);
    buf.iter_mut().for_each(|v| *v *= post_scale);
}

/// [`iir_8bit`]'s passes down each column of a `w` x `h` plane, a row at a time: every column's
/// step `y` after its step `y - 1`, in the same order per column as one column at a time.
fn iir_cols(buf: &mut [f64], w: usize, h: usize, steps: usize, dnu: f64) {
    for _ in 0..steps {
        for y in 1..h {
            let (above, row) = buf[(y - 1) * w..(y + 1) * w].split_at_mut(w);
            for (v, a) in row.iter_mut().zip(above.iter()) {
                *v += dnu * a;
            }
        }
        for y in (1..h).rev() {
            let (above, row) = buf[(y - 1) * w..(y + 1) * w].split_at_mut(w);
            for (a, v) in above.iter_mut().zip(row.iter()) {
                *a += dnu * v;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pseudo-random 8-bit levels, some runs of zeros among them (a layer's empty rows).
    fn levels(n: usize, seed: u32) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|i| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                if (i / 37) % 3 == 0 {
                    0.0
                } else {
                    (s >> 24) as f32
                }
            })
            .collect()
    }

    /// [`box_blur_8bit`], its rows run side by side ([`horz_rows`]), gives the bits of one row at a
    /// time ([`horz`]).
    #[test]
    fn box_blur_8bit_rows_side_by_side_match_one_at_a_time() {
        for (w, h) in [(1, 1), (5, 3), (40, 8), (41, 17), (300, 23), (17, 300)] {
            for sigma in [2.0f32, 3.15, 10.0, 37.8, 200.0] {
                let src = levels(w * h, (w * 31 + h) as u32);
                let mut got = src.clone();
                let (mut tmp, mut acc) = (vec![0f32; w * h], vec![0f32; w]);
                box_blur_8bit(&mut got, w, h, sigma, &mut tmp, &mut acc);
                let mut want = src;
                for &r in &box_radii(sigma) {
                    if r == 0 {
                        continue;
                    }
                    vert(&want, &mut tmp, w, h, r, &mut acc);
                    tmp.iter_mut().for_each(|v| *v = v.round_ties_even());
                    horz(&tmp, &mut want, w, h, r);
                    want.iter_mut().for_each(|v| *v = v.round_ties_even());
                }
                let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
                assert_eq!(bits(&got), bits(&want), "{w}x{h} sigma {sigma}");
            }
        }
    }

    /// [`iir_8bit`], its rows turned into columns and the columns run a row at a time, gives the
    /// bits of one row, then one column, at a time.
    #[test]
    fn iir_turned_matches_one_at_a_time() {
        for (w, h) in [(1, 1), (3, 9), (16, 8), (17, 19), (120, 33)] {
            for sigma in [0.6f32, 1.0, 1.58, 1.99] {
                let src: Vec<f64> = levels(w * h, (w + 7 * h) as u32)
                    .iter()
                    .map(|&v| f64::from(v) / 255.0)
                    .collect();
                let mut got = src.clone();
                iir_8bit(&mut got, w, h, sigma, &mut vec![0.0; w * h]);
                let mut want = src;
                let sigma = f64::from(sigma);
                let steps = IIR_STEPS as usize;
                let lambda = (sigma * sigma) / (2.0 * steps as f64);
                let dnu = (1.0 + 2.0 * lambda - (1.0 + 4.0 * lambda).sqrt()) / (2.0 * lambda);
                for row in want.chunks_exact_mut(w) {
                    for _ in 0..steps {
                        for x in 1..w {
                            row[x] += dnu * row[x - 1];
                        }
                        for x in (1..w).rev() {
                            row[x - 1] += dnu * row[x];
                        }
                    }
                }
                for x in 0..w {
                    for _ in 0..steps {
                        for y in 1..h {
                            want[y * w + x] += dnu * want[(y - 1) * w + x];
                        }
                        for y in (1..h).rev() {
                            want[(y - 1) * w + x] += dnu * want[y * w + x];
                        }
                    }
                }
                let post = ((dnu * dnu).sqrt() / (lambda * lambda).sqrt()).powi(2 * steps as i32);
                want.iter_mut().for_each(|v| *v *= post);
                let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
                assert_eq!(bits(&got), bits(&want), "{w}x{h} sigma {sigma}");
            }
        }
    }

    /// `box_profile_to` is `box_profile` cut to `end`, bit for bit, wherever `end` falls: at 0,
    /// inside the first box, in the middle, within the passes' reach of the far end, at and past
    /// it; for sigmas from none to wider than the line.
    #[test]
    fn box_profile_to_is_a_prefix_of_box_profile() {
        let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<u32>>();
        let mut cases = 0;
        for n in [1usize, 2, 3, 7, 40, 191, 1080, 1497] {
            for sigma in [0.0f32, 0.5, 2.0, 2.7, 8.64, 12.96, 40.0, 194.4, 3000.0] {
                let full = box_profile(n, sigma);
                let reach = box_reach(sigma);
                for end in [
                    0,
                    1,
                    2,
                    n / 3,
                    n / 2,
                    n.saturating_sub(reach + 1),
                    n.saturating_sub(reach),
                    n - 1,
                    n,
                    n + 5,
                ] {
                    let got = box_profile_to(n, sigma, end);
                    assert_eq!(
                        bits(&got),
                        bits(&full[..end.min(n)]),
                        "n {n} sigma {sigma} end {end}"
                    );
                    cases += 1;
                }
            }
        }
        assert!(cases > 500);
    }

    /// One pass at a time over whole planes, one value at a time, in the documented order:
    /// columns (`0 + s0 t0 + ...` over the rows that exist, times `wy[y]` where not 1), then rows
    /// (`0 + k0 s[x - 1] + ...` over the cells that exist, then the `wx` weights).
    fn reference(buf: &mut [f32], w: usize, h: usize, ks: &[Vec<f32>], wy: &[f32], wx: &[f32]) {
        let mut t = vec![0f32; w * h];
        for k in ks {
            let r = k.len() / 2;
            for y in 0..h {
                for x in 0..w {
                    let mut v = 0.0;
                    for (j, &kv) in k.iter().enumerate() {
                        if let Some(yi) = (y + j).checked_sub(r).filter(|&yi| yi < h) {
                            v += buf[yi * w + x] * kv;
                        }
                    }
                    t[y * w + x] = if wy[y] != 1.0 { v * wy[y] } else { v };
                }
            }
            for y in 0..h {
                for x in 0..w {
                    let mut v = 0.0;
                    for (j, &kv) in k.iter().enumerate() {
                        if let Some(xi) = (x + j).checked_sub(r).filter(|&xi| xi < w) {
                            v += kv * t[y * w + xi];
                        }
                    }
                    buf[y * w + x] = if wx[x] != 1.0 { v * wx[x] } else { v };
                }
            }
        }
    }

    /// Planes with zero rows, zero runs inside rows, a lone cell and edge cells.
    fn planes(w: usize, h: usize, rng: &mut crate::rng::Rng) -> Vec<Vec<f32>> {
        let mut out = Vec::new();
        let mut a = vec![0f32; w * h];
        for (i, v) in a.iter_mut().enumerate() {
            let (x, y) = (i % w, i / w);
            if y % 7 != 3 && !(w / 5..w / 2).contains(&x) && (x + 2 * y) % 11 != 0 {
                *v = rng.next() as f32;
            }
        }
        out.push(a);
        let mut b = vec![0f32; w * h];
        b[(h / 2) * w + w / 3] = 1.0;
        b[w - 1] = 0.5;
        b[(h - 1) * w] = 0.25;
        out.push(b);
        out.push((0..w * h).map(|_| rng.next() as f32).collect());
        // Last: values on the left, a block of negative zeros on the right and a last row of
        // them (see [`same_or_neg_zero`]).
        let mut d = vec![0f32; w * h];
        for (i, v) in d.iter_mut().enumerate() {
            let (x, y) = (i % w, i / w);
            if x < w / 3 {
                *v = rng.next() as f32;
            } else if x >= w / 2 && (h / 3..=2 * h / 3).contains(&y) || y + 1 == h {
                *v = -0.0;
            }
        }
        out.push(d);
        out
    }

    /// `got` is `want` bit for bit, except that where `want` is `+0`, `got` may be `-0` (on the
    /// scaled binomial path a neighbourhood of `-0` stays `-0`, and an input `-0` no span reaches
    /// is left as it is, as in round 9; the reference's `0 +` makes them `+0`). Returns how many
    /// such cells there were.
    fn same_or_neg_zero(got: &[f32], want: &[f32], what: &str) -> usize {
        let mut n = 0;
        for (i, (g, v)) in got.iter().zip(want).enumerate() {
            if g.to_bits() != v.to_bits() {
                assert!(
                    v.to_bits() == 0 && g.to_bits() == 1 << 31,
                    "{what}: cell {i} {g} {v}"
                );
                n += 1;
            }
        }
        n
    }

    fn bits(v: &[f32]) -> Vec<u32> {
        v.iter().map(|v| v.to_bits()).collect()
    }

    /// [`rows3`], [`rows`] and [`cols`] give the reference's values bit for bit: the binomial
    /// (scaled by 4 inside [`rows3`]), a non-binomial box, the two mixed, with and without edge
    /// weights, on planes from one cell to many across.
    #[test]
    fn grid_passes_match_the_reference() {
        let mut rng = crate::rng::Rng::new(12.0);
        let bin = vec![0.25f32, 0.5, 0.25];
        let boxk = vec![0.1944f32, 0.6111, 0.1944];
        let long: Vec<f32> = {
            let mut k = [1f32; 19];
            k[0] = 0.3;
            k[18] = 0.3;
            let t: f32 = k.iter().sum();
            k.iter().map(|v| v / t).collect()
        };
        let (mut cases, mut neg_zeros) = (0, 0);
        for (w, h) in [
            (1, 1),
            (1, 9),
            (9, 1),
            (2, 3),
            (5, 4),
            (13, 7),
            (64, 33),
            (137, 41),
        ] {
            for ks in [
                vec![bin.clone(); 5],
                vec![boxk.clone(); 5],
                vec![bin.clone(), bin.clone(), boxk.clone()],
                vec![boxk.clone(), bin.clone()],
            ] {
                for weighted in [false, true] {
                    let edge = |n: usize, i: usize| {
                        if weighted && i == 0 {
                            0.375
                        } else if weighted && i + 1 == n {
                            0.625
                        } else {
                            1.0
                        }
                    };
                    let wy: Vec<f32> = (0..h).map(|y| edge(h, y)).collect();
                    let wxf: Vec<f32> = (0..w).map(|x| edge(w, x)).collect();
                    let wx: Vec<(usize, f32)> = wxf
                        .iter()
                        .copied()
                        .enumerate()
                        .filter(|&(_, f)| f != 1.0)
                        .collect();
                    for (i, plane) in planes(w, h, &mut rng).into_iter().enumerate() {
                        let mut want = plane.clone();
                        reference(&mut want, w, h, &ks, &wy, &wxf);
                        let mut got = plane.clone();
                        rows3(&mut got, w, h, &ks, &wy, &wx, &mut Vec::new());
                        if i < 3 {
                            assert_eq!(bits(&got), bits(&want), "rows3 {w}x{h} {ks:?} {weighted}");
                        } else {
                            neg_zeros += same_or_neg_zero(&got, &want, "rows3 with -0");
                        }
                        let mut got = plane.clone();
                        let mut t = vec![0f32; w * h];
                        for k in &ks {
                            cols(&got, &mut t, w, h, k, Some(&wy));
                            rows(&t, &mut got, w, k, &wx);
                        }
                        assert_eq!(bits(&got), bits(&want), "rows/cols {w}x{h} {ks:?}");
                        cases += 1;
                    }
                }
            }
            // A long kernel through `rows` and `cols`, as the haze's passes run.
            for plane in planes(w, h, &mut rng) {
                let ks = vec![long.clone(); 2];
                let (wy, wxf) = (vec![1f32; h], vec![1f32; w]);
                let mut want = plane.clone();
                reference(&mut want, w, h, &ks, &wy, &wxf);
                let mut got = plane.clone();
                let mut t = vec![0f32; w * h];
                for k in &ks {
                    cols(&got, &mut t, w, h, k, None);
                    rows(&t, &mut got, w, k, &[]);
                }
                assert_eq!(bits(&got), bits(&want), "long {w}x{h}");
            }
        }
        assert_eq!(cases, 8 * 4 * 2 * 4);
        // The negative zeros did come through as such.
        assert!(neg_zeros > 0);
    }

    /// Inputs that could take the plain sums near or below the smallest normal value (tiny and
    /// subnormal values, negative ones that cancel, tiny edge weights) fail [`scale_safe`], and
    /// [`rows3`] then still gives the reference's bits; an ordinary plane passes it.
    #[test]
    fn rows3_without_scaling_where_values_could_underflow() {
        let (w, h) = (23, 17);
        let bin = vec![vec![0.25f32, 0.5, 0.25]; 5];
        let mut rng = crate::rng::Rng::new(3.0);
        let ones = |n: usize| vec![1f32; n];
        let plain: Vec<f32> = (0..w * h).map(|_| rng.next() as f32).collect();
        assert!(scale_safe(&plain, 5, &ones(h), &[]));
        // Past six passes the scaled values could overflow: declined, whatever the values.
        assert!(scale_limits(6, &ones(h), &[]).is_some());
        assert!(scale_limits(7, &ones(h), &[]).is_none());
        // One odd value anywhere (in the groups of four or the last few) is enough to decline.
        for odd in [f32::NAN, f32::INFINITY, -1.0, 1e-40, 1e-35, 3e38] {
            for at in [0, 5, w * h - 1] {
                let mut p = plain.clone();
                p[at] = odd;
                assert!(!scale_safe(&p, 5, &ones(h), &[]), "{odd} at {at}");
            }
        }
        let mut p = plain.clone();
        p[7] = -0.0;
        p[w * h - 2] = 0.0;
        assert!(scale_safe(&p, 5, &ones(h), &[]));
        let tiny: Vec<f32> = (0..w * h).map(|i| (1 + i % 9) as f32 * 1e-33).collect();
        let sub: Vec<f32> = (0..w * h)
            .map(|i| f32::from_bits(1 + i as u32 % 50))
            .collect();
        let signed: Vec<f32> = plain
            .iter()
            .enumerate()
            .map(|(i, v)| if i % 2 == 0 { *v } else { -v })
            .collect();
        let mut edge = ones(h);
        edge[0] = 1e-6;
        let cases = [
            (tiny, ones(h), false),
            (sub, ones(h), false),
            (signed, ones(h), false),
            (plain.clone(), edge, false),
            (plain, ones(h), true),
        ];
        for (plane, wy, safe) in cases {
            assert_eq!(scale_safe(&plane, 5, &wy, &[]), safe);
            let mut want = plane.clone();
            reference(&mut want, w, h, &bin, &wy, &ones(w));
            let mut got = plane;
            rows3(&mut got, w, h, &bin, &wy, &[], &mut Vec::new());
            assert_eq!(bits(&got), bits(&want), "safe {safe}");
        }
    }

    /// Turbo's passes: the nebula filaments' five three-tap passes at 1080p (radii 1, 1, 2, 2, 2
    /// on a step 3 grid) become two of half the total variance each; the soft layers' (step 6
    /// and 10) become four and three. The total variance stays, to f32 rounding.
    #[test]
    fn turbo_passes_merge_narrow_passes() {
        let var = |r: f32, s: f32| r * (r + 1.0) / 3.0 / (s * s);
        let cases = [
            ([1.0, 1.0, 2.0, 2.0, 2.0], 3.0, 2),
            ([6.0, 6.0, 6.0, 6.0, 7.0], 6.0, 4),
            ([9.0, 9.0, 10.0, 10.0, 10.0], 10.0, 3),
        ];
        for (radii, s, n) in cases {
            let v: Vec<f32> = radii.iter().map(|&r| var(r, s)).collect();
            let got = turbo_passes(&v);
            assert_eq!(got.len(), n, "{v:?}");
            let total: f32 = v.iter().sum();
            assert!(got.iter().all(|&g| g == got[0] && g <= TURBO_PASS_VARIANCE));
            let sum: f32 = got.iter().sum();
            assert!((sum - total).abs() <= 1e-6 * total, "{sum} against {total}");
        }
    }

    /// Turbo leaves the passes alone where it cannot merge them into three-tap ones: any wider
    /// pass (the haze's), a single pass, none.
    #[test]
    fn turbo_passes_keep_wide_and_single_passes() {
        let wide = [7.2f32; 5];
        assert_eq!(turbo_passes(&wide), wide.to_vec());
        let mixed = [0.1f32, 0.1, 0.7];
        assert_eq!(turbo_passes(&mixed), mixed.to_vec());
        assert_eq!(turbo_passes(&[0.3]), vec![0.3]);
        assert_eq!(turbo_passes(&[]), Vec::<f32>::new());
    }

    /// Never more passes than given, and two at least: tiny variances do not fold into one.
    #[test]
    fn turbo_passes_stay_between_two_and_the_given_count() {
        for n in 2..=5 {
            for v in [1e-4f32, 0.05, 0.2, 0.4, 0.6, 2.0 / 3.0] {
                let got = turbo_passes(&vec![v; n]);
                assert!((2..=n).contains(&got.len()), "{n} passes of {v}: {got:?}");
            }
        }
    }
}
