//! Port of Seedwall's `createRng` (mulberry32, src/generators/shared/rng.ts), bit for bit.

pub struct Rng(u32);

impl Rng {
    pub fn new(seed: f64) -> Self {
        // `Math.floor(seed) >>> 0`
        Rng((seed.floor() as i64) as u32)
    }

    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let mut t = self.0;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        ((t ^ (t >> 14)) as f64) / 4_294_967_296.0
    }

    pub fn range(&mut self, min: f64, max: f64) -> f64 {
        min + self.next() * (max - min)
    }

    pub fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[(self.next() * items.len() as f64).floor() as usize]
    }
}
