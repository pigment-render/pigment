//! SVG text (stage 2 milestone 5, Latin text): what is drawn, where, and what is refused. The
//! pixels are checked against resvg-js in packages/render/test/svg-text.test.ts (resvg here is
//! built without text); these tests check the layout rules on their own.
//!
//! The fonts come from Seedwall (SEEDWALL_DIR, default ../Seedwall beside this repo). Without
//! them only the no-font cases run, and CI fails.

use std::path::PathBuf;

use pigment_render::{Quality, render};
use pigment_svg::{Face, convert, convert_with_fonts};

const NS: &str = r#"xmlns="http://www.w3.org/2000/svg""#;

fn fonts() -> Option<Vec<Face>> {
    let root = std::env::var("SEEDWALL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../Seedwall"));
    let dir = root.join("public/fonts");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        assert!(
            std::env::var("CI").is_err(),
            "the text test needs Seedwall's fonts at {}",
            dir.display()
        );
        eprintln!("skipped: no fonts at {}", dir.display());
        return None;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "ttf"))
        .collect();
    paths.sort();
    Some(
        paths
            .iter()
            .map(|p| Face::parse(std::fs::read(p).unwrap()).unwrap())
            .collect(),
    )
}

fn doc(body: &str) -> String {
    format!(r##"<svg {NS} width="400" height="100">{body}</svg>"##)
}

/// The columns holding ink (alpha above half), as `[first, last]`, or none.
fn ink(svg: &str, fonts: &[Face]) -> Option<(u32, u32)> {
    let c = convert_with_fonts(svg, fonts).unwrap();
    assert!(c.unsupported.is_empty(), "{:?}", c.unsupported);
    let img = render(&c.commands, Quality::Fast, &[]).unwrap();
    let w = img.width as usize;
    let cols: Vec<u32> = (0..w)
        .filter(|&x| (0..img.height as usize).any(|y| img.rgba[(y * w + x) * 4 + 3] > 127))
        .map(|x| x as u32)
        .collect();
    Some((*cols.first()?, *cols.last()?))
}

#[test]
fn without_fonts_text_is_skipped_and_listed() {
    let c = convert(&doc(
        r#"<rect width="10" height="10"/><text x="5" y="50">hi</text>"#,
    ))
    .unwrap();
    assert!(
        c.unsupported
            .iter()
            .any(|w| w.contains("matches no font passed in")),
        "{:?}",
        c.unsupported
    );
    let none = convert(&doc(r#"<rect width="10" height="10"/>"#)).unwrap();
    assert_eq!(c.commands, none.commands, "nothing drawn for the text");
}

#[test]
fn text_is_drawn_as_paths_and_needs_no_fonts_to_render() {
    let Some(fonts) = fonts() else { return };
    let c = convert_with_fonts(
        &doc(r#"<text x="10" y="60" font-family="Inter" font-size="40">Hello</text>"#),
        &fonts,
    )
    .unwrap();
    assert!(c.unsupported.is_empty(), "{:?}", c.unsupported);
    // The commands render on their own (and in strips), with no fonts anywhere.
    let img = render(&c.commands, Quality::Fast, &[]).unwrap();
    assert!(img.rgba.chunks(4).any(|p| p[3] == 255));
}

#[test]
fn text_anchor_places_the_run() {
    let Some(fonts) = fonts() else { return };
    let at = |anchor: &str| {
        ink(&doc(&format!(r#"<text x="200" y="60" font-family="Inter" font-size="30" text-anchor="{anchor}">Anchor</text>"#)), &fonts).unwrap()
    };
    let (s0, s1) = at("start");
    let (m0, m1) = at("middle");
    let (e0, e1) = at("end");
    assert!((199..=203).contains(&s0), "start begins at x: {s0}");
    assert!((198..=201).contains(&e1), "end ends at x: {e1}");
    assert!(
        ((m0 + m1) as i32 - 400).abs() <= 4,
        "middle centres on x: {m0}..{m1}"
    );
    assert!((s1 - s0).abs_diff(e1 - e0) <= 1 && (s1 - s0).abs_diff(m1 - m0) <= 1);
}

#[test]
fn spacing_and_whitespace_follow_usvg() {
    let Some(fonts) = fonts() else { return };
    let width = |attrs: &str, text: &str| {
        let (a, b) = ink(
            &doc(&format!(
                r#"<text x="10" y="60" font-family="Inter" font-size="20" {attrs}>{text}</text>"#
            )),
            &fonts,
        )
        .unwrap();
        b - a
    };
    let plain = width("", "abcd");
    // Letter spacing after each cluster but the last: 3 gaps.
    assert!((width(r#"letter-spacing="10""#, "abcd") - plain).abs_diff(30) <= 2);
    // Word spacing after spaces only.
    assert!((width(r#"word-spacing="25""#, "ab cd") - width("", "ab cd")).abs_diff(25) <= 2);
    // Runs of spaces collapse, and leading and trailing ones go, unless preserved.
    assert_eq!(width("", "ab     cd"), width("", "ab cd"));
    assert_eq!(width("", "   ab cd   "), width("", "ab cd"));
    assert!(width(r#"xml:space="preserve""#, "ab     cd") > width("", "ab cd") + 15);
}

#[test]
fn positions_lists_and_chunks() {
    let Some(fonts) = fonts() else { return };
    // An absolute x per character starts a chunk at each.
    let (a, b) = ink(
        &doc(r#"<text x="20 300" y="60" font-family="Inter" font-size="20">II</text>"#),
        &fonts,
    )
    .unwrap();
    assert!(a < 30 && b > 295, "{a}..{b}");
    // A tspan without x continues where the text left off, dx shifts it.
    let one = ink(
        &doc(
            r#"<text x="20" y="60" font-family="Inter" font-size="20">ab<tspan>cd</tspan></text>"#,
        ),
        &fonts,
    )
    .unwrap();
    let two = ink(
        &doc(r#"<text x="20" y="60" font-family="Inter" font-size="20">abcd</text>"#),
        &fonts,
    )
    .unwrap();
    assert_eq!(one, two);
    let moved = ink(&doc(r#"<text x="20" y="60" font-family="Inter" font-size="20">ab<tspan dx="50">cd</tspan></text>"#), &fonts).unwrap();
    assert_eq!(moved.1, two.1 + 50);
}

#[test]
fn fonts_match_as_css_matches_them() {
    let Some(fonts) = fonts() else { return };
    let c = |body: &str| convert_with_fonts(&doc(body), &fonts).unwrap();
    // Family names ignore case, generic fallbacks after the first match are not needed, and
    // italic picks the italic face (different outlines).
    let a = c(r#"<text x="10" y="60" font-family="lora" font-size="30">Italic</text>"#);
    let b = c(
        r#"<text x="10" y="60" font-family="'Lora', serif" font-size="30" font-style="italic">Italic</text>"#,
    );
    assert!(a.unsupported.is_empty() && b.unsupported.is_empty());
    assert_ne!(a.commands, b.commands);
    // A family list falls through to the first family that is present.
    let d = c(
        r#"<text x="10" y="60" font-family="Nope, 'JetBrains Mono', monospace" font-size="30">x</text>"#,
    );
    let e = c(r#"<text x="10" y="60" font-family="JetBrains Mono" font-size="30">x</text>"#);
    assert_eq!(d.commands, e.commands);
}

#[test]
fn what_cannot_be_drawn_is_listed() {
    let Some(fonts) = fonts() else { return };
    for (body, needle) in [
        (
            r#"<text x="1" y="50" font-family="Comic Neue">a</text>"#,
            "matches no font",
        ),
        (
            r#"<text x="1" y="50" font-family="Tiro Devanagari Hindi">ध्रुव</text>"#,
            "Devanagari",
        ),
        (
            r#"<text x="1" y="50" font-family="Inter">שלום</text>"#,
            "right-to-left",
        ),
        (
            r#"<text x="1" y="50" font-family="Inter">漢</text>"#,
            "U+6F22",
        ),
        (
            r#"<text x="1" y="50" font-family="Inter" text-decoration="underline">a</text>"#,
            "text-decoration",
        ),
        (
            r#"<text x="1" y="50" font-family="Inter" baseline-shift="super">a</text>"#,
            "baseline-shift",
        ),
        (
            r#"<text x="1" y="50" font-family="Inter" writing-mode="tb">a</text>"#,
            "writing-mode",
        ),
        (
            r#"<text x="1" y="50" font-family="Inter" textLength="80">a</text>"#,
            "textLength",
        ),
        (
            r##"<path id="p" d="M0 50H300"/><text font-family="Inter"><textPath href="#p">a</textPath></text>"##,
            "textPath",
        ),
    ] {
        let c = convert_with_fonts(&doc(body), &fonts).unwrap();
        assert!(
            c.unsupported.iter().any(|w| w.contains(needle)),
            "{needle} in {:?}",
            c.unsupported
        );
    }
}
