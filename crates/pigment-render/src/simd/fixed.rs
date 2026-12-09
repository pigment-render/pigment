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

    /// Nothing in bulk: the caller's loop does every pixel.
    pub(super) fn bulk(_dst: &mut [u8], _src: &[u8]) -> usize {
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
}
