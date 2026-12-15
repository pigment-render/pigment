//! Exact gives the same bytes as HEAD 6e8f9d6 (before the coarse frame), and so does Fast with
//! the coarse frame off for cases without flat noise layers: the hashes below were made by
//! rendering `golden/cases.rs` with that commit, except the Fast cases marked with a later round
//! (they hold noise layers: round 5 changed the colour of flat noise layers, round 6 the noise
//! values through the polynomial turbulence and the gas's mask through the direct blob mask, see
//! below). Covers opaque and transparent output, and a fractional view offset. Fast as shipped
//! (coarse frame on) and Exact are also pinned to HEAD 8a21b19, before Turbo, with the same
//! exceptions.
//!
//! Task 11 round 5 changed Fast's flat noise layers (their colour now loses what resvg's
//! separate truncation of each colour channel takes off, `fast::trunc_loss`), so every Fast and
//! Turbo case below holding noise layers is pinned to round 5's output instead, marked so; the
//! Exact hashes are still the commits' own. Every re-pinned case measured moved closer to Exact
//! (nebula 1080p Fast 52.61 to 53.85 dB, 99.118% to 99.769% within 2).
//!
//! Task 11 round 6 evaluates the noise grid's turbulence row by row as a polynomial
//! (`Turbulence::row_sums`), the same function as before to f32 rounding (within 3e-7 of
//! `sum_at`). That moves a handful of noise values across an 8-bit rounding: of the cases here
//! only the nebula at 3840x2160 in Fast changes, 17 of its 8,294,400 pixels by one level in one
//! channel, and it is pinned to round 6's output, marked so.
//!
//! Round 6 also evaluates a shape of radial-gradient blobs (the nebula's gas mask) directly
//! instead of drawing it with tiny-skia (`fast::blob_alpha`, which copies tiny-skia's 8-bit
//! source-over and agrees with its drawing to a level on a few cells), and on its own coarser
//! grid where the gradients allow (`fast::mask_step`). Every nebula Fast case here holds that
//! shape and is pinned to round 6's output: 2 to 140 channels move by one level at 333x190 to
//! 1920x1080 (the mask's grid unchanged), 92,568 at 3840x2160 (the mask on step 2 instead of 1),
//! none by more. Against Exact each reads the same to the second decimal (1080p Fast 53.85 dB,
//! 99.769% within 2, max 4; 4K Fast 54.10 dB, 99.843% to 99.845% within 2).
//!
//! Task 11 round 7 draws small solid and simple radial ellipses (the nebula's stars and glows)
//! with `crate::raster`, a copy of tiny-skia's anti-aliased fill for that case, in every
//! quality. It writes tiny-skia's bytes, so no pin here moved.

#[allow(dead_code)]
mod cases {
    include!("golden/cases.rs");
}

use pigment_render::coarse::{self, Mode};
use pigment_render::render;

const HEAD_6E8F9D6: &[(&str, u64)] = &[
    ("nebula 480x270 fast", 0x919d5b70c770cc7d), // round 6
    ("nebula 480x270 exact", 0x3aa5c3ba9619f047),
    ("nebula 333x190 fast", 0x7dbce96df568c85d), // round 6
    ("nebula 333x190 exact", 0x198ee31e970bbfb2),
    ("nebula 1920x1080 fast", 0x74710117d4593715), // round 6
    ("clear fast", 0x3da5fdfdcb04c898),            // round 5
    ("clear exact", 0xa186f4fb7092eafc),
    ("clear view 12.5,7.25 fast", 0x337ce6f541eeed63), // round 5
    ("clear view 12.5,7.25 exact", 0x00474fd60e13bd8b),
];

#[test]
fn todays_path_and_exact_match_their_pins() {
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
    assert!(bad.is_empty(), "differ from their pins: {bad:?}");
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

/// Fast as shipped (coarse frame on) and Exact, pinned to HEAD 8a21b19, the last commit before
/// Turbo: adding Turbo must leave both byte for byte as they were (Fast's noise cases since
/// re-pinned to round 5, see the module docs).
const HEAD_8A21B19: &[(&str, u64)] = &[
    ("nebula 480x270 fast", 0x95591b0699487ccc), // round 6
    ("nebula 480x270 exact", 0x3aa5c3ba9619f047),
    ("nebula 333x190 fast", 0x7dbce96df568c85d), // round 6
    ("nebula 333x190 exact", 0x198ee31e970bbfb2),
    ("nebula 1920x1080 fast", 0x574753f009541d9d), // round 6
    ("clear fast", 0x3da5fdfdcb04c898),            // round 5
    ("clear exact", 0xa186f4fb7092eafc),
    ("clear view 12.5,7.25 fast", 0x337ce6f541eeed63), // round 5
    ("clear view 12.5,7.25 exact", 0x00474fd60e13bd8b),
    ("nebula 3840x2160 fast", 0x893a0c21debb6760), // round 6
];

#[test]
fn fast_and_exact_match_their_pins() {
    coarse::set_mode(Mode::Auto);
    let mut cases = cases::cases();
    let s = pigment_render::scenes::nebula_violet(3840, 2160);
    cases.push((
        "nebula 3840x2160 fast".into(),
        s.cmds,
        pigment_render::Quality::Fast,
    ));
    assert_eq!(cases.len(), HEAD_8A21B19.len());
    let mut bad = Vec::new();
    for ((name, cmds, q), &(want_name, want)) in cases.iter().zip(HEAD_8A21B19) {
        assert_eq!(name, want_name);
        let got = cases::fnv(&render(cmds, *q, &[]).expect("renders").rgba);
        if got != want {
            bad.push(format!("{name}: {got:016x}, want {want:016x}"));
        }
    }
    assert!(bad.is_empty(), "differ from their pins: {bad:?}");
}

/// Turbo on the nebula violet at 1080p (the mode Seedwall ships for nebula), pinned so a later
/// change to Turbo's plan or cells shows up here: round 4's output (HEAD cf1dbee) was
/// 0x5d2e760009443964; round 5's truncation loss on flat noise layers moved it closer to Exact
/// (52.55 to 53.75 dB, 99.071% to 99.788% within 2). Round 6 (polynomial noise rows, the
/// shape mask evaluated directly) moved 198 channels by one level; against Exact it reads the
/// same to the third decimal (53.75 dB, 99.788% within 2, max 4). Round 14 TC (the final pass in
/// fixed point, a one-pass sharpen) moved most pixels' rounding; against resvg every bench scene
/// reads within 0.05 dB of before (nebula violet 1080p 53.68 to 53.66 dB, max 4). With round 14
/// TN (a coarse blob mask, filaments on step 3 with held edges, the haze on step 32) it reads
/// 53.56 dB, 99.736% within 2, max 4 against resvg here (53.63, 99.741%, max 4 at ab0b9a2).
/// Round 16 XR (grid layers upsampled along x first, f32 rounding only) moved a few channels by
/// one level and reads the same against resvg: 53.56 dB, 99.736% within 2, max 4 (0xc3a16f51f09b744d
/// at f4acee9). Round 19 T1 (the sky and the core shaded from a table, the core's coverage from
/// the true circle: `crate::turbo_raster`) reads 53.55 dB, 99.737% within 2, max 4
/// (0x11204ab4872f51b5 at c5362bf; 0x297fa18b9ab33f80 at a40510c). Round 20 U3 (the glows
/// shaded from one table of their paint at opacity 1, the core's table made from it) reads the
/// same: 53.55 dB, 99.737% within 2, max 4 (0xfea6155a311fc239). Round 20 U1 (Turbo's noise
/// blurs in fewer three-tap passes, the filaments on step 4) reads 53.48 dB, 99.681% within 2,
/// max 8 (0xc3557549722d46b8 without U3); with both: 53.48 dB, 99.682% within 2, max 8.
const TURBO_NEBULA_1080P: u64 = 0xa369715aca5f06cc;

#[test]
fn turbo_nebula_matches_its_pin_and_is_deterministic() {
    coarse::set_mode(Mode::Auto);
    let s = pigment_render::scenes::nebula_violet(1920, 1080);
    let a = render(&s.cmds, pigment_render::Quality::Turbo, &[]).expect("renders");
    let b = render(&s.cmds, pigment_render::Quality::Turbo, &[]).expect("renders");
    assert!(a == b, "two Turbo renders in one build differ");
    let got = cases::fnv(&a.rgba);
    assert_eq!(
        got, TURBO_NEBULA_1080P,
        "Turbo nebula 1080p: {got:016x}, want {TURBO_NEBULA_1080P:016x}"
    );
}
