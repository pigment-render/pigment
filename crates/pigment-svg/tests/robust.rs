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
        <pattern id="p" width="4" height="4"><rect width="2" height="2"/></pattern>
        <rect width="10" height="10" fill="url(#p)"/>
        <filter id="f"><feOffset dx="2"/></filter><rect width="10" height="10" filter="url(#f)"/>
        <path d="M0 0L9 9" stroke="red" marker-end="url(#m)"/>
        <rect width="10" height="10" style="mix-blend-mode: multiply"/>
        <radialGradient id="g" fr="0.2"><stop offset="0"/><stop offset="1" stop-color="red"/></radialGradient>
        <rect width="10" height="10" fill="url(#g)"/></svg>"##
    ));
    for needle in [
        "<text>",
        "<image>",
        "paint server <pattern>",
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
