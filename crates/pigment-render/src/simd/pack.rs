//! RGBA8 to RGB8 (drop every fourth byte): byte shuffles on wasm32 with simd128, a plain loop
//! elsewhere. Used for "speed" PNG rows.

/// Writes the RGB of each pixel of `src` (RGBA) into `dst`, which holds 3 bytes per pixel.
pub(crate) fn rgba_to_rgb(dst: &mut [u8], src: &[u8]) {
    let src = src.as_chunks::<4>().0;
    let dst = dst.as_chunks_mut::<3>().0;
    let n = src.len().min(dst.len());
    let done = imp::bulk(&mut dst[..n], &src[..n]);
    for (d, p) in dst[done..n].iter_mut().zip(&src[done..n]) {
        *d = [p[0], p[1], p[2]];
    }
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
mod imp {
    use core::arch::wasm32::*;

    /// 16 pixels at a time: four loads, three two-vector shuffles, three stores. Returns how
    /// many pixels it did.
    pub(super) fn bulk(dst: &mut [[u8; 3]], src: &[[u8; 4]]) -> usize {
        let (s16, _) = src.as_chunks::<16>();
        let (d16, _) = dst.as_chunks_mut::<16>();
        for (d, s) in d16.iter_mut().zip(s16) {
            let s = s.as_flattened();
            let d = d.as_flattened_mut();
            // SAFETY: `s` is 64 readable bytes and `d` 48 writable bytes; wasm loads and stores
            // need no alignment.
            unsafe {
                let p = s.as_ptr() as *const v128;
                let (a, b, c, e) = (
                    v128_load(p),
                    v128_load(p.add(1)),
                    v128_load(p.add(2)),
                    v128_load(p.add(3)),
                );
                let o0 =
                    i8x16_shuffle::<0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, 16, 17, 18, 20>(a, b);
                let o1 = i8x16_shuffle::<5, 6, 8, 9, 10, 12, 13, 14, 16, 17, 18, 20, 21, 22, 24, 25>(
                    b, c,
                );
                let o2 = i8x16_shuffle::<
                    10,
                    12,
                    13,
                    14,
                    16,
                    17,
                    18,
                    20,
                    21,
                    22,
                    24,
                    25,
                    26,
                    28,
                    29,
                    30,
                >(c, e);
                let q = d.as_mut_ptr() as *mut v128;
                v128_store(q, o0);
                v128_store(q.add(1), o1);
                v128_store(q.add(2), o2);
            }
        }
        s16.len().min(d16.len()) * 16
    }
}

#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
mod imp {
    /// Nothing in bulk: the caller's loop does every pixel.
    pub(super) fn bulk(_dst: &mut [[u8; 3]], _src: &[[u8; 4]]) -> usize {
        0
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn drops_alpha_for_every_length() {
        for n in 0..70usize {
            let src: Vec<u8> = (0..n * 4).map(|i| (i * 7 + 3) as u8).collect();
            let mut dst = vec![0xEE; n * 3];
            super::rgba_to_rgb(&mut dst, &src);
            let want: Vec<u8> = src.chunks(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
            assert_eq!(dst, want, "{n} pixels");
        }
    }
}
