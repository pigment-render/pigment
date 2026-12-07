//! Four f32 lanes: NEON on aarch64, simd128 on wasm32 (when built with +simd128), scalar otherwise.
//! LLVM did not vectorise the `[f32; 4]` loops in the noise kernel on its own, so this is explicit.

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
        pub fn to_array(self) -> [f32; 4] {
            let mut o = [0f32; 4];
            unsafe { vst1q_f32(o.as_mut_ptr(), self.0) };
            o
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
        pub fn to_array(self) -> [f32; 4] {
            let mut o = [0f32; 4];
            unsafe { v128_store(o.as_mut_ptr() as *mut v128, self.0) };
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
        pub fn to_array(self) -> [f32; 4] {
            self.0
        }
    }
}

pub use imp::F4;
