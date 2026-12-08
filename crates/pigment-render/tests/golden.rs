//! Fast with the coarse frame off, and Exact, give the same bytes as HEAD 6e8f9d6 (before the
//! coarse frame): the hashes below were made by rendering `golden/cases.rs` with that commit.
//! Covers opaque and transparent output, and a fractional view offset.

#[allow(dead_code)]
mod cases {
    include!("golden/cases.rs");
}

use pigment_render::coarse::{self, Mode};
use pigment_render::render;

const HEAD_6E8F9D6: &[(&str, u64)] = &[
    ("nebula 480x270 fast", 0xdddd057f9bd0e3ee),
    ("nebula 480x270 exact", 0x3aa5c3ba9619f047),
    ("nebula 333x190 fast", 0x25157cbf3336a02f),
    ("nebula 333x190 exact", 0x198ee31e970bbfb2),
    ("nebula 1920x1080 fast", 0x2f20b78434cd1420),
    ("clear fast", 0x6776348b602bc6b5),
    ("clear exact", 0xa186f4fb7092eafc),
    ("clear view 12.5,7.25 fast", 0xfd6d594ee883c3d5),
    ("clear view 12.5,7.25 exact", 0x00474fd60e13bd8b),
];

#[test]
fn todays_path_and_exact_match_head_6e8f9d6() {
    coarse::set_mode(Mode::Off);
    let cases = cases::cases();
    assert_eq!(cases.len(), HEAD_6E8F9D6.len());
    let mut bad = Vec::new();
    for ((name, cmds, q), &(want_name, want)) in cases.iter().zip(HEAD_6E8F9D6) {
        assert_eq!(name, want_name);
        let img = render(cmds, *q, &[]).expect("renders");
        let got = cases::fnv(&img.rgba);
        if got != want {
            bad.push(format!("{name}: {got:016x}, want {want:016x}"));
        }
    }
    coarse::set_mode(Mode::Auto);
    assert!(bad.is_empty(), "differ from HEAD 6e8f9d6: {bad:?}");
}

/// The transparent case really is not opaque, and its coarse output is valid premultiplied.
#[test]
fn golden_clear_case_is_not_opaque() {
    let (_, cmds, q) = cases::cases()
        .into_iter()
        .find(|c| c.0 == "clear fast")
        .expect("case");
    let img = render(&cmds, q, &[]).expect("renders");
    let px = img.rgba.as_chunks::<4>().0.iter();
    assert!(px.clone().any(|p| p[3] == 0) && px.clone().any(|p| p[3] > 0 && p[3] < 255));
    assert!(
        px.clone()
            .all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3])
    );
}
