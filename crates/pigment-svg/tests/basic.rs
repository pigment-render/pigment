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
