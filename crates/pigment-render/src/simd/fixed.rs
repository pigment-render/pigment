//! Fixed-point pixel arithmetic after the noise (Task 11 round 8, research section 3.F): 16
//! bytes at a time in u16 lanes on wasm32 with simd128, a plain loop elsewhere.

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

/// Four premultiplied RGBA8 pixels' colour bytes taken down to at most their alpha byte (as
/// `F4::pack4_premul` does after its pack), for a loop that packs four pixels at a time. On
/// wasm32 the byte pattern that spreads each alpha byte over its pixel is made once, in
/// [`AlphaClamp::new`], and kept in a register: written as a constant in the loop, V8 builds it
/// again on every pass (ten instructions on arm64, each time).
#[derive(Clone, Copy)]
pub(crate) struct AlphaClamp(imp::Spread);

impl AlphaClamp {
    pub(crate) fn new() -> AlphaClamp {
        AlphaClamp(imp::spread())
    }

    /// `p` (four pixels) with each colour byte at most its pixel's alpha byte.
    #[inline(always)]
    pub(crate) fn four(self, p: [u8; 16]) -> [u8; 16] {
        imp::clamp16(self.0, p)
    }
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

    /// The swizzle that puts each pixel's alpha byte into its four lanes.
    pub(super) type Spread = v128;

    /// [`Spread`], hidden from LLVM: as a constant it becomes an `i8x16.shuffle` whose pattern
    /// V8 materialises in the loop body on every pass; as a value it stays a `swizzle` with the
    /// pattern in a register. The bytes are the same either way.
    pub(super) fn spread() -> v128 {
        core::hint::black_box(i8x16(
            3, 3, 3, 3, 7, 7, 7, 7, 11, 11, 11, 11, 15, 15, 15, 15,
        ))
    }

    #[inline(always)]
    pub(super) fn clamp16(alpha: v128, p: [u8; 16]) -> [u8; 16] {
        let mut o = [0u8; 16];
        // SAFETY: `p` and `o` are 16 bytes each; wasm loads and stores need no alignment.
        unsafe {
            let v = v128_load(p.as_ptr() as *const v128);
            // The alpha lane's own minimum is itself.
            v128_store(
                o.as_mut_ptr() as *mut v128,
                u8x16_min(v, i8x16_swizzle(v, alpha)),
            );
        }
        o
    }

    /// Four pixels at a time. Returns how many bytes it did.
    pub(super) fn bulk(dst: &mut [u8], src: &[u8]) -> usize {
        let (d16, _) = dst.as_chunks_mut::<16>();
        let (s16, _) = src.as_chunks::<16>();
        // Each pixel's alpha byte into its four lanes.
        let alpha = spread();
        let k128 = u16x8_splat(128);
        let div = |v: v128| {
            let t = u16x8_add(v, k128);
            u16x8_shr(u16x8_add(t, u16x8_shr(t, 8)), 8)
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
                let q = u8x16_narrow_i16x8(lo, hi);
                v128_store(d.as_mut_ptr() as *mut v128, u8x16_add_sat(sv, q));
            }
        }
        d16.len().min(s16.len()) * 16
    }
}

#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
mod imp {
    /// Nothing to keep: the plain loop needs no pattern.
    #[derive(Clone, Copy)]
    pub(super) struct Spread;

    pub(super) fn spread() -> Spread {
        Spread
    }

    #[inline(always)]
    pub(super) fn clamp16(_: Spread, mut p: [u8; 16]) -> [u8; 16] {
        for p in p.as_chunks_mut::<4>().0 {
            let a = p[3];
            for c in &mut p[..3] {
                *c = (*c).min(a);
            }
        }
        p
    }

    /// Nothing in bulk: the caller's loop does every pixel.
    pub(super) fn bulk(_dst: &mut [u8], _src: &[u8]) -> usize {
        0
    }
}
