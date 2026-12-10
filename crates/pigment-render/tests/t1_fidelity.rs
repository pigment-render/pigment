//! Round 19 track T1: Turbo's own fills (`crate::turbo_raster`) keep the nebula violet within the
//! round's Turbo margin against resvg at the benchmark's sizes and Seedwall's phone size: at least
//! 50 dB PSNR and a largest error of at most 10. Fast and Exact are not routed there; their bytes
//! are pinned elsewhere (golden, `r_fuzz`).

mod common;

use common::{Region, fidelity, resvg_render};
use pigment_render::scenes;
use pigment_render::{Quality, render};

#[test]
fn turbo_nebula_holds_the_round_19_margin() {
    for (w, h) in [(1920u32, 1080u32), (3840, 2160), (1179, 2556)] {
        let s = scenes::nebula_violet(w, h);
        let got = render(&s.cmds, Quality::Turbo, &[]).expect("renders");
        let want = resvg_render(&s.svg, w, h);
        let f = fidelity(&got.rgba, &want, w, Region::all(w, h));
        println!("turbo nebula {w}x{h}: {f}");
        assert!(
            f.psnr >= 50.0 && f.max_err <= 10,
            "turbo nebula {w}x{h}: {f}"
        );
    }
}

/// Turbo's routing is scoped to its frame: a Fast frame drawn after a Turbo one on the same thread
/// has Fast's bytes.
#[test]
fn fast_after_turbo_on_one_thread_is_fast() {
    let s = scenes::nebula_violet(480, 270);
    let want = render(&s.cmds, Quality::Fast, &[]).expect("renders").rgba;
    let turbo = render(&s.cmds, Quality::Turbo, &[]).expect("renders").rgba;
    assert!(turbo != want, "the scene takes Turbo's own fills");
    let got = render(&s.cmds, Quality::Fast, &[]).expect("renders").rgba;
    assert!(got == want);
}
