//! The public entry point: decode a command buffer and draw its scene.
//!
//! The canvas starts transparent; [`Image::rgba`] is premultiplied RGBA8. Device pixel (0, 0) is
//! scene point (`view_x`, `view_y`). This stage draws fills and strokes; groups, masks and
//! externals (Task 5) and noise and grain (Task 6) return [`Error::Unsupported`], so nothing is
//! dropped silently.

use std::fmt;

use tiny_skia as ts;

use crate::cmd::{DecodeError, Op, Region, decode};
use crate::draw;

/// How hard to work. `Exact` is the reference; `Fast` may compute blurred content on a coarser
/// grid but must still meet the fidelity bar. Geometry is drawn the same in both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    Fast,
    Exact,
}

/// Host drawn pixels for one External slot: premultiplied RGBA8, exactly bounds sized.
/// `bounds` is `(x, y, w, h)` in device pixels and must equal the op's bounds.
#[derive(Debug, Clone, Copy)]
pub struct External<'a> {
    pub rgba: &'a [u8],
    pub bounds: (u32, u32, u32, u32),
}

/// A rendered picture: `width * height` premultiplied RGBA8 pixels, row major.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The command buffer is malformed.
    Decode(DecodeError),
    /// The canvas could not be allocated.
    Size,
    /// External slot `n` has no image, or its image does not match the op's bounds.
    External(u32),
    /// The scene uses an op this renderer does not draw yet.
    Unsupported(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Decode(e) => e.fmt(f),
            Error::Size => f.write_str("canvas too large to allocate"),
            Error::External(slot) => write!(f, "external slot {slot}: missing or wrong size"),
            Error::Unsupported(what) => write!(f, "unsupported: {what}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Decode(e) => Some(e),
            _ => None,
        }
    }
}

impl From<DecodeError> for Error {
    fn from(e: DecodeError) -> Self {
        Error::Decode(e)
    }
}

/// Decode `cmds` and draw it. `externals[n]` supplies slot `n`.
pub fn render(cmds: &[u8], quality: Quality, externals: &[External]) -> Result<Image, Error> {
    let scene = decode(cmds)?;
    let mut pixmap = ts::Pixmap::new(scene.width, scene.height).ok_or(Error::Size)?;
    let ctx = Ctx {
        quality,
        externals,
        base: ts::Transform::from_translate(-scene.view_x, -scene.view_y),
    };
    draw_ops(&scene.ops, &mut pixmap.as_mut(), &ctx)?;
    Ok(Image {
        width: scene.width,
        height: scene.height,
        rgba: pixmap.take(),
    })
}

/// What every op needs besides its target.
struct Ctx<'a, 'e> {
    #[allow(dead_code)] // Read by effects (Task 6).
    quality: Quality,
    externals: &'a [External<'e>],
    /// Scene to device: the crop translation.
    base: ts::Transform,
}

/// Draw `ops` in paint order onto `canvas`.
fn draw_ops(ops: &[Op], canvas: &mut ts::PixmapMut, ctx: &Ctx) -> Result<(), Error> {
    for op in ops {
        match op {
            Op::Fill { shape, paint, opts } => draw::fill(canvas, shape, paint, opts, ctx.base),
            Op::Stroke {
                shape,
                paint,
                style,
                opts,
            } => draw::stroke(canvas, shape, paint, style, opts, ctx.base),
            Op::External { slot, bounds } => {
                external(ctx, *slot, bounds)?;
                // TODO(Task 5): composite the external image.
                return Err(Error::Unsupported("external"));
            }
            // TODO(Task 5): groups and masks.
            Op::Group { .. } => return Err(Error::Unsupported("group")),
            // TODO(Task 6): noise layers and grain.
            Op::NoiseLayers { .. } => return Err(Error::Unsupported("noise layers")),
            Op::Grain(_) => return Err(Error::Unsupported("grain")),
        }
    }
    Ok(())
}

/// The image for `slot`, checked against the op's bounds (integral, as the decoder ensures).
fn external<'e>(ctx: &Ctx<'_, 'e>, slot: u32, bounds: &Region) -> Result<&'e [u8], Error> {
    let ext = ctx
        .externals
        .get(slot as usize)
        .ok_or(Error::External(slot))?;
    let want = (
        bounds.x as u32,
        bounds.y as u32,
        bounds.w as u32,
        bounds.h as u32,
    );
    let len = (want.2 as usize) * (want.3 as usize) * 4;
    if ext.bounds != want || ext.rgba.len() != len {
        return Err(Error::External(slot));
    }
    Ok(ext.rgba)
}
