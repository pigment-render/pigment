//! Group layers: the buffer pool, the effect step (colour matrix and blur) and the luminance mask.
//!
//! A group that needs a layer goes through these steps (see `render::group`):
//!
//! 1. children drawn into a layer taken from the [`Pool`];
//! 2. [`effects`]: colour matrix, then blur, in the group's colour space;
//! 3. [`mask`]: the mask body drawn into a second layer of the same size and place, turned into
//!    luminance x alpha and multiplied in;
//! 4. composite onto the parent with the group's opacity.
//!
//! The effect step reproduces resvg's filter pipeline on RGBA8: the layer is converted to
//! linearRGB through resvg's 8-bit tables (when the colour space is linear), the matrix runs on
//! unpremultiplied 8-bit channels, the blur runs per channel with resvg's 8-bit arithmetic
//! ([`crate::blur::box_blur_8bit`], or [`crate::blur::iir_8bit`] truncated), and the result is converted back to sRGB.

use std::sync::OnceLock;

use tiny_skia as ts;

use crate::blur;
use crate::cmd::{ColorMatrix, ColorSpace, GroupOpts};
use crate::render::Error;

/// Most bytes of layer buffers alive at once. Past it a render fails with [`Error::Size`] instead
/// of exhausting memory (deeply nested groups each hold a layer while their children draw).
pub(crate) const MAX_LIVE_BYTES: usize = 1 << 30;

/// Reusable byte buffers for layers and masks. A buffer goes back with [`Pool::give`] when its
/// layer is composited and is handed out again, zeroed, for the next layer that fits.
#[derive(Default)]
pub(crate) struct Pool {
    free: Vec<Vec<u8>>,
    /// Bytes handed out and not yet given back.
    live: usize,
    /// Scratch for the blur: one channel plane, the box passes' temporary and column
    /// accumulator, and the IIR's f64 plane.
    plane: Vec<f32>,
    tmp: Vec<f32>,
    acc: Vec<f32>,
    plane64: Vec<f64>,
}

impl Pool {
    /// `len` zeroed bytes.
    pub(crate) fn bytes(&mut self, len: usize) -> Result<Vec<u8>, Error> {
        if self.live.saturating_add(len) > MAX_LIVE_BYTES {
            return Err(Error::Size);
        }
        // The smallest free buffer that holds `len` without growing, else the largest (it grows).
        let pick = self
            .free
            .iter()
            .enumerate()
            .filter(|(_, v)| v.capacity() >= len)
            .min_by_key(|(_, v)| v.capacity())
            .or_else(|| {
                self.free
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, v)| v.capacity())
            })
            .map(|(i, _)| i);
        let mut v = match pick {
            Some(i) => self.free.swap_remove(i),
            None => Vec::new(),
        };
        v.clear();
        v.try_reserve_exact(len).map_err(|_| Error::Size)?;
        v.resize(len, 0);
        self.live += len;
        Ok(v)
    }

    /// A transparent `w` x `h` pixmap.
    pub(crate) fn pixmap(&mut self, w: u32, h: u32) -> Result<ts::Pixmap, Error> {
        let size = ts::IntSize::from_wh(w, h).ok_or(Error::Size)?;
        let len = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(Error::Size)?;
        let data = self.bytes(len)?;
        ts::Pixmap::from_vec(data, size).ok_or(Error::Size)
    }

    /// Whether `n` more bytes fit in the live-byte budget.
    pub(crate) fn fits(&self, n: usize) -> bool {
        self.live.saturating_add(n) <= MAX_LIVE_BYTES
    }

    /// Return a buffer from [`Pool::bytes`] or [`Pool::pixmap`] (via `take`).
    pub(crate) fn give(&mut self, v: Vec<u8>) {
        self.live = self.live.saturating_sub(v.len());
        self.free.push(v);
    }
}

/// Whether the group has an effect step. A blur of zero or less is none (SVG: a non-positive
/// `stdDeviation` disables the blur).
pub(crate) fn has_effects(opts: &GroupOpts) -> bool {
    opts.blur > 0.0 || opts.color_matrix.is_some()
}

/// How far (in device pixels) the effect step can move content: the blur's reach. A no-region
/// effect layer pads its content box by this much, and a layer cut to fit the memory budget keeps
/// this much (plus a margin) past the canvas.
pub(crate) fn effect_margin(opts: &GroupOpts) -> u32 {
    if opts.blur <= 0.0 {
        return 0;
    }
    let boxes: usize = blur::box_radii(opts.blur).iter().sum();
    let three_sigma = (3.0 * opts.blur).ceil().min(1e6) as usize;
    (boxes.max(three_sigma) + 2).min(1 << 20) as u32
}

/// The effect step: colour matrix, then blur, in `opts.color_space`, on a premultiplied layer.
pub(crate) fn effects(
    layer: &mut ts::Pixmap,
    opts: &GroupOpts,
    pool: &mut Pool,
) -> Result<(), Error> {
    if !has_effects(opts) {
        return Ok(());
    }
    let (w, h) = (layer.width() as usize, layer.height() as usize);
    let data = layer.data_mut();
    let linear = opts.color_space == ColorSpace::Linear;
    if linear {
        convert(data, &tables().to_linear);
    }
    if let Some(m) = &opts.color_matrix {
        color_matrix(data, m);
    }
    if opts.blur > 0.0 {
        blur_rgba(data, w, h, opts.blur, pool)?;
    }
    if linear {
        convert(data, &tables().to_srgb);
    }
    Ok(())
}

/// Multiply `layer` by the luminance x alpha of `mask` (same size), as SVG's default
/// `mask-type="luminance"` does: tiny-skia's (and resvg's) formula, Rec. 709 coefficients on the
/// unpremultiplied sRGB values, `ceil(255 * (0.2126 r + 0.7152 g + 0.0722 b) * a)`.
pub(crate) fn mask(
    layer: &mut ts::Pixmap,
    mask: &ts::Pixmap,
    pool: &mut Pool,
) -> Result<(), Error> {
    let mut lum = pool.bytes(mask.data().len() / 4)?;
    for (p, m) in mask.pixels().iter().zip(lum.iter_mut()) {
        let a = f32::from(p.alpha()) / 255.0;
        let (mut r, mut g, mut b) = (
            f32::from(p.red()) / 255.0,
            f32::from(p.green()) / 255.0,
            f32::from(p.blue()) / 255.0,
        );
        if p.alpha() != 0 {
            r /= a;
            g /= a;
            b /= a;
        }
        let luma = r * 0.2126 + g * 0.7152 + b * 0.0722;
        *m = ((luma * a) * 255.0).clamp(0.0, 255.0).ceil() as u8;
    }
    let size = ts::IntSize::from_wh(mask.width(), mask.height()).ok_or(Error::Size)?;
    let m = ts::Mask::from_vec(lum, size).ok_or(Error::Size)?;
    layer.apply_mask(&m);
    pool.give(m.take());
    Ok(())
}

pub(crate) struct Tables {
    pub(crate) to_linear: [u8; 256],
    pub(crate) to_srgb: [u8; 256],
}

/// resvg's 8-bit sRGB <-> linearRGB tables (`round(255 * f(i / 255))`, checked equal to them).
pub(crate) fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = Tables {
            to_linear: [0; 256],
            to_srgb: [0; 256],
        };
        for i in 0..256 {
            let c = i as f64 / 255.0;
            let lin = if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            };
            let srgb = if c <= 0.003_130_8 {
                c * 12.92
            } else {
                1.055 * c.powf(1.0 / 2.4) - 0.055
            };
            t.to_linear[i] = (lin * 255.0 + 0.5).floor() as u8;
            t.to_srgb[i] = (srgb * 255.0 + 0.5).floor() as u8;
        }
        t
    })
}

/// resvg's `demultiply_alpha`: `c / a` rounded, on 8-bit channels.
pub(crate) fn demultiply(p: &mut [u8]) {
    let a = f32::from(p[3]) / 255.0;
    for c in &mut p[..3] {
        *c = (f32::from(*c) / a + 0.5) as u8;
    }
}

/// resvg's `multiply_alpha`.
pub(crate) fn multiply(p: &mut [u8]) {
    let a = f32::from(p[3]) / 255.0;
    for c in &mut p[..3] {
        *c = (f32::from(*c) * a + 0.5) as u8;
    }
}

/// Unpremultiply, map the colour channels through `table`, premultiply (resvg's colour space
/// conversion of a premultiplied image).
pub(crate) fn convert(data: &mut [u8], table: &[u8; 256]) {
    for p in data.as_chunks_mut::<4>().0.iter_mut() {
        demultiply(p);
        for c in &mut p[..3] {
            *c = table[*c as usize];
        }
        multiply(p);
    }
}

/// `feColorMatrix type="matrix"` on unpremultiplied 8-bit channels, as resvg does.
pub(crate) fn color_matrix(data: &mut [u8], m: &ColorMatrix) {
    // resvg's `from_normalized` truncates.
    let to = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u8;
    for p in data.as_chunks_mut::<4>().0.iter_mut() {
        demultiply(p);
        let [r, g, b, a] = [p[0], p[1], p[2], p[3]].map(|c| f32::from(c) / 255.0);
        let row = |i: usize| r * m[i] + g * m[i + 1] + b * m[i + 2] + a * m[i + 3] + m[i + 4];
        let out = [to(row(0)), to(row(5)), to(row(10)), to(row(15))];
        p.copy_from_slice(&out);
        multiply(p);
    }
}

/// Gaussian blur of each channel of a premultiplied RGBA8 image, transparent outside it, with
/// resvg's 8-bit arithmetic: the box blur rounds every pass (ties to even); the IIR (sigma < 2)
/// runs in f64 on `value / 255` and truncates. Its scratch counts toward the live-byte budget
/// while in use.
pub(crate) fn blur_rgba(
    data: &mut [u8],
    w: usize,
    h: usize,
    sigma: f32,
    pool: &mut Pool,
) -> Result<(), Error> {
    let _p = crate::profile::span(crate::profile::Stage::Blur);
    let n = w * h;
    let need = blur_scratch_bytes(w, h, sigma);
    if pool.live.saturating_add(need) > MAX_LIVE_BYTES {
        return Err(Error::Size);
    }
    pool.live += need;
    let result = if sigma >= blur::BOX_THRESHOLD {
        blur_box(data, w, h, sigma, pool, n)
    } else {
        blur_iir(data, w, h, sigma, pool, n)
    };
    pool.live -= need;
    result?;
    // Rounding each channel on its own can leave a colour one step above alpha.
    for p in data.as_chunks_mut::<4>().0.iter_mut() {
        let a = p[3];
        for c in &mut p[..3] {
            *c = (*c).min(a);
        }
    }
    Ok(())
}

/// Scratch bytes [`blur_rgba`] needs for a `w` x `h` layer.
pub(crate) fn blur_scratch_bytes(w: usize, h: usize, sigma: f32) -> usize {
    let n = w.saturating_mul(h);
    if sigma >= blur::BOX_THRESHOLD {
        n.saturating_mul(8).saturating_add(w.saturating_mul(4))
    } else {
        n.saturating_mul(8)
    }
}

/// `v` cleared and filled with `n` zeros, or `Error::Size` when it cannot grow.
fn zeroed<T: Copy + Default>(v: &mut Vec<T>, n: usize) -> Result<(), Error> {
    v.clear();
    v.try_reserve_exact(n).map_err(|_| Error::Size)?;
    v.resize(n, T::default());
    Ok(())
}

fn blur_box(
    data: &mut [u8],
    w: usize,
    h: usize,
    sigma: f32,
    pool: &mut Pool,
    n: usize,
) -> Result<(), Error> {
    zeroed(&mut pool.plane, n)?;
    zeroed(&mut pool.tmp, n)?;
    zeroed(&mut pool.acc, w)?;
    for ch in 0..4 {
        for (v, p) in pool.plane.iter_mut().zip(data.as_chunks::<4>().0.iter()) {
            *v = f32::from(p[ch]);
        }
        blur::box_blur_8bit(&mut pool.plane, w, h, sigma, &mut pool.tmp, &mut pool.acc);
        for (v, p) in pool
            .plane
            .iter()
            .zip(data.as_chunks_mut::<4>().0.iter_mut())
        {
            p[ch] = v.clamp(0.0, 255.0) as u8;
        }
    }
    Ok(())
}

fn blur_iir(
    data: &mut [u8],
    w: usize,
    h: usize,
    sigma: f32,
    pool: &mut Pool,
    n: usize,
) -> Result<(), Error> {
    zeroed(&mut pool.plane64, n)?;
    for ch in 0..4 {
        for (v, p) in pool.plane64.iter_mut().zip(data.as_chunks::<4>().0.iter()) {
            *v = f64::from(p[ch]) / 255.0;
        }
        blur::iir_8bit(&mut pool.plane64, w, h, sigma);
        for (v, p) in pool
            .plane64
            .iter()
            .zip(data.as_chunks_mut::<4>().0.iter_mut())
        {
            // resvg: `(v * 255.0) as u8`, a saturating truncation.
            p[ch] = (v * 255.0) as u8;
        }
    }
    Ok(())
}
