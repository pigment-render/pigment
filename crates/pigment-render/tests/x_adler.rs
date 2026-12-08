//! Task 11 round 12, track X: `encode::adler32` equals zlib's byte-at-a-time Adler-32.
//!
//! The wasm SIMD block (`simd/checksum.rs`) weighs its column sums with widening multiplies
//! instead of `i32x4_dot_i16x8`, which crashed rustc (docs/rustc-wasm-crash.md). On native this
//! test checks the portable path. Built for wasm32 with `+simd128` (for example
//! `wasm32-wasip1`, run under Node's WASI), it checks the SIMD path, the old one as well as the
//! new one. The inputs stress what that path depends on: all-0xFF data (the largest column sums),
//! lengths around a 128-chunk run (2048 bytes) and an Adler block (5552 bytes), and random data
//! with random starting values.

use pigment_render::encode::adler32;

/// zlib's `adler32(adler, data)`, one byte at a time.
fn adler32_ref(adler: u32, data: &[u8]) -> u32 {
    let (mut a, mut b) = ((adler & 0xFFFF) % 65521, (adler >> 16) % 65521);
    for &x in data {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// xorshift64*: deterministic test data without a dependency.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

/// Lengths within 17 bytes of every multiple of `step` up to `max`.
fn near(step: usize, max: usize) -> Vec<usize> {
    (1..=max / step)
        .flat_map(|k| (k * step).saturating_sub(17)..=k * step + 17)
        .collect()
}

fn check(adler: u32, data: &[u8]) {
    assert_eq!(
        adler32(adler, data),
        adler32_ref(adler, data),
        "len {}, start {adler:#010x}",
        data.len()
    );
}

#[test]
fn all_ff_around_run_and_block_boundaries() {
    let ff = vec![0xFFu8; 5552 * 4 + 64];
    let mut lens = near(2048, 5552 * 4);
    lens.extend(near(5552, 5552 * 4));
    lens.extend(0..=64);
    for n in lens {
        for start in [1, 0xFFF0_FFF0, 0xFFFF_FFFF] {
            check(start, &ff[..n]);
        }
    }
}

#[test]
fn random_data_lengths_and_starts() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let data: Vec<u8> = (0..70_000).map(|_| rng.next() as u8).collect();
    for n in near(2048, 12_000).into_iter().chain(near(5552, 22_208)) {
        check(rng.next() as u32, &data[..n]);
    }
    for _ in 0..300 {
        let off = (rng.next() % 1000) as usize;
        let n = (rng.next() % 69_000) as usize;
        check(rng.next() as u32, &data[off..off + n]);
    }
    // Mostly 0xFF with random dips, so every column sum is near its maximum but not equal.
    let high: Vec<u8> = (0..20_000).map(|_| 0xFF - (rng.next() % 4) as u8).collect();
    for n in near(2048, 20_000) {
        check(1, &high[..n]);
    }
}

#[test]
fn whole_png_sized_buffer() {
    // A 1 MiB pattern in one call (190 Adler blocks).
    let data: Vec<u8> = (0..1 << 20)
        .map(|i: u32| (i * 7 + (i >> 9)) as u8)
        .collect();
    check(1, &data);
}
