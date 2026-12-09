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
}
