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
pub use nebula::{NebulaOut, nebula_flat, nebula_strip_flat};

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

    /// The params from a preset id (empty: the schema defaults) and params in
    /// `pigment_render::nebula`'s wire form, and the frame from `[width, height, crop x, crop y,
    /// crop width, crop height]`, checked.
    fn resolve(
        params: &[u8],
        preset: &[u8],
        frame: [f64; 6],
    ) -> Result<
        (
            pigment_render::nebula::Params,
            pigment_render::nebula::Frame,
        ),
        String,
    > {
        use pigment_render::nebula::{Frame, Params};
        fn text<'a>(b: &'a [u8], what: &str) -> Result<&'a str, String> {
            std::str::from_utf8(b).map_err(|_| ["nebula: ", what, " not UTF-8"].concat())
        }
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
        Ok((p, frame))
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
        if out > 2 {
            return Err(
                "nebula: mode must be 0 (scene), 1 (PNG), 2 (RGBA) or 3 (a PNG strip)".into(),
            );
        }
        let q = quality(q)?;
        let encode = self::mode(encode)?;
        let (p, frame) = resolve(params, preset, frame)?;
        let scene = pigment_render::nebula::build(&p, frame)?;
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

    /// As [`nebula_flat`], for rows `y0..y1` of the output only: the nebula's strip
    /// (`pigment_render::render_png_strip`: the 40-byte strip header, then the rows' deflate
    /// blocks), built and rendered in one call. A scene with text comes back as the scene, as in
    /// [`nebula_flat`] (the host draws the text and renders the strip from it). Rows outside
    /// `0 <= y0 < y1 <= crop height` are an error, before anything is built.
    pub fn nebula_strip_flat(
        params: &[u8],
        preset: &[u8],
        frame: [f64; 6],
        q: u32,
        encode: u32,
        alpha: bool,
        (y0, y1): (u32, u32),
    ) -> Result<NebulaOut, String> {
        let q = quality(q)?;
        let encode = self::mode(encode)?;
        let (p, frame) = resolve(params, preset, frame)?;
        if !(y0 < y1 && y1 <= frame.out_h) {
            return Err(
                "nebula: rows must be whole numbers with 0 <= y0 < y1 <= the height".into(),
            );
        }
        let scene = pigment_render::nebula::build(&p, frame)?;
        if !scene.externals.is_empty() {
            return Ok(NebulaOut::Scene(nebula_scene_bytes(&scene)));
        }
        pigment_render::render_png_strip(&scene.cmds, q, &[], alpha, encode, (y0, y1))
            .map(NebulaOut::Image)
            .map_err(|e| e.to_string())
    }
}

// ---------- SVG text to pixels (stage 2 milestone 1; feature `svg`) ----------
#[cfg(feature = "svg")]
pub use svg::{font_add, fonts_clear, svg_flat};

#[cfg(feature = "svg")]
mod svg {
    use std::cell::RefCell;

    use pigment_svg::FontStyle;

    use super::{mode, quality};

    thread_local! {
        /// The fonts `svg_flat` lays text out with, in the order they were added (the order a
        /// missing character's fallback font is looked for in).
        static FONTS: RefCell<Vec<pigment_svg::Face>> = const { RefCell::new(Vec::new()) };
    }

    /// Adds a font (TrueType outlines: a `.ttf`, or an OpenType font with `glyf`) for text.
    /// Returns its first family name, style (`normal`, `italic` or `oblique`) and weight, separated
    /// by tabs, UTF-8. Errors start `svg invalid: `.
    pub fn font_add(bytes: &[u8]) -> Result<Vec<u8>, String> {
        let face = pigment_svg::Face::parse(bytes.to_vec())
            .map_err(|e| format!("svg invalid: font: {e}"))?;
        let style = match face.style() {
            FontStyle::Normal => "normal",
            FontStyle::Italic => "italic",
            FontStyle::Oblique => "oblique",
        };
        let info = format!(
            "{}\t{style}\t{}",
            face.families().first().map_or("", String::as_str),
            face.weight()
        );
        FONTS.with(|f| f.borrow_mut().push(face));
        Ok(info.into_bytes())
    }

    /// Removes every font added.
    pub fn fonts_clear() {
        FONTS.with(|f| f.borrow_mut().clear());
    }

    /// Converts SVG text with pigment-svg and returns, in one buffer: the canvas width and height,
    /// the warnings' byte length, the warnings (UTF-8, one per line, sorted), the unsupported
    /// warnings' byte length and those warnings (the ones that lost content:
    /// `pigment_svg::Converted::unsupported`), all lengths `u32` little-endian; then the payload.
    /// `out` picks the payload: 0 the command buffer, 1 a PNG, 2 premultiplied RGBA, 3 the PNG strip
    /// of rows `y0..y1` (`pigment_render::render_png_strip`), 4 the cost features
    /// (`pigment_render::cost::features`, little-endian `f64`s), 5 the cost features of every strip
    /// of every split into 1 to `y0` strips of whole multiples of `y1` rows
    /// (`pigment_render::cost::strip_features`, the same `f64`s one strip after another), 6 the
    /// command buffer and those strip costs from one read (the buffer's byte length as a `u32`,
    /// the buffer, then the `f64`s): a host plans the strips and sends each the commands, so no
    /// strip reads the SVG again. Other modes ignore `rows`.
    ///
    /// Errors start with a code, so a host can tell them apart: `svg invalid: ` (not UTF-8, not
    /// XML, no `svg` root, no valid size, bad mode, quality, encode or rows), `svg unsupported: `
    /// (with `strict`, the document has unsupported features, listed after the colon and
    /// separated by `; `), `svg internal: ` (the renderer refused what the reader wrote: a bug).
    #[allow(clippy::too_many_arguments)]
    pub fn svg_flat(
        svg: &[u8],
        out: u32,
        q: u32,
        encode: u32,
        alpha: bool,
        strict: bool,
        (y0, y1): (u32, u32),
    ) -> Result<Vec<u8>, String> {
        let invalid = |m: &str| ["svg invalid: ", m].concat();
        if out > 6 {
            return Err(invalid(
                "mode must be 0 (commands), 1 (PNG), 2 (RGBA), 3 (a PNG strip), 4 (cost), 5 (strip costs) or 6 (commands and strip costs)",
            ));
        }
        if out >= 5 && !((1..=64).contains(&y0) && y1 >= 1) {
            return Err(invalid(
                "strip costs take 1 to 64 strips (y0) and a row alignment of at least 1 (y1)",
            ));
        }
        let q = quality(q).map_err(|e| invalid(&e))?;
        let encode = mode(encode).map_err(|e| invalid(&e))?;
        let text = std::str::from_utf8(svg).map_err(|_| invalid("the text is not UTF-8"))?;
        let c = FONTS
            .with(|f| pigment_svg::convert_with_fonts(text, &f.borrow()))
            .map_err(|e| invalid(&e.to_string()))?;
        if strict && !c.unsupported.is_empty() {
            return Err(["svg unsupported: ", &c.unsupported.join("; ")].concat());
        }
        if out == 3 && !(y0 < y1 && y1 <= c.height) {
            return Err(invalid(
                "rows must be whole numbers with 0 <= y0 < y1 <= the height",
            ));
        }
        let internal = |e: String| ["svg internal: ", &e].concat();
        let payload = match out {
            0 => c.commands,
            1 => pigment_render::render_png(&c.commands, q, &[], alpha, encode)
                .map_err(|e| internal(e.to_string()))?,
            2 => {
                pigment_render::render(&c.commands, q, &[])
                    .map_err(|e| internal(e.to_string()))?
                    .rgba
            }
            3 => pigment_render::render_png_strip(&c.commands, q, &[], alpha, encode, (y0, y1))
                .map_err(|e| internal(e.to_string()))?,
            4 => pigment_render::cost::features(&c.commands, q)
                .map_err(|e| internal(e.to_string()))?
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
            _ => {
                let costs = pigment_render::cost::strip_features(&c.commands, y0, y1, q)
                    .map_err(|e| internal(e.to_string()))?;
                let costs = costs.iter().flatten().flat_map(|v| v.to_le_bytes());
                if out == 5 {
                    costs.collect()
                } else {
                    let mut b = (c.commands.len() as u32).to_le_bytes().to_vec();
                    b.extend_from_slice(&c.commands);
                    b.extend(costs);
                    b
                }
            }
        };
        let warnings = c.warnings.join("\n");
        let unsupported = c.unsupported.join("\n");
        let mut buf = Vec::with_capacity(16 + warnings.len() + unsupported.len() + payload.len());
        for v in [c.width, c.height, warnings.len() as u32] {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        buf.extend_from_slice(warnings.as_bytes());
        buf.extend_from_slice(&(unsupported.len() as u32).to_le_bytes());
        buf.extend_from_slice(unsupported.as_bytes());
        buf.extend_from_slice(&payload);
        Ok(buf)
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

    /// A nebula strip is `render_png_strip` over the scene `build` makes, byte for byte, for
    /// every preset without text, every quality and encode, alpha on and off, and splits of one
    /// to several strips (even, and with one-row strips); a scene with text comes back as the
    /// scene; bad rows are errors.
    #[cfg(feature = "nebula")]
    #[test]
    fn nebula_strips_are_the_built_scenes_strips() {
        use pigment_render::nebula::{Frame, Params, build};
        let image = |r: Result<NebulaOut, String>| match r.unwrap() {
            NebulaOut::Image(b) => b,
            NebulaOut::Scene(_) => panic!("no text: an image"),
        };
        for preset in ["violet", "veil", "ember", "milky-way"] {
            for (w, h) in [(1u32, 1u32), (7, 5), (64, 36), (39, 84)] {
                let scene = build(&Params::preset(preset).unwrap(), Frame::full(w, h)).unwrap();
                let frame = [w as f64, h as f64, 0.0, 0.0, w as f64, h as f64];
                let mut splits: Vec<Vec<(u32, u32)>> = (1..=h.min(5))
                    .map(|n| (0..n).map(|i| (h * i / n, h * (i + 1) / n)).collect())
                    .collect();
                if h > 2 {
                    splits.push(vec![(0, 1), (1, h - 1), (h - 1, h)]);
                }
                for (q, enc, alpha) in [(2, 1, false), (2, 0, true), (0, 1, true), (1, 0, false)] {
                    for rows in splits.iter().flatten().copied() {
                        let got = image(nebula_strip_flat(
                            b"",
                            preset.as_bytes(),
                            frame,
                            q,
                            enc,
                            alpha,
                            rows,
                        ));
                        let want =
                            render_png_strip_flat(&scene.cmds, q, &[], &[], enc, alpha, rows)
                                .unwrap();
                        assert!(got == want, "{preset} {w}x{h} q{q} e{enc} {rows:?}");
                    }
                }
            }
        }
        let frame = [64.0, 36.0, 0.0, 0.0, 64.0, 36.0];
        let strip = |preset: &[u8], rows| nebula_strip_flat(b"", preset, frame, 2, 1, false, rows);
        let Ok(NebulaOut::Scene(text)) = strip(b"oled-quote", (0, 18)) else {
            panic!("oled-quote has text: the scene");
        };
        let Ok(NebulaOut::Scene(whole)) = nebula_flat(b"", b"oled-quote", frame, 0, 2, 1, false)
        else {
            panic!("mode 0: the scene");
        };
        assert!(text == whole);
        for rows in [(0, 0), (5, 2), (0, 37), (36, 36), (u32::MAX, u32::MAX)] {
            let e = strip(b"violet", rows).err().unwrap();
            assert!(e.contains("rows"), "{rows:?}: {e}");
            let e = strip(b"oled-quote", rows).err().unwrap();
            assert!(e.contains("rows"), "{rows:?}: {e}");
        }
        // The same checks as nebula_flat's.
        assert!(
            strip(b"x", (0, 1))
                .err()
                .unwrap()
                .contains("preset must be")
        );
        let bad = nebula_strip_flat(
            b"",
            b"",
            [0.5, 36.0, 0.0, 0.0, 64.0, 36.0],
            2,
            1,
            false,
            (0, 1),
        );
        assert!(bad.err().unwrap().contains("width"));
        let bad = nebula_strip_flat(b"", b"", frame, 9, 1, false, (0, 1));
        assert!(bad.err().unwrap().contains("quality"));
        let bad = nebula_strip_flat(b"", b"", frame, 2, 5, false, (0, 1));
        assert!(bad.err().unwrap().contains("encode"));
    }

    /// The svg export's header (size, warnings, unsupported) and each payload: the commands
    /// pigment-svg writes, and the PNG, RGBA, strip and cost Pigment computes from them; strict
    /// refuses unsupported features; errors carry their code.
    #[cfg(feature = "svg")]
    #[test]
    fn svg_converts_and_renders_with_warnings() {
        let doc = br##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30"><rect width="40" height="30" fill="#336"/><circle cx="20" cy="15" r="9" fill="#f80"/><text x="2" y="20">hi</text><path d="M0 0L5 5" transform="bogus"/></svg>"##;
        let c = pigment_svg::convert(std::str::from_utf8(doc).unwrap()).unwrap();
        assert!(c.unsupported.iter().any(|w| w.contains("text")));
        assert!(
            c.warnings.len() > c.unsupported.len(),
            "the bad transform is a note"
        );
        let split = |b: &[u8]| {
            let u = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
            let n = u(8) as usize;
            let warnings = String::from_utf8(b[12..12 + n].to_vec()).unwrap();
            let m = u(12 + n) as usize;
            let unsupported = String::from_utf8(b[16 + n..16 + n + m].to_vec()).unwrap();
            (u(0), u(4), warnings, unsupported, b[16 + n + m..].to_vec())
        };
        let run = |out, q, e, a, rows| svg_flat(doc, out, q, e, a, false, rows);
        let (w, h, warn, unsup, cmds) = split(&run(0, 2, 1, false, (0, 0)).unwrap());
        assert_eq!((w, h), (40, 30));
        assert_eq!(warn, c.warnings.join("\n"));
        assert_eq!(unsup, c.unsupported.join("\n"));
        assert_eq!(cmds, c.commands);
        let (.., png) = split(&run(1, 0, 0, true, (0, 0)).unwrap());
        assert_eq!(
            png,
            render_png_flat(&c.commands, 0, &[], &[], 0, true).unwrap()
        );
        let (.., rgba) = split(&run(2, 1, 0, false, (0, 0)).unwrap());
        assert_eq!(rgba, render_flat(&c.commands, 1, &[], &[]).unwrap());
        let (.., strip) = split(&run(3, 2, 1, false, (10, 30)).unwrap());
        assert_eq!(
            strip,
            render_png_strip_flat(&c.commands, 2, &[], &[], 1, false, (10, 30)).unwrap()
        );
        let (.., cost) = split(&run(4, 2, 1, false, (0, 0)).unwrap());
        let want: Vec<u8> = pigment_render::cost::features(&c.commands, Quality::Turbo)
            .unwrap()
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        assert_eq!(cost, want);
        let (.., strips) = split(&run(5, 2, 1, false, (3, 8)).unwrap());
        let want: Vec<u8> = pigment_render::cost::strip_features(&c.commands, 3, 8, Quality::Turbo)
            .unwrap()
            .iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        assert_eq!(strips, want);
        // 1 + 2 + 3 strips of 8-row multiples of 30 rows.
        assert_eq!(strips.len(), 6 * pigment_render::cost::COUNT * 8);
        let (.., both) = split(&run(6, 2, 1, false, (3, 8)).unwrap());
        let n = u32::from_le_bytes(both[..4].try_into().unwrap()) as usize;
        assert_eq!(both[4..4 + n], c.commands);
        assert_eq!(both[4 + n..], strips);
        let err = |r: Result<Vec<u8>, String>| r.err().unwrap();
        assert!(err(run(5, 2, 1, false, (0, 8))).starts_with("svg invalid: "));
        assert!(err(run(6, 2, 1, false, (0, 0))).starts_with("svg invalid: "));
        let strict = err(svg_flat(doc, 1, 2, 1, false, true, (0, 0)));
        assert!(
            strict.starts_with("svg unsupported: ") && strict.contains("text"),
            "{strict}"
        );
        let clean = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="3"/>"#;
        assert!(svg_flat(clean, 1, 2, 1, false, true, (0, 0)).is_ok());
        for e in [
            err(run(5, 2, 1, false, (0, 0))),
            err(run(1, 9, 1, false, (0, 0))),
            err(run(1, 2, 7, false, (0, 0))),
            err(svg_flat(&[0xff], 1, 2, 1, false, false, (0, 0))),
            err(svg_flat(b"<svg", 1, 2, 1, false, false, (0, 0))),
            err(svg_flat(b"<g/>", 1, 2, 1, false, false, (0, 0))),
        ] {
            assert!(e.starts_with("svg invalid: "), "{e}");
        }
        for rows in [(0, 0), (5, 2), (0, 31)] {
            let e = err(run(3, 2, 1, false, rows));
            assert!(
                e.starts_with("svg invalid: ") && e.contains("rows"),
                "{rows:?}"
            );
        }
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
