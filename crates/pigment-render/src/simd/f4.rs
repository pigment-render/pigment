//! Four f32 lanes: NEON on aarch64, simd128 on wasm32 (when built with +simd128), scalar otherwise.
//! LLVM did not vectorise the `[f32; 4]` loops in the noise kernel on its own, so this is explicit.
//!
//! `from_u8` and `pack4` move RGBA8 pixels in and out (one pixel per `F4`): `pack4` rounds to
//! nearest, ties to even (`f32::round_ties_even`), and saturates to 0..255, the same on every
//! target; `pack4_premul` then takes each pixel's colour bytes to at most its alpha byte, as
//! premultiplied RGBA8 needs. `nearest` rounds the same way and `floor` down, lane by lane;
//! `min` and `max` are only used on values that are not NaN. `max_num` and `min_num` are `max`
//! and `min` that take `o` where `self` is NaN, on every target (`o` must not be NaN). `clamp` is
//! `f32::clamp` lane by lane, on every target: `lo` where `self < lo`, then `hi` where above
//! `hi`, so a NaN or a negative zero passes through. `lt` gives the lanes where `self < o` as
//! bits 0 to 3 (lane 0 in bit 0); a NaN lane is not less. `evens` loads lanes 0, 2, 4 and 6 of
//! eight values. `transpose` takes four `F4`s as the rows of a 4 x 4 matrix to its columns, bits
//! unchanged.
//!
//! `clamp0(hi)` is `max(0)` then `min(hi)` for a `hi` of at least +0, `unit` is `clamp0(1)`, and
//! `max0(o)` is `max(o)` then `max(0)`, all on values that are not NaN (a zero comes out +0).
//! They are whole-number maxima and minima of the bits: a float of at least +0 orders as its
//! bits do, and one below it (or -0) has negative bits. One instruction per step on every
//! target, where wasm's `f32x4.max` and `min`, which must propagate NaN, take about eight on x86
//! (V8 runs `maxps` both ways and merges the two) and `pmax` and `pmin` two on arm64.
//!
//! A NaN lane would come out `hi` or 0 by its sign bit, and the default NaN's sign differs by
//! platform (positive on arm64, negative on x86), so NaN must never reach these. It cannot from
//! validated commands: `cmd` rejects every non-finite number, and Fast's colour matrix sums
//! finite terms left to right, so a partial sum that overflows stays at one infinity (never
//! `inf - inf`) before its clamp to 0..1.

#[cfg(target_arch = "aarch64")]
mod imp {
    use std::arch::aarch64::*;
    #[derive(Clone, Copy)]
    pub struct F4(float32x4_t);
    impl F4 {
        #[inline(always)]
        pub fn splat(v: f32) -> Self {
            unsafe { F4(vdupq_n_f32(v)) }
        }
        #[inline(always)]
        pub fn load(a: &[f32; 4]) -> Self {
            unsafe { F4(vld1q_f32(a.as_ptr())) }
        }
        #[inline(always)]
        pub fn add(self, o: Self) -> Self {
            unsafe { F4(vaddq_f32(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn sub(self, o: Self) -> Self {
            unsafe { F4(vsubq_f32(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn mul(self, o: Self) -> Self {
            unsafe { F4(vmulq_f32(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn abs(self) -> Self {
            unsafe { F4(vabsq_f32(self.0)) }
        }
        #[inline(always)]
        pub fn max(self, o: Self) -> Self {
            unsafe { F4(vmaxq_f32(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn max_num(self, o: Self) -> Self {
            // IEEE maxNum: a NaN lane takes the other operand's value.
            unsafe { F4(vmaxnmq_f32(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn min(self, o: Self) -> Self {
            unsafe { F4(vminq_f32(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn min_num(self, o: Self) -> Self {
            // IEEE minNum: a NaN lane takes the other operand's value.
            unsafe { F4(vminnmq_f32(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn clamp(self, lo: Self, hi: Self) -> Self {
            unsafe {
                let t = vbslq_f32(vcltq_f32(self.0, lo.0), lo.0, self.0);
                F4(vbslq_f32(vcgtq_f32(t, hi.0), hi.0, t))
            }
        }
        #[inline(always)]
        pub fn clamp0(self, hi: Self) -> Self {
            unsafe {
                let x = vmaxq_s32(vreinterpretq_s32_f32(self.0), vdupq_n_s32(0));
                F4(vreinterpretq_f32_s32(vminq_s32(
                    x,
                    vreinterpretq_s32_f32(hi.0),
                )))
            }
        }
        #[inline(always)]
        pub fn max0(self, o: Self) -> Self {
            unsafe {
                let m = vmaxq_s32(vreinterpretq_s32_f32(self.0), vreinterpretq_s32_f32(o.0));
                F4(vreinterpretq_f32_s32(vmaxq_s32(m, vdupq_n_s32(0))))
            }
        }
        #[inline(always)]
        pub fn transpose(v: [F4; 4]) -> [F4; 4] {
            unsafe {
                // Rows 0 and 1 (and 2 and 3) interleaved by lanes, then joined by halves.
                let a = vtrnq_f32(v[0].0, v[1].0);
                let b = vtrnq_f32(v[2].0, v[3].0);
                let (a0, a1) = (vreinterpretq_f64_f32(a.0), vreinterpretq_f64_f32(a.1));
                let (b0, b1) = (vreinterpretq_f64_f32(b.0), vreinterpretq_f64_f32(b.1));
                [
                    F4(vreinterpretq_f32_f64(vzip1q_f64(a0, b0))),
                    F4(vreinterpretq_f32_f64(vzip1q_f64(a1, b1))),
                    F4(vreinterpretq_f32_f64(vzip2q_f64(a0, b0))),
                    F4(vreinterpretq_f32_f64(vzip2q_f64(a1, b1))),
                ]
            }
        }
        #[inline(always)]
        pub fn div(self, o: Self) -> Self {
            unsafe { F4(vdivq_f32(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn evens(a: &[f32; 8]) -> Self {
            unsafe {
                F4(vuzp1q_f32(
                    vld1q_f32(a.as_ptr()),
                    vld1q_f32(a.as_ptr().add(4)),
                ))
            }
        }
        #[inline(always)]
        pub fn lt(self, o: Self) -> u32 {
            unsafe {
                let m = vcltq_f32(self.0, o.0);
                let w: [u32; 4] = [1, 2, 4, 8];
                vaddvq_u32(vandq_u32(m, vld1q_u32(w.as_ptr())))
            }
        }
        #[inline(always)]
        pub fn floor(self) -> Self {
            unsafe { F4(vrndmq_f32(self.0)) }
        }
        #[inline(always)]
        pub fn nearest(self) -> Self {
            unsafe { F4(vrndnq_f32(self.0)) }
        }
        #[inline(always)]
        pub fn sqrt(self) -> Self {
            unsafe { F4(vsqrtq_f32(self.0)) }
        }
        #[inline(always)]
        pub fn to_array(self) -> [f32; 4] {
            let mut o = [0f32; 4];
            unsafe { vst1q_f32(o.as_mut_ptr(), self.0) };
            o
        }
        #[inline(always)]
        pub fn from_u8(p: &[u8; 4]) -> Self {
            F4::load(&p.map(f32::from))
        }
        #[inline(always)]
        pub fn pack4(v: [F4; 4]) -> [u8; 16] {
            unsafe {
                let a = vqmovn_s32(vcvtnq_s32_f32(v[0].0));
                let b = vqmovn_s32(vcvtnq_s32_f32(v[1].0));
                let c = vqmovn_s32(vcvtnq_s32_f32(v[2].0));
                let d = vqmovn_s32(vcvtnq_s32_f32(v[3].0));
                let lo = vqmovun_s16(vcombine_s16(a, b));
                let hi = vqmovun_s16(vcombine_s16(c, d));
                let mut o = [0u8; 16];
                vst1q_u8(o.as_mut_ptr(), vcombine_u8(lo, hi));
                o
            }
        }
        #[inline(always)]
        pub fn pack4_premul(v: [F4; 4]) -> [u8; 16] {
            // Each pixel's alpha byte, for its four bytes.
            const ALPHA: [u8; 16] = [3, 3, 3, 3, 7, 7, 7, 7, 11, 11, 11, 11, 15, 15, 15, 15];
            let p = F4::pack4(v);
            unsafe {
                let p = vld1q_u8(p.as_ptr());
                let a = vqtbl1q_u8(p, vld1q_u8(ALPHA.as_ptr()));
                let mut o = [0u8; 16];
                vst1q_u8(o.as_mut_ptr(), vminq_u8(p, a));
                o
            }
        }
    }
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
mod imp {
    use core::arch::wasm32::*;
    #[derive(Clone, Copy)]
    pub struct F4(v128);
    impl F4 {
        #[inline(always)]
        pub fn splat(v: f32) -> Self {
            F4(f32x4_splat(v))
        }
        #[inline(always)]
        pub fn load(a: &[f32; 4]) -> Self {
            unsafe { F4(v128_load(a.as_ptr() as *const v128)) }
        }
        #[inline(always)]
        pub fn add(self, o: Self) -> Self {
            F4(f32x4_add(self.0, o.0))
        }
        #[inline(always)]
        pub fn sub(self, o: Self) -> Self {
            F4(f32x4_sub(self.0, o.0))
        }
        #[inline(always)]
        pub fn mul(self, o: Self) -> Self {
            F4(f32x4_mul(self.0, o.0))
        }
        #[inline(always)]
        pub fn abs(self) -> Self {
            F4(f32x4_abs(self.0))
        }
        #[inline(always)]
        pub fn max(self, o: Self) -> Self {
            F4(f32x4_max(self.0, o.0))
        }
        #[inline(always)]
        pub fn max_num(self, o: Self) -> Self {
            // `pmax(o, self)` is `o < self ? self : o`: `o` where `self` is NaN.
            F4(f32x4_pmax(o.0, self.0))
        }
        #[inline(always)]
        pub fn min(self, o: Self) -> Self {
            F4(f32x4_min(self.0, o.0))
        }
        #[inline(always)]
        pub fn min_num(self, o: Self) -> Self {
            // `pmin(o, self)` is `self < o ? self : o`: `o` where `self` is NaN.
            F4(f32x4_pmin(o.0, self.0))
        }
        #[inline(always)]
        pub fn clamp(self, lo: Self, hi: Self) -> Self {
            // `pmax(x, lo)` is `x < lo ? lo : x`, `pmin(t, hi)` is `hi < t ? hi : t`.
            F4(f32x4_pmin(f32x4_pmax(self.0, lo.0), hi.0))
        }
        #[inline(always)]
        pub fn clamp0(self, hi: Self) -> Self {
            F4(i32x4_min(i32x4_max(self.0, i32x4_splat(0)), hi.0))
        }
        #[inline(always)]
        pub fn max0(self, o: Self) -> Self {
            F4(i32x4_max(i32x4_max(self.0, o.0), i32x4_splat(0)))
        }
        #[inline(always)]
        pub fn transpose(v: [F4; 4]) -> [F4; 4] {
            let [a, b, c, d] = v.map(|x| x.0);
            // Rows 0 and 1 (and 2 and 3) interleaved by lanes, then joined by halves.
            let ab0 = i32x4_shuffle::<0, 4, 1, 5>(a, b);
            let ab1 = i32x4_shuffle::<2, 6, 3, 7>(a, b);
            let cd0 = i32x4_shuffle::<0, 4, 1, 5>(c, d);
            let cd1 = i32x4_shuffle::<2, 6, 3, 7>(c, d);
            [
                F4(i64x2_shuffle::<0, 2>(ab0, cd0)),
                F4(i64x2_shuffle::<1, 3>(ab0, cd0)),
                F4(i64x2_shuffle::<0, 2>(ab1, cd1)),
                F4(i64x2_shuffle::<1, 3>(ab1, cd1)),
            ]
        }
        #[inline(always)]
        pub fn div(self, o: Self) -> Self {
            F4(f32x4_div(self.0, o.0))
        }
        #[inline(always)]
        pub fn evens(a: &[f32; 8]) -> Self {
            let (lo, hi) = (
                F4::load(&[a[0], a[1], a[2], a[3]]),
                F4::load(&[a[4], a[5], a[6], a[7]]),
            );
            F4(i32x4_shuffle::<0, 2, 4, 6>(lo.0, hi.0))
        }
        #[inline(always)]
        pub fn lt(self, o: Self) -> u32 {
            u32::from(i32x4_bitmask(f32x4_lt(self.0, o.0)))
        }
        #[inline(always)]
        pub fn floor(self) -> Self {
            F4(f32x4_floor(self.0))
        }
        #[inline(always)]
        pub fn nearest(self) -> Self {
            F4(f32x4_nearest(self.0))
        }
        #[inline(always)]
        pub fn sqrt(self) -> Self {
            F4(f32x4_sqrt(self.0))
        }
        #[inline(always)]
        pub fn to_array(self) -> [f32; 4] {
            let mut o = [0f32; 4];
            unsafe { v128_store(o.as_mut_ptr() as *mut v128, self.0) };
            o
        }
        #[inline(always)]
        pub fn from_u8(p: &[u8; 4]) -> Self {
            let w = u32::from_le_bytes(*p);
            let v = u32x4_splat(w);
            // Byte k of the word into lane k, zero extended, then converted.
            let b = i8x16_swizzle(
                v,
                i8x16(0, -1, -1, -1, 1, -1, -1, -1, 2, -1, -1, -1, 3, -1, -1, -1),
            );
            F4(f32x4_convert_i32x4(b))
        }
        #[inline(always)]
        pub fn pack4(v: [F4; 4]) -> [u8; 16] {
            let r = |x: F4| i32x4_trunc_sat_f32x4(f32x4_nearest(x.0));
            let ab = i16x8_narrow_i32x4(r(v[0]), r(v[1]));
            let cd = i16x8_narrow_i32x4(r(v[2]), r(v[3]));
            let mut o = [0u8; 16];
            unsafe { v128_store(o.as_mut_ptr() as *mut v128, u8x16_narrow_i16x8(ab, cd)) };
            o
        }
        #[inline(always)]
        pub fn pack4_premul(v: [F4; 4]) -> [u8; 16] {
            let r = |x: F4| i32x4_trunc_sat_f32x4(f32x4_nearest(x.0));
            let ab = i16x8_narrow_i32x4(r(v[0]), r(v[1]));
            let cd = i16x8_narrow_i32x4(r(v[2]), r(v[3]));
            let p = u8x16_narrow_i16x8(ab, cd);
            // Each pixel's alpha byte, for its four bytes.
            let a = i8x16_swizzle(
                p,
                i8x16(3, 3, 3, 3, 7, 7, 7, 7, 11, 11, 11, 11, 15, 15, 15, 15),
            );
            let mut o = [0u8; 16];
            unsafe { v128_store(o.as_mut_ptr() as *mut v128, u8x16_min(p, a)) };
            o
        }
    }
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "wasm32", target_feature = "simd128")
)))]
mod imp {
    #[derive(Clone, Copy)]
    pub struct F4([f32; 4]);
    impl F4 {
        #[inline(always)]
        pub fn splat(v: f32) -> Self {
            F4([v; 4])
        }
        #[inline(always)]
        pub fn load(a: &[f32; 4]) -> Self {
            F4(*a)
        }
        #[inline(always)]
        pub fn add(self, o: Self) -> Self {
            F4(std::array::from_fn(|i| self.0[i] + o.0[i]))
        }
        #[inline(always)]
        pub fn sub(self, o: Self) -> Self {
            F4(std::array::from_fn(|i| self.0[i] - o.0[i]))
        }
        #[inline(always)]
        pub fn mul(self, o: Self) -> Self {
            F4(std::array::from_fn(|i| self.0[i] * o.0[i]))
        }
        #[inline(always)]
        pub fn abs(self) -> Self {
            F4(self.0.map(f32::abs))
        }
        #[inline(always)]
        pub fn max(self, o: Self) -> Self {
            F4(std::array::from_fn(|i| self.0[i].max(o.0[i])))
        }
        #[inline(always)]
        pub fn max_num(self, o: Self) -> Self {
            // `f32::max` already takes the other operand for a NaN.
            F4(std::array::from_fn(|i| self.0[i].max(o.0[i])))
        }
        #[inline(always)]
        pub fn min(self, o: Self) -> Self {
            F4(std::array::from_fn(|i| self.0[i].min(o.0[i])))
        }
        #[inline(always)]
        pub fn min_num(self, o: Self) -> Self {
            // `f32::min` already takes the other operand for a NaN.
            F4(std::array::from_fn(|i| self.0[i].min(o.0[i])))
        }
        #[inline(always)]
        pub fn clamp(self, lo: Self, hi: Self) -> Self {
            F4(std::array::from_fn(|i| {
                let mut v = self.0[i];
                if v < lo.0[i] {
                    v = lo.0[i];
                }
                if v > hi.0[i] {
                    v = hi.0[i];
                }
                v
            }))
        }
        #[inline(always)]
        pub fn clamp0(self, hi: Self) -> Self {
            F4(std::array::from_fn(|i| {
                let v = (self.0[i].to_bits() as i32).max(0);
                f32::from_bits(v.min(hi.0[i].to_bits() as i32) as u32)
            }))
        }
        #[inline(always)]
        pub fn max0(self, o: Self) -> Self {
            F4(std::array::from_fn(|i| {
                let m = (self.0[i].to_bits() as i32).max(o.0[i].to_bits() as i32);
                f32::from_bits(m.max(0) as u32)
            }))
        }
        #[inline(always)]
        pub fn transpose(v: [F4; 4]) -> [F4; 4] {
            std::array::from_fn(|c| F4(std::array::from_fn(|r| v[r].0[c])))
        }
        #[inline(always)]
        pub fn div(self, o: Self) -> Self {
            F4(std::array::from_fn(|i| self.0[i] / o.0[i]))
        }
        #[inline(always)]
        pub fn evens(a: &[f32; 8]) -> Self {
            F4([a[0], a[2], a[4], a[6]])
        }
        #[inline(always)]
        pub fn lt(self, o: Self) -> u32 {
            (0..4).fold(0, |m, i| m | u32::from(self.0[i] < o.0[i]) << i)
        }
        #[inline(always)]
        pub fn floor(self) -> Self {
            F4(self.0.map(f32::floor))
        }
        #[inline(always)]
        pub fn nearest(self) -> Self {
            F4(self.0.map(f32::round_ties_even))
        }
        #[inline(always)]
        pub fn sqrt(self) -> Self {
            F4(self.0.map(f32::sqrt))
        }
        #[inline(always)]
        pub fn to_array(self) -> [f32; 4] {
            self.0
        }
        #[inline(always)]
        pub fn from_u8(p: &[u8; 4]) -> Self {
            F4(p.map(f32::from))
        }
        #[inline(always)]
        pub fn pack4(v: [F4; 4]) -> [u8; 16] {
            let mut o = [0u8; 16];
            for (k, x) in v.iter().enumerate() {
                for (c, &f) in x.0.iter().enumerate() {
                    o[k * 4 + c] = f.round_ties_even().clamp(0.0, 255.0) as u8;
                }
            }
            o
        }
        #[inline(always)]
        pub fn pack4_premul(v: [F4; 4]) -> [u8; 16] {
            let mut o = F4::pack4(v);
            for p in o.as_chunks_mut::<4>().0 {
                let a = p[3];
                for c in &mut p[..3] {
                    *c = (*c).min(a);
                }
            }
            o
        }
    }
}

pub use imp::F4;

impl F4 {
    /// `max(0)` then `min(1)` (see the module docs).
    #[inline(always)]
    pub fn unit(self) -> Self {
        self.clamp0(F4::splat(1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::F4;

    /// Values around every boundary the integer forms meet: zeros of both signs, subnormals,
    /// values just inside and outside 0..1, infinities.
    fn edge_values() -> Vec<f32> {
        let mut v = vec![
            0.0,
            -0.0,
            f32::from_bits(1),
            -f32::from_bits(1),
            f32::MIN_POSITIVE,
            -f32::MIN_POSITIVE,
            1.0,
            -1.0,
            1.0 - f32::EPSILON / 2.0,
            1.0 + f32::EPSILON,
            0.5,
            -0.5,
            3.0,
            -3.0,
            f32::MAX,
            f32::MIN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ];
        let mut s = 0x1234_5678u32;
        for _ in 0..200 {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            v.push((s >> 8) as f32 / (1u32 << 22) as f32 - 2.0);
        }
        v
    }

    /// `unit` is `max(0)` then `min(1)` (the wasm and NEON forms: a zero of either sign comes out
    /// as +0), bit for bit, on every value that is not NaN.
    #[test]
    fn unit_is_max_zero_then_min_one() {
        let v = edge_values();
        for c in v.chunks(4).filter(|c| c.len() == 4) {
            let x = [c[0], c[1], c[2], c[3]];
            let got = F4::load(&x).unit().to_array();
            for (g, &x) in got.iter().zip(&x) {
                let want = if x > 0.0 { x.min(1.0) } else { 0.0 };
                assert_eq!(g.to_bits(), want.to_bits(), "{x}");
            }
        }
    }

    /// `transpose` swaps rows and columns of four `F4`s, bit for bit (NaN payloads and negative
    /// zeros included).
    #[test]
    fn transpose_swaps_rows_and_columns() {
        let v: [[f32; 4]; 4] = std::array::from_fn(|r| {
            std::array::from_fn(|c| match (r * 4 + c) % 5 {
                0 => -0.0,
                1 => f32::from_bits(0x7fc0_0000 | (r * 4 + c) as u32),
                _ => (r * 4 + c) as f32 * 0.25 - 1.0,
            })
        });
        let t = F4::transpose(v.map(|r| F4::load(&r))).map(F4::to_array);
        for r in 0..4 {
            for c in 0..4 {
                assert_eq!(t[c][r].to_bits(), v[r][c].to_bits(), "row {r}, column {c}");
            }
        }
    }

    /// `clamp0(hi)` is `max(0)` then `min(hi)` for a `hi` of at least +0, bit for bit, on every
    /// value that is not NaN.
    #[test]
    fn clamp0_is_max_zero_then_min() {
        let v = edge_values();
        let his: Vec<f32> = v
            .iter()
            .copied()
            .filter(|&h| h >= 0.0 && h.to_bits() >> 31 == 0)
            .collect();
        for c in v.chunks(4).filter(|c| c.len() == 4) {
            for &hi in &his {
                let x = [c[0], c[1], c[2], c[3]];
                let got = F4::load(&x).clamp0(F4::splat(hi)).to_array();
                for (g, &x) in got.iter().zip(&x) {
                    let want = if x > 0.0 { x.min(hi) } else { 0.0 };
                    assert_eq!(g.to_bits(), want.to_bits(), "{x} {hi}");
                }
            }
        }
    }

    /// `max0` is the larger of the two and +0 (`max(o)` then `max(0)`), bit for bit, on every
    /// pair that is not NaN.
    #[test]
    fn max0_is_the_larger_and_zero() {
        let v = edge_values();
        let mut n = 0;
        for a in v.chunks(4).filter(|c| c.len() == 4) {
            for b in v.chunks(4).filter(|c| c.len() == 4) {
                let (a, b) = ([a[0], a[1], a[2], a[3]], [b[3], b[1], b[0], b[2]]);
                let got = F4::load(&a).max0(F4::load(&b)).to_array();
                for k in 0..4 {
                    let m = if a[k] > b[k] { a[k] } else { b[k] };
                    let want = if m > 0.0 { m } else { 0.0 };
                    assert_eq!(got[k].to_bits(), want.to_bits(), "{} {}", a[k], b[k]);
                    n += 1;
                }
            }
        }
        assert!(n > 10_000);
    }
}
