//! WebAssembly binding for pigment-render, with no wasm-bindgen: raw `extern "C"` exports (in
//! [`raw`], the only module with `unsafe`) and Pigment's own JS glue (`js/`, copied next to the
//! .wasm by `scripts/build-wasm.sh`).
//!
//! Inputs and outputs cross the boundary through linear memory. The glue allocates each input with
//! `pg_alloc`, writes it, calls an entry point, copies the output (`pg_out_ptr`/`pg_out_len`) and
//! frees everything (`pg_free`, `pg_out_free`). An entry point returns 0 on success; otherwise the
//! output holds the error message (UTF-8), which the glue throws as a JS `Error`.
//!
//! Externals cross in a flat form: the bytes of every slot's premultiplied RGBA back to back, and
//! `[x, y, w, h]` per slot as little-endian `u32`s. The JS wrapper `packages/render/wasm/api.mjs`
//! turns `{ rgba, x, y, w, h }[]` into that form. Slot `n` is entry `n`.
//!
//! Quality and encode names are checked by the glue, which passes codes: quality 0 fast, 1 exact,
//! 2 turbo; encode 0 small, 1 speed.

use pigment_render::encode::{EncodeMode, encode_png};
use pigment_render::{External, Quality};

pub mod raw;

fn parse_externals<'a>(rgba: &'a [u8], meta: &[u8]) -> Result<Vec<External<'a>>, String> {
    let (slots, rest) = meta.as_chunks::<16>();
    if !rest.is_empty() {
        return Err("external metadata must be [x, y, w, h] per slot".into());
    }
    let mut out = Vec::with_capacity(slots.len());
    let mut at = 0usize;
    for m in slots {
        let (words, _) = m.as_chunks::<4>();
        let [x, y, w, h] = [0, 1, 2, 3].map(|i| u32::from_le_bytes(words[i]));
        let len = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or("external size overflows")?;
        let end = at
            .checked_add(len)
            .filter(|&e| e <= rgba.len())
            .ok_or("external pixels are shorter than their bounds")?;
        out.push(External {
            rgba: &rgba[at..end],
            bounds: (x, y, w, h),
        });
        at = end;
    }
    if at != rgba.len() {
        return Err("external pixels have trailing bytes".into());
    }
    Ok(out)
}

fn quality(code: u32) -> Result<Quality, String> {
    match code {
        0 => Ok(Quality::Fast),
        1 => Ok(Quality::Exact),
        2 => Ok(Quality::Turbo),
        _ => Err("bad quality code".into()),
    }
}

fn mode(code: u32) -> Result<EncodeMode, String> {
    match code {
        0 => Ok(EncodeMode::Small),
        1 => Ok(EncodeMode::Speed),
        _ => Err("bad encode code".into()),
    }
}

/// Renders a command buffer to premultiplied RGBA8 pixels.
pub fn render_flat(
    cmds: &[u8],
    q: u32,
    ext_rgba: &[u8],
    ext_meta: &[u8],
) -> Result<Vec<u8>, String> {
    let q = quality(q)?;
    let externals = parse_externals(ext_rgba, ext_meta)?;
    Ok(pigment_render::render(cmds, q, &externals)
        .map_err(|e| e.to_string())?
        .rgba)
}

/// Renders a command buffer straight to PNG bytes (in "speed" mode Fast and Turbo write their
/// final rows straight into the PNG).
pub fn render_png_flat(
    cmds: &[u8],
    q: u32,
    ext_rgba: &[u8],
    ext_meta: &[u8],
    encode: u32,
    alpha: bool,
) -> Result<Vec<u8>, String> {
    let mode = mode(encode)?;
    let q = quality(q)?;
    let externals = parse_externals(ext_rgba, ext_meta)?;
    pigment_render::render_png(cmds, q, &externals, alpha, mode).map_err(|e| e.to_string())
}

/// Encodes premultiplied RGBA8 pixels as PNG.
pub fn encode_png_flat(
    rgba: &[u8],
    width: u32,
    height: u32,
    alpha: bool,
    encode: u32,
) -> Result<Vec<u8>, String> {
    let mode = mode(encode)?;
    encode_png(rgba, width, height, alpha, mode).map_err(|e| e.to_string())
}

// ---------- Strips (Task 11 round 23): one picture rendered in rows, stitched into one PNG ----------

/// Rows `y0..y1` of [`render_flat`]'s pixels, exactly (`pigment_render::render_rows`).
pub fn render_rows_flat(
    cmds: &[u8],
    q: u32,
    ext_rgba: &[u8],
    ext_meta: &[u8],
    rows: (u32, u32),
) -> Result<Vec<u8>, String> {
    let q = quality(q)?;
    let externals = parse_externals(ext_rgba, ext_meta)?;
    Ok(pigment_render::render_rows(cmds, q, &externals, rows)
        .map_err(|e| e.to_string())?
        .rgba)
}

/// Rows `y0..y1` as a strip of the picture's PNG (`pigment_render::render_png_strip`).
pub fn render_png_strip_flat(
    cmds: &[u8],
    q: u32,
    ext_rgba: &[u8],
    ext_meta: &[u8],
    encode: u32,
    alpha: bool,
    rows: (u32, u32),
) -> Result<Vec<u8>, String> {
    let mode = mode(encode)?;
    let q = quality(q)?;
    let externals = parse_externals(ext_rgba, ext_meta)?;
    pigment_render::render_png_strip(cmds, q, &externals, alpha, mode, rows)
        .map_err(|e| e.to_string())
}

/// Splits strips laid back to back (each a header and its blocks, as `render_png_strip_flat`
/// makes them) into one slice per strip.
fn split_strips(all: &[u8]) -> Result<Vec<&[u8]>, String> {
    use pigment_render::encode::{STRIP_HEADER, StripError, strip_info};
    let mut out = Vec::new();
    let mut rest = all;
    while !rest.is_empty() {
        let head = rest
            .get(..STRIP_HEADER)
            .ok_or_else(|| StripError::Format.to_string())?;
        let body = u32::from_le_bytes([head[36], head[37], head[38], head[39]]) as usize;
        let n = STRIP_HEADER
            .checked_add(body)
            .filter(|&n| n <= rest.len())
            .ok_or_else(|| StripError::Format.to_string())?;
        strip_info(&rest[..n]).map_err(|e| e.to_string())?;
        out.push(&rest[..n]);
        rest = &rest[n..];
    }
    Ok(out)
}

/// One PNG from strips laid back to back, in row order (`pigment_render::encode::stitch_png`).
pub fn stitch_png_flat(all: &[u8]) -> Result<Vec<u8>, String> {
    let strips = split_strips(all)?;
    pigment_render::encode::stitch_png(&strips).map_err(|e| e.to_string())
}

/// The PNG's bytes around the strips' blocks, from the strips' headers alone (laid back to back,
/// [`pigment_render::encode::STRIP_HEADER`] bytes each, in row order): the head's length as a
/// little-endian `u32`, the head, the tail (`pigment_render::encode::stitch_parts`). The PNG is
/// the head, each strip's blocks, the tail; the caller joins them without copying the blocks
/// through WASM memory.
pub fn stitch_parts_flat(headers: &[u8]) -> Result<Vec<u8>, String> {
    use pigment_render::encode::{STRIP_HEADER, StripError, StripInfo, stitch_parts, strip_head};
    let (heads, rest) = headers.as_chunks::<STRIP_HEADER>();
    if !rest.is_empty() {
        return Err(StripError::Format.to_string());
    }
    let infos = heads
        .iter()
        .map(|h| strip_head(h))
        .collect::<Result<Vec<StripInfo>, StripError>>()
        .map_err(|e| e.to_string())?;
    let (head, tail) = stitch_parts(&infos).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(4 + head.len() + tail.len());
    out.extend_from_slice(&(head.len() as u32).to_le_bytes());
    out.extend_from_slice(&head);
    out.extend_from_slice(&tail);
    Ok(out)
}

// ---------- Seedwall's nebula, built in Rust (track X1; feature `nebula`) ----------
#[cfg(feature = "nebula")]
pub use nebula::{NebulaOut, nebula_flat};

#[cfg(feature = "nebula")]
mod nebula {
    use super::{mode, quality};

    /// What [`nebula_flat`] returns: the image (PNG or RGBA), or the scene when it has text for the
    /// host to draw (then the host rasterises the externals and renders the scene itself).
    pub enum NebulaOut {
        Image(Vec<u8>),
        Scene(Vec<u8>),
    }

    /// A scene in the flat form the glue reads: `u32` command length, the commands, `u32` external
    /// count, then per external `u32` x, y, w, h, `u32` markup length and the UTF-8 markup (all
    /// little-endian).
    fn nebula_scene_bytes(s: &pigment_render::nebula::Scene) -> Vec<u8> {
        let mut out = Vec::with_capacity(s.cmds.len() + 8);
        let u32le = |out: &mut Vec<u8>, v: usize| out.extend_from_slice(&(v as u32).to_le_bytes());
        u32le(&mut out, s.cmds.len());
        out.extend_from_slice(&s.cmds);
        u32le(&mut out, s.externals.len());
        for e in &s.externals {
            for v in e.bounds {
                u32le(&mut out, v as usize);
            }
            u32le(&mut out, e.svg_markup.len());
            out.extend_from_slice(e.svg_markup.as_bytes());
        }
        out
    }

    /// Builds Seedwall's nebula from a preset id (empty: the schema defaults) and params in
    /// `pigment_render::nebula`'s wire form. `frame` is `[width, height, crop x, crop y, crop width,
    /// crop height]`; `out` 0 the scene, 1 a PNG, 2 RGBA. A scene with text comes back as the scene
    /// for modes 1 and 2 (the host draws the text and renders it).
    pub fn nebula_flat(
        params: &[u8],
        preset: &[u8],
        frame: [f64; 6],
        out: u32,
        q: u32,
        encode: u32,
        alpha: bool,
    ) -> Result<NebulaOut, String> {
        use pigment_render::nebula::{Frame, Params, build};
        fn text<'a>(b: &'a [u8], what: &str) -> Result<&'a str, String> {
            std::str::from_utf8(b).map_err(|_| ["nebula: ", what, " not UTF-8"].concat())
        }
        if out > 2 {
            return Err("nebula: mode must be 0 (scene), 1 (PNG) or 2 (RGBA)".into());
        }
        let q = quality(q)?;
        let encode = self::mode(encode)?;
        let preset = text(preset, "the preset is")?;
        let mut p = if preset.is_empty() {
            Params::default()
        } else {
            Params::preset(preset)?
        };
        p.apply(text(params, "the params are")?)?;
        let int = |v: f64, what: &str| {
            if v.fract() == 0.0 && (1.0..=8192.0).contains(&v) {
                Ok(v as u32)
            } else {
                Err(["nebula: ", what, " must be an integer 1 to 8192"].concat())
            }
        };
        let [w, h, vx, vy, ow, oh] = frame;
        let frame = Frame {
            width: int(w, "width")?,
            height: int(h, "height")?,
            out_w: int(ow, "crop width")?,
            out_h: int(oh, "crop height")?,
            view_x: vx,
            view_y: vy,
        };
        let scene = build(&p, frame)?;
        if out == 0 || !scene.externals.is_empty() {
            return Ok(NebulaOut::Scene(nebula_scene_bytes(&scene)));
        }
        if out == 1 {
            pigment_render::render_png(&scene.cmds, q, &[], alpha, encode)
                .map(NebulaOut::Image)
                .map_err(|e| e.to_string())
        } else {
            pigment_render::render(&scene.cmds, q, &[])
                .map(|i| NebulaOut::Image(i.rgba))
                .map_err(|e| e.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn externals_parse_from_little_endian_meta() {
        let rgba = [7u8; 2 * 3 * 4];
        let meta: Vec<u8> = [1u32, 2, 2, 3]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let ext = parse_externals(&rgba, &meta).unwrap();
        assert_eq!(ext.len(), 1);
        assert_eq!(ext[0].bounds, (1, 2, 2, 3));
        assert_eq!(ext[0].rgba.len(), 24);
        assert!(
            parse_externals(&rgba, &meta[..15])
                .unwrap_err()
                .contains("per slot")
        );
        assert!(
            parse_externals(&rgba[..20], &meta)
                .unwrap_err()
                .contains("shorter")
        );
        let mut long = rgba.to_vec();
        long.push(0);
        assert!(
            parse_externals(&long, &meta)
                .unwrap_err()
                .contains("trailing")
        );
    }

    #[cfg(feature = "nebula")]
    #[test]
    fn nebula_builds_renders_and_hands_back_text_scenes() {
        let frame = [64.0, 36.0, 0.0, 0.0, 64.0, 36.0];
        let png = match nebula_flat(b"", b"violet", frame, 1, 2, 1, false).unwrap() {
            NebulaOut::Image(b) => b,
            NebulaOut::Scene(_) => panic!("violet has no text"),
        };
        assert_eq!(&png[1..4], b"PNG");
        let rgba =
            match nebula_flat(b"seed\0n:4022000000000000", b"", frame, 2, 1, 0, false).unwrap() {
                NebulaOut::Image(b) => b,
                NebulaOut::Scene(_) => panic!("no text"),
            };
        assert_eq!(rgba.len(), 64 * 36 * 4);
        let scene = match nebula_flat(b"", b"oled-quote", frame, 1, 2, 1, false).unwrap() {
            NebulaOut::Scene(b) => b,
            NebulaOut::Image(_) => panic!("oled-quote has text"),
        };
        let n = u32::from_le_bytes(scene[..4].try_into().unwrap()) as usize;
        assert_eq!(&scene[4..8], b"PGM1");
        assert_eq!(
            u32::from_le_bytes(scene[4 + n..8 + n].try_into().unwrap()),
            1
        );
        let err = |r: Result<NebulaOut, String>| r.err().unwrap();
        assert!(err(nebula_flat(b"", b"x", frame, 1, 2, 1, false)).contains("preset must be"));
        assert!(
            err(nebula_flat(b"", &[0xff], frame, 1, 2, 1, false))
                .contains("the preset is not UTF-8")
        );
        assert!(err(nebula_flat(b"", b"oled-quote", frame, 3, 2, 1, false)).contains("mode"));
        assert!(
            err(nebula_flat(
                b"",
                b"",
                [0.5, 36.0, 0.0, 0.0, 64.0, 36.0],
                1,
                2,
                1,
                false
            ))
            .contains("width")
        );
        assert!(err(nebula_flat(b"", b"", frame, 3, 2, 1, false)).contains("mode"));
        assert!(err(nebula_flat(b"", b"", frame, 1, 9, 1, false)).contains("quality"));
        assert!(
            err(nebula_flat(&[0xff], b"", frame, 1, 2, 1, false))
                .contains("the params are not UTF-8")
        );
    }

    #[test]
    fn codes_map_to_quality_and_mode() {
        assert!(matches!(quality(0), Ok(Quality::Fast)));
        assert!(matches!(quality(1), Ok(Quality::Exact)));
        assert!(matches!(quality(2), Ok(Quality::Turbo)));
        assert!(quality(3).is_err());
        assert!(matches!(mode(0), Ok(EncodeMode::Small)));
        assert!(matches!(mode(1), Ok(EncodeMode::Speed)));
        assert!(mode(2).is_err());
    }

    /// Strips laid back to back stitch to the same PNG as the parts from their headers, with the
    /// blocks between; malformed input is an error.
    #[test]
    fn strips_stitch_whole_and_as_parts() {
        use pigment_render::encode::STRIP_HEADER;
        let s = pigment_render::scenes::nebula_violet(40, 30);
        let strip = |r| render_png_strip_flat(&s.cmds, 2, &[], &[], 1, false, r).unwrap();
        let (a, b) = (strip((0, 13)), strip((13, 30)));
        let all = [a.clone(), b.clone()].concat();
        let png = stitch_png_flat(&all).unwrap();
        let heads = [&a[..STRIP_HEADER], &b[..STRIP_HEADER]].concat();
        let parts = stitch_parts_flat(&heads).unwrap();
        let n = u32::from_le_bytes(parts[..4].try_into().unwrap()) as usize;
        let joined = [
            &parts[4..4 + n],
            &a[STRIP_HEADER..],
            &b[STRIP_HEADER..],
            &parts[4 + n..],
        ]
        .concat();
        assert_eq!(joined, png);
        let rows = render_rows_flat(&s.cmds, 2, &[], &[], (13, 30)).unwrap();
        assert_eq!(rows.len(), 40 * 17 * 4);
        assert!(stitch_png_flat(&all[..all.len() - 1]).is_err());
        assert!(stitch_png_flat(&all[..10]).is_err());
        assert!(stitch_png_flat(&[]).is_err());
        assert!(stitch_parts_flat(&heads[..STRIP_HEADER + 1]).is_err());
        assert!(render_rows_flat(&s.cmds, 2, &[], &[], (5, 5)).is_err());
        assert!(render_png_strip_flat(&s.cmds, 9, &[], &[], 1, false, (0, 1)).is_err());
    }
}
