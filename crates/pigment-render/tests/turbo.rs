//! Turbo (Task 11 round 4): Fast's coarse frame with noise layers (the nebula's gas) admitted
//! to the cells. Turbo is not held to today's path; its guard is the fidelity bar against resvg
//! on the nebula, at the benchmark's sizes and Seedwall's phone size.

mod common;

use common::{Region, assert_bar, fidelity, resvg_render};
use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{ColorSpace, DrawOpts, GroupOpts, Paint, Region as CmdRegion, Shape};
use pigment_render::coarse::{self, Suffix};
use pigment_render::encode::{EncodeMode, encode_png};
use pigment_render::scenes;
use pigment_render::{Quality, render, render_png};

fn plan(cmds: &[u8], q: Quality) -> Option<(usize, usize, Suffix)> {
    coarse::describe_for(cmds, q)
        .expect("decodes")
        .map(|p| (p.prefix, p.ops, p.suffix))
}

/// Fast keeps the gas off the cells (sky, background, haze only); Turbo takes the gas and the
/// core too. The stars and grain stay on a whole canvas: the bright stars' sparkles are taller
/// than `MAX_LEAF_ROWS`, and drawing them per band in taller bands measured slower (native
/// 1080p, 35.8 against 34.0 ms). Exact never uses the cells. (At thumbnail sizes, such as
/// 480 x 270, the filament layers' blur is under a pixel, too small for Fast's grid, so the gas
/// stays off the cells and Turbo plans as Fast.)
#[test]
fn turbo_puts_the_nebula_gas_on_the_cells() {
    for (w, h) in [(1920u32, 1080u32), (1179, 2556), (3840, 2160)] {
        let s = scenes::nebula_violet(w, h);
        let fast = plan(&s.cmds, Quality::Fast).expect("coarse");
        let turbo = plan(&s.cmds, Quality::Turbo).expect("coarse");
        assert_eq!((fast.0, fast.2), (3, Suffix::Whole), "{w}x{h} fast");
        assert_eq!((turbo.0, turbo.2), (5, Suffix::Whole), "{w}x{h} turbo");
        assert_eq!(plan(&s.cmds, Quality::Exact), None, "{w}x{h} exact");
        assert_eq!(
            coarse::describe(&s.cmds).unwrap().map(|p| p.prefix),
            Some(3)
        );
    }
}

/// Turbo meets the spec bar against resvg on the nebula violet at the benchmark's sizes (1080p,
/// 4K) and Seedwall's phone size.
#[test]
fn turbo_nebula_meets_the_bar() {
    for (w, h) in [(1920u32, 1080u32), (3840, 2160), (1179, 2556)] {
        let s = scenes::nebula_violet(w, h);
        let got = render(&s.cmds, Quality::Turbo, &[]).expect("renders");
        let want = resvg_render(&s.svg, w, h);
        let f = fidelity(&got.rgba, &want, w, Region::all(w, h));
        println!("turbo nebula {w}x{h}: {f}");
        assert_bar(&format!("turbo nebula {w}x{h}"), &f);
    }
}

/// With nothing for Turbo to add (no noise layers), Turbo plans as Fast and draws Fast's picture,
/// within a level: since round 14 (TC) its final pass is in fixed point.
#[test]
fn turbo_without_noise_layers_is_fast() {
    let (w, h) = (320u32, 200u32);
    let mut b = SceneBuilder::new(w, h);
    let all = Shape::Rect {
        x: 0.0,
        y: 0.0,
        w: w as f32,
        h: h as f32,
        rx: 0.0,
    };
    b.fill(
        all,
        Paint::Solid([0.02, 0.02, 0.06, 1.0]),
        DrawOpts::default(),
    );
    let opts = GroupOpts {
        blur: 16.0,
        region: Some(CmdRegion {
            x: -80.0,
            y: -80.0,
            w: w as f32 + 160.0,
            h: h as f32 + 160.0,
        }),
        color_space: ColorSpace::Srgb,
        ..GroupOpts::default()
    };
    b.group(opts, None, |b| {
        let r = Shape::Rect {
            x: 60.0,
            y: 50.0,
            w: 120.0,
            h: 80.0,
            rx: 0.0,
        };
        b.fill(r, Paint::Solid([0.9, 0.3, 0.6, 1.0]), DrawOpts::default());
    });
    let cmds = b.finish();
    assert!(plan(&cmds, Quality::Fast).is_some(), "on the cells");
    assert_eq!(plan(&cmds, Quality::Turbo), plan(&cmds, Quality::Fast));
    let fast = render(&cmds, Quality::Fast, &[]).unwrap();
    let turbo = render(&cmds, Quality::Turbo, &[]).unwrap();
    // Turbo's final pass is in fixed point (round 14 TC): every byte within a level of Fast's,
    // and most the same.
    let off = fast
        .rgba
        .iter()
        .zip(&turbo.rgba)
        .filter(|(a, b)| a != b)
        .count();
    let max = fast
        .rgba
        .iter()
        .zip(&turbo.rgba)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    println!("{off} of {} bytes off, max {max}", fast.rgba.len());
    assert!(
        max <= 1 && off * 20 <= fast.rgba.len(),
        "Turbo against Fast: {off} off, max {max}"
    );
}

/// `render_png` in "speed" mode writes Turbo's rows straight into the PNG: the same bytes as
/// `encode_png` of `render`.
#[test]
fn turbo_render_png_equals_encode_of_render() {
    let s = scenes::nebula_violet(333, 190);
    let img = render(&s.cmds, Quality::Turbo, &[]).expect("renders");
    for alpha in [false, true] {
        for enc in [EncodeMode::Speed, EncodeMode::Small] {
            let png = render_png(&s.cmds, Quality::Turbo, &[], alpha, enc).expect("renders");
            let want = encode_png(&img.rgba, 333, 190, alpha, enc).expect("encodes");
            assert!(png == want, "alpha {alpha} {enc:?}");
        }
    }
}
