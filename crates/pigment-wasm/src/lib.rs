//! WebAssembly binding for pigment-render.
//!
//! Externals cross the boundary in a flat form (no js-sys): one `Uint8Array` of every slot's
//! premultiplied RGBA bytes back to back, and one `Uint32Array` of `[x, y, w, h]` per slot. The
//! JS wrapper `packages/render/wasm/api.mjs` turns `{ rgba, x, y, w, h }[]` into that form.
//! Slot `n` is entry `n`. Errors throw a JS `Error` carrying the Rust error text.

use pigment_render::encode::{EncodeMode, encode_png};
use pigment_render::{External, Image, Quality};
use wasm_bindgen::prelude::*;

fn parse_externals<'a>(rgba: &'a [u8], meta: &[u32]) -> Result<Vec<External<'a>>, JsError> {
    if !meta.len().is_multiple_of(4) {
        return Err(JsError::new(
            "external metadata must be [x, y, w, h] per slot",
        ));
    }
    let mut out = Vec::with_capacity(meta.len() / 4);
    let mut at = 0usize;
    let (slots, _) = meta.as_chunks::<4>();
    for m in slots {
        let len = (m[2] as usize)
            .checked_mul(m[3] as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| JsError::new("external size overflows"))?;
        let end = at
            .checked_add(len)
            .filter(|&e| e <= rgba.len())
            .ok_or_else(|| JsError::new("external pixels are shorter than their bounds"))?;
        out.push(External {
            rgba: &rgba[at..end],
            bounds: (m[0], m[1], m[2], m[3]),
        });
        at = end;
    }
    if at != rgba.len() {
        return Err(JsError::new("external pixels have trailing bytes"));
    }
    Ok(out)
}

fn draw(cmds: &[u8], quality: &str, ext_rgba: &[u8], ext_meta: &[u32]) -> Result<Image, JsError> {
    let quality = parse_quality(quality)?;
    let externals = parse_externals(ext_rgba, ext_meta)?;
    pigment_render::render(cmds, quality, &externals).map_err(|e| JsError::new(&e.to_string()))
}

/// `"fast"`, `"exact"` or `"turbo"` (the JS wrapper maps the older boolean `exact` to these).
fn parse_quality(quality: &str) -> Result<Quality, JsError> {
    match quality {
        "fast" => Ok(Quality::Fast),
        "exact" => Ok(Quality::Exact),
        "turbo" => Ok(Quality::Turbo),
        other => Err(JsError::new(&format!(
            "quality must be \"fast\", \"exact\" or \"turbo\", got \"{other}\""
        ))),
    }
}

fn mode(encode: &str) -> Result<EncodeMode, JsError> {
    match encode {
        "small" => Ok(EncodeMode::Small),
        "speed" => Ok(EncodeMode::Speed),
        other => Err(JsError::new(&format!(
            "encode must be \"small\" or \"speed\", got \"{other}\""
        ))),
    }
}

/// Renders a command buffer to premultiplied RGBA8 pixels. `quality` is `"fast"`, `"exact"` or
/// `"turbo"`.
#[wasm_bindgen(js_name = renderFlat)]
pub fn render_flat(
    cmds: &[u8],
    quality: &str,
    ext_rgba: &[u8],
    ext_meta: &[u32],
) -> Result<Vec<u8>, JsError> {
    Ok(draw(cmds, quality, ext_rgba, ext_meta)?.rgba)
}

/// Renders a command buffer straight to PNG bytes (in "speed" mode Fast and Turbo write their
/// final rows straight into the PNG). `quality` as for `renderFlat`.
#[wasm_bindgen(js_name = renderPngFlat)]
pub fn render_png_flat(
    cmds: &[u8],
    quality: &str,
    ext_rgba: &[u8],
    ext_meta: &[u32],
    encode: &str,
    alpha: bool,
) -> Result<Vec<u8>, JsError> {
    let mode = mode(encode)?;
    let quality = parse_quality(quality)?;
    let externals = parse_externals(ext_rgba, ext_meta)?;
    pigment_render::render_png(cmds, quality, &externals, alpha, mode)
        .map_err(|e| JsError::new(&e.to_string()))
}

/// Encodes premultiplied RGBA8 pixels as PNG.
#[wasm_bindgen(js_name = encodePng)]
pub fn encode_png_js(
    rgba: &[u8],
    width: u32,
    height: u32,
    alpha: bool,
    encode: &str,
) -> Result<Vec<u8>, JsError> {
    let mode = mode(encode)?;
    encode_png(rgba, width, height, alpha, mode).map_err(|e| JsError::new(&e.to_string()))
}

#[cfg(feature = "profile")]
mod profile {
    use pigment_render::profile;
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = performance, js_name = now)]
        fn performance_now() -> f64;
    }

    /// Milliseconds per stage since the last call (in `profileStages()` order), then zeroed.
    /// The first call also starts the clock.
    #[wasm_bindgen(js_name = profileTake)]
    pub fn profile_take() -> Vec<f64> {
        profile::set_clock(performance_now);
        profile::take().to_vec()
    }

    /// The stage names, comma separated.
    #[wasm_bindgen(js_name = profileStages)]
    pub fn profile_stages() -> String {
        profile::NAMES.join(",")
    }
}
