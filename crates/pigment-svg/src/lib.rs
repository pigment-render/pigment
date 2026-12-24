//! pigment-svg: Pigment's own SVG reader (proof of concept).
//!
//! [`convert`] reads SVG text with this crate's XML tokenizer, resolves styles, units and
//! references, and writes a Pigment command buffer (`pigment_render::builder::SceneBuilder`)
//! for `pigment_render::render`. Features it does not support are skipped and listed in
//! [`Converted::warnings`]; malformed input gives an [`Error`], never a panic.
//!
//! What it reads, and how SVG maps onto Pigment's commands, is documented in `convert.rs` and
//! `docs/svg/README.md`.

#![deny(unsafe_code)]

mod convert;
mod css;
mod values;
mod xml;

use std::fmt;

pub use pigment_font::{Face, FontError, Style as FontStyle};
pub use xml::XmlError;

/// A converted document.
#[derive(Debug, Clone)]
pub struct Converted {
    /// The Pigment command buffer.
    pub commands: Vec<u8>,
    /// The canvas size in pixels (the document's size, rounded up).
    pub width: u32,
    pub height: u32,
    /// Everything the reader skipped or approximated, each listed once, sorted.
    pub warnings: Vec<String>,
    /// The warnings that lost content: a feature the reader cannot draw (text without a font, a general
    /// `pattern`, an unsupported filter primitive, a limit reached). The rest of `warnings` are
    /// notes: invalid or non-finite input skipped as the spec and resvg skip it, unknown elements,
    /// reference cycles, and small approximations. A caller that must match a reference renderer
    /// refuses a document with any of these (`@pigment/render/svg`'s `strict`).
    pub unsupported: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The text is not well-formed XML.
    Xml(XmlError),
    /// The root element is not `svg`.
    NotSvg,
    /// The document's size is zero, negative, or larger than Pigment's limit.
    Size,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Xml(e) => e.fmt(f),
            Error::NotSvg => f.write_str("the root element is not <svg>"),
            Error::Size => f.write_str("the document has no valid size"),
        }
    }
}

impl std::error::Error for Error {}

/// Convert SVG text to a Pigment command buffer, with no fonts: any `text` is skipped and listed
/// in [`Converted::unsupported`].
pub fn convert(svg: &str) -> Result<Converted, Error> {
    convert_with_fonts(svg, &[])
}

/// Convert SVG text to a Pigment command buffer, laying out `text` with `fonts` (matched by
/// family, style, weight and stretch as CSS does; a character none of the matched face has comes
/// from the first other font that has it, in this order). Text whose font family matches none of
/// them, or that needs a script the shaper does not cover yet (right-to-left and Indic), is
/// skipped and listed in [`Converted::unsupported`]. The command buffer holds the text as paths,
/// so rendering it, and its strips, needs no fonts.
pub fn convert_with_fonts(svg: &str, fonts: &[Face]) -> Result<Converted, Error> {
    let doc = xml::Document::parse(svg).map_err(Error::Xml)?;
    let mut c = convert::Converter::new(&doc, fonts);
    let out = c.run().map_err(|e| match e {
        convert::ConvertError::NotSvg => Error::NotSvg,
        convert::ConvertError::Size => Error::Size,
    })?;
    let (warnings, unsupported) = c.warnings();
    Ok(Converted {
        commands: out.commands,
        width: out.width,
        height: out.height,
        warnings,
        unsupported,
    })
}
