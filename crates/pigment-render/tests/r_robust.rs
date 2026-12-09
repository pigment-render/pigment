//! Track R: the minimal input of every panic the fuzz test (`r_fuzz.rs`) found, each rendered in
//! every quality, with what it now draws.

use std::panic::{AssertUnwindSafe, catch_unwind};

use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{
    ColorSpace, DrawOpts, GrainOpts, GroupOpts, MAX_NOISE_DEPTH, MAX_OCTAVES, NoiseKind,
    NoiseLayer, NoiseLayersOpts, NoiseSource, Op, Paint, Region, Shape, decode,
};
use pigment_render::{Error, Image, Quality, render};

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

/// Noise layers over a 32 x 24 canvas with `octaves`.
fn noise(octaves: u32) -> Vec<u8> {
    let mut b = SceneBuilder::new(32, 24);
    let mut m = [0.0; 20];
    (m[0], m[6], m[12], m[18], m[19]) = (1.0, 1.0, 1.0, 0.0, 1.0);
    b.noise_layers(
        NoiseLayersOpts {
            sources: vec![NoiseSource {
                kind: NoiseKind::Turbulence,
                base_frequency: [0.05, 0.05],
                octaves,
                seed: 3,
                stitch: false,
            }],
            layers: vec![NoiseLayer {
                source: 0,
                matrix: m,
                opacity: 1.0,
                blur: 2.0,
            }],
            region: Region {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 24.0,
            },
            color_space: ColorSpace::Linear,
            opacity: 1.0,
        },
        |c| {
            c.fill(
                Shape::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 32.0,
                    h: 24.0,
                    rx: 0.0,
                },
                Paint::Solid([1.0; 4]),
                DrawOpts::default(),
            )
        },
    );
    b.finish()
}

/// A billion octaves: Fast and Turbo built per-octave tables first (an allocation that grows
/// past any memory, a trap in WASM), and Exact looped per pixel for hours (resvg too). Past
/// [`MAX_OCTAVES`] (Skia's limit, past which Chrome draws no noise) the render
/// is refused up front with `Error::Invalid`, in noise layers and grain alike.
#[test]
fn octaves_past_the_limit_are_refused() {
    for q in QUALITIES {
        for cmds in [noise(MAX_OCTAVES), grain_octaves(5, MAX_OCTAVES)] {
            draw(&cmds, q);
        }
        for o in [MAX_OCTAVES + 1, 1_000_000_000, u32::MAX] {
            for cmds in [noise(o), grain_octaves(5, o)] {
                let r = catch_unwind(AssertUnwindSafe(|| render(&cmds, q, &[])));
                assert!(matches!(r, Ok(Err(Error::Invalid(_)))), "{q:?} {o}");
            }
        }
    }
}

/// Noise layers `noise` deep (each one's shape body holding the next), inside `groups` groups
/// with a mask and a blur.
fn nested(noise: usize, groups: usize) -> Vec<u8> {
    fn level(b: &mut SceneBuilder, noise: usize, groups: usize) {
        let mut m = [0.0; 20];
        (m[0], m[6], m[12], m[18], m[19]) = (1.0, 1.0, 1.0, 0.0, 1.0);
        let all = Shape::Rect {
            x: 0.0,
            y: 0.0,
            w: 40.0,
            h: 30.0,
            rx: 0.0,
        };
        if groups > 0 {
            let mask = |mb: &mut SceneBuilder| {
                mb.fill(all.clone(), Paint::Solid([1.0; 4]), DrawOpts::default())
            };
            let opts = GroupOpts {
                opacity: 0.9,
                blur: 1.5,
                ..GroupOpts::default()
            };
            b.group(opts, Some(&mask), |c| level(c, noise, groups - 1));
        } else if noise > 0 {
            let opts = NoiseLayersOpts {
                sources: vec![NoiseSource {
                    kind: NoiseKind::FractalNoise,
                    base_frequency: [0.1, 0.1],
                    octaves: 1,
                    seed: 1,
                    stitch: false,
                }],
                layers: vec![NoiseLayer {
                    source: 0,
                    matrix: m,
                    opacity: 1.0,
                    blur: 1.0,
                }],
                region: Region {
                    x: 0.0,
                    y: 0.0,
                    w: 40.0,
                    h: 30.0,
                },
                color_space: ColorSpace::Linear,
                opacity: 1.0,
            };
            b.noise_layers(opts, |c| level(c, noise - 1, 0));
        } else {
            let e = Shape::Ellipse {
                cx: 20.0,
                cy: 15.0,
                rx: 9.0,
                ry: 7.0,
            };
            b.fill(e, Paint::Solid([1.0, 0.5, 0.2, 1.0]), DrawOpts::default());
        }
    }
    let mut b = SceneBuilder::new(40, 30);
    level(&mut b, noise, groups);
    b.finish()
}

/// Noise layers nested 52 deep exhausted WASM's 1 MiB stack in Fast and Turbo (about 20 KB a
/// level; a trap, "memory access out of bounds"). Past [`MAX_NOISE_DEPTH`] noise layers nested in
/// each other's shape bodies the render is refused up front with `Error::Invalid`; at the limit,
/// with the rest of the 256 levels the decoder allows taken by groups with a mask and a blur, it
/// draws (in WASM too: see the report).
#[test]
fn noise_nested_past_the_limit_is_refused() {
    for q in QUALITIES {
        draw(&nested(MAX_NOISE_DEPTH, 0), q);
        draw(&nested(MAX_NOISE_DEPTH, 255 - MAX_NOISE_DEPTH), q);
        for n in [MAX_NOISE_DEPTH + 1, 64, 255] {
            let cmds = nested(n, 0);
            let r = catch_unwind(AssertUnwindSafe(|| render(&cmds, q, &[])));
            assert!(matches!(r, Ok(Err(Error::Invalid(_)))), "{q:?} {n}");
        }
    }
}
