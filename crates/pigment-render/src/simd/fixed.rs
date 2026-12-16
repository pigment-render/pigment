//! Fixed-point pixel arithmetic after the noise (Task 11 round 8, research section 3.F): 16
//! bytes at a time in u16 lanes on wasm32 with simd128, a plain loop elsewhere.

use super::F4;

/// `dst` (premultiplied RGBA8) with `src` (premultiplied RGBA8, the same length) drawn over it
/// source-over, rounding to nearest: `min(255, s + round(d (255 - sa) / 255))` per channel,
/// where `round(v / 255)` for `v` up to 255 * 255 is `(t + (t >> 8)) >> 8` with `t = v + 128`
/// (exact; `v / 255` is never a half, as 255 is odd). This is bit for bit tiny-skia's high
/// precision blend at opacity 1, `round_ties_even((d / 255 (1 - sa / 255) + s / 255) 255)` in
/// f32, over every `d`, `s` and `sa` (`effects::tests`).
pub(crate) fn over(dst: &mut [u8], src: &[u8]) {
    let n = dst.len().min(src.len()) & !3;
    let done = imp::bulk(&mut dst[..n], &src[..n]);
    for (d, s) in dst[done..n]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src[done..n].as_chunks::<4>().0)
    {
        let ia = 255 - u16::from(s[3]);
        for (d, &s) in d.iter_mut().zip(s) {
            *d = s.saturating_add(div255(u16::from(*d) * ia));
        }
    }
}

/// A source alpha shared by every pixel of a tile (Seedwall's grain: the colour matrix's alpha
/// row is a constant), for [`over_const`]: `255 - alpha` over 255 as a Q15 factor `k`, kept
/// only when `q15mulr(d, k)` (the rounding multiply `i16x8.q15mulr_sat` does) is
/// `round(d (255 - alpha) / 255)` for every byte `d`, so the blend's bytes are [`over`]'s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConstAlpha {
    alpha: u8,
    k: i16,
}

impl ConstAlpha {
    /// `None` when no Q15 factor gives [`over`]'s bytes for this alpha (alpha 0, whose factor
    /// 2^15 does not fit, and any other the check refuses).
    pub(crate) fn new(alpha: u8) -> Option<ConstAlpha> {
        let ia = 255 - u32::from(alpha);
        let k = (ia * 32768 + 127) / 255;
        let k = i16::try_from(k).ok()?;
        (0..=255u16)
            .all(|d| q15mulr(d as i16, k) as u16 == u16::from(div255(d * ia as u16)))
            .then_some(ConstAlpha { alpha, k })
    }

    /// The source alpha this blends at.
    #[cfg(test)]
    pub(crate) fn alpha(self) -> u8 {
        self.alpha
    }
}

/// One lane of `i16x8.q15mulr_sat`: `(a b + 2^14) >> 15`, saturated to i16.
#[inline(always)]
fn q15mulr(a: i16, b: i16) -> i16 {
    ((i32::from(a) * i32::from(b) + (1 << 14)) >> 15).clamp(-32768, 32767) as i16
}

/// [`over`] where every source pixel's alpha is `k.alpha()`: per channel `min(255, s +
/// q15mulr(d, k))`, which [`ConstAlpha::new`] checked is `over`'s `round(d (255 - sa) / 255)`
/// for every `d`, so the bytes are the same. On wasm32 eight channels take one rounding
/// multiply by a constant, where `over` spreads each pixel's alpha and divides by 255. The
/// source pixels' alpha bytes are not read: they must all be `k.alpha()`.
pub(crate) fn over_const(dst: &mut [u8], src: &[u8], k: ConstAlpha) {
    let n = dst.len().min(src.len()) & !3;
    let done = imp::bulk_const(&mut dst[..n], &src[..n], k.k);
    for (d, &s) in dst[done..n].iter_mut().zip(&src[done..n]) {
        *d = s.saturating_add(q15mulr(i16::from(*d), k.k) as u8);
    }
}

/// Four pixels (one `F4` each, premultiplied RGBA in 8-bit units) packed to RGBA8 as
/// `F4::pack4_premul` packs them, bit for bit: each channel rounded to nearest, ties to even,
/// and saturated to 0..255 (a NaN to 0), then each colour byte taken down to at most its
/// pixel's alpha byte. For a loop that packs four pixels at a time: on wasm32 its patterns are
/// made once, in [`Pack::new`], and kept in registers (written as constants in the loop, V8
/// builds the alpha swizzle's again on every pass, ten instructions on arm64), and the
/// saturation is a minimum and an unsigned conversion, which V8 makes three instructions per
/// pixel on arm64 where `pack4_premul`'s signed conversion and narrows (LLVM lowers the
/// i32-to-i16 narrow to a clamp and a shuffle) take four and more.
#[derive(Clone, Copy)]
pub(crate) struct Pack(imp::Consts);

impl Pack {
    pub(crate) fn new() -> Pack {
        Pack(imp::consts())
    }

    /// `v` (four pixels) packed, as `F4::pack4_premul(v)`.
    #[inline(always)]
    pub(crate) fn premul(self, v: [F4; 4]) -> [u8; 16] {
        imp::pack16(self.0, v)
    }
}

/// One cell of Turbo's final pass (`coarse::Upsampler`): premultiplied RGBA in [`Q`]ths of an
/// 8-bit level, as 16-bit integers. The sharpened cells reach about -145 to 400 levels (cells in
/// 0..1, the sharpen's overshoot on both axes), so every sum the pass makes stays inside i16,
/// as it does for any cells from -8192 to 8000 (512 levels). Further out the scalar sums
/// saturate, and the wasm32 kernels' may wrap (their `3 v` is a multiply): out-of-range cells
/// give unspecified bytes there.
pub(crate) type Q4 = [i16; 4];

/// The scale of [`Q4`]: 16 steps per 8-bit level.
pub(crate) const Q: f32 = 16.0;

/// Two cells (already scaled to [`Q`]ths of a level) as [`Q4`]s: rounded to nearest, ties to
/// even, saturated to i16 (a NaN to 0). On wasm32 this holds for every lane above
/// `-1.5 * 2^23` that is not NaN (see the kernel); the cells, in 0..1, give lanes from about
/// -2000 to 6000.
#[inline(always)]
pub(crate) fn quant2(a: F4, b: F4) -> [Q4; 2] {
    imp::quant2(a, b)
}

/// The length of a cell row for [`upsample_rows`] over a grid `gw` cells wide: even, and two
/// cells or more past the grid, which the wasm32 kernel reads where the last pixels' cells end
/// in the middle of a vector.
pub(crate) fn row_len(gw: usize) -> usize {
    (gw + 3) & !1
}

/// One cell of the mix along y in [`upsample_rows`]: `(x + 3 y + 34) >> 2` per channel, each
/// add saturating, `x` weighing 1/4 and `y` 3/4, rounded back to [`Q`]ths of a level, plus half
/// a level (8): [`pixel`]'s rounding term, 32, as 8 on each of the four mixed cells its `p + 3 q`
/// sums, added here once per cell instead of twice per four pixels there.
#[cfg_attr(
    all(target_arch = "wasm32", target_feature = "simd128"),
    allow(dead_code)
)]
#[inline(always)]
fn mix(x: &Q4, y: &Q4) -> Q4 {
    std::array::from_fn(|c| three(y[c]).saturating_add(x[c]).saturating_add(34) >> 2)
}

/// `3 v`, as `(v + v) + v`, saturating.
#[cfg_attr(
    all(target_arch = "wasm32", target_feature = "simd128"),
    allow(dead_code)
)]
#[inline(always)]
fn three(v: i16) -> i16 {
    v.saturating_add(v).saturating_add(v)
}

/// A pixel from the mixed cells `p` and `q` ([`mix`], half a level up), weighted 1 and 3: per
/// channel `(p + 3 q) >> 6` (16 per level of 16ths), which rounds to nearest as the half level
/// is in, saturated to 0..255, each colour then taken down to at most the alpha.
#[cfg_attr(
    all(target_arch = "wasm32", target_feature = "simd128"),
    allow(dead_code)
)]
#[inline(always)]
fn pixel(p: &Q4, q: &Q4) -> [u8; 4] {
    let level = |c: usize| (p[c].saturating_add(three(q[c])) >> 6).clamp(0, 255) as u8;
    let a = level(3);
    [level(0).min(a), level(1).min(a), level(2).min(a), a]
}

/// The pixels of one output row from the cell rows `light` (weight 1/4 along y) and `heavy`
/// (3/4), each [`row_len`] long: the rows are mixed cell by cell ([`mix`]), and pixel `x`, `d =
/// d0 + x` device pixels past the grid's origin, in cell `k = d / 2`, reads the mixed `v[k - 1]
/// / 4 + 3 v[k] / 4` when `d` is even, `3 v[k] / 4 + v[k + 1] / 4` when odd ([`pixel`]). The
/// rows hold every cell the row reads, and `d0` is at least 1 (it panics otherwise).
pub(crate) fn upsample_rows(light: &[Q4], heavy: &[Q4], d0: usize, out: &mut [u8]) {
    imp::upsample_rows(light, heavy, d0, out)
}

/// `round(v / 255)` for `v` at most 255 * 255.
#[inline(always)]
fn div255(v: u16) -> u8 {
    let t = v + 128;
    ((t + (t >> 8)) >> 8) as u8
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
mod imp {
    use core::arch::wasm32::*;

    use super::F4;

    /// The swizzle that puts each pixel's alpha byte into its four lanes, and 255 in each lane.
    #[derive(Clone, Copy)]
    pub(super) struct Consts {
        spread: v128,
        k255: v128,
    }

    /// [`Consts`], hidden from LLVM: as constants the swizzle becomes an `i8x16.shuffle` whose
    /// pattern V8 materialises in the loop body on every pass; as values they stay in
    /// registers. The bytes are the same either way. Perf only: do not replace this with plain
    /// constants without re-measuring the upsample in V8.
    pub(super) fn consts() -> Consts {
        core::hint::black_box(Consts {
            spread: spread(),
            k255: f32x4_splat(255.0),
        })
    }

    fn spread() -> v128 {
        i8x16(3, 3, 3, 3, 7, 7, 7, 7, 11, 11, 11, 11, 15, 15, 15, 15)
    }

    /// Pixels 0, 2, 1, 3 (four bytes each) back in order.
    fn reorder() -> v128 {
        i8x16(0, 1, 2, 3, 8, 9, 10, 11, 4, 5, 6, 7, 12, 13, 14, 15)
    }

    /// Per lane `u8(trunc_sat_u32(nearest(min(x, 255))))`: `min` keeps a NaN, which converts
    /// to 0, and the unsigned conversion takes everything below 0 (after rounding) to 0, so each
    /// lane is `pack4`'s byte (`nearest`, then the signed conversion and the two saturating
    /// narrows). The lanes, now at most 255, are taken to 16 bits by keeping each low half
    /// (`uzp1` on arm64) and to 8 bits by the narrow, which saturates nothing.
    #[inline(always)]
    pub(super) fn pack16(k: Consts, v: [F4; 4]) -> [u8; 16] {
        let lanes = |x: F4| {
            let a = x.to_array();
            // SAFETY: `a` is 16 bytes; wasm loads need no alignment.
            let x = unsafe { v128_load(a.as_ptr() as *const v128) };
            u32x4_trunc_sat_f32x4(f32x4_nearest(f32x4_min(x, k.k255)))
        };
        let low = |a: v128, b: v128| {
            i8x16_shuffle::<0, 1, 4, 5, 8, 9, 12, 13, 16, 17, 20, 21, 24, 25, 28, 29>(a, b)
        };
        let ab = low(lanes(v[0]), lanes(v[1]));
        let cd = low(lanes(v[2]), lanes(v[3]));
        let p = u8x16_narrow_i16x8(ab, cd);
        let mut o = [0u8; 16];
        // SAFETY: `o` is 16 bytes; wasm stores need no alignment.
        unsafe {
            // The alpha lane's own minimum is itself.
            v128_store(
                o.as_mut_ptr() as *mut v128,
                u8x16_min(p, i8x16_swizzle(p, k.spread)),
            );
        }
        o
    }

    /// [`super::quant2`] by the magic-number conversion: `x + 1.5 * 2^23` has an ulp of 1, so
    /// the add rounds `x` to nearest, ties to even, and for `|x| < 2^22` the sum's bits are
    /// `0x4b40_0000 + round(x)`. Those bits less `0x4b40_0000` as integers, then the saturating
    /// narrow, give `round(x)` saturated to i16, and so they do for every other `x` above
    /// `-1.5 * 2^23`: a larger sum (or +inf) has larger bits and a smaller positive one smaller
    /// bits, which saturate the same way (`quant_lane_model_matches_quant2`). Two lane ops per
    /// four lanes where `nearest` and the saturating conversion took two on arm64 and about ten
    /// on x64 (V8's fix-ups around `cvttps2dq`). Lanes at or below `-1.5 * 2^23` (cells below
    /// about -2000) and NaN may come out other than [`super::quant2`] says; the cells are in
    /// 0..1.
    #[inline(always)]
    pub(super) fn quant2(a: F4, b: F4) -> [super::Q4; 2] {
        const MAGIC: u32 = 0x4b40_0000;
        let lanes = |x: F4| {
            let a = x.to_array();
            // SAFETY: `a` is 16 bytes; wasm loads need no alignment.
            let x = unsafe { v128_load(a.as_ptr() as *const v128) };
            let bits = f32x4_add(x, f32x4_splat(f32::from_bits(MAGIC)));
            i32x4_sub(bits, i32x4_splat(MAGIC as i32))
        };
        let mut o = [[0i16; 4]; 2];
        // SAFETY: `o` is 16 bytes; wasm stores need no alignment.
        unsafe {
            v128_store(
                o.as_mut_ptr() as *mut v128,
                i16x8_narrow_i32x4(lanes(a), lanes(b)),
            )
        };
        o
    }

    /// `3 v` per lane, one multiply (wrapping), where two saturating adds took two
    /// instructions: the same for every lane from -10922 to 10922, which holds every cell and
    /// mixed cell the pass makes from cells of 0..1 (see [`super::Q4`]).
    #[inline(always)]
    fn three(v: v128) -> v128 {
        i16x8_mul(v, i16x8_splat(3))
    }

    /// [`super::upsample_rows`], four pixels at a time, mixing each two cells along y as it
    /// first needs them, so the mixed row is never stored. The mixed cells `L = [v[k - 1],
    /// v[k]]`, `M = [v[k], v[k + 1]]` and `R = [v[k + 1], v[k + 2]]` give pixels 0 and 2 in one
    /// vector and 1 and 3 in another (`L + 3 M` and `3 M + R` when `d` is even, `3 M + R` and
    /// `M + 3 R` when odd), which the narrow packs as pixels 0, 2, 1, 3 and one swizzle puts in
    /// order. The pairs mixed are those an even number of cells from the first (`L` and `R`
    /// when `d` is even, `M` and the pair after `R` when odd); the pair between two of them is
    /// their middle halves, and the last of one pass is the first of the next. The last few
    /// pixels (fewer than four) are made as four, from the padding cells, and cut.
    pub(super) fn upsample_rows(
        light: &[super::Q4],
        heavy: &[super::Q4],
        d0: usize,
        out: &mut [u8],
    ) {
        let (o16, tail) = out.as_chunks_mut::<16>();
        let n = o16.len() + usize::from(tail.len() >= 4);
        let k0 = d0 >> 1;
        let even = d0 & 1 == 0;
        // The pairs mixed start at cell `j0 + 2 i`, `i` from 0 to `n`: `j0` is `k0 - 1` (`d0`
        // even, so at least 2) or `k0`, and the last pair ends at `j0 + 2 n + 1`.
        let j0 = if even { k0 - 1 } else { k0 };
        assert!(d0 >= 1 && j0 + 2 * n + 1 < light.len().min(heavy.len()));
        // Hidden from LLVM, so V8 keeps them in registers (see `consts`).
        let (alpha, order) = core::hint::black_box((spread(), reorder()));
        let k34 = i16x8_splat(34);
        let (pl, ph) = (light.as_ptr(), heavy.as_ptr());
        // The two cells from cell `j`, mixed along y.
        // SAFETY: cells `j` and `j + 1` lie in both rows for every `j` loaded (asserted above).
        let mixed = |j: usize| unsafe {
            let x = v128_load(pl.add(j) as *const v128);
            let y = v128_load(ph.add(j) as *const v128);
            i16x8_shr(i16x8_add_sat(i16x8_add_sat(three(y), x), k34), 2)
        };
        let pack = |e: v128, o: v128| {
            let (e, o) = (i16x8_shr(e, 6), i16x8_shr(o, 6));
            let b = i8x16_swizzle(u8x16_narrow_i16x8(e, o), order);
            u8x16_min(b, i8x16_swizzle(b, alpha))
        };
        let store = |o: &mut [u8; 16], b: v128| {
            // SAFETY: `o` is 16 bytes; wasm stores need no alignment.
            unsafe { v128_store(o.as_mut_ptr() as *mut v128, b) }
        };
        // Pass `i`'s pixels 0 and 2, and 1 and 3, `even` as `d0` is (a constant in each loop
        // below, so neither tests it per pass).
        let mut first = mixed(j0);
        let mut four = |i: usize, even: bool| {
            let next = mixed(j0 + 2 * i + 2);
            let mid = i64x2_shuffle::<1, 2>(first, next);
            let l = first;
            first = next;
            if even {
                let m3 = three(mid);
                (i16x8_add_sat(l, m3), i16x8_add_sat(m3, next))
            } else {
                (i16x8_add_sat(three(l), mid), i16x8_add_sat(l, three(mid)))
            }
        };
        // Two passes per loop step, then the odd one: V8's baseline compiler (Liftoff) does
        // not unroll, and pays for each step's loop-carried values.
        let (o32, o16r) = o16.as_chunks_mut::<2>();
        let m = o32.len() * 2;
        if even {
            for (i, o) in o32.iter_mut().enumerate() {
                let (e, od) = four(2 * i, true);
                store(&mut o[0], pack(e, od));
                let (e, od) = four(2 * i + 1, true);
                store(&mut o[1], pack(e, od));
            }
        } else {
            for (i, o) in o32.iter_mut().enumerate() {
                let (e, od) = four(2 * i, false);
                store(&mut o[0], pack(e, od));
                let (e, od) = four(2 * i + 1, false);
                store(&mut o[1], pack(e, od));
            }
        }
        if let [o] = o16r {
            let (e, od) = four(m, even);
            store(o, pack(e, od));
        }
        let rest = tail.len() & !3;
        if rest > 0 {
            let mut t = [0u8; 16];
            let (e, od) = four(o16.len(), even);
            store(&mut t, pack(e, od));
            tail[..rest].copy_from_slice(&t[..rest]);
        }
    }

    /// [`super::over_const`], sixteen bytes at a time: the destination widened to i16 (bytes
    /// fit), one rounding multiply by `k` per eight channels, narrowed back (the products are
    /// at most 255, so nothing saturates) and added to the source, saturating. Returns how many
    /// bytes it did.
    pub(super) fn bulk_const(dst: &mut [u8], src: &[u8], k: i16) -> usize {
        let n = dst.len().min(src.len()) / 16;
        let (d16, _) = dst[..n * 16].as_chunks_mut::<16>();
        let (s16, _) = src[..n * 16].as_chunks::<16>();
        let kv = i16x8_splat(k);
        let one = |d: &mut [u8; 16], s: &[u8; 16]| {
            // SAFETY: `d` and `s` are 16 bytes each; wasm loads and stores need no alignment.
            unsafe {
                let dv = v128_load(d.as_ptr() as *const v128);
                let sv = v128_load(s.as_ptr() as *const v128);
                let lo = i16x8_q15mulr_sat(u16x8_extend_low_u8x16(dv), kv);
                let hi = i16x8_q15mulr_sat(u16x8_extend_high_u8x16(dv), kv);
                v128_store(
                    d.as_mut_ptr() as *mut v128,
                    u8x16_add_sat(sv, u8x16_narrow_i16x8(lo, hi)),
                );
            }
        };
        // Two vectors per loop step: V8's baseline compiler (Liftoff) does not unroll.
        let (d32, d_rest) = d16.as_chunks_mut::<2>();
        let (s32, s_rest) = s16.as_chunks::<2>();
        for (d, s) in d32.iter_mut().zip(s32) {
            one(&mut d[0], &s[0]);
            one(&mut d[1], &s[1]);
        }
        if let ([d], [s]) = (d_rest, s_rest) {
            one(d, s);
        }
        n * 16
    }

    /// Four pixels at a time. Returns how many bytes it did.
    pub(super) fn bulk(dst: &mut [u8], src: &[u8]) -> usize {
        let (d16, _) = dst.as_chunks_mut::<16>();
        let (s16, _) = src.as_chunks::<16>();
        // Each pixel's alpha byte into its four lanes (hidden from LLVM, see `consts`).
        let alpha = core::hint::black_box(spread());
        let k128 = u16x8_splat(128);
        // `div255` without its last shift: `t + (t >> 8)` is under 2^16 (`t` is at most
        // 255 * 255 + 128), so its high byte is the quotient, at most 255.
        let div = |v: v128| {
            let t = u16x8_add(v, k128);
            u16x8_add(t, u16x8_shr(t, 8))
        };
        for (d, s) in d16.iter_mut().zip(s16) {
            // SAFETY: `d` and `s` are 16 bytes each; wasm loads and stores need no alignment.
            unsafe {
                let dv = v128_load(d.as_ptr() as *const v128);
                let sv = v128_load(s.as_ptr() as *const v128);
                let ia = v128_not(i8x16_swizzle(sv, alpha));
                let lo = div(i16x8_mul(
                    u16x8_extend_low_u8x16(dv),
                    u16x8_extend_low_u8x16(ia),
                ));
                let hi = div(i16x8_mul(
                    u16x8_extend_high_u8x16(dv),
                    u16x8_extend_high_u8x16(ia),
                ));
                // Each lane's high byte (`uzp2` on arm64), where the shift and the narrow
                // took four instructions.
                let q = i8x16_shuffle::<1, 3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 23, 25, 27, 29, 31>(
                    lo, hi,
                );
                v128_store(d.as_mut_ptr() as *mut v128, u8x16_add_sat(sv, q));
            }
        }
        d16.len().min(s16.len()) * 16
    }
}

#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
mod imp {
    use super::F4;

    /// Nothing to keep.
    #[derive(Clone, Copy)]
    pub(super) struct Consts;

    pub(super) fn consts() -> Consts {
        Consts
    }

    #[inline(always)]
    pub(super) fn pack16(_: Consts, v: [F4; 4]) -> [u8; 16] {
        F4::pack4_premul(v)
    }

    /// [`super::quant2`] one lane at a time: Rust's `as` saturates (a NaN to 0) as
    /// `i32x4.trunc_sat_f32x4_s` does, then the clamp to i16 as the narrow.
    #[inline(always)]
    pub(super) fn quant2(a: F4, b: F4) -> [super::Q4; 2] {
        let q = |x: F4| {
            x.to_array()
                .map(|v| (v.round_ties_even() as i32).clamp(-32768, 32767) as i16)
        };
        [q(a), q(b)]
    }

    /// [`super::upsample_rows`], a pixel at a time.
    pub(super) fn upsample_rows(
        light: &[super::Q4],
        heavy: &[super::Q4],
        d0: usize,
        out: &mut [u8],
    ) {
        let v = |k: usize| super::mix(&light[k], &heavy[k]);
        for (i, o) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let d = d0 + i;
            let k = d >> 1;
            *o = if d & 1 == 0 {
                super::pixel(&v(k - 1), &v(k))
            } else {
                super::pixel(&v(k + 1), &v(k))
            };
        }
    }

    /// Nothing in bulk: the caller's loop does every pixel.
    pub(super) fn bulk(_dst: &mut [u8], _src: &[u8]) -> usize {
        0
    }

    /// Nothing in bulk: the caller's loop does every channel.
    pub(super) fn bulk_const(_dst: &mut [u8], _src: &[u8], _k: i16) -> usize {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The wasm32 lane arithmetic of [`Pack`], one lane in scalar: `min` keeping a NaN (as
    /// `f32x4.min` does), round half to even, the saturating unsigned conversion (Rust's `as`,
    /// as `i32x4.trunc_sat_f32x4_u`), then the low byte.
    fn lane_model(x: f32) -> u8 {
        let m = if x.is_nan() { x } else { x.min(255.0) };
        m.round_ties_even() as u32 as u8
    }

    /// The model gives `pack4`'s byte for a spread of every f32 bit pattern (one in 61, which
    /// lands on every exponent and both signs), the floats from -2 to 258 one in 127, the ties,
    /// both zeros, the infinities and NaN. The wasm32 code itself was checked against
    /// `pack4_premul` on every f32 bit pattern inside V8 (task 11 round 13 CU's report).
    #[test]
    fn pack_lane_model_matches_pack4() {
        let lo = (-2.0f32).to_bits();
        let mut xs: Vec<f32> = (0..=u32::MAX / 61)
            .map(|i| f32::from_bits(i * 61))
            .collect();
        xs.extend((0..).step_by(127).map_while(|i: u32| {
            // From 258 down through 0 to -2, by bit pattern.
            let b = 258f32.to_bits().checked_sub(i)?;
            Some(f32::from_bits(b))
        }));
        xs.extend((0..(lo - 0x8000_0000) / 127).map(|i| f32::from_bits(0x8000_0000 + i * 127)));
        xs.extend((0..=512).map(|h| h as f32 / 2.0 - 1.0));
        xs.extend([
            0.0,
            -0.0,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            -f32::NAN,
        ]);
        for x in xs {
            let want = F4::pack4([F4::splat(x); 4])[0];
            assert_eq!(lane_model(x), want, "{x:e} ({:#x})", x.to_bits());
        }
    }

    /// The wasm32 lane arithmetic of [`quant2`], one lane in scalar: add `1.5 * 2^23` in f32,
    /// take the bits less `0x4b40_0000` as an i32 (wrapping, as `i32x4.sub`), then saturate to
    /// i16 (`i16x8.narrow_i32x4_s`).
    fn quant_lane_model(x: f32) -> i16 {
        const MAGIC: u32 = 0x4b40_0000;
        let bits = (x + f32::from_bits(MAGIC)).to_bits() as i32;
        bits.wrapping_sub(MAGIC as i32).clamp(-32768, 32767) as i16
    }

    /// The model gives [`quant2`]'s value (scalar: round half to even, saturate to i16) for
    /// every float above `-1.5 * 2^23`: every bit pattern from there to +inf one in 61, every
    /// quarter from -40000 to 40000 (the ties and both saturation edges), and both zeros.
    #[test]
    fn quant_lane_model_matches_quant2() {
        let want = |x: f32| (x.round_ties_even() as i32).clamp(-32768, 32767) as i16;
        let low = -1.5 * 8_388_608.0f32;
        // Positive floats from +0 to +inf, then the negative ones down to just above `low`.
        let pos = (0..=f32::INFINITY.to_bits())
            .step_by(61)
            .map(f32::from_bits);
        let neg = (0x8000_0000..low.to_bits()).step_by(61).map(f32::from_bits);
        let quarters = (-160_000..=160_000).map(|q| q as f32 / 4.0);
        for x in pos
            .chain(neg)
            .chain(quarters)
            .chain([0.0, -0.0, f32::INFINITY])
        {
            assert!(x > low);
            assert_eq!(quant_lane_model(x), want(x), "{x:e} ({:#x})", x.to_bits());
        }
    }

    /// [`mix`] then [`pixel`] (the rounding term in the mix) give the bytes of round 19's
    /// mix, `(x + 3 y + 2) >> 2`, then pixel, `(p + 3 q + 32) >> 6`, for cells from -8192 to
    /// 8000, where neither saturates (the sharpened cells of 0..1 lie within about -2000 and
    /// 6000; far outside, where a sum saturates, the two may differ): random cells, the ends,
    /// and every rounding edge of one level.
    #[test]
    fn mix_then_pixel_matches_round_19() {
        let old = |[px, py, qx, qy]: [i16; 4]| {
            let mix = |x: i16, y: i16| three(y).saturating_add(x).saturating_add(2) >> 2;
            let (p, q) = (mix(px, py), mix(qx, qy));
            (p.saturating_add(three(q)).saturating_add(32) >> 6).clamp(0, 255) as u8
        };
        let new = |[px, py, qx, qy]: [i16; 4]| {
            pixel(&mix(&[px; 4], &[py; 4]), &mix(&[qx; 4], &[qy; 4]))[3]
        };
        let edges = [
            -8192, -8191, -2000, -40, -1, 0, 1, 2, 3, 31, 32, 33, 4080, 4096, 7999, 8000,
        ];
        let mut s = 9u32;
        let mut rand = || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s
        };
        for _ in 0..2_000_000 {
            let v: [i16; 4] = std::array::from_fn(|_| {
                let r = rand();
                match r % 4 {
                    0 => edges[(r >> 8) as usize % edges.len()],
                    1 => ((r >> 16) % 16193) as i16 - 8192,
                    _ => ((r >> 16) % 8000) as i16 - 2000,
                }
            });
            assert_eq!(new(v), old(v), "{v:?}");
        }
        for a in -8192..=8000i16 {
            for v in [
                [a, a, a, a],
                [0, a, 0, a],
                [a, 0, a, 0],
                [a, 0, 0, a],
                [0, a, a, 0],
            ] {
                assert_eq!(new(v), old(v), "{v:?}");
            }
        }
    }

    /// [`Pack::premul`] is `F4::pack4_premul`, colour above and below alpha included.
    #[test]
    fn pack_premul_matches_pack4_premul() {
        let vals = [
            0.0f32,
            -0.0,
            0.5,
            1.5,
            2.5,
            127.5,
            200.0,
            254.5,
            255.0,
            255.5,
            300.0,
            -0.5,
            -3.0,
            1e30,
            -1e30,
            f32::NAN,
        ];
        let pack = Pack::new();
        let mut s = 7u32;
        for _ in 0..20_000 {
            let v: [F4; 4] = std::array::from_fn(|_| {
                F4::load(&std::array::from_fn(|_| {
                    s ^= s << 13;
                    s ^= s >> 17;
                    s ^= s << 5;
                    vals[s as usize % vals.len()]
                }))
            });
            assert_eq!(pack.premul(v), F4::pack4_premul(v));
        }
    }

    thread_local! {
        /// Bytes the wasm32 SIMD kernel blended in `over_const_matches_over_for_every_accepted_alpha`.
        static SIMD_CHECKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// Every destination byte, every source byte at or under alpha, at every alpha that
    /// [`ConstAlpha::new`] accepts: [`over_const`] gives [`over`]'s bytes. Lengths that are not
    /// a multiple of 16 bytes (the scalar tail) are covered too. Alphas it refuses keep `over`.
    #[test]
    fn over_const_matches_over_for_every_accepted_alpha() {
        let mut accepted = 0;
        for a in 0..=255u8 {
            let Some(k) = ConstAlpha::new(a) else {
                continue;
            };
            accepted += 1;
            assert_eq!(k.alpha(), a);
            for n in [256 * 4, 4, 12, 20, 36] {
                let dst: Vec<u8> = (0..n).map(|i| (i * 7 % 256) as u8).collect();
                let mut dst_all = Vec::with_capacity(256 * 4);
                for d in 0..=255u8 {
                    dst_all.extend_from_slice(&[d, 255 - d, d / 2, d]);
                }
                let dst = if n == 256 * 4 { dst_all } else { dst };
                // Premultiplied sources: colour at most alpha, every value up to it.
                let src: Vec<u8> = (0..n)
                    .map(|i| {
                        if i % 4 == 3 {
                            a
                        } else {
                            (i / 4 * 13 + i % 4 * 5) as u8 % (a.saturating_add(1)).max(1)
                        }
                    })
                    .collect();
                let (mut want, mut got) = (dst.clone(), dst.clone());
                over(&mut want, &src);
                over_const(&mut got, &src, k);
                assert!(want == got, "alpha {a}, {n} bytes");
                // The kernel alone (no scalar tail) on the whole 16-byte part, so on wasm32 with
                // simd128 the SIMD lanes are what this checks, not the scalar loop.
                let mut bulk = dst.clone();
                let done = imp::bulk_const(&mut bulk, &src, k.k);
                if cfg!(all(target_arch = "wasm32", target_feature = "simd128")) {
                    assert_eq!(done, n / 16 * 16, "the SIMD kernel ran");
                    SIMD_CHECKED.set(SIMD_CHECKED.get() + done);
                } else {
                    assert_eq!(done, 0);
                }
                assert!(
                    bulk[..done] == want[..done],
                    "alpha {a}, {n} bytes, SIMD part"
                );
            }
        }
        // Most alphas take the constant path; 0 never does (its factor is 2^15).
        assert!(accepted > 200, "{accepted}");
        assert!(ConstAlpha::new(0).is_none());
        if cfg!(all(target_arch = "wasm32", target_feature = "simd128")) {
            println!(
                "SIMD kernel checked: {accepted} alphas, {} bytes",
                SIMD_CHECKED.get()
            );
        }
    }

    /// The model of `i16x8.q15mulr_sat` the check relies on, against the spec's definition
    /// (`sat16((a b + 2^14) >> 15)`, here in i64) over the operands the blend uses.
    #[test]
    fn q15_model_is_the_spec() {
        for d in 0..=255i16 {
            for k in [0i16, 1, 128, 16384, 31483, 32767] {
                let spec = ((i64::from(d) * i64::from(k) + (1 << 14)) >> 15).clamp(-32768, 32767);
                assert_eq!(i64::from(q15mulr(d, k)), spec, "{d} {k}");
            }
        }
    }
}
