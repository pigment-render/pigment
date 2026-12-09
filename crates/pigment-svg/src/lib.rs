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

pub use xml::XmlError;

/// A converted document.
#[derive(Debug, Clone)]
pub struct Converted {
    /// The Pigment command buffer.
    pub commands: Vec<u8>,
    /// The canvas size in pixels (the document's size, rounded up).
    pub width: u32,
    pub height: u32,
    /// Unsupported features that were skipped, each listed once, sorted.
    pub warnings: Vec<String>,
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

/// Convert SVG text to a Pigment command buffer.
pub fn convert(svg: &str) -> Result<Converted, Error> {
    let doc = xml::Document::parse(svg).map_err(Error::Xml)?;
    let mut c = convert::Converter::new(&doc);
    let out = c.run().map_err(|e| match e {
        convert::ConvertError::NotSvg => Error::NotSvg,
        convert::ConvertError::Size => Error::Size,
    })?;
    Ok(Converted {
        commands: out.commands,
        width: out.width,
        height: out.height,
        warnings: c.warnings(),
    })
}
