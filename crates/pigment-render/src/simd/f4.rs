//! Four f32 lanes: NEON on aarch64, simd128 on wasm32 (when built with +simd128), scalar otherwise.
//! LLVM did not vectorise the `[f32; 4]` loops in the noise kernel on its own, so this is explicit.
//!
//! `from_u8` and `pack4` move RGBA8 pixels in and out (one pixel per `F4`): `pack4` rounds to
//! nearest, ties to even (`f32::round_ties_even`), and saturates to 0..255, the same on every
//! target; `pack4_premul` then takes each pixel's colour bytes to at most its alpha byte, as
//! premultiplied RGBA8 needs. `nearest` rounds the same way and `floor` down, lane by lane;
//! `min` and `max` are only used on values that are not NaN. `max_num` and `min_num` are `max` and `min` that take `o`
//! where `self` is NaN, on every target (`o` must not be NaN). `clamp` is `f32::clamp` lane by
//! lane, on every target: `lo` where `self < lo`, then `hi` where above `hi`, so a NaN or a
//! negative zero passes through. `lt` gives the lanes where `self < o` as bits 0 to 3 (lane 0
//! in bit 0); a NaN lane is not less. `evens` loads lanes 0, 2, 4 and 6 of eight values.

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
