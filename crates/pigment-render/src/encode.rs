//! PNG encoding of a rendered frame.
//!
//! Input is always premultiplied RGBA8, the renderer's working format. PNG stores straight
//! (unpremultiplied) alpha, so with `alpha == true` pixels are demultiplied on the way out
//! (tiny-skia's rounding, as resvg does). With
//! `alpha == false` the alpha byte is dropped and the colour bytes are written as they are, which
//! is only right for an opaque image: callers composite onto an opaque background first.

use png::{BitDepth, ColorType, Compression, Encoder};
use tiny_skia::PremultipliedColorU8;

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
/// # Panics
/// If `rgba` is not exactly `w * h * 4` bytes.
pub fn encode_png(rgba: &[u8], w: u32, h: u32, alpha: bool, mode: EncodeMode) -> Vec<u8> {
    let px = w as usize * h as usize;
    assert_eq!(rgba.len(), px * 4, "rgba buffer is not w * h * 4 bytes");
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
            let mut wr = enc.write_header().expect("png header");
            wr.write_image_data(&data).expect("png data");
            wr.finish().expect("png end");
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
            let mut wr = enc.write_header().expect("png header");
            wr.write_chunk(png::chunk::IDAT, &idat).expect("png data");
            wr.finish().expect("png end");
        }
    }
    out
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
