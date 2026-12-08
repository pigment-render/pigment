// Scenes whose Fast (coarse frame off) and Exact output is pinned to HEAD 6e8f9d6, before the
// coarse frame. Shared with the scratch crate that made the hashes, so it uses only APIs that
// HEAD has.

use pigment_render::Quality;
use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{
    ColorSpace, DrawOpts, GroupOpts, NoiseKind, NoiseLayer, NoiseLayersOpts, NoiseSource, Paint,
    Region, Shape,
};
use pigment_render::scenes::{self, tint_matrix};

/// FNV-1a over the bytes.
pub fn fnv(b: &[u8]) -> u64 {
    let mut x: u64 = 0xcbf2_9ce4_8422_2325;
    for &c in b {
        x ^= u64::from(c);
        x = x.wrapping_mul(0x0100_0000_01b3);
    }
    x
}

/// A transparent canvas: a blurred group of bars and steep noise over a circle.
fn clear(w: u32, h: u32, view: (f32, f32)) -> Vec<u8> {
    let mut b = SceneBuilder::with_view(w, h, view.0, view.1);
    b.group(
        GroupOpts {
            blur: 4.0,
            color_space: ColorSpace::Srgb,
            ..GroupOpts::default()
        },
        None,
        |b| {
            for i in 0..10 {
                let x = 20.0 + 26.0 * i as f32;
                let shape = Shape::Rect { x, y: 30.0, w: 2.0 + i as f32, h: 140.0, rx: 0.0 };
                b.fill(shape, Paint::Solid([1.0, 0.9, 0.8, 1.0]), DrawOpts::default());
            }
        },
    );
    let opts = NoiseLayersOpts {
        sources: vec![NoiseSource {
            kind: NoiseKind::Turbulence,
            base_frequency: [0.015, 0.015],
            octaves: 4,
            seed: 29,
            stitch: false,
        }],
        layers: vec![
            NoiseLayer {
                source: 0,
                matrix: tint_matrix(0xffffff, -8.0, -3.5, 0),
                opacity: 0.9,
                blur: 6.0,
            },
            NoiseLayer {
                source: 0,
                matrix: tint_matrix(0xe0459b, -3.2, -1.1, 0),
                opacity: 0.7,
                blur: 2.5,
            },
        ],
        region: Region { x: 30.0, y: 15.0, w: 240.0, h: 170.0 },
        color_space: ColorSpace::Srgb,
        opacity: 1.0,
    };
    b.noise_layers(opts, |b| {
        let shape = Shape::Ellipse { cx: 150.0, cy: 100.0, rx: 70.0, ry: 60.0 };
        b.fill(shape, Paint::Solid([1.0, 1.0, 1.0, 1.0]), DrawOpts::default());
    });
    b.finish()
}

/// (name, command buffer, quality).
pub fn cases() -> Vec<(String, Vec<u8>, Quality)> {
    let mut out = Vec::new();
    for (w, h) in [(480u32, 270u32), (333, 190), (1920, 1080)] {
        let s = scenes::nebula_violet(w, h);
        out.push((format!("nebula {w}x{h} fast"), s.cmds.clone(), Quality::Fast));
        if w < 1000 {
            out.push((format!("nebula {w}x{h} exact"), s.cmds, Quality::Exact));
        }
    }
    for (name, view) in [("clear", (0.0, 0.0)), ("clear view 12.5,7.25", (12.5, 7.25))] {
        let cmds = clear(300, 200, view);
        out.push((format!("{name} fast"), cmds.clone(), Quality::Fast));
        out.push((format!("{name} exact"), cmds, Quality::Exact));
    }
    out
}
