//! The PNG checksums' inner loops: simd128 on wasm32 (when built with +simd128), portable
//! elsewhere. `crate::encode` wraps them (`crc32`, `adler32`) and holds the scalar parts.
//!
//! # CRC-32 by folding with a sparse multiple
//!
//! A CRC does not change when a multiple of its generator polynomial is XORed into the message.
//! The CRC-32 polynomial g(x) divides
//! `m(x) = x^(128*300) + x^(128*155) + x^(128*117) + x^(128*89) + 1`, whose exponents are whole
//! 16-byte vectors apart. The first byte of a message is its highest-degree term, so a vector
//! `v` at degree `d` cancels when `v * x^(d - 128*300) * m(x)` is XORed in: its leading term is
//! `v` itself, and the other four land `300 - 155 = 145`, `300 - 117 = 183`, `300 - 89 = 211` and
//! `300 - 0 = 300` vectors later in the message. That is why `FOLD` lists 300 minus each lower
//! exponent: vector `i` (counting from the start) is XORed into vectors `i + 145`, `i + 183`,
//! `i + 211` and `i + 300`. No tables, no shifts, no multiply, one XOR per term. Done in order,
//! every vector but the last 300 cancels; those 300, with what was XORed into them, have the
//! same CRC as the whole message (`fold`). (Check: the sum of `x^(128 e) mod g(x)` over the
//! exponents 300, 155, 117, 89 and 0 is 0.)
//!
//! The method follows Sam Russell's Chorba ("Chorba: A novel CRC32 implementation",
//! arXiv:2412.16398, 2024), which cancels with sparse multiples instead of tables. The multiple
//! here, with every exponent a multiple of 128 so the XORs are whole vectors, is our own: found
//! by a birthday search over `x^(128 i) mod g(x)` for Task 11 (`docs/perf-log.md`). It runs at
//! about 20 GB/s in wasm simd128 on an Apple M4.
//!
//! # Adler-32
//!
//! Per 16 bytes, `s1` gains the byte sum and `s2` gains `16 * s1 + sum((16 - j) * b[j])`. Blocks
//! stay under 5552 bytes so nothing overflows before the modulo, the shape of Chromium zlib's
//! `adler32_simd.c`. In simd128 the same is done per 32 bytes (a pair of chunks), and the
//! weighted part is kept as the 32 byte columns' sums, weighed once per 128 pairs rather than
//! per pair (as Chromium's NEON version does).

/// How far ahead (in 16-byte vectors) each vector is XORed: 300 minus the sparse multiple's
/// lower exponents 155, 117, 89 and 0 (in units of 128 bits), the largest last.
pub(crate) const FOLD: [usize; 4] = [145, 183, 211, 300];
/// History the fold needs, in vectors: the largest offset.
pub(crate) const FOLD_SPAN: usize = 300;
/// Vectors folded per segment of the fold's linear buffer (64 KiB).
const SEG: usize = 4096;

/// Adler-32's modulus.
pub(crate) const ADLER_BASE: u32 = 65521;
/// 16-byte chunks per Adler block: at most 347 (5552 bytes / 16), and even, so the simd128
/// block takes them in 32-byte pairs.
const ADLER_CHUNKS: usize = 346;

/// Folds `data` (more than `FOLD_SPAN + 1` whole vectors; a partial vector at the end is left
/// alone) with `reg`, the CRC register before it, XORed into its first 4 bytes. Writes the
/// last `FOLD_SPAN` whole vectors, with every folded vector that lands on them, into `tail`.
/// The CRC of `data` is then the CRC from register 0 of `tail` followed by the partial vector.
pub(crate) fn fold(data: &[u8], reg: u32, tail: &mut [[u8; 16]; FOLD_SPAN]) {
    let vectors = data.as_chunks::<16>().0;
    assert!(
        vectors.len() > FOLD_SPAN + 1,
        "fold needs more than {FOLD_SPAN} vectors"
    );
    imp::fold(vectors, reg, tail);
}

/// Adds `data` to the Adler-32 sums `(s1, s2)` (each below the modulus, and left below it).
pub(crate) fn adler(s1: &mut u32, s2: &mut u32, data: &[u8]) {
    let (chunks, rest) = data.as_chunks::<16>();
    for block in chunks.chunks(ADLER_CHUNKS) {
        imp::adler_block(s1, s2, block);
    }
    for &b in rest {
        *s1 += u32::from(b);
        *s2 += *s1;
    }
    *s1 %= ADLER_BASE;
    *s2 %= ADLER_BASE;
}

/// The folded-vector loop with whole-vector values, shared by both implementations: `ld`
/// loads a vector, `xor` combines two, `store` writes one out. `data` holds whole vectors only.
#[inline(always)]
fn fold_with<V: Copy>(
    data: &[[u8; 16]],
    reg: V,
    zero: V,
    ld: impl Fn(&[u8; 16]) -> V,
    xor: impl Fn(V, V) -> V,
    tail: &mut [[u8; 16]; FOLD_SPAN],
    store: impl Fn(V) -> [u8; 16],
) {
    let lim = data.len() - FOLD_SPAN;
    let (head, last) = data.split_at(lim);
    // `buf[FOLD_SPAN + k]` holds folded vector `base + k` of the current segment, and
    // `buf[..FOLD_SPAN]` the `FOLD_SPAN` folded vectors before `base` (zero before the start).
    // Each vector reads its four earlier ones at fixed distances behind it, with no wrapping.
    let mut buf = [zero; FOLD_SPAN + SEG];
    let mut first = true;
    for seg in head.chunks(SEG) {
        let n = seg.len().min(SEG);
        for (k, v) in seg[..n].iter().enumerate() {
            let p = FOLD_SPAN + k;
            let mut w = ld(v);
            if first {
                w = xor(w, reg);
                first = false;
            }
            // SAFETY: `FOLD_SPAN <= p < FOLD_SPAN + SEG` and every offset is at most `FOLD_SPAN`.
            unsafe {
                w = xor(w, *buf.get_unchecked(p - FOLD[0]));
                w = xor(w, *buf.get_unchecked(p - FOLD[1]));
                w = xor(w, *buf.get_unchecked(p - FOLD[2]));
                w = xor(w, *buf.get_unchecked(p - FOLD[3]));
                *buf.get_unchecked_mut(p) = w;
            }
        }
        // The last `FOLD_SPAN` folded vectors to the front, for the next segment.
        buf.copy_within(n..n + FOLD_SPAN, 0);
    }
    // Now `buf[t]` is folded vector `lim - FOLD_SPAN + t` (zero before the start).
    for (k, (out, v)) in tail.iter_mut().zip(last).enumerate() {
        let mut w = ld(v);
        for o in FOLD {
            // Tail vector `lim + k` takes folded vector `lim + k - o` when that is below `lim`:
            // `buf[k + FOLD_SPAN - o]`.
            if k < o {
                w = xor(w, buf[k + FOLD_SPAN - o]);
            }
        }
        *out = store(w);
    }
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
mod imp {
    use super::{FOLD_SPAN, fold_with};
    use core::arch::wasm32::*;

    pub(super) fn fold(data: &[[u8; 16]], reg: u32, tail: &mut [[u8; 16]; FOLD_SPAN]) {
        // SAFETY: `v` is 16 readable bytes; wasm loads need no alignment.
        let ld = |v: &[u8; 16]| unsafe { v128_load(v.as_ptr() as *const v128) };
        let store = |w: v128| {
            let mut o = [0u8; 16];
            // SAFETY: `o` is 16 writable bytes; wasm stores need no alignment.
            unsafe { v128_store(o.as_mut_ptr() as *mut v128, w) };
            o
        };
        fold_with(
            data,
            u32x4(reg, 0, 0, 0),
            u64x2_splat(0),
            ld,
            |a, b| v128_xor(a, b),
            tail,
            store,
        );
    }

    /// 32-byte pairs of chunks per column-sum run: each byte column's u16 sum stays below 2^15
    /// (128 x 255), so the signed i16 x i16 widening multiply weighs it exactly.
    const RUN: usize = 128;

    /// One Adler block of at most 347 chunks, 32 bytes (a pair of chunks) at a time, as
    /// Chromium's NEON `adler32_simd.c` does. Per pair: the running total `v1` (u32 lanes) and
    /// the sum of the totals before each pair (`ps`), and each of the 32 byte columns summed in
    /// u16 lanes; the columns are weighed (32 - j) once per run of 128 pairs. An odd last chunk
    /// is added byte by byte.
    pub(super) fn adler_block(s1: &mut u32, s2: &mut u32, chunks: &[[u8; 16]]) {
        let w0 = i16x8(32, 31, 30, 29, 28, 27, 26, 25);
        let w1 = i16x8(24, 23, 22, 21, 20, 19, 18, 17);
        let w2 = i16x8(16, 15, 14, 13, 12, 11, 10, 9);
        let w3 = i16x8(8, 7, 6, 5, 4, 3, 2, 1);
        let h = |v: v128| -> u64 {
            u64::from(u32x4_extract_lane::<0>(v))
                + u64::from(u32x4_extract_lane::<1>(v))
                + u64::from(u32x4_extract_lane::<2>(v))
                + u64::from(u32x4_extract_lane::<3>(v))
        };
        // Widening multiplies, not `i32x4_dot_i16x8`: only the lane total `h` is used, and it
        // is the same. LLVM 23 crashes (SIGSEGV) constant-folding `llvm.wasm.dot` on poison,
        // which InstCombine can feed it here (docs/rustc-wasm-crash.md).
        let weigh = |c: v128, w: v128| {
            u32x4_add(i32x4_extmul_low_i16x8(c, w), i32x4_extmul_high_i16x8(c, w))
        };
        let (mut a, mut b) = (u64::from(*s1), u64::from(*s2));
        let (pairs, odd) = chunks.as_chunks::<2>();
        for run in pairs.chunks(RUN) {
            let (mut v1, mut ps) = (u32x4_splat(0), u32x4_splat(0));
            let (mut c0, mut c1) = (u16x8_splat(0), u16x8_splat(0));
            let (mut c2, mut c3) = (u16x8_splat(0), u16x8_splat(0));
            let mut step = |[x, y]: &[[u8; 16]; 2]| {
                // SAFETY: `x` and `y` are 16 readable bytes each; wasm loads need no alignment.
                let (x, y) = unsafe {
                    (
                        v128_load(x.as_ptr() as *const v128),
                        v128_load(y.as_ptr() as *const v128),
                    )
                };
                ps = u32x4_add(ps, v1);
                // Each u16 lane: four bytes, at most 1020.
                let pair = u16x8_add(
                    u16x8_extadd_pairwise_u8x16(x),
                    u16x8_extadd_pairwise_u8x16(y),
                );
                v1 = u32x4_add(v1, u32x4_extadd_pairwise_u16x8(pair));
                c0 = u16x8_add(c0, u16x8_extend_low_u8x16(x));
                c1 = u16x8_add(c1, u16x8_extend_high_u8x16(x));
                c2 = u16x8_add(c2, u16x8_extend_low_u8x16(y));
                c3 = u16x8_add(c3, u16x8_extend_high_u8x16(y));
            };
            // Four pairs per loop step: the same sums in the same order, with a quarter of the
            // loop overhead under V8's baseline compiler (Liftoff), which does not unroll.
            let (quads, rest) = run.as_chunks::<4>();
            for q in quads {
                step(&q[0]);
                step(&q[1]);
                step(&q[2]);
                step(&q[3]);
            }
            for p in rest {
                step(p);
            }
            let cols = u32x4_add(
                u32x4_add(weigh(c0, w0), weigh(c1, w1)),
                u32x4_add(weigh(c2, w2), weigh(c3, w3)),
            );
            let n = (run.len() * 32) as u64;
            b += n * a + 32 * h(ps) + h(cols);
            a += h(v1);
        }
        for &x in odd.iter().flatten() {
            a += u64::from(x);
            b += a;
        }
        let base = u64::from(super::ADLER_BASE);
        *s1 = (a % base) as u32;
        *s2 = (b % base) as u32;
    }
}

#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
mod imp {
    use super::{FOLD_SPAN, fold_with};

    pub(super) fn fold(data: &[[u8; 16]], reg: u32, tail: &mut [[u8; 16]; FOLD_SPAN]) {
        fold_with(
            data,
            u128::from(reg),
            0u128,
            |v| u128::from_le_bytes(*v),
            |a, b| a ^ b,
            tail,
            u128::to_le_bytes,
        );
    }

    /// One Adler block of at most 347 chunks, in 16 lanes the compiler can vectorise: lane `j`
    /// keeps the running sum of byte `j` of each chunk (`l1`) and the sum of those running sums
    /// (`l2`). Then `sum((n - p) * b[p]) = 16 * sum(l2) - sum(j * l1[j])` over the block.
    pub(super) fn adler_block(s1: &mut u32, s2: &mut u32, chunks: &[[u8; 16]]) {
        let (mut l1, mut l2) = ([0u32; 16], [0u32; 16]);
        for c in chunks {
            for j in 0..16 {
                l1[j] += u32::from(c[j]);
                l2[j] += l1[j];
            }
        }
        let n = (chunks.len() * 16) as u64;
        let sum1: u64 = l1.iter().map(|&v| u64::from(v)).sum();
        let weighted: u64 = 16 * l2.iter().map(|&v| u64::from(v)).sum::<u64>()
            - (0..16).map(|j| j as u64 * u64::from(l1[j])).sum::<u64>();
        let base = u64::from(super::ADLER_BASE);
        let b2 = u64::from(*s2) + n * u64::from(*s1) + weighted;
        let a2 = u64::from(*s1) + sum1;
        *s1 = (a2 % base) as u32;
        *s2 = (b2 % base) as u32;
    }
}

#[cfg(test)]
mod tests {
    use super::{FOLD, FOLD_SPAN};

    /// `x^e mod g(x)`, g the CRC-32 polynomial 0x104C11DB7 (bit k is the coefficient of x^k).
    fn x_pow_mod(e: u64) -> u64 {
        const G: u64 = 0x1_04C1_1DB7;
        let mulmod = |mut a: u64, mut b: u64| {
            let mut p = 0;
            while b != 0 {
                if b & 1 != 0 {
                    p ^= a;
                }
                b >>= 1;
                a <<= 1;
                if a >> 32 & 1 != 0 {
                    a ^= G;
                }
            }
            p
        };
        let (mut r, mut b, mut e) = (1, 2, e);
        while e != 0 {
            if e & 1 != 0 {
                r = mulmod(r, b);
            }
            b = mulmod(b, b);
            e >>= 1;
        }
        r
    }

    #[test]
    fn fold_offsets_come_from_a_multiple_of_the_crc32_polynomial() {
        // Exponents (in 128-bit units): FOLD_SPAN, and FOLD_SPAN minus each offset.
        let mut sum = x_pow_mod(128 * FOLD_SPAN as u64);
        for o in FOLD {
            sum ^= x_pow_mod(128 * (FOLD_SPAN - o) as u64);
        }
        assert_eq!(sum, 0);
        assert_eq!(FOLD.map(|o| FOLD_SPAN - o), [155, 117, 89, 0]);
        // The polynomial the old comment named is not a multiple.
        let wrong = [300u64, 211, 183, 145, 0]
            .iter()
            .fold(0, |s, &e| s ^ x_pow_mod(128 * e));
        assert_ne!(wrong, 0);
    }
}
