//! PNG encoding of a rendered frame.
//!
//! Input is always premultiplied RGBA8, the renderer's working format. PNG stores straight
//! (unpremultiplied) alpha, so with `alpha == true` pixels are demultiplied on the way out
//! (tiny-skia's rounding, as resvg does). With
//! `alpha == false` the alpha byte is dropped and the colour bytes are written as they are, which
//! is only right for an opaque image: callers composite onto an opaque background first.

use crate::cmd::MAX_SIZE;
use png::{BitDepth, ColorType, Compression, Encoder};
use tiny_skia::PremultipliedColorU8;

/// Why a buffer could not be encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    /// Width or height is 0 or above the canvas limit.
    Size,
    /// The buffer is not `w * h * 4` bytes.
    Length,
    /// The PNG writer failed.
    Png,
}

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            EncodeError::Size => "image width and height must each be 1 to 8192",
            EncodeError::Length => "rgba buffer is not width * height * 4 bytes",
            EncodeError::Png => "png encoding failed",
        })
    }
}

impl std::error::Error for EncodeError {}

/// PNG encoding speed/size trade-off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodeMode {
    /// `png` crate `Compression::Fast`: adaptive filtering plus fdeflate. Smaller files.
    Small,
    /// No filtering, fdeflate's fastest compressor. Larger files, least CPU.
    Speed,
}

/// Encodes a `w` x `h` premultiplied RGBA8 buffer as PNG: RGBA when `alpha`, else RGB.
///
/// # Errors
/// If `w` or `h` is outside `1..=MAX_SIZE`, or `rgba` is not exactly `w * h * 4` bytes. No input
/// makes this function panic.
pub fn encode_png(
    rgba: &[u8],
    w: u32,
    h: u32,
    alpha: bool,
    mode: EncodeMode,
) -> Result<Vec<u8>, EncodeError> {
    let _p = crate::profile::span(crate::profile::Stage::Encode);
    if !(1..=MAX_SIZE).contains(&w) || !(1..=MAX_SIZE).contains(&h) {
        return Err(EncodeError::Size);
    }
    let px = w as usize * h as usize;
    if rgba.len() != px * 4 {
        return Err(EncodeError::Length);
    }
    let channels = if alpha { 4 } else { 3 };
    let row_len = w as usize * channels;

    let mut out = Vec::with_capacity(px * channels / 2 + 64);
    let mut enc = Encoder::new(&mut out, w, h);
    enc.set_color(if alpha {
        ColorType::Rgba
    } else {
        ColorType::Rgb
    });
    enc.set_depth(BitDepth::Eight);

    match mode {
        EncodeMode::Small => {
            enc.set_compression(Compression::Fast);
            let mut data = Vec::with_capacity(px * channels);
            for p in rgba.as_chunks::<4>().0 {
                push_pixel(&mut data, p, alpha);
            }
            let mut wr = enc.write_header().map_err(|_| EncodeError::Png)?;
            wr.write_image_data(&data).map_err(|_| EncodeError::Png)?;
            wr.finish().map_err(|_| EncodeError::Png)?;
        }
        EncodeMode::Speed => {
            // Scanlines with filter type 0 (None), straight into fdeflate's fast compressor and
            // out as a single IDAT chunk.
            let mut raw = Vec::with_capacity(h as usize * (row_len + 1));
            if w > 0 {
                for row in rgba.chunks_exact(w as usize * 4) {
                    raw.push(0);
                    for p in row.as_chunks::<4>().0 {
                        push_pixel(&mut raw, p, alpha);
                    }
                }
            }
            let idat = fdeflate::compress_to_vec(&raw);
            let mut wr = enc.write_header().map_err(|_| EncodeError::Png)?;
            wr.write_chunk(png::chunk::IDAT, &idat)
                .map_err(|_| EncodeError::Png)?;
            wr.finish().map_err(|_| EncodeError::Png)?;
        }
    }
    Ok(out)
}

#[inline(always)]
fn push_pixel(out: &mut Vec<u8>, p: &[u8; 4], alpha: bool) {
    if !alpha {
        out.extend_from_slice(&p[..3]);
        return;
    }
    let a = p[3];
    if a == 255 {
        out.extend_from_slice(p);
        return;
    }
    // tiny-skia's demultiply, so PNGs match what resvg writes. Channels above alpha are not valid
    // premultiplied colour; clamp them to alpha first.
    let c = PremultipliedColorU8::from_rgba(p[0].min(a), p[1].min(a), p[2].min(a), a)
        .expect("channels clamped to alpha")
        .demultiply();
    out.extend_from_slice(&[c.red(), c.green(), c.blue(), a]);
}
