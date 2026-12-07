//! The PNG checksums' inner loops: simd128 on wasm32 (when built with +simd128), portable
//! elsewhere. `crate::encode` wraps them (`crc32`, `adler32`) and holds the scalar parts.
//!
//! # CRC-32 by folding with a sparse multiple
//!
//! A CRC does not change when a multiple of its generator polynomial is XORed into the message.
//! The CRC-32 polynomial has the multiple
//! `x^(128*300) + x^(128*211) + x^(128*183) + x^(128*145) + 1`, whose exponents are whole
//! 16-byte vectors apart. So vector `i` (counting from the start) can be cancelled by XORing it
//! into the vectors 145, 183, 211 and 300 places later: no tables, no shifts, no multiply, one
//! XOR per term. Done in order, every vector but the last 300 cancels; those 300, with what was
//! XORed into them, have the same CRC as the whole message (`fold`).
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
//! `adler32_simd.c`.

/// The sparse multiple's offsets in 16-byte vectors, the largest last.
pub(crate) const FOLD: [usize; 4] = [145, 183, 211, 300];
/// History the fold needs, in vectors: the largest offset.
pub(crate) const FOLD_SPAN: usize = 300;
/// Ring of folded vectors: a power of two above `FOLD_SPAN`.
const RING: usize = 512;
const MASK: usize = RING - 1;

/// Adler-32's modulus.
pub(crate) const ADLER_BASE: u32 = 65521;
/// Most 16-byte chunks per Adler block (5552 bytes / 16).
const ADLER_CHUNKS: usize = 347;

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
    let mut ring = [zero; RING];
    // Slots not yet written are zero, and `i - o` wraps to one of them while `i < o`.
    let at = |i: usize, o: usize| i.wrapping_sub(o) & MASK;
    ring[0] = xor(ld(&head[0]), reg);
    for (i, v) in head.iter().enumerate().skip(1) {
        let mut w = ld(v);
        w = xor(w, ring[at(i, FOLD[0])]);
        w = xor(w, ring[at(i, FOLD[1])]);
        w = xor(w, ring[at(i, FOLD[2])]);
        w = xor(w, ring[at(i, FOLD[3])]);
        ring[i & MASK] = w;
    }
    for (k, (out, v)) in tail.iter_mut().zip(last).enumerate() {
        let i = lim + k;
        let mut w = ld(v);
        for o in FOLD {
            // Only folded vectors (index 0 to `lim - 1`) carry forward; the ring still holds
            // them, since `i - o >= lim - FOLD_SPAN > lim - RING`.
            if let Some(j) = i.checked_sub(o).filter(|&j| j < lim) {
                w = xor(w, ring[j & MASK]);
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

    /// One Adler block of at most 347 chunks.
    pub(super) fn adler_block(s1: &mut u32, s2: &mut u32, chunks: &[[u8; 16]]) {
        let w_lo = i16x8(16, 15, 14, 13, 12, 11, 10, 9);
        let w_hi = i16x8(8, 7, 6, 5, 4, 3, 2, 1);
        let (mut v1, mut v2, mut ps) = (u32x4_splat(0), u32x4_splat(0), u32x4_splat(0));
        for c in chunks {
            // SAFETY: `c` is 16 readable bytes; wasm loads need no alignment.
            let b = unsafe { v128_load(c.as_ptr() as *const v128) };
            ps = u32x4_add(ps, v1);
            v1 = u32x4_add(
                v1,
                u32x4_extadd_pairwise_u16x8(u16x8_extadd_pairwise_u8x16(b)),
            );
            v2 = u32x4_add(v2, i32x4_dot_i16x8(u16x8_extend_low_u8x16(b), w_lo));
            v2 = u32x4_add(v2, i32x4_dot_i16x8(u16x8_extend_high_u8x16(b), w_hi));
        }
        let h = |v: v128| -> u64 {
            u64::from(u32x4_extract_lane::<0>(v))
                + u64::from(u32x4_extract_lane::<1>(v))
                + u64::from(u32x4_extract_lane::<2>(v))
                + u64::from(u32x4_extract_lane::<3>(v))
        };
        let n = (chunks.len() * 16) as u64;
        let base = u64::from(super::ADLER_BASE);
        let b2 = u64::from(*s2) + n * u64::from(*s1) + 16 * h(ps) + h(v2);
        let a2 = u64::from(*s1) + h(v1);
        *s1 = (a2 % base) as u32;
        *s2 = (b2 % base) as u32;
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
