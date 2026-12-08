//! A stand-in for the `crc32fast` crate (CRC-32/ISO-HDLC, as zlib and PNG use it), patched in
//! for the whole workspace by `[patch.crates-io]` in the workspace Cargo.toml.
//!
//! Why: `png` (the "small" encode) hashes its chunks with `crc32fast`, whose only path on
//! wasm32 is slice-by-16 with a 16 KiB table compiled in as data. That table cost about 12.5 KB
//! of the WASM's gzip size (Task 11, round 10, track S). This crate keeps slice-by-16, the same
//! API and the same values, and builds the table once, on first use, into zeroed memory.
//!
//! Pigment's own PNG writer (`pigment_render::encode`) does not use this crate.

#![deny(missing_docs)]
#![deny(unsafe_code)]

use std::fmt;
use std::hash;
use std::sync::OnceLock;

/// The reflected CRC-32 polynomial.
const POLY: u32 = 0xEDB8_8320;

/// Slice-by-16 tables: `T[0]` is the bytewise table, and `T[k][b]` is `T[0][b]` followed by `k`
/// zero bytes.
type Tables = [[u32; 256]; 16];

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = [[0u32; 256]; 16];
        for (b, e) in t[0].iter_mut().enumerate() {
            let mut c = b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { POLY ^ (c >> 1) } else { c >> 1 };
            }
            *e = c;
        }
        for k in 1..16 {
            for b in 0..256 {
                let prev = t[k - 1][b];
                t[k][b] = (prev >> 8) ^ t[0][(prev & 0xFF) as usize];
            }
        }
        t
    })
}

/// zlib's `crc32(crc, buf)`: the CRC of `buf` continued from the finished CRC `crc`.
fn update(crc: u32, buf: &[u8]) -> u32 {
    let t = tables();
    let mut reg = !crc;
    let (chunks, rest) = buf.as_chunks::<16>();
    for c in chunks {
        // The bytes past the first four do not depend on the register: sum them first, so the
        // loop-carried chain is only the four register lookups (wasm engines do not
        // reassociate the XORs).
        let ahead = t[11][c[4] as usize]
            ^ t[10][c[5] as usize]
            ^ t[9][c[6] as usize]
            ^ t[8][c[7] as usize]
            ^ t[7][c[8] as usize]
            ^ t[6][c[9] as usize]
            ^ t[5][c[10] as usize]
            ^ t[4][c[11] as usize]
            ^ t[3][c[12] as usize]
            ^ t[2][c[13] as usize]
            ^ t[1][c[14] as usize]
            ^ t[0][c[15] as usize];
        let x = reg ^ u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
        reg = ahead
            ^ t[15][(x & 0xFF) as usize]
            ^ t[14][((x >> 8) & 0xFF) as usize]
            ^ t[13][((x >> 16) & 0xFF) as usize]
            ^ t[12][(x >> 24) as usize];
    }
    for &b in rest {
        reg = t[0][((reg ^ u32::from(b)) & 0xFF) as usize] ^ (reg >> 8);
    }
    !reg
}

/// `a * b` modulo the polynomial, both reflected (bit 31 is `x^0`). zlib's `multmodp`.
fn multiply(a: u32, mut b: u32) -> u32 {
    let mut p = 0;
    let mut m = 1u32 << 31;
    while m != 0 {
        if a & m != 0 {
            p ^= b;
        }
        b = if b & 1 != 0 { (b >> 1) ^ POLY } else { b >> 1 };
        m >>= 1;
    }
    p
}

/// The CRC of `a` followed by `b`, from their CRCs and the length of `b` in bytes: `crc1`
/// times `x^(8 len2)`, plus `crc2`.
fn combine(crc1: u32, crc2: u32, len2: u64) -> u32 {
    // An empty second block adds nothing, whatever its state (as crc32fast 1.5.6 does).
    if len2 == 0 {
        return crc1;
    }
    let mut p = crc1;
    // `x^(8 * 2^i)`, squared per bit of `len2`; it starts at `x^8` (bit 31 - 8).
    let mut sq = 1u32 << 23;
    let mut n = len2;
    while n != 0 {
        if n & 1 != 0 {
            p = multiply(sq, p);
        }
        sq = multiply(sq, sq);
        n >>= 1;
    }
    p ^ crc2
}

/// Computes the CRC32 hash of a byte slice.
#[inline]
pub fn hash(buf: &[u8]) -> u32 {
    let mut h = Hasher::new();
    h.update(buf);
    h.finalize()
}

/// Represents an in-progress CRC32 computation.
#[derive(Clone)]
pub struct Hasher {
    amount: u64,
    state: u32,
}

impl Hasher {
    /// Create a new `Hasher`.
    #[inline]
    pub fn new() -> Self {
        Self::new_with_initial(0)
    }

    /// Create a new `Hasher` with an initial CRC32 state.
    #[inline]
    pub fn new_with_initial(init: u32) -> Self {
        Self::new_with_initial_len(init, 0)
    }

    /// Create a new `Hasher` with an initial CRC32 state and the length (in bytes) it covers,
    /// for `combine`.
    #[inline]
    pub fn new_with_initial_len(init: u32, amount: u64) -> Self {
        Hasher {
            amount,
            state: init,
        }
    }

    /// Process the given byte slice and update the hash state.
    #[inline]
    pub fn update(&mut self, buf: &[u8]) {
        self.amount += buf.len() as u64;
        self.state = update(self.state, buf);
    }

    /// Returns the total number of bytes represented by this hash state.
    #[inline]
    pub fn total_len(&self) -> u64 {
        self.amount
    }

    /// Finalize the hash state and return the computed CRC32 value.
    #[inline]
    pub fn finalize(self) -> u32 {
        self.state
    }

    /// Reset the hash state.
    #[inline]
    pub fn reset(&mut self) {
        self.state = 0;
        self.amount = 0;
    }

    /// Combine the hash state with the hash state for the subsequent block of bytes.
    pub fn combine(&mut self, other: &Self) {
        self.amount += other.amount;
        self.state = combine(self.state, other.state, other.amount);
    }
}

impl fmt::Debug for Hasher {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("crc32fast::Hasher").finish()
    }
}

impl Default for Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl hash::Hasher for Hasher {
    fn write(&mut self, bytes: &[u8]) {
        self.update(bytes)
    }

    fn finish(&self) -> u64 {
        u64::from(self.clone().finalize())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bit-at-a-time CRC-32, continued from the finished CRC `crc`.
    fn reference(crc: u32, buf: &[u8]) -> u32 {
        let mut reg = !crc;
        for &b in buf {
            reg ^= u32::from(b);
            for _ in 0..8 {
                reg = if reg & 1 != 0 {
                    POLY ^ (reg >> 1)
                } else {
                    reg >> 1
                };
            }
        }
        !reg
    }

    fn bytes(n: usize, seed: u64) -> Vec<u8> {
        let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                (s >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn known_vectors() {
        assert_eq!(hash(b""), 0);
        assert_eq!(hash(b"a"), 0xE8B7_BE43);
        assert_eq!(hash(b"123456789"), 0xCBF4_3926);
        assert_eq!(
            hash(b"The quick brown fox jumps over the lazy dog"),
            0x414F_A339
        );
        assert_eq!(hash(b"IEND"), 0xAE42_6082);
    }

    #[test]
    fn matches_the_bitwise_reference() {
        for n in (0..70).chain([255, 256, 257, 1000, 4096, 65_537]) {
            let d = bytes(n, n as u64 + 1);
            for init in [0, 1, 0xFFFF_FFFF, 0xDEAD_BEEF] {
                let mut h = Hasher::new_with_initial(init);
                h.update(&d);
                assert_eq!(h.finalize(), reference(init, &d), "len {n} init {init:#x}");
            }
        }
    }

    #[test]
    fn split_updates_match_one_update() {
        let d = bytes(1031, 7);
        for cut in [0, 1, 15, 16, 17, 500, 1031] {
            let mut h = Hasher::new();
            h.update(&d[..cut]);
            h.update(&d[cut..]);
            assert_eq!(h.total_len(), 1031);
            assert_eq!(h.finalize(), hash(&d), "cut {cut}");
        }
    }

    #[test]
    fn combine_appends_the_second_block() {
        let d = bytes(3000, 11);
        for cut in [0, 1, 7, 16, 999, 2999, 3000] {
            let mut a = Hasher::new();
            a.update(&d[..cut]);
            let mut b = Hasher::new();
            b.update(&d[cut..]);
            a.combine(&b);
            assert_eq!(a.total_len(), 3000);
            assert_eq!(a.finalize(), reference(0, &d), "cut {cut}");
        }
    }

    #[test]
    fn combine_with_an_empty_block_keeps_the_first() {
        // An empty `other` covers no bytes, whatever its state: as upstream, `combine` ignores it.
        let mut a = Hasher::new();
        a.update(b"123456789");
        a.combine(&Hasher::new_with_initial(0xDEAD_BEEF));
        assert_eq!(a.total_len(), 9);
        assert_eq!(a.finalize(), 0xCBF4_3926);
    }

    #[test]
    fn resume_reset_and_hasher_trait() {
        let mut h = Hasher::new_with_initial_len(hash(b"hello"), 5);
        assert_eq!(h.total_len(), 5);
        h.update(b" world");
        assert_eq!(h.clone().finalize(), hash(b"hello world"));
        assert_eq!(hash::Hasher::finish(&h), u64::from(hash(b"hello world")));
        h.reset();
        assert_eq!(h.total_len(), 0);
        assert_eq!(h.finalize(), 0);
        let mut d = Hasher::default();
        hash::Hasher::write(&mut d, b"123456789");
        assert_eq!(d.finalize(), 0xCBF4_3926);
        assert_eq!(format!("{:?}", Hasher::new()), "crc32fast::Hasher");
    }
}
