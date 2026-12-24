//! The raw WebAssembly exports, called by Pigment's JS glue (`crates/pigment-wasm/js/glue.js`).
//! This is the only module of the crate with `unsafe`; everything else is safe Rust in `lib.rs`.
//!
//! Protocol, per call:
//! 1. The glue allocates each input with [`pg_alloc`] and writes its bytes there.
//! 2. It calls an entry point ([`pg_render`], [`pg_render_png`], [`pg_encode_png`], [`pg_nebula`],
//!    `pg_svg`), passing each input as `(ptr, len)`. The entry point returns 0 on success and 1 on error
//!    ([`pg_nebula`] also 2: see there).
//! 3. It copies the output out of `pg_out_ptr()..+pg_out_len()`: the result bytes, or the error
//!    message as UTF-8. Then it calls [`pg_out_free`] and [`pg_free`] for each input.
//!
//! The `unsafe` is confined to turning the glue's `(ptr, len)` pairs back into slices and
//! allocations. Its safety rests on the glue keeping to the protocol: every `(ptr, len)` passed to
//! an entry point or to `pg_free` is a live allocation from `pg_alloc(len)`, freed once.
//! WebAssembly is single-threaded here, so the output slot needs no locking.

use std::cell::Cell;

thread_local! {
    /// The last entry point's output (result bytes or error text), until `pg_out_free`.
    static OUT: Cell<Vec<u8>> = const { Cell::new(Vec::new()) };
}

/// Stores a result in the output slot; returns the status code for the glue.
fn finish(r: Result<Vec<u8>, String>) -> u32 {
    match r {
        Ok(v) => finish_with(v, 0),
        Err(e) => finish_with(e.into_bytes(), 1),
    }
}

/// Puts `bytes` in the output slot and returns `status`.
fn finish_with(bytes: Vec<u8>, status: u32) -> u32 {
    OUT.set(bytes);
    status
}

/// Borrows `len` bytes at `ptr`.
///
/// # Safety
/// `(ptr, len)` must come from `pg_alloc(len)`, be initialised by the caller and still be live.
unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    // SAFETY: the caller's contract. A `pg_alloc(0)` pointer is non-null and aligned (dangling).
    unsafe { std::slice::from_raw_parts(ptr, len) }
}

/// Allocates `len` bytes for an input (uninitialised; the glue writes them). Free with `pg_free`.
#[unsafe(no_mangle)]
pub extern "C" fn pg_alloc(len: usize) -> *mut u8 {
    let mut v = std::mem::ManuallyDrop::new(Vec::<u8>::with_capacity(len));
    v.as_mut_ptr()
}

/// Frees an allocation from `pg_alloc`.
///
/// # Safety
/// `(ptr, len)` must come from `pg_alloc(len)` and not be freed already.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_free(ptr: *mut u8, len: usize) {
    // SAFETY: the caller's contract; `pg_alloc` made a Vec<u8> of capacity `len` at `ptr`.
    drop(unsafe { Vec::from_raw_parts(ptr, 0, len) });
}

/// Where the last output starts.
#[unsafe(no_mangle)]
pub extern "C" fn pg_out_ptr() -> *const u8 {
    OUT.with(|c| {
        let v = c.take();
        let p = v.as_ptr();
        c.set(v);
        p
    })
}

/// The last output's length in bytes.
#[unsafe(no_mangle)]
pub extern "C" fn pg_out_len() -> usize {
    OUT.with(|c| {
        let v = c.take();
        let n = v.len();
        c.set(v);
        n
    })
}

/// Frees the last output (the glue has copied it).
#[unsafe(no_mangle)]
pub extern "C" fn pg_out_free() {
    drop(OUT.take());
}

/// [`crate::render_flat`] over glue-owned inputs.
///
/// # Safety
/// Each `(ptr, len)` pair as for [`bytes`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_render(
    cmds: *const u8,
    cmds_len: usize,
    quality: u32,
    ext: *const u8,
    ext_len: usize,
    meta: *const u8,
    meta_len: usize,
) -> u32 {
    // SAFETY: the caller's contract.
    let (cmds, ext, meta) = unsafe {
        (
            bytes(cmds, cmds_len),
            bytes(ext, ext_len),
            bytes(meta, meta_len),
        )
    };
    finish(crate::render_flat(cmds, quality, ext, meta))
}

/// [`crate::render_png_flat`] over glue-owned inputs. `alpha` is 0 or not.
///
/// # Safety
/// Each `(ptr, len)` pair as for [`bytes`].
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pg_render_png(
    cmds: *const u8,
    cmds_len: usize,
    quality: u32,
    ext: *const u8,
    ext_len: usize,
    meta: *const u8,
    meta_len: usize,
    encode: u32,
    alpha: u32,
) -> u32 {
    // SAFETY: the caller's contract.
    let (cmds, ext, meta) = unsafe {
        (
            bytes(cmds, cmds_len),
            bytes(ext, ext_len),
            bytes(meta, meta_len),
        )
    };
    finish(crate::render_png_flat(
        cmds,
        quality,
        ext,
        meta,
        encode,
        alpha != 0,
    ))
}

/// [`crate::encode_png_flat`] over a glue-owned input. `alpha` is 0 or not.
///
/// # Safety
/// `(rgba, rgba_len)` as for [`bytes`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_encode_png(
    rgba: *const u8,
    rgba_len: usize,
    width: u32,
    height: u32,
    alpha: u32,
    encode: u32,
) -> u32 {
    // SAFETY: the caller's contract.
    let rgba = unsafe { bytes(rgba, rgba_len) };
    finish(crate::encode_png_flat(
        rgba,
        width,
        height,
        alpha != 0,
        encode,
    ))
}

// ---------- Strips (Task 11 round 23) ----------

/// [`crate::render_rows_flat`] over glue-owned inputs: rows `y0..y1`.
///
/// # Safety
/// Each `(ptr, len)` pair as for [`bytes`].
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pg_render_rows(
    cmds: *const u8,
    cmds_len: usize,
    quality: u32,
    ext: *const u8,
    ext_len: usize,
    meta: *const u8,
    meta_len: usize,
    y0: u32,
    y1: u32,
) -> u32 {
    // SAFETY: the caller's contract.
    let (cmds, ext, meta) = unsafe {
        (
            bytes(cmds, cmds_len),
            bytes(ext, ext_len),
            bytes(meta, meta_len),
        )
    };
    finish(crate::render_rows_flat(cmds, quality, ext, meta, (y0, y1)))
}

/// [`crate::render_png_strip_flat`] over glue-owned inputs. `alpha` is 0 or not.
///
/// # Safety
/// Each `(ptr, len)` pair as for [`bytes`].
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pg_render_png_strip(
    cmds: *const u8,
    cmds_len: usize,
    quality: u32,
    ext: *const u8,
    ext_len: usize,
    meta: *const u8,
    meta_len: usize,
    encode: u32,
    alpha: u32,
    y0: u32,
    y1: u32,
) -> u32 {
    // SAFETY: the caller's contract.
    let (cmds, ext, meta) = unsafe {
        (
            bytes(cmds, cmds_len),
            bytes(ext, ext_len),
            bytes(meta, meta_len),
        )
    };
    finish(crate::render_png_strip_flat(
        cmds,
        quality,
        ext,
        meta,
        encode,
        alpha != 0,
        (y0, y1),
    ))
}

/// [`crate::stitch_png_flat`] over a glue-owned input (strips back to back).
///
/// # Safety
/// `(all, all_len)` as for [`bytes`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stitch_png(all: *const u8, all_len: usize) -> u32 {
    // SAFETY: the caller's contract.
    let all = unsafe { bytes(all, all_len) };
    finish(crate::stitch_png_flat(all))
}

/// [`crate::stitch_parts_flat`] over a glue-owned input (strip headers back to back).
///
/// # Safety
/// `(headers, headers_len)` as for [`bytes`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stitch_parts(headers: *const u8, headers_len: usize) -> u32 {
    // SAFETY: the caller's contract.
    let headers = unsafe { bytes(headers, headers_len) };
    finish(crate::stitch_parts_flat(headers))
}

/// [`crate::nebula_flat`] over glue-owned inputs (track X1; feature `nebula`). `frame` is width, height, crop x,
/// crop y, crop width, crop height. Mode 3 is [`crate::nebula_strip_flat`]: rows `y0..y1` as a
/// strip (round 24); the other modes ignore the rows. Returns 0 with the image (or strip), 2 with
/// the scene (mode 0, or a scene with text), 1 with an error message.
///
/// # Safety
/// Each `(ptr, len)` pair as for [`bytes`].
#[cfg(feature = "nebula")]
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pg_nebula(
    params: *const u8,
    params_len: usize,
    preset: *const u8,
    preset_len: usize,
    width: f64,
    height: f64,
    crop_x: f64,
    crop_y: f64,
    crop_w: f64,
    crop_h: f64,
    mode: u32,
    quality: u32,
    encode: u32,
    alpha: u32,
    y0: u32,
    y1: u32,
) -> u32 {
    // SAFETY: the caller's contract.
    let (params, preset) = unsafe { (bytes(params, params_len), bytes(preset, preset_len)) };
    let frame = [width, height, crop_x, crop_y, crop_w, crop_h];
    let r = if mode == 3 {
        crate::nebula_strip_flat(params, preset, frame, quality, encode, alpha != 0, (y0, y1))
    } else {
        crate::nebula_flat(params, preset, frame, mode, quality, encode, alpha != 0)
    };
    match r {
        Ok(crate::NebulaOut::Image(b)) => finish_with(b, 0),
        Ok(crate::NebulaOut::Scene(b)) => finish_with(b, 2),
        Err(e) => finish_with(e.into_bytes(), 1),
    }
}

/// [`crate::svg_flat`] over glue-owned inputs (stage 2; feature `svg`): the SVG text in, the
/// size, warnings and payload of mode `mode` out (0 commands, 1 PNG, 2 RGBA, 3 the PNG strip of
/// rows `y0..y1`, 4 the cost features; the other modes ignore the rows). `strict` (0 or not)
/// refuses unsupported features. Returns 0 or 1 (error message, starting with its code).
///
/// # Safety
/// `(svg, svg_len)` as for [`bytes`].
#[cfg(feature = "svg")]
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pg_svg(
    svg: *const u8,
    svg_len: usize,
    mode: u32,
    quality: u32,
    encode: u32,
    alpha: u32,
    strict: u32,
    y0: u32,
    y1: u32,
) -> u32 {
    // SAFETY: the caller's contract.
    let svg = unsafe { bytes(svg, svg_len) };
    finish(crate::svg_flat(
        svg,
        mode,
        quality,
        encode,
        alpha != 0,
        strict != 0,
        (y0, y1),
    ))
}

/// [`crate::font_add`] over a glue-owned input (feature `svg`): the font's bytes in, its family,
/// style and weight out (tab-separated UTF-8). Returns 0 or 1 (error message).
///
/// # Safety
/// `(font, font_len)` as for [`bytes`].
#[cfg(feature = "svg")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_font(font: *const u8, font_len: usize) -> u32 {
    // SAFETY: the caller's contract.
    let font = unsafe { bytes(font, font_len) };
    finish(crate::font_add(font))
}

/// [`crate::fonts_clear`] (feature `svg`): removes every font added.
#[cfg(feature = "svg")]
#[unsafe(no_mangle)]
pub extern "C" fn pg_fonts_clear() {
    crate::fonts_clear()
}

#[cfg(feature = "profile")]
mod profile {
    use pigment_render::profile;

    // Without the module name wasm-ld treats the function as an undefined symbol.
    #[link(wasm_import_module = "env")]
    unsafe extern "C" {
        /// `performance.now()`, imported from the glue as `env.performance_now`.
        safe fn performance_now() -> f64;
    }

    /// Milliseconds per stage since the last call (in `pg_profile_stages` order), then zeroed, as
    /// little-endian f64s in the output. The first call also starts the clock.
    #[unsafe(no_mangle)]
    pub extern "C" fn pg_profile_take() -> u32 {
        profile::set_clock(|| performance_now());
        super::finish(Ok(profile::take()
            .iter()
            .flat_map(|t| t.to_le_bytes())
            .collect()))
    }

    /// The stage names, comma separated, in the output.
    #[unsafe(no_mangle)]
    pub extern "C" fn pg_profile_stages() -> u32 {
        super::finish(Ok(profile::NAMES.join(",").into_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays the glue's part: copies `data` into a `pg_alloc` block.
    fn input(data: &[u8]) -> (*mut u8, usize) {
        let p = pg_alloc(data.len());
        // SAFETY: `p` has room for `data.len()` bytes.
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len()) };
        (p, data.len())
    }

    fn take_out() -> Vec<u8> {
        // SAFETY: the output slot is live until pg_out_free.
        let v = unsafe { bytes(pg_out_ptr(), pg_out_len()) }.to_vec();
        pg_out_free();
        v
    }

    fn smoke() -> Vec<u8> {
        std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/smoke.bin"
        ))
        .unwrap()
    }

    #[test]
    fn render_round_trips_through_linear_memory() {
        let cmds = smoke();
        let (c, cl) = input(&cmds);
        let (e, el) = input(&[]);
        let (m, ml) = input(&[]);
        // SAFETY: every pair comes from pg_alloc and is freed once below.
        let status = unsafe { pg_render(c, cl, 1, e, el, m, ml) };
        assert_eq!(status, 0);
        let out = take_out();
        assert_eq!(out, crate::render_flat(&cmds, 1, &[], &[]).unwrap());
        assert_eq!(out.len(), 64 * 48 * 4);
        assert_eq!(pg_out_len(), 0, "pg_out_free empties the slot");
        for (p, n) in [(c, cl), (e, el), (m, ml)] {
            // SAFETY: as above.
            unsafe { pg_free(p, n) };
        }
    }

    #[test]
    fn errors_come_back_as_status_1_and_the_message() {
        let px = vec![0u8; 64 * 48 * 4];
        let (p, n) = input(&px);
        // SAFETY: as above.
        let status = unsafe { pg_encode_png(p, n, 10, 10, 1, 0) };
        assert_eq!(status, 1);
        let msg = String::from_utf8(take_out()).unwrap();
        assert!(msg.contains("width * height"), "{msg}");
        // SAFETY: as above.
        let status = unsafe { pg_encode_png(p, n, 64, 48, 1, 1) };
        assert_eq!(status, 0);
        assert_eq!(&take_out()[1..4], b"PNG");
        // SAFETY: as above.
        unsafe { pg_free(p, n) };
    }

    /// Mode 3 is the strip of rows y0..y1, status 0; bad rows are status 1; a scene with text is
    /// status 2; the other modes ignore the rows.
    #[test]
    fn nebula_mode_3_is_a_strip() {
        let (p, pl) = input(b"");
        let (v, vl) = input(b"violet");
        let (o, ol) = input(b"oled-quote");
        let frame = [40.0, 30.0, 0.0, 0.0, 40.0, 30.0];
        let neb = |s: *const u8, sl, mode, y0, y1| {
            let [w, h, x, y, cw, ch] = frame;
            // SAFETY: the pairs come from pg_alloc and are freed once below.
            let status =
                unsafe { pg_nebula(p, pl, s, sl, w, h, x, y, cw, ch, mode, 2, 1, 0, y0, y1) };
            (status, take_out())
        };
        let (status, strip) = neb(v, vl, 3, 10, 20);
        assert_eq!(status, 0);
        let want = match crate::nebula_strip_flat(b"", b"violet", frame, 2, 1, false, (10, 20)) {
            Ok(crate::NebulaOut::Image(b)) => b,
            _ => panic!("a strip"),
        };
        assert_eq!(strip, want);
        assert_eq!(&strip[..4], b"PGS1");
        let (status, msg) = neb(v, vl, 3, 20, 10);
        assert_eq!(status, 1);
        assert!(String::from_utf8(msg).unwrap().contains("rows"));
        assert_eq!(neb(o, ol, 3, 0, 30).0, 2);
        let (status, png) = neb(v, vl, 1, 0, 0);
        assert_eq!(status, 0);
        assert_eq!(&png[1..4], b"PNG");
        assert_eq!(neb(v, vl, 4, 0, 1).0, 1);
        for (q, n) in [(p, pl), (v, vl), (o, ol)] {
            // SAFETY: as above.
            unsafe { pg_free(q, n) };
        }
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_goes_through_linear_memory() {
        let doc = br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="6"><rect width="8" height="6" fill="red"/></svg>"#;
        let (p, n) = input(doc);
        // SAFETY: as above.
        let status = unsafe { pg_svg(p, n, 1, 2, 1, 0, 1, 0, 0) };
        assert_eq!(status, 0);
        let out = take_out();
        assert_eq!(
            out,
            crate::svg_flat(doc, 1, 2, 1, false, true, (0, 0)).unwrap()
        );
        assert_eq!(&out[17..20], b"PNG");
        // SAFETY: as above.
        assert_eq!(unsafe { pg_svg(p, n, 9, 2, 1, 0, 0, 0, 0) }, 1);
        assert!(
            String::from_utf8(take_out())
                .unwrap()
                .starts_with("svg invalid: ")
        );
        // SAFETY: as above.
        unsafe { pg_free(p, n) };
    }

    #[test]
    fn render_png_takes_codes() {
        let cmds = smoke();
        let (c, cl) = input(&cmds);
        let (e, el) = input(&[]);
        // SAFETY: as above.
        let status = unsafe { pg_render_png(c, cl, 0, e, el, e, el, 1, 0) };
        assert_eq!(status, 0);
        assert_eq!(&take_out()[1..4], b"PNG");
        // SAFETY: as above.
        let status = unsafe { pg_render_png(c, cl, 0, e, el, e, el, 7, 0) };
        assert_eq!(status, 1);
        assert_eq!(take_out(), b"bad encode code");
        for (p, n) in [(c, cl), (e, el)] {
            // SAFETY: as above.
            unsafe { pg_free(p, n) };
        }
    }
}
