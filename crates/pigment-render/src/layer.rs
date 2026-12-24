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

use crate::geom;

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
    /// accumulator, and the IIR's f64 plane and the plane turned on its side.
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
    pub(crate) fn pixmap(&mut self, w: u32, h: u32) -> Result<geom::Pixmap, Error> {
        if w == 0 || h == 0 {
            return Err(Error::Size);
        }
        let len = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(Error::Size)?;
        let data = self.bytes(len)?;
        geom::Pixmap::from_vec(data, w, h).ok_or(Error::Size)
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
    let boxes = blur::box_reach(opts.blur);
    let three_sigma = (3.0 * opts.blur).ceil().min(1e6) as usize;
    boxes.max(three_sigma).wrapping_add(2).min(1 << 20) as u32
}

/// The effect step: colour matrix, then blur, in `opts.color_space`, on a premultiplied layer.
pub(crate) fn effects(
    layer: &mut geom::Pixmap,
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
/// unpremultiplied sRGB values, `ceil(255 * (0.2126 r + 0.7152 g + 0.0722 b) * a)`, multiplied
/// in as tiny-skia's `apply_mask` does ([`scale_by`]). A mask of another size changes nothing,
/// as with `apply_mask`.
pub(crate) fn mask(
    layer: &mut geom::Pixmap,
    mask: &geom::Pixmap,
    pool: &mut Pool,
) -> Result<(), Error> {
    // The luminance used to be a buffer from the pool: still counted, so a render runs out of
    // budget where it did.
    if !pool.fits(mask.data().len() / 4) {
        return Err(Error::Size);
    }
    if layer.width() != mask.width() || layer.height() != mask.height() {
        return Ok(());
    }
    for (d, p) in layer
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(mask.data().as_chunks::<4>().0)
    {
        let [r, g, b, alpha] = *p;
        // A transparent pixel stays so, and a transparent mask pixel has no luminance.
        if *d == [0; 4] {
            continue;
        }
        if alpha == 0 {
            *d = [0; 4];
            continue;
        }
        let a = f32::from(alpha) / 255.0;
        let (r, g, b) = (
            f32::from(r) / 255.0 / a,
            f32::from(g) / 255.0 / a,
            f32::from(b) / 255.0 / a,
        );
        let luma = r * 0.2126 + g * 0.7152 + b * 0.0722;
        scale_by(d, ((luma * a) * 255.0).clamp(0.0, 255.0).ceil() as u8);
    }
    Ok(())
}

/// `p` times the coverage `m` as tiny-skia's 8-bit `apply_mask` multiplies (`DestinationIn`,
/// lowp): `(c m + 255) >> 8` per channel (its `div255`, which is not a rounding). Leaves `p` as
/// it is at 255 and clears it at 0.
#[inline]
fn scale_by(p: &mut [u8; 4], m: u8) {
    let m = u16::from(m);
    for c in p {
        *c = ((u16::from(*c) * m + 255) >> 8) as u8;
    }
}

/// The furthest from the target's origin [`draw_over`] places a pixmap. Within it tiny-skia's
/// f32 sampling (pixel centre minus offset, truncated) is exact, so its pixel is the one at the
/// whole-pixel offset.
pub(crate) const OVER_LIMIT: i64 = 1 << 22;

/// Draw `src` source-over onto `dst` with its top-left pixel at (`x`, `y`), times `opacity`,
/// with the bytes tiny-skia gives both ways Pigment drew it: `draw_pixmap`, and a `Pattern` of
/// the pixmap filling its rect with `fill_path` (the layer composite). At a whole-pixel
/// translate tiny-skia samples the nearest pixel and blends in its high precision pipeline,
/// which is `effects::blend_grain` (fixed point at opacity 1); the opacity is clamped to 0..1,
/// and a NaN or an infinity is 0, as tiny-skia's `NormalizedF32::new_clamped` takes it.
/// Returns false, drawing nothing, for an offset past [`OVER_LIMIT`]: [`composite`] and
/// [`draw_pixmap`] then take [`far_over`].
#[must_use = "false means nothing was drawn: use `composite` or `draw_pixmap`"]
pub(crate) fn draw_over(
    dst: &mut geom::PixmapMut,
    src: geom::PixmapRef,
    x: i64,
    y: i64,
    opacity: f32,
) -> bool {
    if x.abs() > OVER_LIMIT || y.abs() > OVER_LIMIT {
        return false;
    }
    let opacity = if opacity.is_finite() {
        opacity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    // Source-over of nothing: every byte back as it was (`tests`).
    if opacity == 0.0 {
        return true;
    }
    let (dw, dh) = (i64::from(dst.width()), i64::from(dst.height()));
    let (sw, sh) = (i64::from(src.width()), i64::from(src.height()));
    let (x0, x1) = (x.max(0), (x + sw).min(dw));
    let (y0, y1) = (y.max(0), (y + sh).min(dh));
    if x0 >= x1 || y0 >= y1 {
        return true;
    }
    let (dstride, sstride) = (dw as usize * 4, sw as usize * 4);
    let (dx0, dx1) = (x0 as usize * 4, x1 as usize * 4);
    let (sx0, sx1) = ((x0 - x) as usize * 4, (x1 - x) as usize * 4);
    let (from, to) = (src.data(), dst.data_mut());
    for row in y0..y1 {
        let d = row as usize * dstride;
        let s = (row - y) as usize * sstride;
        crate::effects::blend_grain(&mut to[d + dx0..d + dx1], &from[s + sx0..s + sx1], opacity);
    }
    true
}

/// Draw the layer `src` onto `dst` with its top-left pixel at (`x`, `y`), times `opacity`: the
/// bytes of tiny-skia's group composite (a `Pattern` of the layer, Bilinear, filling its rect
/// with the anti-aliased `fill_path`), at any offset.
pub(crate) fn composite(
    dst: &mut geom::PixmapMut,
    src: geom::PixmapRef,
    x: i64,
    y: i64,
    opacity: f32,
) {
    if !draw_over(dst, src, x, y, opacity) {
        far_over(dst, src, x, y, opacity, true);
    }
}

/// Draw the image `src` onto `dst` with its top-left pixel at (`x`, `y`): the bytes of
/// tiny-skia's `draw_pixmap` (source-over, the identity transform), at any offset.
pub(crate) fn draw_pixmap(dst: &mut geom::PixmapMut, src: geom::PixmapRef, x: i32, y: i32) {
    if !draw_over(dst, src, x.into(), y.into(), 1.0) {
        far_over(dst, src, x.into(), y.into(), 1.0, false);
    }
}

/// [`draw_over`] past [`OVER_LIMIT`], where tiny-skia's f32 steps can round: they are taken as it
/// takes them. The pixmap's rect (`Rect::from_xywh` of the offset and size as f32: whole
/// numbers, so each pixel is covered fully or not at all) and the pattern's translate are moved
/// onto each 8191-pixel tile of `dst` and back (`DrawTiler`, post-concatenated, so both drift as
/// tiny-skia's do; one tile when `dst` is not tiled). On a tile, the pattern's transform is
/// inverted (a translate: Nearest, whatever the quality asked), and each pixel samples `src` at
/// `trunc(clamp(x + 0.5 + tx, 0, width - 1 ulp))` (`seed_shader`, `transform`, `gather`), then
/// blends as [`draw_over`] does. With `aa` (the composite's anti-aliased `fill_path`) the rect
/// is subject to the far-path guard (`draw::in_range`): where tiny-skia's 32-bit rows would
/// wrap, nothing is drawn (docs/command-buffer.md, "Far paths"); `draw_pixmap`'s fill is not
/// supersampled, and an image is never far enough out for its rows to wrap.
fn far_over(
    dst: &mut geom::PixmapMut,
    src: geom::PixmapRef,
    x: i64,
    y: i64,
    opacity: f32,
    aa: bool,
) {
    let opacity = if opacity.is_finite() {
        opacity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if opacity == 0.0 {
        return;
    }
    let (dw, dh) = (dst.width(), dst.height());
    let (sw, sh) = (src.width(), src.height());
    let (xf, yf) = (x as f32, y as f32);
    let Some(rect) = geom::Rect::from_xywh(xf, yf, sw as f32, sh as f32) else {
        return;
    };
    if aa && !crate::draw::in_range(rect, dw, dh) {
        return;
    }
    let mut path = geom::PathBuilder::from_rect(rect);
    let mut shader = geom::Transform::from_translate(xf, yf);
    const TILE: u32 = 8191;
    let tiled = dw > TILE || dh > TILE;
    let step = if tiled { TILE } else { dw.max(dh) };
    // `gather`'s clamp: exclusive to inclusive, one ulp under the size.
    let below = |v: u32| f32::from_bits((v as f32).to_bits() - 1);
    let (xmax, ymax) = (below(sw), below(sh));
    let (from, to) = (src.data(), dst.data_mut());
    let mut row = Vec::new();
    let mut cols = Vec::new();
    for ty in (0..dh).step_by(step as usize) {
        for tx in (0..dw).step_by(step as usize) {
            let (tw, th) = ((dw - tx).min(step), (dh - ty).min(step));
            if tiled {
                let m = geom::Transform::from_translate(-(tx as f32), -(ty as f32));
                let Some(p) = path.transform(m) else {
                    return;
                };
                path = p;
                shader = shader.post_concat(m);
            }
            let b = path.bounds();
            let span = |lo: f32, hi: f32, n: u32| {
                let (lo, hi) = (lo.max(0.0), hi.min(n as f32));
                (lo < hi).then_some((lo as u32, hi as u32))
            };
            if let (Some((c0, c1)), Some((r0, r1)), Some(inv)) = (
                span(b.left(), b.right(), tw),
                span(b.top(), b.bottom(), th),
                shader.invert(),
            ) {
                let sample =
                    |v: u32, t: f32, max: f32| ((v as f32 + 0.5) + t).max(0.0).min(max) as usize;
                cols.clear();
                cols.extend((c0..c1).map(|c| sample(c, inv.tx, xmax)));
                for r in r0..r1 {
                    let srow = sample(r, inv.ty, ymax) * sw as usize * 4;
                    row.clear();
                    for &c in &cols {
                        row.extend_from_slice(&from[srow + c * 4..srow + c * 4 + 4]);
                    }
                    let d = ((ty + r) as usize * dw as usize + (tx + c0) as usize) * 4;
                    crate::effects::blend_grain(&mut to[d..d + row.len()], &row, opacity);
                }
            }
            if tiled {
                let m = geom::Transform::from_translate(tx as f32, ty as f32);
                let Some(p) = path.transform(m) else {
                    return;
                };
                path = p;
                shader = shader.post_concat(m);
            }
        }
    }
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
    for p in data.as_chunks_mut::<4>().0 {
        color_matrix_pixel(p, m);
    }
}

/// A function of a premultiplied pixel that reads only its colour channel `c` and its alpha,
/// remembered for each pair as it is first met. A colour matrix that reads at most one colour
/// channel is one ([`Memo::for_matrix`]): the channels it does not read are demultiplied to
/// finite levels and multiplied by a zero, which gives the same signed zero for every level
/// (all are 0 or more) and so leaves every sum as it was.
pub(crate) struct Memo {
    c: usize,
    /// Per (alpha, channel `c`): the result's bytes, with bit 32 set once it is known.
    t: Vec<u64>,
}

impl Memo {
    /// For `m` over `n` pixels: `None` when it reads two colour channels or more, or the image is
    /// too small for the table to pay.
    pub(crate) fn for_matrix(m: &ColorMatrix, n: usize) -> Option<Memo> {
        let mut read = (0..3).filter(|&c| (0..4).any(|r| m[r * 5 + c] != 0.0));
        let c = read.next().unwrap_or(0);
        (read.next().is_none() && n >= MEMO_MIN_PIXELS).then(|| Memo {
            c,
            t: vec![0; 256 * 256],
        })
    }

    /// `f` at `p`, which is given `p` with its other colour channels 0.
    #[inline(always)]
    pub(crate) fn get(&mut self, p: [u8; 4], f: impl FnOnce([u8; 4]) -> [u8; 4]) -> [u8; 4] {
        let k = usize::from(p[3]) << 8 | usize::from(p[self.c]);
        let e = self.t[k];
        if e != 0 {
            return (e as u32).to_le_bytes();
        }
        let mut q = [0u8; 4];
        q[self.c] = p[self.c];
        q[3] = p[3];
        let out = f(q);
        self.t[k] = u64::from(u32::from_le_bytes(out)) | 1 << 32;
        out
    }
}

/// Below this many pixels [`Memo::for_matrix`] declines (its table is 512 KB).
const MEMO_MIN_PIXELS: usize = 4096;

/// [`color_matrix`] on one premultiplied pixel.
pub(crate) fn color_matrix_pixel(p: &mut [u8; 4], m: &ColorMatrix) {
    // resvg's `from_normalized` truncates.
    let to = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u8;
    demultiply(p);
    let [r, g, b, a] = p.map(|c| f32::from(c) / 255.0);
    let row = |i: usize| r * m[i] + g * m[i + 1] + b * m[i + 2] + a * m[i + 3] + m[i + 4];
    *p = [to(row(0)), to(row(5)), to(row(10)), to(row(15))];
    multiply(p);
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
        n.saturating_mul(16)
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
    // The channel plane, then the plane turned on its side.
    zeroed(&mut pool.plane64, n.saturating_mul(2))?;
    let (plane, turned) = pool.plane64.split_at_mut(n);
    for ch in 0..4 {
        for (v, p) in plane.iter_mut().zip(data.as_chunks::<4>().0.iter()) {
            *v = f64::from(p[ch]) / 255.0;
        }
        blur::iir_8bit(plane, w, h, sigma, turned);
        for (v, p) in plane.iter().zip(data.as_chunks_mut::<4>().0.iter_mut()) {
            // resvg: `(v * 255.0) as u8`, a saturating truncation.
            p[ch] = (v * 255.0) as u8;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::oracle::{Own, OwnMut};
    use tiny_skia as ts;

    /// A [`Memo`] of [`color_matrix_pixel`] gives the per-pixel bytes, for every
    /// (channel, alpha) pair and arbitrary other channels, over matrices reading no colour channel
    /// or one, with signed zeros, large and fractional coefficients.
    #[test]
    fn color_matrix_memo_is_per_pixel() {
        let n = 4 * 256 * 256;
        let mut seed = 0x9e37_79b9u32;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        let mut img = vec![0u8; n * 4];
        for (k, p) in img.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let r = rnd().to_le_bytes();
            *p = if k < 256 * 256 {
                // Every (c, a) for each channel, others random.
                [
                    (k & 255) as u8,
                    (k & 255) as u8,
                    (k & 255) as u8,
                    (k >> 8) as u8,
                ]
            } else {
                r
            };
            if k % 3 == 0 {
                // Premultiplied pixels, too.
                let a = p[3];
                for c in &mut p[..3] {
                    *c = (*c).min(a);
                }
            }
        }
        let mut ms: Vec<ColorMatrix> = Vec::new();
        for c in 0..4 {
            let mut m = [0f32; 20];
            for r in 0..4 {
                m[r * 5 + c] = [2.4, -1.3, 0.37, 7.0][r];
                m[r * 5 + 4] = [-0.7, 0.2, 0.0, 0.08][r];
            }
            // Signed zeros on the channels not read.
            for z in 0..3 {
                if z != c {
                    m[z * 5 + z] = -0.0;
                }
            }
            ms.push(m);
        }
        ms.push([
            2.4, 0.0, 0.0, 0.0, -0.7, 2.4, 0.0, 0.0, 0.0, -0.7, 2.4, 0.0, 0.0, 0.0, -0.7, 0.0, 0.0,
            0.0, 0.0, 0.08,
        ]);
        for m in &ms {
            let mut want = img.clone();
            color_matrix(&mut want, m);
            let mut got = img.clone();
            let mut memo = Memo::for_matrix(m, n).expect("one colour channel read");
            for p in got.as_chunks_mut::<4>().0 {
                *p = memo.get(*p, |mut q| {
                    color_matrix_pixel(&mut q, m);
                    q
                });
            }
            assert!(got == want, "matrix {m:?}");
        }
    }

    /// tiny-skia's layer composite as `render::composite` drew it before round 15: a pattern of
    /// `src` (Bilinear, Pad, `opacity`) at the whole-pixel offset, filling its rect.
    fn ts_composite(dst: &mut ts::Pixmap, src: &ts::Pixmap, x: i64, y: i64, opacity: f32) {
        let (dx, dy) = (x as f32, y as f32);
        let Some(rect) = ts::Rect::from_xywh(dx, dy, src.width() as f32, src.height() as f32)
        else {
            return;
        };
        let paint = ts::Paint {
            shader: ts::Pattern::new(
                src.as_ref(),
                ts::SpreadMode::Pad,
                ts::FilterQuality::Bilinear,
                opacity,
                ts::Transform::from_translate(dx, dy),
            ),
            anti_alias: true,
            ..ts::Paint::default()
        };
        dst.fill_path(
            &ts::PathBuilder::from_rect(rect),
            &paint,
            ts::FillRule::Winding,
            ts::Transform::identity(),
            None,
        );
    }

    /// tiny-skia's `draw_pixmap`, as the external images and Exact's noise merge drew.
    fn ts_draw_pixmap(dst: &mut ts::Pixmap, src: &ts::Pixmap, x: i64, y: i64, opacity: f32) {
        dst.draw_pixmap(
            x as i32,
            y as i32,
            src.as_ref(),
            &ts::PixmapPaint {
                opacity,
                ..ts::PixmapPaint::default()
            },
            ts::Transform::identity(),
            None,
        );
    }

    /// The luminance mask as drawn before round 15: the luminance into a `ts::Mask`, then
    /// tiny-skia's `apply_mask`.
    fn ts_mask(layer: &mut ts::Pixmap, mask: &ts::Pixmap) {
        let lum: Vec<u8> = mask
            .pixels()
            .iter()
            .map(|p| {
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
                ((luma * a) * 255.0).clamp(0.0, 255.0).ceil() as u8
            })
            .collect();
        let size = ts::IntSize::from_wh(mask.width(), mask.height()).unwrap();
        layer.apply_mask(&ts::Mask::from_vec(lum, size).unwrap());
    }

    struct Xs(u32);

    impl Xs {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0
        }

        fn below(&mut self, n: u32) -> u32 {
            self.next() % n
        }

        /// A premultiplied pixel: transparent, opaque or translucent, and now and then a colour
        /// byte above alpha (which tiny-skia takes as it is).
        fn pixel(&mut self) -> [u8; 4] {
            let a = match self.below(5) {
                0 => 0,
                1 => 255,
                _ => self.below(256) as u8,
            };
            let top = if self.below(16) == 0 {
                255
            } else {
                u32::from(a)
            };
            let mut c = || (self.next() % (top + 1)) as u8;
            [c(), c(), c(), a]
        }

        fn pixmap(&mut self, w: u32, h: u32) -> ts::Pixmap {
            let mut pm = ts::Pixmap::new(w, h).unwrap();
            for p in pm.data_mut().as_chunks_mut::<4>().0 {
                *p = self.pixel();
            }
            pm
        }
    }

    /// Opacities as the callers can pass them, the ends and past them included (tiny-skia
    /// clamps to 0..1 and takes a NaN or an infinity as 0).
    const OPACITIES: [f32; 14] = [
        1.0,
        0.0,
        -0.0,
        0.5,
        0.25,
        1.0 / 3.0,
        0.999,
        0.001,
        0.7,
        1.5,
        -0.3,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ];

    /// The mask multiply is tiny-skia's lowp `apply_mask` for every layer byte and coverage.
    #[test]
    fn scale_by_matches_apply_mask_for_every_byte() {
        let mut layer = ts::Pixmap::new(256, 256).unwrap();
        let mut cov = Vec::with_capacity(256 * 256);
        for (i, p) in layer
            .data_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            let (c, m) = ((i % 256) as u8, (i / 256) as u8);
            *p = [c, 255 - c, c / 2, c];
            cov.push(m);
        }
        let mut want = layer.clone();
        want.apply_mask(
            &ts::Mask::from_vec(cov.clone(), ts::IntSize::from_wh(256, 256).unwrap()).unwrap(),
        );
        for (p, &m) in layer.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(&cov) {
            scale_by(p, m);
        }
        assert!(layer.data() == want.data());
    }

    /// [`mask`] gives tiny-skia's bytes on random layers and masks, sizes 1 to 40 a side.
    #[test]
    fn mask_matches_tiny_skia() {
        let mut r = Xs(0x5eed_0001);
        let mut pool = Pool::default();
        for case in 0..400 {
            let (w, h) = (r.below(40) + 1, r.below(40) + 1);
            let layer = r.pixmap(w, h);
            let mut m = r.pixmap(w, h);
            if case % 7 == 0 {
                // Opaque white and fully transparent mask pixels, often.
                for p in m.data_mut().as_chunks_mut::<4>().0 {
                    if r.below(2) == 0 {
                        *p = [255; 4];
                    } else if r.below(2) == 0 {
                        *p = [0; 4];
                    }
                }
            }
            let mut want = layer.clone();
            ts_mask(&mut want, &m);
            let mut got = layer.clone().own();
            mask(&mut got, &m.clone().own(), &mut pool).unwrap();
            assert!(got.data() == want.data(), "case {case}");
            assert_eq!(pool.live, 0);
        }
    }

    /// A mask of another size leaves the layer as it is, as `apply_mask` does.
    #[test]
    fn mask_of_another_size_does_nothing() {
        let mut r = Xs(9);
        let layer = r.pixmap(5, 4);
        let m = r.pixmap(4, 5);
        let want = layer.clone();
        let mut got = layer.own();
        mask(&mut got, &m.own(), &mut Pool::default()).unwrap();
        assert!(got.data() == want.data());
    }

    /// Every destination byte, source byte and source alpha (2^24, as
    /// `effects::tests::fixed_point_grain_matches_f32_for_every_input`), at each opacity:
    /// [`draw_over`] against tiny-skia's composite, and at opacity 1 against `draw_pixmap`.
    #[test]
    fn draw_over_matches_tiny_skia_for_every_byte() {
        let mut src = ts::Pixmap::new(256, 256).unwrap();
        for (i, p) in src.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (s, d) = ((i / 256) as u8, (i % 256) as u8);
            *p = [s, 255 - s, d, 0];
        }
        let mut dst = ts::Pixmap::new(256, 256).unwrap();
        for (i, p) in dst.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *p = [(i % 256) as u8; 4];
        }
        for opacity in [1.0, 0.0, 0.5, 0.25, 1.0 / 3.0, 0.999, 0.001] {
            for sa in 0..=255u8 {
                for p in src.data_mut().as_chunks_mut::<4>().0 {
                    p[3] = sa;
                }
                let mut want = dst.clone();
                ts_composite(&mut want, &src, 0, 0, opacity);
                let mut got = dst.clone();
                assert!(draw_over(
                    &mut got.own_mut(),
                    src.as_ref().own(),
                    0,
                    0,
                    opacity
                ));
                assert!(got.data() == want.data(), "opacity {opacity}, alpha {sa}");
                if opacity == 1.0 {
                    let mut want = dst.clone();
                    ts_draw_pixmap(&mut want, &src, 0, 0, 1.0);
                    assert!(got.data() == want.data(), "draw_pixmap, alpha {sa}");
                }
            }
        }
    }

    /// Random layers on random targets at random whole-pixel offsets (inside, across every
    /// edge, outside), at every opacity in [`OPACITIES`] and random ones: [`draw_over`] draws
    /// tiny-skia's composite and `draw_pixmap` bytes.
    #[test]
    fn draw_over_matches_tiny_skia_on_random_placements() {
        let mut r = Xs(0x5eed_0002);
        for case in 0..3000 {
            let (dw, dh) = (r.below(70) + 1, r.below(70) + 1);
            let (sw, sh) = (r.below(90) + 1, r.below(90) + 1);
            let x = i64::from(r.below(dw + sw + 20)) - i64::from(sw) - 10;
            let y = i64::from(r.below(dh + sh + 20)) - i64::from(sh) - 10;
            let opacity = if case % 3 == 0 {
                r.below(1001) as f32 / 1000.0
            } else {
                OPACITIES[case % OPACITIES.len()]
            };
            let dst = r.pixmap(dw, dh);
            let src = r.pixmap(sw, sh);
            let mut got = dst.clone();
            assert!(draw_over(
                &mut got.own_mut(),
                src.as_ref().own(),
                x,
                y,
                opacity
            ));
            let mut want = dst.clone();
            ts_composite(&mut want, &src, x, y, opacity);
            assert!(got.data() == want.data(), "composite case {case}");
            let mut want = dst.clone();
            ts_draw_pixmap(&mut want, &src, x, y, opacity);
            assert!(got.data() == want.data(), "draw_pixmap case {case}");
        }
    }

    /// Targets past tiny-skia's 8191-pixel tile (it draws them tile by tile), with the layer
    /// across the tile seam, and offsets up to the limit [`draw_over`] takes.
    #[test]
    fn draw_over_matches_tiny_skia_on_tiled_and_far_targets() {
        let mut r = Xs(0x5eed_0003);
        for (case, (dw, dh)) in [(8200, 3), (3, 8200), (8193, 2), (8191, 2)]
            .into_iter()
            .enumerate()
        {
            for k in 0..6 {
                let (sw, sh) = (r.below(60) + 1, r.below(60) + 1);
                let x = if dw > 8000 {
                    8191 - i64::from(r.below(sw + 4)) + 2
                } else {
                    k as i64 - 2
                };
                let y = if dh > 8000 {
                    8191 - i64::from(r.below(sh + 4)) + 2
                } else {
                    k as i64 - 2
                };
                let opacity = OPACITIES[(case * 6 + k as usize) % OPACITIES.len()];
                let dst = r.pixmap(dw, dh);
                let src = r.pixmap(sw, sh);
                let mut got = dst.clone();
                assert!(draw_over(
                    &mut got.own_mut(),
                    src.as_ref().own(),
                    x,
                    y,
                    opacity
                ));
                let mut want = dst.clone();
                ts_composite(&mut want, &src, x, y, opacity);
                assert!(got.data() == want.data(), "composite {dw}x{dh} at {x},{y}");
                let mut want = dst.clone();
                ts_draw_pixmap(&mut want, &src, x, y, opacity);
                assert!(
                    got.data() == want.data(),
                    "draw_pixmap {dw}x{dh} at {x},{y}"
                );
            }
        }
        // Far offsets: a wide layer reaching back onto the target from far left and above, up
        // to the limit.
        for far in [OVER_LIMIT - 40, OVER_LIMIT] {
            let dst = r.pixmap(16, 16);
            let src = r.pixmap(4, 4);
            for (x, y) in [(-far, 3), (3, -far), (far, 2), (2, far)] {
                let mut got = dst.clone();
                assert!(draw_over(&mut got.own_mut(), src.as_ref().own(), x, y, 0.5));
                let mut want = dst.clone();
                ts_composite(&mut want, &src, x, y, 0.5);
                assert!(got.data() == want.data(), "composite at {x},{y}");
            }
        }
        let wide = r.pixmap(4100, 1);
        let dst = r.pixmap(8, 2);
        let mut got = dst.clone();
        assert!(draw_over(
            &mut got.own_mut(),
            wide.as_ref().own(),
            -4096,
            0,
            0.75
        ));
        let mut want = dst.clone();
        ts_composite(&mut want, &wide, -4096, 0, 0.75);
        assert!(got.data() == want.data(), "wide layer from the left");
        // Past it, `draw_over` draws nothing; `composite` and `draw_pixmap` take `far_over`.
        let mut got = dst.clone();
        assert!(!draw_over(
            &mut got.own_mut(),
            wide.as_ref().own(),
            -OVER_LIMIT - 1,
            0,
            1.0
        ));
        assert!(!draw_over(
            &mut got.own_mut(),
            wide.as_ref().own(),
            0,
            OVER_LIMIT + 1,
            1.0
        ));
        assert!(got.data() == dst.data());
    }

    /// [`composite`] and [`draw_pixmap`] past [`OVER_LIMIT`] ([`far_over`]): tiny-skia's bytes
    /// for layers reaching onto small targets from far away, for small layers far out on wide
    /// and tall tiled targets, and where tiny-skia's f32 steps round: samples past 2^23 (no room
    /// for the half pixel) and tile offsets past 2^24 (not whole numbers in f32 any more).
    #[test]
    fn far_offsets_match_tiny_skia() {
        let mut r = Xs(0x5eed_0004);
        let check = |dst: &ts::Pixmap, src: &ts::Pixmap, x: i64, y: i64, opacity: f32| {
            let mut got = dst.clone();
            composite(&mut got.own_mut(), src.as_ref().own(), x, y, opacity);
            let mut want = dst.clone();
            ts_composite(&mut want, src, x, y, opacity);
            assert!(got.data() == want.data(), "composite {x},{y} {opacity}");
            if let (Ok(x), Ok(y)) = (i32::try_from(x), i32::try_from(y)) {
                let mut got = dst.clone();
                draw_pixmap(&mut got.own_mut(), src.as_ref().own(), x, y);
                let mut want = dst.clone();
                ts_draw_pixmap(&mut want, src, x.into(), y.into(), 1.0);
                assert!(got.data() == want.data(), "draw_pixmap {x},{y}");
            }
        };
        let far = OVER_LIMIT + 1;
        // A layer over 2^22 wide (and one over 2^23, whose samples round) reaching onto an
        // 8-pixel target from the left; a tall one from above.
        for sw in [4_200_000u32, 8_500_000] {
            let src = r.pixmap(sw, 1);
            let dst = r.pixmap(8, 2);
            for x in [-far, -(i64::from(sw) - 5), -(i64::from(sw) - 300)] {
                for opacity in [1.0, 0.5] {
                    check(&dst, &src, x, 1, opacity);
                }
            }
        }
        let tall = r.pixmap(1, 4_200_000);
        let dst = r.pixmap(2, 8);
        check(&dst, &tall, 1, -far, 0.75);
        check(&dst, &tall, 0, -4_199_997, 1.0);
        // Small layers far out on tiled targets, across a seam and at the far edge.
        let wide = r.pixmap(4_200_100, 1);
        let small = r.pixmap(30, 1);
        for x in [far, 4_202_291, 4_200_085, 4_200_098] {
            check(&wide, &small, x, 0, 0.5);
        }
        let tall = r.pixmap(1, 4_200_100);
        let small = r.pixmap(1, 30);
        check(&tall, &small, 0, 4_202_291, 1.0);
        // Tile offsets past 2^24.
        let huge = r.pixmap((1 << 24) + 9000, 1);
        let small = r.pixmap(40, 1);
        for x in [(1 << 24) - 7, (1 << 24) + 8191, (1 << 24) + 8970] {
            check(&huge, &small, x, 0, 0.5);
            check(&huge, &small, x, 0, 1.0);
        }
    }
}
