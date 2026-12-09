//! Noise layers and grain, and their Exact (resvg-equivalent) rendering. Fast noise layers are in
//! `crate::fast`; grain is the same in both qualities.
//!
//! # Noise layers (Ruling R5)
//!
//! The SVG equivalent is one filter over the op's region (`filterUnits="userSpaceOnUse"`, the
//! op's colour space as `color-interpolation-filters`) on a group holding the shape body drawn
//! white:
//!
//! 1. one `feTurbulence` per source;
//! 2. per layer: `feColorMatrix` on its source, `feComposite operator="arithmetic" k1=opacity`
//!    with `SourceGraphic` (so the layer is multiplied by the shape's alpha), then
//!    `feGaussianBlur` when its blur is above 0;
//! 3. `feMerge` of the layers in order;
//!
//! and the group composited with the op's opacity. The layer box is the region's pixel box (as
//! for a group region, clipped to resvg's layer limit), so the blur falls off at the region edge.
//! Only the shape's alpha matters, whatever its paint.
//!
//! Exact runs resvg's 8-bit pipeline step by step: the turbulence in resvg's f64 arithmetic at
//! each pixel's top-left corner in user space (with resvg's stitching rule), premultiplied, the
//! matrix on unpremultiplied channels (truncated), the arithmetic composite (truncated), the 8-bit
//! blur, `draw_pixmap` source-over for the merge, then the conversion to sRGB. Turbulence is only
//! evaluated where the shape has alpha, as the result is transparent elsewhere.
//!
//! # Grain
//!
//! The SVG equivalent is a `pattern` (`patternUnits="userSpaceOnUse"`, `tile_w` x `tile_h`,
//! origin at user space (0, 0)) holding a white rect of the tile's size filtered by
//! `feTurbulence` + `feColorMatrix` over the tile, in the op's colour space; a rect filling the
//! whole output canvas with that pattern, `fill-opacity` = the op's opacity. The tile is rendered
//! once (at the user transform's scale, rounded to whole pixels as resvg does) and repeated; it
//! is cached across renders, since a wallpaper service draws the same grain every time.

use std::cell::RefCell;
use std::rc::Rc;

use tiny_skia as ts;

use crate::blur;
use crate::cmd::{ColorSpace, GrainOpts, NoiseKind, NoiseLayersOpts, Op};
use crate::draw;
use crate::fast;
use crate::layer::{self, Pool};
use crate::profile::{self, Stage};
use crate::render::{
    Bounds, Ctx, Draw, Error, Target, composite, draw_ops, fallback_box, layer_limit, region_bounds,
};
use crate::simd::F4;
use crate::turb::{ExactParams, ExactTurbulence};

/// Draw a noise layers op onto `tgt`.
pub(crate) fn noise_layers(
    opts: &NoiseLayersOpts,
    shape: &[Op],
    tgt: &mut Target,
    user: ts::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
) -> Result<(), Error> {
    let _p = profile::span(Stage::Noise);
    let opacity = draw::unit(opts.opacity);
    if opacity == 0.0 || opts.layers.is_empty() || shape.is_empty() {
        return Ok(());
    }
    let Some(b) = region_bounds(opts.region, user).and_then(|b| b.intersect(layer_limit(ctx)))
    else {
        return Ok(());
    };
    let max_blur = opts.layers.iter().map(|l| l.blur).fold(0.0f32, f32::max);
    // Fast runs as Exact on a box too narrow for its grids (see `fast::too_narrow`).
    let quality = match ctx.quality {
        Draw::Fast if fast::too_narrow(opts, b) => Draw::Exact,
        q => q,
    };
    let need = |b: Bounds| {
        let (w, h) = (b.width() as usize, b.height() as usize);
        match quality {
            // The shape, its colour space copy, one turbulence image per source, the layer being
            // built, the merge and the blur's scratch.
            Draw::Exact => w
                .saturating_mul(h)
                .saturating_mul(4 * (4 + opts.sources.len()))
                .saturating_add(layer::blur_scratch_bytes(w, h, max_blur)),
            Draw::Fast => fast::noise_layers_bytes(opts, w, h),
        }
    };
    // Too big for the budget: cut to the canvas plus the blur's reach, as groups are.
    let b = if !pool.fits(need(b)) {
        if tgt.scale > 1 {
            // Cut to the budget: can differ from resvg at the cut, not for a cell grid.
            ctx.bail.set(true);
            return Ok(());
        }
        let reach = i64::from(layer::effect_margin(&crate::cmd::GroupOpts {
            blur: max_blur,
            ..Default::default()
        }));
        match b.intersect(fallback_box(ctx, reach)) {
            Some(b) => b,
            None => return Ok(()),
        }
    } else {
        b
    };
    let (sx, sy) = user.get_scale();
    if sx.abs() <= f32::EPSILON || sy.abs() <= f32::EPSILON {
        // resvg: a degenerate scale gives a transparent turbulence image, so nothing shows.
        return Ok(());
    }
    if tgt.scale > 1 && quality != Draw::Fast {
        ctx.bail.set(true);
        return Ok(());
    }
    match quality {
        Draw::Exact => exact_noise_layers(opts, shape, b, opacity, tgt, user, ctx, pool),
        Draw::Fast => fast::noise_layers(opts, shape, b, opacity, tgt, user, ctx, pool),
    }
}

#[allow(clippy::too_many_arguments)]
fn exact_noise_layers(
    opts: &NoiseLayersOpts,
    shape: &[Op],
    b: Bounds,
    opacity: f32,
    tgt: &mut Target,
    user: ts::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
) -> Result<(), Error> {
    let mut merged = pool.pixmap(b.width(), b.height())?;
    let all: Vec<usize> = (0..opts.layers.len()).collect();
    exact_layers(opts, &all, shape, b, user, ctx, pool, |_, lay| {
        // tiny-skia's `draw_pixmap` bytes; at offset 0 it always draws.
        let drawn = layer::draw_over(&mut merged.as_mut(), lay.as_ref(), 0, 0, 1.0);
        debug_assert!(drawn, "draw_over declines only offsets past OVER_LIMIT");
    })?;
    if opts.color_space == ColorSpace::Linear {
        layer::convert(merged.data_mut(), &layer::tables().to_srgb);
    }
    composite(tgt, &merged, b, opacity);
    pool.give(merged.take());
    Ok(())
}

/// The layers `which` (indices into `opts.layers`, in order) as resvg makes them over the box
/// `b`: premultiplied, in the filter's colour space, each passed to `f` with its index. Fast uses
/// it for the layers it does not put on a coarse grid.
#[allow(clippy::too_many_arguments)]
pub(crate) fn exact_layers(
    opts: &NoiseLayersOpts,
    which: &[usize],
    shape: &[Op],
    b: Bounds,
    user: ts::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
    mut f: impl FnMut(usize, &ts::Pixmap),
) -> Result<(), Error> {
    let (w, h) = (b.width(), b.height());
    let (wu, hu) = (w as usize, h as usize);
    let mut src = pool.pixmap(w, h)?;
    {
        let mut st = Target {
            pm: src.as_mut(),
            ox: b.x0 as i32,
            oy: b.y0 as i32,
            scale: 1,
            float: None,
        };
        draw_ops(shape, &mut st, user, ctx, pool)?;
    }
    // Only the shape's alpha counts: SourceGraphic is the shape drawn white (which stays white
    // in either colour space).
    for p in src.data_mut().as_chunks_mut::<4>().0.iter_mut() {
        let a = p[3];
        p[..3].fill(a);
    }

    // One turbulence image per source a layer uses, premultiplied, in the filter's colour space.
    let (sx, sy) = user.get_scale();
    let (sx, sy) = (f64::from(sx), f64::from(sy));
    let off = (
        b.x0 as f64 - f64::from(user.tx),
        b.y0 as f64 - f64::from(user.ty),
    );
    let mut turbs: Vec<Option<Vec<u8>>> = vec![None; opts.sources.len()];
    for l in which.iter().filter_map(|&i| opts.layers.get(i)) {
        let si = l.source as usize;
        if turbs.get(si).is_none_or(|t| t.is_some()) {
            continue;
        }
        let s = &opts.sources[si];
        let t = ExactTurbulence::new(s.seed);
        let p = ExactParams::new(
            (
                f64::from(s.base_frequency[0]),
                f64::from(s.base_frequency[1]),
            ),
            s.octaves,
            s.kind == NoiseKind::FractalNoise,
            s.stitch,
            f64::from(w),
            f64::from(h),
        );
        let mut img = pool.bytes(wu * hu * 4)?;
        let alpha = src.data();
        for y in 0..hu {
            let ny = (y as f64 + off.1) / sy;
            for x in 0..wu {
                let i = (y * wu + x) * 4;
                if alpha[i + 3] == 0 {
                    continue;
                }
                let nx = (x as f64 + off.0) / sx;
                let mut px = t.pixel(nx, ny, x as f64, y as f64, &p);
                layer::multiply(&mut px);
                img[i..i + 4].copy_from_slice(&px);
            }
        }
        turbs[si] = Some(img);
    }

    let mut lay = pool.pixmap(w, h)?;
    for &i in which {
        let Some(l) = opts.layers.get(i) else {
            continue;
        };
        match turbs.get(l.source as usize) {
            Some(Some(t)) => lay.data_mut().copy_from_slice(t),
            _ => lay.data_mut().fill(0),
        }
        layer::color_matrix(lay.data_mut(), &l.matrix);
        arithmetic_k1(l.opacity, lay.data_mut(), src.data());
        if l.blur >= blur::MIN_SIGMA {
            layer::blur_rgba(lay.data_mut(), wu, hu, l.blur, pool)?;
        }
        f(i, &lay);
    }
    for t in turbs.into_iter().flatten() {
        pool.give(t);
    }
    pool.give(lay.take());
    pool.give(src.take());
    Ok(())
}

/// resvg's `feComposite operator="arithmetic"` with only `k1`: `k1 * i1 * i2` per premultiplied
/// channel, alpha clamped to 0..1 and colour to alpha, truncated to 8 bits; transparent where the
/// alpha is zero. Writes into `i1`.
fn arithmetic_k1(k1: f32, i1: &mut [u8], i2: &[u8]) {
    let calc = |a: u8, b: u8, max: f32| {
        let r = k1 * (f32::from(a) / 255.0) * (f32::from(b) / 255.0);
        if r > max {
            max
        } else if r >= 0.0 {
            r
        } else {
            0.0
        }
    };
    for (c1, c2) in i1
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(i2.as_chunks::<4>().0.iter())
    {
        let a = calc(c1[3], c2[3], 1.0);
        // usvg's `approx_zero_ulps(4)`.
        if a.to_bits() & 0x7fff_ffff <= 4 {
            *c1 = [0; 4];
            continue;
        }
        let r = (calc(c1[0], c2[0], a) * 255.0) as u8;
        let g = (calc(c1[1], c2[1], a) * 255.0) as u8;
        let bl = (calc(c1[2], c2[2], a) * 255.0) as u8;
        *c1 = [r, g, bl, (a * 255.0) as u8];
    }
}

/// Fill the output canvas with the grain tile, repeated from user space (0, 0).
pub(crate) fn grain(
    opts: &GrainOpts,
    tgt: &mut Target,
    user: ts::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
) -> Result<(), Error> {
    grain_rows(opts, tgt, user, ctx, pool, None)
}

/// The grain tile's pixel size and the pattern transform (tile pixels to device), or `None` when
/// the grain draws nothing.
fn grain_geometry(opts: &GrainOpts, user: ts::Transform) -> Option<(u32, u32, ts::Transform)> {
    let positive = |v: f32| v > 0.0;
    if draw::unit(opts.opacity) == 0.0 || !positive(opts.tile_w) || !positive(opts.tile_h) {
        return None;
    }
    let (sx, sy) = user.get_scale();
    // resvg's pattern pixmap: the tile at the user transform's scale, rounded to whole pixels.
    let tw = (opts.tile_w * sx).round();
    let th = (opts.tile_h * sy).round();
    if !(tw >= 1.0 && th >= 1.0 && tw <= 1e5 && th <= 1e5) {
        return None;
    }
    let (psx, psy) = (tw / opts.tile_w, th / opts.tile_h);
    Some((tw as u32, th as u32, user.pre_scale(1.0 / psx, 1.0 / psy)))
}

/// Whether the grain draws nothing or is a plain blit of its tile on whole device pixels
/// ([`blit_tile`]), so it can be applied to any rows on their own (`crate::coarse`'s bands).
pub(crate) fn grain_blits(opts: &GrainOpts, user: ts::Transform) -> bool {
    grain_geometry(opts, user).is_none_or(|(_, _, t)| whole_pixels(t))
}

/// An unscaled, unrotated transform that moves by whole pixels.
fn whole_pixels(t: ts::Transform) -> bool {
    let whole = |v: f32| v == v.trunc() && v.abs() < 1e7;
    t.sx == 1.0 && t.sy == 1.0 && t.kx == 0.0 && t.ky == 0.0 && whole(t.tx) && whole(t.ty)
}

/// [`grain`] over device rows `rows` only (all of the target's when `None`).
pub(crate) fn grain_rows(
    opts: &GrainOpts,
    tgt: &mut Target,
    user: ts::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
    rows: Option<(i64, i64)>,
) -> Result<(), Error> {
    let _p = profile::span(Stage::Grain);
    let opacity = draw::unit(opts.opacity);
    let Some((tw, th, pattern)) = grain_geometry(opts, user) else {
        return Ok(());
    };
    let tile = grain_tile(opts, tw, th, pool)?;
    if blit_tile(&tile, pattern, opacity, tgt, ctx, rows) {
        return Ok(());
    }
    let paint = ts::Paint {
        shader: ts::Pattern::new(
            tile.as_ref().as_ref(),
            ts::SpreadMode::Repeat,
            ts::FilterQuality::Bicubic,
            opacity,
            pattern,
        ),
        anti_alias: true,
        ..ts::Paint::default()
    };
    if let Some(r) = ts::Rect::from_xywh(0.0, 0.0, ctx.width as f32, ctx.height as f32) {
        tgt.pm.fill_rect(
            r,
            &paint,
            ts::Transform::from_translate(-tgt.ox as f32, -tgt.oy as f32),
            None,
        );
    }
    Ok(())
}

/// The grain fill without tiny-skia's pipeline when the pattern lands on whole pixels unscaled
/// (the usual case): tiny-skia then samples the tile's nearest pixel and blends in f32 (its
/// high precision pipeline), which this does the same way, per pixel, an order of magnitude
/// faster. Only device rows `rows` when given. Returns false (nothing drawn) for any other
/// transform.
fn blit_tile(
    tile: &ts::Pixmap,
    pattern: ts::Transform,
    opacity: f32,
    tgt: &mut Target,
    ctx: &Ctx,
    rows: Option<(i64, i64)>,
) -> bool {
    let t = pattern.post_translate(-tgt.ox as f32, -tgt.oy as f32);
    if !whole_pixels(t) {
        return false;
    }
    let (tx, ty) = (t.tx as i64, t.ty as i64);
    let (tw, th) = (i64::from(tile.width()), i64::from(tile.height()));
    let (pw, ph) = (i64::from(tgt.pm.width()), i64::from(tgt.pm.height()));
    // The canvas, in the target's pixels.
    let x0 = (-i64::from(tgt.ox)).max(0);
    let mut y0 = (-i64::from(tgt.oy)).max(0);
    let x1 = (i64::from(ctx.width) - i64::from(tgt.ox)).min(pw);
    let mut y1 = (i64::from(ctx.height) - i64::from(tgt.oy)).min(ph);
    if let Some((r0, r1)) = rows {
        y0 = y0.max(r0 - i64::from(tgt.oy));
        y1 = y1.min(r1 - i64::from(tgt.oy));
    }
    if x0 >= x1 || y0 >= y1 {
        return true;
    }
    let src = tile.data();
    let stride = pw as usize * 4;
    let tstride = tw as usize * 4;
    let data = tgt.pm.data_mut();
    for y in y0..y1 {
        let sy = (y - ty).rem_euclid(th) as usize;
        let srow = &src[sy * tstride..(sy + 1) * tstride];
        let drow =
            &mut data[y as usize * stride + x0 as usize * 4..y as usize * stride + x1 as usize * 4];
        // Runs of the row that do not wrap around the tile.
        let mut sx = (x0 - tx).rem_euclid(tw) as usize;
        let mut rest = drow;
        while !rest.is_empty() {
            let n = (rest.len() / 4).min(tw as usize - sx);
            let (run, tail) = rest.split_at_mut(n * 4);
            blend_grain(run, &srow[sx * 4..(sx + n) * 4], opacity);
            rest = tail;
            sx = 0;
        }
    }
    true
}

/// `dst` (premultiplied RGBA) with the tile pixels `src` drawn over it source-over, as
/// tiny-skia's high precision pipeline does (see [`blend_grain_f32`]). At opacity 1 (the usual
/// case) in fixed point, which gives the same bytes for every input (research section 3.F,
/// `fixed_point_grain_matches_f32_for_every_input`).
///
/// Load-bearing beyond grain: `layer::draw_over` (every layer composite, external image and
/// Exact noise merge) uses it bit for bit, so Fast and Exact bytes depend on it. Never
/// approximate it for Turbo here; add a separate Turbo path instead.
pub(crate) fn blend_grain(dst: &mut [u8], src: &[u8], opacity: f32) {
    if opacity == 1.0 {
        crate::simd::fixed::over(dst, src);
    } else {
        blend_grain_f32(dst, src, opacity);
    }
}

/// [`blend_grain`] as tiny-skia's high precision pipeline does it: in f32,
/// `d / 255 * (1 - sa) + s / 255`, back to 8 bits rounding to nearest even. Four pixels at a
/// time in SIMD, the same arithmetic in the same order as one at a time (no fused
/// multiply-add), so the bytes are the same.
fn blend_grain_f32(dst: &mut [u8], src: &[u8], opacity: f32) {
    const FACTOR: f32 = 1.0 / 255.0;
    let f = F4::splat(FACTOR);
    let k255 = F4::splat(255.0);
    let op = F4::splat(opacity);
    let one = |d: &[u8; 4], sp: &[u8; 4]| -> F4 {
        let mut s = F4::from_u8(sp).mul(f);
        let mut sa = f32::from(sp[3]) * FACTOR;
        if opacity != 1.0 {
            s = s.mul(op);
            sa *= opacity;
        }
        let ia = F4::splat(1.0 - sa);
        F4::from_u8(d).mul(f).mul(ia).add(s).mul(k255)
    };
    let (d16, d_rest) = dst.as_chunks_mut::<16>();
    let (s16, s_rest) = src.as_chunks::<16>();
    for (d, sp) in d16.iter_mut().zip(s16) {
        let dp = d.as_chunks::<4>().0;
        let tp = sp.as_chunks::<4>().0;
        *d = F4::pack4([
            one(&dp[0], &tp[0]),
            one(&dp[1], &tp[1]),
            one(&dp[2], &tp[2]),
            one(&dp[3], &tp[3]),
        ]);
    }
    for (d, sp) in d_rest
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(s_rest.as_chunks::<4>().0)
    {
        let p = F4::pack4([one(d, sp); 4]);
        d.copy_from_slice(&p[..4]);
    }
}

/// Tiles up to this many pixels are cached across renders.
const TILE_CACHE_PIXELS: u64 = 1 << 20;
/// Tiles kept in the cache.
const TILE_CACHE_LEN: usize = 4;

type TileKey = [u32; 31];

thread_local! {
    static TILES: RefCell<Vec<(TileKey, Rc<ts::Pixmap>)>> = const { RefCell::new(Vec::new()) };
}

fn tile_key(opts: &GrainOpts, tw: u32, th: u32) -> TileKey {
    let s = &opts.source;
    let mut k = [0u32; 31];
    k[0] = s.kind as u32;
    k[1] = s.base_frequency[0].to_bits();
    k[2] = s.base_frequency[1].to_bits();
    k[3] = s.octaves;
    k[4] = s.seed as u32;
    k[5] = u32::from(s.stitch);
    for (d, m) in k[6..26].iter_mut().zip(&opts.matrix) {
        *d = m.to_bits();
    }
    k[26] = opts.tile_w.to_bits();
    k[27] = opts.tile_h.to_bits();
    k[28] = tw;
    k[29] = th;
    k[30] = opts.color_space as u32;
    k
}

/// The grain tile, `tw` x `th` premultiplied sRGB pixels, from the cache or rendered.
fn grain_tile(
    opts: &GrainOpts,
    tw: u32,
    th: u32,
    pool: &mut Pool,
) -> Result<Rc<ts::Pixmap>, Error> {
    let cacheable = u64::from(tw) * u64::from(th) <= TILE_CACHE_PIXELS;
    let key = tile_key(opts, tw, th);
    if cacheable {
        let hit = TILES.with(|c| {
            c.borrow()
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, t)| t.clone())
        });
        if let Some(t) = hit {
            return Ok(t);
        }
    }
    // Not from the pool: a cached tile outlives the render.
    let need = (tw as usize) * (th as usize) * 4;
    if !pool.fits(need) {
        return Err(Error::Size);
    }
    let mut tile = ts::Pixmap::new(tw, th).ok_or(Error::Size)?;
    render_tile(opts, &mut tile);
    let tile = Rc::new(tile);
    if cacheable {
        TILES.with(|c| {
            let mut c = c.borrow_mut();
            if c.len() >= TILE_CACHE_LEN {
                c.remove(0);
            }
            c.push((key, tile.clone()));
        });
    }
    Ok(tile)
}

/// resvg's rendering of the tile: the turbulence over the tile's pixels (noise point = pixel /
/// scale, the tile is the stitch region), premultiplied, the colour matrix, then into sRGB.
fn render_tile(opts: &GrainOpts, tile: &mut ts::Pixmap) {
    let (tw, th) = (tile.width() as usize, tile.height() as usize);
    let s = &opts.source;
    let (sx, sy) = (
        tw as f64 / f64::from(opts.tile_w),
        th as f64 / f64::from(opts.tile_h),
    );
    let t = ExactTurbulence::new(s.seed);
    let p = ExactParams::new(
        (
            f64::from(s.base_frequency[0]),
            f64::from(s.base_frequency[1]),
        ),
        s.octaves,
        s.kind == NoiseKind::FractalNoise,
        s.stitch,
        tw as f64,
        th as f64,
    );
    let data = tile.data_mut();
    for y in 0..th {
        for x in 0..tw {
            let mut px = t.pixel(x as f64 / sx, y as f64 / sy, x as f64, y as f64, &p);
            layer::multiply(&mut px);
            let i = (y * tw + x) * 4;
            data[i..i + 4].copy_from_slice(&px);
        }
    }
    layer::color_matrix(data, &opts.matrix);
    if opts.color_space == ColorSpace::Linear {
        layer::convert(data, &layer::tables().to_srgb);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fixed-point grain blend at opacity 1 gives the f32 blend's bytes for every
    /// destination byte, source byte and source alpha (all 2^24, each channel and the alpha
    /// lane; colour above alpha too, which a premultiplied tile never holds).
    #[test]
    fn fixed_point_grain_matches_f32_for_every_input() {
        let mut src = Vec::with_capacity(256 * 256 * 4);
        for s in 0..=255u8 {
            for d in 0..=255u8 {
                // Pixel (s, d): colour s in red, 255 - s in green, d's own byte in blue.
                src.extend_from_slice(&[s, 255 - s, d, 0]);
            }
        }
        let dst: Vec<u8> = (0..256 * 256)
            .flat_map(|i| {
                let d = (i % 256) as u8;
                [d, d, d, d]
            })
            .collect();
        for sa in 0..=255u8 {
            let mut src = src.clone();
            for p in src.as_chunks_mut::<4>().0 {
                p[3] = sa;
            }
            let (mut want, mut got) = (dst.clone(), dst.clone());
            blend_grain_f32(&mut want, &src, 1.0);
            crate::simd::fixed::over(&mut got, &src);
            assert!(want == got, "alpha {sa}");
            // The dispatch takes the fixed-point path at opacity 1 only.
            let mut via = dst.clone();
            blend_grain(&mut via, &src, 1.0);
            assert!(via == want, "alpha {sa}");
        }
    }

    /// Below opacity 1 the blend stays the f32 one.
    #[test]
    fn grain_below_opacity_one_is_the_f32_blend() {
        let src: Vec<u8> = (0..4096u32).map(|i| (i * 37 % 251) as u8).collect();
        let dst: Vec<u8> = (0..4096u32).map(|i| (i * 11 % 256) as u8).collect();
        let (mut want, mut got) = (dst.clone(), dst);
        blend_grain_f32(&mut want, &src, 0.5);
        blend_grain(&mut got, &src, 0.5);
        assert_eq!(want, got);
    }
}
