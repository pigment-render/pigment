//! Track R: the minimal input of every panic the fuzz test (`r_fuzz.rs`) found, each rendered in
//! every quality, with what it now draws.

use std::panic::{AssertUnwindSafe, catch_unwind};

use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{ColorSpace, GrainOpts, NoiseKind, NoiseSource, Op, decode};
use pigment_render::{Image, Quality, render};

const QUALITIES: [Quality; 3] = [Quality::Fast, Quality::Turbo, Quality::Exact];

/// `cmds` rendered in `q`, failing the test on a panic.
fn draw(cmds: &[u8], q: Quality) -> Image {
    match catch_unwind(AssertUnwindSafe(|| render(cmds, q, &[]))) {
        Ok(r) => r.unwrap_or_else(|e| panic!("{q:?}: {e}")),
        Err(_) => panic!("{q:?}: the render panicked"),
    }
}

fn grain(seed: i32) -> Vec<u8> {
    grain_octaves(seed, 2)
}

fn grain_octaves(seed: i32, octaves: u32) -> Vec<u8> {
    let mut b = SceneBuilder::new(24, 16);
    let mut m = [0.0; 20];
    (m[0], m[6], m[12], m[18], m[19]) = (1.0, 1.0, 1.0, 0.0, 1.0);
    b.grain(GrainOpts {
        source: NoiseSource {
            kind: NoiseKind::FractalNoise,
            base_frequency: [0.2, 0.3],
            octaves,
            seed,
            stitch: false,
        },
        matrix: m,
        tile_w: 24.0,
        tile_h: 16.0,
        color_space: ColorSpace::Srgb,
        opacity: 1.0,
    });
    b.finish()
}

/// Seed `i32::MIN`: the noise lattice negated it (`-seed` overflows), then indexed its table with
/// a negative number. resvg does the same and panics. It now decodes as -2, the seed Skia's order
/// (`-(seed % (RAND_M - 1)) + 1`) and the spec's `long` arithmetic both make of it (lattice
/// seed 3).
#[test]
fn seed_i32_min_draws_as_skia() {
    let cmds = grain(i32::MIN);
    let Op::Grain(g) = &decode(&cmds).unwrap().ops[0] else {
        panic!()
    };
    assert_eq!(g.source.seed, -2);
    for q in QUALITIES {
        assert_eq!(draw(&cmds, q), draw(&grain(-2), q), "{q:?}");
        assert_eq!(draw(&cmds, q), draw(&grain(3), q), "{q:?}");
    }
}
