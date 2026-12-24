//! Bad and unsupported input: errors and warnings, never a panic.

use pigment_render::{Quality, render};
use pigment_svg::{Error, convert};

fn warnings(svg: &str) -> Vec<String> {
    let c = convert(svg).expect("converts");
    // Whatever was written must decode and draw.
    render(&c.commands, Quality::Fast, &[]).expect("renders");
    c.warnings
}

const NS: &str = r#"xmlns="http://www.w3.org/2000/svg""#;

#[test]
fn malformed_documents_are_errors() {
    assert!(matches!(convert(""), Err(Error::Xml(_))));
    assert!(matches!(convert("<svg"), Err(Error::Xml(_))));
    assert!(matches!(convert("<svg></g>"), Err(Error::Xml(_))));
    assert_eq!(
        convert(&format!("<html {NS}/>")).unwrap_err(),
        Error::NotSvg
    );
    assert_eq!(
        convert(&format!(r#"<svg {NS} width="0" height="10"/>"#)).unwrap_err(),
        Error::Size
    );
    assert_eq!(
        convert(&format!(r#"<svg {NS} width="9000" height="10"/>"#)).unwrap_err(),
        Error::Size
    );
}

#[test]
fn unsupported_features_are_warned_and_skipped() {
    let w = warnings(&format!(
        r##"<svg {NS} width="50" height="50"><text x="1" y="9">hi</text><image href="a.png"/>
        <filter id="f"><feOffset dx="2"/></filter><rect width="10" height="10" filter="url(#f)"/>
        <path d="M0 0L9 9" stroke="red" marker-end="url(#m)"/>
        <rect width="10" height="10" style="mix-blend-mode: multiply"/>
        <radialGradient id="g" fr="0.2"><stop offset="0"/><stop offset="1" stop-color="red"/></radialGradient>
        <rect width="10" height="10" fill="url(#g)"/></svg>"##
    ));
    for needle in [
        "matches no font passed in",
        "<image>",
        "feOffset",
        "markers",
        "mix-blend-mode",
        "`fr`",
    ] {
        assert!(w.iter().any(|x| x.contains(needle)), "{needle} in {w:?}");
    }
}

#[test]
fn reference_cycles_and_deep_nesting_terminate() {
    // A `use` that instantiates its own ancestor, and gradients that link to each other.
    let w = warnings(&format!(
        r##"<svg {NS} width="20" height="20"><g id="a"><use href="#a"/></g>
        <linearGradient id="g1" href="#g2"/><linearGradient id="g2" href="#g1"/>
        <rect width="5" height="5" fill="url(#g1) green"/></svg>"##
    ));
    assert!(w.iter().any(|x| x.contains("cycle")), "{w:?}");
    let deep = format!(
        "<svg {NS} width=\"4\" height=\"4\">{}<rect width=\"4\" height=\"4\"/>{}</svg>",
        "<g>".repeat(1000),
        "</g>".repeat(1000)
    );
    let w = warnings(&deep);
    assert!(w.iter().any(|x| x.contains("too deep")), "{w:?}");
    // Effects nested past Pigment's container limit still give a valid buffer.
    let effects = format!(
        "<svg {NS} width=\"4\" height=\"4\">{}<rect width=\"4\" height=\"4\"/>{}</svg>",
        "<g opacity=\"0.99\">".repeat(300),
        "</g>".repeat(300)
    );
    let w = warnings(&effects);
    assert!(
        w.iter().any(|x| x.contains("effects nest too deep")),
        "{w:?}"
    );
    // Entities that expand into themselves stop with an error.
    let laughs = "<!DOCTYPE svg [<!ENTITY a \"&b;&b;\"><!ENTITY b \"&c;&c;\"><!ENTITY c \"&d;&d;\"><!ENTITY d \"&e;&e;\"><!ENTITY e \"&a;\">]><svg>&a;</svg>";
    assert!(convert(laughs).is_err());
}

#[test]
fn every_truncation_of_a_document_is_handled() {
    let svg = format!(
        r##"<?xml version="1.0"?><!DOCTYPE svg [<!ENTITY c "green">]><svg {NS} width="30" height="20" viewBox="0 0 30 20"><style>.a {{ fill: &c; }} rect > circle {{ }}</style><defs><linearGradient id="g" x2="1" gradientTransform="rotate(30)"><stop offset="0" stop-color="red"/><stop offset="1" stop-color="rgb(0, 0, 255)" stop-opacity="0.5"/></linearGradient><filter id="f"><feGaussianBlur stdDeviation="2"/></filter><clipPath id="c"><circle cx="10" cy="10" r="8"/></clipPath></defs><g transform="translate(1 1) scale(0.9)" clip-path="url(#c)"><rect class="a" width="20" height="10" rx="2" ry="3"/><path d="M1 1 a5 4 30 1 0 8 6 Q12 2 14 9 t3 3 Z" fill="url(#g)" stroke="#123" stroke-dasharray="2 1"/></g><use href="#u" x="3"/><polyline id="u" points="1,2 3,4 5,1" filter="url(#f)" stroke="black"/><![CDATA[x]]><!-- c --></svg>"##
    );
    for end in 0..=svg.len() {
        if !svg.is_char_boundary(end) {
            continue;
        }
        if let Ok(c) = convert(&svg[..end]) {
            render(&c.commands, Quality::Fast, &[]).expect("a converted document renders");
        }
    }
}

/// `levels` entities, each referencing the one below `fanout` times; the bottom one is `leaf`.
fn entity_bomb(levels: usize, fanout: usize, leaf: &str) -> String {
    let mut d = format!("<!DOCTYPE svg [<!ENTITY e0 \"{leaf}\">");
    for i in 1..=levels {
        d.push_str(&format!(
            "<!ENTITY e{i} \"{}\">",
            format!("&e{};", i - 1).repeat(fanout)
        ));
    }
    format!(
        "{d}]><svg {NS} width=\"4\" height=\"4\"><desc>&e{levels};</desc><g>&e{levels};</g></svg>"
    )
}

#[test]
fn entity_fan_out_is_bounded() {
    let start = std::time::Instant::now();
    // 1000^3 copies of the leaf: text, then markup, then in an attribute.
    for leaf in ["xxxxxxxxxx", "<rect width='1' height='1'/>"] {
        let bomb = entity_bomb(3, 1000, leaf);
        assert!(bomb.len() < 20_000);
        match convert(&bomb) {
            Err(Error::Xml(e)) => assert!(e.reason.contains("expand"), "{e}"),
            other => panic!("{:?}", other.map(|c| c.commands.len())),
        }
    }
    let attr = entity_bomb(3, 1000, "x").replace("<g>&e3;</g>", "<g id=\"&e3;\"/>");
    assert!(matches!(convert(&attr), Err(Error::Xml(_))));
    // A modest, legitimate use of entities still works.
    assert!(convert(&entity_bomb(2, 10, "<rect width='1' height='1'/>")).is_ok());
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
}

/// Ten levels, each holding ten `use`s of the level below (10^10 rects if unbounded), drawn
/// through `<g {wrap}>`; `defs` is added to the document's defs.
fn use_bomb(wrap: &str, defs: &str) -> String {
    let mut d = format!(
        r#"<svg {NS} width="20" height="20"><defs>{defs}<rect id="l0" width="1" height="1"/>"#
    );
    for i in 1..=10 {
        d.push_str(&format!(r#"<g id="l{i}">"#));
        for _ in 0..10 {
            d.push_str(&format!(r##"<use href="#l{}"/>"##, i - 1));
        }
        d.push_str("</g>");
    }
    d.push_str(&format!(
        r##"</defs><g {wrap}><use href="#l10"/></g></svg>"##
    ));
    d
}

#[test]
fn use_fan_out_is_bounded() {
    // Plain, and with each effect that measures the group's bounding box first.
    let cases = [
        ("", ""),
        (
            r##"filter="url(#f)""##,
            r#"<filter id="f"><feGaussianBlur stdDeviation="1"/></filter>"#,
        ),
        (
            r##"mask="url(#m)""##,
            r#"<mask id="m"><rect width="20" height="20" fill="white"/></mask>"#,
        ),
        (
            r##"clip-path="url(#c)""##,
            r#"<clipPath id="c" clipPathUnits="objectBoundingBox"><rect width="0.5" height="0.5"/></clipPath>"#,
        ),
        (
            r##"fill="url(#g)""##,
            r#"<linearGradient id="g"><stop offset="0"/><stop offset="1" stop-color="red"/></linearGradient>"#,
        ),
    ];
    for (wrap, defs) in cases {
        let start = std::time::Instant::now();
        let d = use_bomb(wrap, defs);
        assert!(d.len() < 4_000);
        let c = convert(&d).expect("converts");
        assert!(
            c.warnings.iter().any(|w| w.contains("too many")),
            "{wrap}: {:?}",
            c.warnings
        );
        assert!(
            c.commands.len() < 64 << 20,
            "{wrap}: {} bytes",
            c.commands.len()
        );
        render(&c.commands, Quality::Fast, &[]).expect("renders");
        assert!(
            start.elapsed().as_secs() < 10,
            "{wrap}: {:?}",
            start.elapsed()
        );
    }
}

#[test]
fn huge_num_octaves_is_clamped() {
    let start = std::time::Instant::now();
    for n in ["1e9", "4294967296", "300", "1e300"] {
        let svg = format!(
            r#"<svg {NS} width="64" height="64"><filter id="f"><feTurbulence baseFrequency="0.05" numOctaves="{n}"/></filter><rect width="64" height="64" filter="url(#f)"/></svg>"#
        );
        let c = convert(&svg).expect("converts");
        render(&c.commands, Quality::Fast, &[]).expect("renders");
    }
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
}

#[test]
fn non_finite_geometry_never_reaches_the_buffer() {
    // Each overflows f32 only after the transform: it must be skipped or rejected, and
    // whatever `convert` returns must render.
    for body in [
        r#"<rect width="1e30" height="1e30" transform="scale(1e30)"/>"#,
        r#"<circle cx="1e38" cy="1" r="1e38" transform="scale(1e10)"/>"#,
        r#"<path d="M0 0L1e300 1e300" stroke="red"/>"#,
        r#"<rect width="10" height="10" transform="matrix(1e300 0 0 1e300 0 0)"/>"#,
        r#"<rect width="10" height="10" stroke="red" stroke-width="1e300"/>"#,
        r#"<filter id="f" filterUnits="userSpaceOnUse" x="0" y="0" width="1e300" height="1e300"><feTurbulence baseFrequency="0.05"/></filter><rect width="10" height="10" filter="url(#f)"/>"#,
        r#"<filter id="f" filterUnits="userSpaceOnUse" x="-1e300" y="0" width="1e300" height="10"><feGaussianBlur stdDeviation="1"/></filter><rect width="10" height="10" filter="url(#f)"/>"#,
        r#"<filter id="f" x="0" y="0" width="1" height="1"><feTurbulence baseFrequency="1e300"/></filter><rect width="10" height="10" filter="url(#f)"/>"#,
        r#"<filter id="f"><feGaussianBlur stdDeviation="1e300"/></filter><rect width="10" height="10" filter="url(#f)"/>"#,
        r#"<mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="1e300" height="1e300"><rect width="5" height="5" fill="white"/></mask><rect width="10" height="10" mask="url(#m)"/>"#,
        r#"<svg width="1e300" height="1e300" viewBox="0 0 1 1"><rect width="1" height="1"/></svg>"#,
        r##"<pattern id="p" patternUnits="userSpaceOnUse" width="1e300" height="1e300"><rect width="1e300" height="1e300" fill="#fff" filter="url(#n)"/></pattern><filter id="n" filterUnits="userSpaceOnUse" x="0" y="0" width="1e300" height="1e300"><feTurbulence baseFrequency="0.5"/></filter><rect width="10" height="10" fill="url(#p)"/>"##,
        r#"<linearGradient id="g" x2="1e300" gradientUnits="userSpaceOnUse"><stop offset="0"/><stop offset="1" stop-color="red"/></linearGradient><rect width="10" height="10" fill="url(#g)"/>"#,
    ] {
        let svg = format!(r#"<svg {NS} width="10" height="10">{body}</svg>"#);
        if let Ok(c) = convert(&svg) {
            render(&c.commands, Quality::Fast, &[]).unwrap_or_else(|e| panic!("{body}: {e:?}"));
        }
    }
}

/// Found by tests/fuzz.rs: text that is not a declaration in a DOCTYPE's internal subset, with a
/// multi-byte character in it, is skipped without slicing inside the character.
#[test]
fn doctype_subset_text_with_multibyte_characters() {
    for doc in [
        "<!DOCTYPE svg [ \u{feff} ]><svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"/>",
        "<!DOCTYPE svg [ é𝄞 <!-- c --> ]><svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"/>",
        "<!DOCTYPE svg [ \u{feff}",
    ] {
        let _ = convert(doc);
    }
    assert!(
        convert(&format!(
            "<!DOCTYPE svg [ \u{feff} ]><svg {NS} width=\"4\" height=\"4\"/>"
        ))
        .is_ok()
    );
}

#[test]
fn patterns_that_paint_with_each_other_or_tile_finely_terminate() {
    // A paints with B, B with A: each paints the other once, then stops.
    let svg = format!(
        r##"<svg {NS} width="200" height="200">
        <pattern id="a" patternUnits="userSpaceOnUse" width="10" height="10"><rect width="5" height="5" fill="url(#b)"/></pattern>
        <pattern id="b" patternUnits="userSpaceOnUse" width="10" height="10"><rect width="5" height="5" fill="url(#a)"/></pattern>
        <rect width="200" height="200" fill="url(#a)"/></svg>"##
    );
    convert(&svg).unwrap();
    // A one-pixel tile is drawn once, however often it repeats.
    let svg = format!(
        r##"<svg {NS} width="2000" height="2000">
        <pattern id="p" patternUnits="userSpaceOnUse" width="0.6" height="0.6"><rect width="0.6" height="0.6"/></pattern>
        <rect width="2000" height="2000" fill="url(#p)"/></svg>"##
    );
    let c = convert(&svg).unwrap();
    assert!(c.unsupported.is_empty() && c.commands.len() < 500);
    render(&c.commands, Quality::Fast, &[]).unwrap();
    // A tile too big to draw is listed and skipped.
    let w = warnings(&format!(
        r##"<svg {NS} width="20" height="20">
        <pattern id="p" patternUnits="userSpaceOnUse" width="9000" height="9"><rect width="5" height="5"/></pattern>
        <rect width="20" height="20" fill="url(#p)"/></svg>"##
    ));
    assert!(w.iter().any(|x| x.contains("tile")), "{w:?}");
}

/// Patterns nested past Pigment's containers: the innermost are dropped, and the rest render on
/// a small stack.
#[test]
fn patterns_nested_deeply_convert_and_render() {
    let mut defs = String::new();
    for i in 0..200 {
        defs += &format!(
            r##"<pattern id="p{i}" patternUnits="userSpaceOnUse" width="10" height="10"><circle cx="5" cy="5" r="5" fill="url(#p{})"/></pattern>"##,
            i + 1
        );
    }
    let svg = format!(
        r##"<svg {NS} width="20" height="20">{defs}<circle cx="9" cy="9" r="9" fill="url(#p0)"/></svg>"##
    );
    let c = convert(&svg).unwrap();
    assert!(c.unsupported.iter().any(|u| u.contains("nest")));
    render(&c.commands, Quality::Fast, &[]).unwrap();
}
