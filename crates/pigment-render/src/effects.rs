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
    Bounds, Ctx, Error, Quality, Target, composite, draw_ops, fallback_box, layer_limit,
    region_bounds,
};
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
        Quality::Fast if fast::too_narrow(opts, b) => Quality::Exact,
        q => q,
    };
    let need = |b: Bounds| {
        let (w, h) = (b.width() as usize, b.height() as usize);
        match quality {
            // The shape, its colour space copy, one turbulence image per source, the layer being
            // built, the merge and the blur's scratch.
            Quality::Exact => w
                .saturating_mul(h)
                .saturating_mul(4 * (4 + opts.sources.len()))
                .saturating_add(layer::blur_scratch_bytes(w, h, max_blur)),
            Quality::Fast => fast::noise_layers_bytes(opts, w, h),
        }
    };
    // Too big for the budget: cut to the canvas plus the blur's reach, as groups are.
    let b = if !pool.fits(need(b)) {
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
    match quality {
        Quality::Exact => exact_noise_layers(opts, shape, b, opacity, tgt, user, ctx, pool),
        Quality::Fast => fast::noise_layers(opts, shape, b, opacity, tgt, user, ctx, pool),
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
        merged.draw_pixmap(
            0,
            0,
            lay.as_ref(),
            &ts::PixmapPaint::default(),
            ts::Transform::identity(),
            None,
        );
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
    let _p = profile::span(Stage::Grain);
    let opacity = draw::unit(opts.opacity);
    let positive = |v: f32| v > 0.0;
    if opacity == 0.0 || !positive(opts.tile_w) || !positive(opts.tile_h) {
        return Ok(());
    }
    let (sx, sy) = user.get_scale();
    // resvg's pattern pixmap: the tile at the user transform's scale, rounded to whole pixels.
    let tw = (opts.tile_w * sx).round();
    let th = (opts.tile_h * sy).round();
    if !(tw >= 1.0 && th >= 1.0 && tw <= 1e5 && th <= 1e5) {
        return Ok(());
    }
    let (tw, th) = (tw as u32, th as u32);
    let tile = grain_tile(opts, tw, th, pool)?;
    let (psx, psy) = (tw as f32 / opts.tile_w, th as f32 / opts.tile_h);
    let pattern = user.pre_scale(1.0 / psx, 1.0 / psy);
    if blit_tile(&tile, pattern, opacity, tgt, ctx) {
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
/// faster. Returns false (nothing drawn) for any other transform.
fn blit_tile(
    tile: &ts::Pixmap,
    pattern: ts::Transform,
    opacity: f32,
    tgt: &mut Target,
    ctx: &Ctx,
) -> bool {
    let t = pattern.post_translate(-tgt.ox as f32, -tgt.oy as f32);
    let whole = |v: f32| v == v.trunc() && v.abs() < 1e7;
    if !(t.sx == 1.0 && t.sy == 1.0 && t.kx == 0.0 && t.ky == 0.0 && whole(t.tx) && whole(t.ty)) {
        return false;
    }
    let (tx, ty) = (t.tx as i64, t.ty as i64);
    let (tw, th) = (i64::from(tile.width()), i64::from(tile.height()));
    let (pw, ph) = (i64::from(tgt.pm.width()), i64::from(tgt.pm.height()));
    // The canvas, in the target's pixels.
    let x0 = (-i64::from(tgt.ox)).max(0);
    let y0 = (-i64::from(tgt.oy)).max(0);
    let x1 = (i64::from(ctx.width) - i64::from(tgt.ox)).min(pw);
    let y1 = (i64::from(ctx.height) - i64::from(tgt.oy)).min(ph);
    if x0 >= x1 || y0 >= y1 {
        return true;
    }
    const FACTOR: f32 = 1.0 / 255.0;
    let src = tile.data();
    let stride = pw as usize * 4;
    let data = tgt.pm.data_mut();
    for y in y0..y1 {
        let sy = (y - ty).rem_euclid(th) as usize;
        let srow = &src[sy * tw as usize * 4..(sy + 1) * tw as usize * 4];
        let drow = &mut data[y as usize * stride..(y as usize + 1) * stride];
        let mut sx = (x0 - tx).rem_euclid(tw) as usize;
        for px in drow[x0 as usize * 4..x1 as usize * 4]
            .as_chunks_mut::<4>()
            .0
        {
            let sp = &srow[sx * 4..sx * 4 + 4];
            sx += 1;
            if sx == tw as usize {
                sx = 0;
            }
            if sp[3] == 0 && sp[0] == 0 && sp[1] == 0 && sp[2] == 0 {
                continue;
            }
            let mut s = [0f32; 4];
            for k in 0..4 {
                s[k] = f32::from(sp[k]) * FACTOR;
                if opacity != 1.0 {
                    s[k] *= opacity;
                }
            }
            let ia = 1.0 - s[3];
            for k in 0..4 {
                let d = f32::from(px[k]) * FACTOR;
                let v = d * ia + s[k];
                px[k] = (v.clamp(0.0, 1.0) * 255.0).round_ties_even() as u8;
            }
        }
    }
    true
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
