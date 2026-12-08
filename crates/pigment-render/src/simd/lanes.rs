//! Four f32 lanes holding four neighbouring samples of one channel (the noise rows), with the
//! few operations that kernel needs beyond [`super::F4`]: stores, a lane mask and a select, and
//! `clamp` with `f32::clamp`'s exact semantics (a NaN stays NaN, `-0.0` stays `-0.0`), so a lane
//! gives the same bits as the scalar code it replaces. NEON on aarch64, simd128 on wasm32 (when
//! built with +simd128), scalar otherwise.

#[cfg(target_arch = "aarch64")]
mod imp {
    use std::arch::aarch64::*;
    #[derive(Clone, Copy)]
    pub struct V4(float32x4_t);
    /// A lane mask (all ones or all zeros per lane).
    #[derive(Clone, Copy)]
    pub struct M4(uint32x4_t);
    impl V4 {
        #[inline(always)]
        pub fn splat(v: f32) -> Self {
            unsafe { V4(vdupq_n_f32(v)) }
        }
        #[inline(always)]
        pub fn load(a: &[f32; 4]) -> Self {
            unsafe { V4(vld1q_f32(a.as_ptr())) }
        }
        #[inline(always)]
        pub fn store(self, a: &mut [f32; 4]) {
            unsafe { vst1q_f32(a.as_mut_ptr(), self.0) }
        }
        #[inline(always)]
        pub fn add(self, o: Self) -> Self {
            unsafe { V4(vaddq_f32(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn mul(self, o: Self) -> Self {
            unsafe { V4(vmulq_f32(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn div(self, o: Self) -> Self {
            unsafe { V4(vdivq_f32(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn floor(self) -> Self {
            unsafe { V4(vrndmq_f32(self.0)) }
        }
        /// `f32::clamp(lo, hi)` per lane: `lo` where below it, `hi` where above, else unchanged.
        #[inline(always)]
        pub fn clamp(self, lo: Self, hi: Self) -> Self {
            unsafe {
                let x = vbslq_f32(vcltq_f32(self.0, lo.0), lo.0, self.0);
                V4(vbslq_f32(vcgtq_f32(x, hi.0), hi.0, x))
            }
        }
        /// The lanes greater than 0.
        #[inline(always)]
        pub fn gt0(self) -> M4 {
            unsafe { M4(vcgtq_f32(self.0, vdupq_n_f32(0.0))) }
        }
        /// `self` where `m` is set, else `+0.0`: the bits of `self` and `m` (so a mask of
        /// `0x7fff_ffff` lanes is `abs`).
        #[inline(always)]
        pub fn keep(self, m: M4) -> Self {
            unsafe {
                V4(vreinterpretq_f32_u32(vandq_u32(
                    vreinterpretq_u32_f32(self.0),
                    m.0,
                )))
            }
        }
        /// `self` where `m` is set, else `o`.
        #[inline(always)]
        pub fn select(self, m: M4, o: Self) -> Self {
            unsafe { V4(vbslq_f32(m.0, self.0, o.0)) }
        }
    }
    impl M4 {
        /// Every lane `bits`.
        #[inline(always)]
        pub fn splat(bits: u32) -> Self {
            unsafe { M4(vdupq_n_u32(bits)) }
        }
        /// Lanes `k` with `lo <= k < hi`.
        #[inline(always)]
        pub fn within(lo: i32, hi: i32) -> Self {
            unsafe {
                let k = vld1q_s32([0, 1, 2, 3].as_ptr());
                M4(vandq_u32(
                    vcgeq_s32(k, vdupq_n_s32(lo)),
                    vcltq_s32(k, vdupq_n_s32(hi)),
                ))
            }
        }
    }
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
mod imp {
    use core::arch::wasm32::*;
    #[derive(Clone, Copy)]
    pub struct V4(v128);
    /// A lane mask (all ones or all zeros per lane).
    #[derive(Clone, Copy)]
    pub struct M4(v128);
    impl V4 {
        #[inline(always)]
        pub fn splat(v: f32) -> Self {
            V4(f32x4_splat(v))
        }
        #[inline(always)]
        pub fn load(a: &[f32; 4]) -> Self {
            unsafe { V4(v128_load(a.as_ptr() as *const v128)) }
        }
        #[inline(always)]
        pub fn store(self, a: &mut [f32; 4]) {
            unsafe { v128_store(a.as_mut_ptr() as *mut v128, self.0) }
        }
        #[inline(always)]
        pub fn add(self, o: Self) -> Self {
            V4(f32x4_add(self.0, o.0))
        }
        #[inline(always)]
        pub fn mul(self, o: Self) -> Self {
            V4(f32x4_mul(self.0, o.0))
        }
        #[inline(always)]
        pub fn div(self, o: Self) -> Self {
            V4(f32x4_div(self.0, o.0))
        }
        #[inline(always)]
        pub fn floor(self) -> Self {
            V4(f32x4_floor(self.0))
        }
        /// `f32::clamp(lo, hi)` per lane: `pmax(x, lo)` is `x < lo ? lo : x` and `pmin(x, hi)`
        /// is `hi < x ? hi : x`, exactly the scalar comparisons.
        #[inline(always)]
        pub fn clamp(self, lo: Self, hi: Self) -> Self {
            V4(f32x4_pmin(f32x4_pmax(self.0, lo.0), hi.0))
        }
        /// The lanes greater than 0.
        #[inline(always)]
        pub fn gt0(self) -> M4 {
            M4(f32x4_gt(self.0, f32x4_splat(0.0)))
        }
        /// `self` where `m` is set, else `+0.0`: the bits of `self` and `m` (so a mask of
        /// `0x7fff_ffff` lanes is `abs`).
        #[inline(always)]
        pub fn keep(self, m: M4) -> Self {
            V4(v128_and(self.0, m.0))
        }
        /// `self` where `m` is set, else `o`.
        #[inline(always)]
        pub fn select(self, m: M4, o: Self) -> Self {
            V4(v128_bitselect(self.0, o.0, m.0))
        }
    }
    impl M4 {
        /// Every lane `bits`.
        #[inline(always)]
        pub fn splat(bits: u32) -> Self {
            M4(u32x4_splat(bits))
        }
        /// Lanes `k` with `lo <= k < hi`.
        #[inline(always)]
        pub fn within(lo: i32, hi: i32) -> Self {
            let k = i32x4(0, 1, 2, 3);
            M4(v128_and(
                i32x4_ge(k, i32x4_splat(lo)),
                i32x4_lt(k, i32x4_splat(hi)),
            ))
        }
    }
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "wasm32", target_feature = "simd128")
)))]
mod imp {
    #[derive(Clone, Copy)]
    pub struct V4([f32; 4]);
    /// A lane mask (all ones or all zeros per lane).
    #[derive(Clone, Copy)]
    pub struct M4([u32; 4]);
    impl V4 {
        #[inline(always)]
        pub fn splat(v: f32) -> Self {
            V4([v; 4])
        }
        #[inline(always)]
        pub fn load(a: &[f32; 4]) -> Self {
            V4(*a)
        }
        #[inline(always)]
        pub fn store(self, a: &mut [f32; 4]) {
            *a = self.0;
        }
        #[inline(always)]
        pub fn add(self, o: Self) -> Self {
            V4(std::array::from_fn(|i| self.0[i] + o.0[i]))
        }
        #[inline(always)]
        pub fn mul(self, o: Self) -> Self {
            V4(std::array::from_fn(|i| self.0[i] * o.0[i]))
        }
        #[inline(always)]
        pub fn div(self, o: Self) -> Self {
            V4(std::array::from_fn(|i| self.0[i] / o.0[i]))
        }
        #[inline(always)]
        pub fn floor(self) -> Self {
            V4(self.0.map(f32::floor))
        }
        #[inline(always)]
        pub fn clamp(self, lo: Self, hi: Self) -> Self {
            V4(std::array::from_fn(|i| {
                let mut x = self.0[i];
                if x < lo.0[i] {
                    x = lo.0[i];
                }
                if x > hi.0[i] {
                    x = hi.0[i];
                }
                x
            }))
        }
        #[inline(always)]
        pub fn gt0(self) -> M4 {
            M4(self.0.map(|v| if v > 0.0 { !0 } else { 0 }))
        }
        #[inline(always)]
        pub fn keep(self, m: M4) -> Self {
            V4(std::array::from_fn(|i| {
                f32::from_bits(self.0[i].to_bits() & m.0[i])
            }))
        }
        #[inline(always)]
        pub fn select(self, m: M4, o: Self) -> Self {
            V4(std::array::from_fn(|i| {
                let (a, b) = (self.0[i].to_bits(), o.0[i].to_bits());
                f32::from_bits((a & m.0[i]) | (b & !m.0[i]))
            }))
        }
    }
    impl M4 {
        #[inline(always)]
        pub fn splat(bits: u32) -> Self {
            M4([bits; 4])
        }
        #[inline(always)]
        pub fn within(lo: i32, hi: i32) -> Self {
            M4(std::array::from_fn(|k| {
                if lo <= k as i32 && (k as i32) < hi {
                    !0
                } else {
                    0
                }
            }))
        }
    }
}

pub use imp::{M4, V4};

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(v: V4) -> [u32; 4] {
        let mut a = [0f32; 4];
        v.store(&mut a);
        a.map(f32::to_bits)
    }

    /// `clamp` is `f32::clamp` to the bit, signed zeros and NaN included.
    #[test]
    fn clamp_is_f32_clamp() {
        let vals = [
            -0.0f32,
            0.0,
            -1e-30,
            1e-30,
            0.5,
            1.0,
            1.0000001,
            -3.0,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            255.0,
        ];
        for (lo, hi) in [(0.0f32, 1.0f32), (0.0, 255.0)] {
            for c in vals.chunks(4) {
                let a: [f32; 4] = c.try_into().unwrap();
                let got = bits(V4::load(&a).clamp(V4::splat(lo), V4::splat(hi)));
                for (g, &x) in got.iter().zip(&a) {
                    let w = x.clamp(lo, hi);
                    if w.is_nan() {
                        assert!(f32::from_bits(*g).is_nan());
                    } else {
                        assert_eq!(*g, w.to_bits(), "{x} in {lo}..{hi}");
                    }
                }
            }
        }
    }

    /// `keep` with the sign bit clear is `abs`, bit for bit.
    #[test]
    fn keep_sign_clear_is_abs() {
        let a = [-0.0f32, -1.5, 2.0, f32::NEG_INFINITY];
        let k = bits(V4::load(&a).keep(M4::splat(0x7fff_ffff)));
        assert_eq!(k, a.map(|v| v.abs().to_bits()));
        assert_eq!(bits(V4::load(&a).keep(M4::splat(!0))), a.map(f32::to_bits));
    }

    /// `keep` gives `+0.0` where the mask is clear; `within` and `select` pick lanes by index.
    #[test]
    fn masks_pick_lanes() {
        let a = [-0.0f32, f32::NAN, 2.0, -3.0];
        let m = V4::load(&[1.0, 0.0, -0.0, f32::NAN]).gt0();
        let k = bits(V4::load(&a).keep(m));
        assert_eq!(k[0], (-0.0f32).to_bits());
        assert_eq!(&k[1..], &[0, 0, 0]);
        for lo in -1..5 {
            for hi in -1..6 {
                let s = bits(V4::splat(1.0).select(M4::within(lo, hi), V4::splat(2.0)));
                for (i, b) in s.iter().enumerate() {
                    let i = i as i32;
                    let w: f32 = if lo <= i && i < hi { 1.0 } else { 2.0 };
                    assert_eq!(*b, w.to_bits());
                }
            }
        }
    }
}
