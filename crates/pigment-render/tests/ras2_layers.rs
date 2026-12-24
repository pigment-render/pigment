//! Track S2 (round 15): the layer composite, external images, Exact's noise-layer merge and the
//! luminance mask are Pigment's own, and draw tiny-skia 0.12's bytes. A seeded generator writes
//! scenes heavy in exactly those: nested groups with random opacities (0, 1, in between, out of
//! range), masks, regions and transforms, externals (premultiplied or not, partly off the
//! canvas), noise layers and a view offset. Each is rendered in Fast, Turbo and Exact, and the
//! hashes must equal the ones 037aa99 (before track S2, all of it through tiny-skia) gives.
//!
//! `print_hashes` (ignored) prints the table below for the build it runs on.

use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{
    ColorSpace, DrawOpts, GroupOpts, NoiseKind, NoiseLayer, NoiseLayersOpts, NoiseSource, Paint,
    Region, Shape,
};
use pigment_render::rng::Rng;
use pigment_render::{External, Quality, render};

const CASES: u32 = 48;

/// An external image: its bounds and its pixels.
type Ext = ((u32, u32, u32, u32), Vec<u8>);

struct Gen {
    rng: Rng,
    w: f32,
    h: f32,
    /// Externals written so far: bounds and their pixels.
    ext: Vec<Ext>,
}

impl Gen {
    fn f(&mut self) -> f32 {
        self.rng.next() as f32
    }

    fn int(&mut self, n: u32) -> u32 {
        ((self.rng.next() * f64::from(n)) as u32).min(n - 1)
    }

    fn opacity(&mut self) -> f32 {
        match self.int(8) {
            0 => 1.0,
            1 => 0.0,
            2 => 1.5,
            3 => -0.25,
            _ => self.f(),
        }
    }

    fn color(&mut self) -> [f32; 4] {
        let a = if self.int(3) == 0 { 1.0 } else { self.f() };
        [self.f(), self.f(), self.f(), a]
    }

    fn shape(&mut self) -> Shape {
        let (x, y) = (
            self.f() * self.w * 1.4 - 0.2 * self.w,
            self.f() * self.h * 1.4 - 0.2 * self.h,
        );
        let (w, h) = (self.f() * self.w * 0.8 + 1.0, self.f() * self.h * 0.8 + 1.0);
        if self.int(2) == 0 {
            Shape::Rect {
                x,
                y,
                w,
                h,
                rx: 0.0,
            }
        } else {
            Shape::Ellipse {
                cx: x,
                cy: y,
                rx: w / 2.0,
                ry: h / 2.0,
            }
        }
    }

    fn fill(&mut self, b: &mut SceneBuilder) {
        let s = self.shape();
        let c = self.color();
        let opacity = if self.int(2) == 0 { 1.0 } else { self.f() };
        b.fill(
            s,
            Paint::Solid(c),
            DrawOpts {
                opacity,
                transform: None,
            },
        );
    }

    fn external(&mut self, b: &mut SceneBuilder) {
        // Inside the canvas (the decoder's rule), so partly outside a group's box at times.
        let (w, h) = (self.int(self.w as u32) + 1, self.int(self.h as u32) + 1);
        let x = self.int(self.w as u32 - w + 1);
        let y = self.int(self.h as u32 - h + 1);
        let premul = self.int(3) != 0;
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..w * h {
            let a = match self.int(4) {
                0 => 0,
                1 => 255,
                _ => self.int(256) as u8,
            };
            let c = |g: &mut Gen| {
                if premul {
                    g.int(u32::from(a) + 1) as u8
                } else {
                    g.int(256) as u8
                }
            };
            let (r, g, bl) = (c(self), c(self), c(self));
            px.extend_from_slice(&[r, g, bl, a]);
        }
        b.external(Region {
            x: x as f32,
            y: y as f32,
            w: w as f32,
            h: h as f32,
        });
        self.ext.push(((x, y, w, h), px));
    }

    fn noise(&mut self, b: &mut SceneBuilder, depth: u32) {
        let n = self.int(2) + 1;
        let sources = (0..n)
            .map(|i| NoiseSource {
                kind: if self.int(2) == 0 {
                    NoiseKind::FractalNoise
                } else {
                    NoiseKind::Turbulence
                },
                base_frequency: [0.02 + self.f() * 0.1, 0.02 + self.f() * 0.1],
                octaves: 1 + self.int(2),
                seed: i as i32 + self.int(50) as i32,
                stitch: false,
            })
            .collect();
        let layers = (0..self.int(3) + 1)
            .map(|_| {
                let mut matrix = [0.0f32; 20];
                for (i, m) in matrix.iter_mut().enumerate() {
                    *m = if i % 6 == 0 {
                        0.5 + self.f()
                    } else {
                        self.f() * 0.4 - 0.2
                    };
                }
                NoiseLayer {
                    source: self.int(n),
                    matrix,
                    opacity: self.f(),
                    blur: if self.int(2) == 0 {
                        0.0
                    } else {
                        self.f() * 3.0
                    },
                }
            })
            .collect();
        let region = Region {
            x: self.f() * self.w * 0.5 - 4.0,
            y: self.f() * self.h * 0.5 - 4.0,
            w: self.w * (0.3 + self.f() * 0.8),
            h: self.h * (0.3 + self.f() * 0.8),
        };
        let opts = NoiseLayersOpts {
            sources,
            layers,
            region,
            color_space: if self.int(2) == 0 {
                ColorSpace::Linear
            } else {
                ColorSpace::Srgb
            },
            opacity: self.opacity(),
        };
        b.noise_layers(opts, |b| {
            for _ in 0..self.int(2) + 1 {
                self.fill(b);
            }
            if depth < 1 && self.int(3) == 0 {
                self.group(b, depth + 1);
            }
        });
    }

    fn group(&mut self, b: &mut SceneBuilder, depth: u32) {
        let region = (self.int(3) == 0).then(|| Region {
            x: self.f() * self.w * 0.5,
            y: self.f() * self.h * 0.5,
            w: self.w * (0.2 + self.f()),
            h: self.h * (0.2 + self.f()),
        });
        let has_blur = self.int(4) == 0;
        // A transform cannot go with an effect.
        let transform = (!has_blur && self.int(4) == 0).then(|| {
            let t = (self.f() * 2.0 - 1.0) * 0.3;
            [
                1.0 + t,
                t * 0.5,
                -t * 0.5,
                1.0 - t,
                self.f() * 10.0 - 5.0,
                self.f() * 10.0 - 5.0,
            ]
        });
        let opts = GroupOpts {
            opacity: self.opacity(),
            region,
            transform,
            blur: if has_blur { self.f() * 4.0 } else { 0.0 },
            color_matrix: None,
            color_space: ColorSpace::Srgb,
        };
        let masked = self.int(3) == 0;
        // The mask's draws, made up front (the mask closure cannot borrow the generator).
        let mut mb = SceneBuilder::new(self.w as u32, self.h as u32);
        for _ in 0..self.int(3) + 1 {
            self.fill(&mut mb);
        }
        let mask_ops = mb.finish();
        let mask = |b: &mut SceneBuilder| b.raw_ops(&mask_ops);
        let mask: Option<&dyn Fn(&mut SceneBuilder)> = if masked { Some(&mask) } else { None };
        b.group(opts, mask, |b| self.body(b, depth + 1));
    }

    fn body(&mut self, b: &mut SceneBuilder, depth: u32) {
        for _ in 0..self.int(4) + 1 {
            match self.int(if depth < 2 { 6 } else { 3 }) {
                0 | 1 => self.fill(b),
                2 => self.external(b),
                3 | 4 => self.group(b, depth),
                _ => self.noise(b, depth),
            }
        }
    }
}

fn scene(seed: u32) -> (Vec<u8>, Vec<Ext>) {
    let mut g = Gen {
        rng: Rng::new(f64::from(seed) + 0.5),
        w: 0.0,
        h: 0.0,
        ext: Vec::new(),
    };
    let (w, h) = (24 + g.int(120), 16 + g.int(90));
    g.w = w as f32;
    g.h = h as f32;
    let mut b = if g.int(4) == 0 {
        SceneBuilder::with_view(w, h, g.f() * 20.0 - 10.0, g.f() * 20.0 - 10.0)
    } else {
        SceneBuilder::new(w, h)
    };
    if g.int(2) == 0 {
        let c = g.color();
        b.fill(
            Shape::Rect {
                x: 0.0,
                y: 0.0,
                w: g.w,
                h: g.h,
                rx: 0.0,
            },
            Paint::Solid(c),
            DrawOpts::default(),
        );
    }
    g.body(&mut b, 0);
    (b.finish(), g.ext)
}

fn fnv(img: &pigment_render::Image) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in img.rgba.iter().chain(&img.width.to_le_bytes()) {
        h = (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// One line per case: its three hashes (Fast, Turbo, Exact), 0 for an error.
fn hashes() -> Vec<[u64; 3]> {
    (0..CASES)
        .map(|seed| {
            let (cmds, ext) = scene(seed);
            let externals: Vec<External> = ext
                .iter()
                .map(|(b, px)| External {
                    rgba: px,
                    bounds: *b,
                })
                .collect();
            [Quality::Fast, Quality::Turbo, Quality::Exact].map(|q| {
                render(&cmds, q, &externals)
                    .map(|img| fnv(&img))
                    .unwrap_or(0)
            })
        })
        .collect()
}

#[test]
#[ignore]
fn print_hashes() {
    for (i, h) in hashes().iter().enumerate() {
        println!(
            "    [{:#018x}, {:#018x}, {:#018x}], // {i}",
            h[0], h[1], h[2]
        );
    }
}

/// Fast, Turbo and Exact hashes of each case at 037aa99. Since the grain PR, Turbo draws noise
/// layers it blurs none of through Exact's merge, so cases 22 and 37 take Exact's hash in Turbo.
const PINS: [[u64; 3]; CASES as usize] = [
    [0xa519ec6d00503af9, 0xa519ec6d00503af9, 0xa519ec6d00503af9], // 0
    [0x8251ea79c2aecb59, 0x8251ea79c2aecb59, 0x979077cdd88d8ee1], // 1
    [0xfe158e6660a3769f, 0xfe158e6660a3769f, 0xfe158e6660a3769f], // 2
    [0x81300e2bb66e4459, 0x81300e2bb66e4459, 0xb6dad837a8b41dd2], // 3
    [0x377448f405fdc2b3, 0x377448f405fdc2b3, 0x377448f405fdc2b3], // 4
    [0x391a32a1294b8220, 0x391a32a1294b8220, 0x391a32a1294b8220], // 5
    [0x4f268e76be1cb890, 0x5124c304b8af406b, 0x7ef46aa66c7f8d64], // 6
    [0xf09adb0e2c84a140, 0xf09adb0e2c84a140, 0xf09adb0e2c84a140], // 7
    [0xb7b6d957b73fa298, 0xb7b6d957b73fa298, 0xb7b6d957b73fa298], // 8
    [0xe142ad5a356ebdb0, 0xe142ad5a356ebdb0, 0xe142ad5a356ebdb0], // 9
    [0x68691bddae265db2, 0x68691bddae265db2, 0x68691bddae265db2], // 10
    [0x773aa209bf6a4b53, 0x773aa209bf6a4b53, 0x773aa209bf6a4b53], // 11
    [0x8f4e1cf801e270c4, 0x8f4e1cf801e270c4, 0x8f4e1cf801e270c4], // 12
    [0xee1ab4ca9d664cd5, 0xee1ab4ca9d664cd5, 0xee1ab4ca9d664cd5], // 13
    [0x5676c38f4c3133d6, 0x5676c38f4c3133d6, 0x55899932b3b0b16f], // 14
    [0xd1d42158c5b15d38, 0xd1d42158c5b15d38, 0xd1d42158c5b15d38], // 15
    [0x23dc8076754d86f5, 0x23dc8076754d86f5, 0x23dc8076754d86f5], // 16
    [0x6e836ec63c0880de, 0x6e836ec63c0880de, 0xf10a8b71dacd2dca], // 17
    [0x5a0233bbaa5b7b0b, 0x5a0233bbaa5b7b0b, 0x5a0233bbaa5b7b0b], // 18
    [0xe5763856c531b694, 0xe5763856c531b694, 0xe5763856c531b694], // 19
    [0x7eccf26f73da505b, 0x7eccf26f73da505b, 0x7eccf26f73da505b], // 20
    [0x60d0ae41cdc17355, 0x60d0ae41cdc17355, 0x60d0ae41cdc17355], // 21
    [0x40a1c59290d749c3, 0xacc81b83a0d1a3b4, 0xacc81b83a0d1a3b4], // 22: Turbo is Exact (grain PR)
    [0xb72070ad4bbcbb7b, 0xb72070ad4bbcbb7b, 0xb72070ad4bbcbb7b], // 23
    [0xfa694050d1727009, 0xfa694050d1727009, 0xfa694050d1727009], // 24
    [0x7c8a94ccb13fc352, 0x7c8a94ccb13fc352, 0x7c8a94ccb13fc352], // 25
    [0x42b83d90535aa316, 0x42b83d90535aa316, 0x42b83d90535aa316], // 26
    [0x620a0a1535eea098, 0x620a0a1535eea098, 0x620a0a1535eea098], // 27
    [0xb4e6a1eb2483c4ba, 0xb4e6a1eb2483c4ba, 0xb4e6a1eb2483c4ba], // 28
    [0xfd22211bd60e1e7f, 0xfd22211bd60e1e7f, 0xfd22211bd60e1e7f], // 29
    [0xa4a057839b5d99bb, 0xa4a057839b5d99bb, 0xa4a057839b5d99bb], // 30
    [0xb733e815c0b65e80, 0xb733e815c0b65e80, 0xb733e815c0b65e80], // 31
    [0x389ab6469a872860, 0x389ab6469a872860, 0x389ab6469a872860], // 32
    [0x1117fbb2b06c01e9, 0x1117fbb2b06c01e9, 0x1117fbb2b06c01e9], // 33
    [0x8c623e293343341a, 0x8c623e293343341a, 0xe7938aab30556e35], // 34
    [0xbb3c2e6e9e2523c5, 0xbb3c2e6e9e2523c5, 0x7c72a3d61a920de1], // 35
    [0xb5412230d0760991, 0xb5412230d0760991, 0x4e3fa86316195d08], // 36
    [0xeda6100a09501186, 0x5bd910ee3e32da5c, 0x5bd910ee3e32da5c], // 37: Turbo is Exact (grain PR)
    [0x3299f07e73827f9b, 0x3299f07e73827f9b, 0x3299f07e73827f9b], // 38
    [0xdb0da993bb9b280c, 0xdb0da993bb9b280c, 0xdb0da993bb9b280c], // 39
    [0x9500b70c744b7c91, 0x9500b70c744b7c91, 0x9500b70c744b7c91], // 40
    [0xc37d68fb0e7735bc, 0xc37d68fb0e7735bc, 0xc37d68fb0e7735bc], // 41
    [0xc80674d9c84cde9c, 0xc80674d9c84cde9c, 0xc80674d9c84cde9c], // 42
    [0xf7b80c201b3f5bbc, 0xf7b80c201b3f5bbc, 0xf7b80c201b3f5bbc], // 43
    [0x12ac4c27a29349f9, 0x12ac4c27a29349f9, 0x12ac4c27a29349f9], // 44
    [0x5b0ac1b5f39aba37, 0x5b0ac1b5f39aba37, 0x5b0ac1b5f39aba37], // 45
    [0xb62bee66cfd971a3, 0xb62bee66cfd971a3, 0xb62bee66cfd971a3], // 46
    [0x8272f37ffa1e9fd4, 0x8272f37ffa1e9fd4, 0x8272f37ffa1e9fd4], // 47
];

#[test]
fn layer_scenes_match_037aa99() {
    let got = hashes();
    let bad: Vec<usize> = (0..CASES as usize).filter(|&i| got[i] != PINS[i]).collect();
    assert!(bad.is_empty(), "cases {bad:?} differ from 037aa99");
}
