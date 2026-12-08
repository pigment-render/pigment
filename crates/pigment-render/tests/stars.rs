//! Task 11 round 7: the nebula's stars (solid dots, radial-gradient glows, sparkles) against
//! resvg. Small solid and simple radial ellipses are drawn by `crate::raster`, a copy of
//! tiny-skia's anti-aliased fill for that case, in every quality; sparkles stay on tiny-skia.

mod common;

use common::{BAR_MAX_ERR, BAR_PSNR, BAR_WITHIN2, BAR_WITHIN4, Fidelity, resvg_render};
use pigment_render::scenes::{NebulaParts, nebula_violet_parts};
use pigment_render::{Quality, render};

/// The sky and the stars only.
const STARS: NebulaParts = NebulaParts {
    stars: true,
    ..NebulaParts::SKY
};

/// Fidelity over the pixels `mask` selects (worst channel per pixel, as `common::fidelity`).
fn fidelity_where(got: &[u8], want: &[u8], mask: &[bool]) -> Fidelity {
    let (mut se, mut n, mut w2, mut w4, mut max) = (0f64, 0usize, 0usize, 0usize, 0u8);
    for ((g, w), &m) in got
        .as_chunks::<4>()
        .0
        .iter()
        .zip(want.as_chunks::<4>().0)
        .zip(mask)
    {
        if !m {
            continue;
        }
        let worst = g
            .iter()
            .zip(w)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        for (a, b) in g.iter().zip(w) {
            se += f64::from(a.abs_diff(*b)).powi(2);
        }
        n += 1;
        w2 += usize::from(worst <= 2);
        w4 += usize::from(worst <= 4);
        max = max.max(worst);
    }
    let mse = se / (4 * n.max(1)) as f64;
    Fidelity {
        psnr: if mse == 0.0 {
            f64::INFINITY
        } else {
            10.0 * (255.0 * 255.0 / mse).log10()
        },
        within2: w2 as f64 / n.max(1) as f64,
        within4: w4 as f64 / n.max(1) as f64,
        max_err: max,
        pixels: n,
    }
}

/// Stars only, at the benchmark's sizes and Seedwall's phone size, in every quality: at least
/// 99.9% of all pixels within 4 of resvg and none 16 or more off; and the spec bar over the
/// pixels the stars draw (where resvg's stars-only render differs from its sky).
#[test]
fn nebula_stars_match_resvg() {
    for (w, h) in [(1920u32, 1080u32), (1179, 2556), (3840, 2160)] {
        let stars = nebula_violet_parts(w, h, STARS);
        let sky = nebula_violet_parts(w, h, NebulaParts::SKY);
        let want = resvg_render(&stars.svg, w, h);
        let want_sky = resvg_render(&sky.svg, w, h);
        let drawn: Vec<bool> = want
            .as_chunks::<4>()
            .0
            .iter()
            .zip(want_sky.as_chunks::<4>().0)
            .map(|(a, b)| a != b)
            .collect();
        let all = vec![true; drawn.len()];
        for q in [Quality::Turbo, Quality::Fast, Quality::Exact] {
            let got = render(&stars.cmds, q, &[]).expect("renders");
            let f = fidelity_where(&got.rgba, &want, &all);
            let d = fidelity_where(&got.rgba, &want, &drawn);
            println!("stars {w}x{h} {q:?}: all {f}; drawn {d}");
            assert!(f.within4 >= 0.999, "{w}x{h} {q:?}: {f}");
            assert!(f.max_err < BAR_MAX_ERR, "{w}x{h} {q:?}: {f}");
            assert!(d.pixels > 0);
            assert!(
                d.psnr >= BAR_PSNR
                    && d.within2 >= BAR_WITHIN2
                    && d.within4 >= BAR_WITHIN4
                    && d.max_err <= BAR_MAX_ERR,
                "{w}x{h} {q:?} drawn: {d}"
            );
        }
    }
}
