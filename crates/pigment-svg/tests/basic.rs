//! End to end: SVG text through pigment-svg and Pigment, compared with resvg.

mod common;

#[test]
fn simple_rect_matches_resvg() {
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30" viewBox="0 0 40 30">
        <rect x="5" y="5" width="20" height="10" fill="green"/></svg>"#;
    common::assert_parity(svg);
}

#[test]
fn switch_draws_the_first_child_whose_conditions_pass() {
    common::assert_parity(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><switch opacity="0.8"><rect systemLanguage="ru" width="40" height="20" fill="red"/><rect requiredExtensions="x" width="40" height="20" fill="red"/><circle systemLanguage="ru, en-US" cx="10" cy="10" r="8" fill="green"/><rect width="40" height="20" fill="red"/></switch><rect systemLanguage="de" x="20" width="20" height="20" fill="red"/></svg>"##,
    );
}

#[test]
fn clamped_num_octaves_still_matches_resvg() {
    // pigment-svg draws 24 octaves; resvg draws all 40. The rest are below 8-bit precision.
    for kind in ["turbulence", "fractalNoise"] {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96"><filter id="f" x="0" y="0" width="1" height="1"><feTurbulence type="{kind}" baseFrequency="0.03" numOctaves="40" seed="2"/></filter><rect width="96" height="96" filter="url(#f)"/></svg>"#
        );
        // resvg 0.50 `filter/turbulence.rs:234` overflows an integer in a debug build (release
        // wraps), so there the oracle may panic: skip the comparison, keep Pigment's own render.
        if cfg!(debug_assertions)
            && std::panic::catch_unwind(|| common::resvg_render(&svg)).is_err()
        {
            let (_, _, _, warnings) = common::pigment_render(&svg);
            assert!(warnings.is_empty(), "warnings: {warnings:?}");
            continue;
        }
        common::assert_parity(&svg);
    }
}
