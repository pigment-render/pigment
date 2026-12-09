//! End to end: SVG text through pigment-svg and Pigment, compared with resvg.

mod common;

#[test]
fn simple_rect_matches_resvg() {
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30" viewBox="0 0 40 30">
        <rect x="5" y="5" width="20" height="10" fill="green"/></svg>"#;
    common::assert_parity(svg);
}
