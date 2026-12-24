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

use crate::geom;

use crate::blur;
use crate::cmd::{ColorSpace, GrainOpts, NoiseKind, NoiseLayersOpts, Op, TileOpts};
use crate::draw;
use crate::fast;
use crate::layer::{self, Pool};
use crate::profile::{self, Stage};
use crate::render::{
    Bounds, Ctx, Draw, Error, Target, composite, draw_ops, fallback_box, layer_limit,
    region_bounds, tile_ctx,
};
use crate::simd::F4;
use crate::simd::fixed::ConstAlpha;
use crate::turb::{AXIS_OCTAVES, ExactParams, ExactTurbulence};

/// Draw a noise layers op onto `tgt`.
pub(crate) fn noise_layers(
    opts: &NoiseLayersOpts,
    shape: &[Op],
    tgt: &mut Target,
    user: geom::Transform,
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
    // A strip: the rows of `b` the target needs, and the blur's reach around them. Layers made
    // at full resolution are made over these rows only (`exact_layers`); `b` stays the region
    // (stitching and Fast's grids and edges depend on it), and Fast's grids work on the
    // target's rows (`Target::rows`).
    let reach = i64::from(layer::effect_margin(&crate::cmd::GroupOpts {
        blur: max_blur,
        ..Default::default()
    }));
    let Some(cut) = crate::render::window_cut(b, tgt, reach, 1, ctx) else {
        return Ok(());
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
    // Fast makes the layers it does not blur as Exact does (`exact_layers`), then merges them
    // as float planes. Turbo, when it blurs none and draws at full resolution, takes Exact's
    // 8-bit merge instead: resvg's bytes, without the planes (a grain layer's frame costs about
    // a third less).
    let unblurred = opts.layers.iter().all(|l| fast::layer_step(l.blur) == 1);
    let quality = match quality {
        Draw::Fast if ctx.turbo && unblurred && tgt.scale == 1 && route_unblurred() => Draw::Exact,
        q => q,
    };
    match quality {
        Draw::Exact => exact_noise_layers(opts, shape, b, cut, opacity, tgt, user, ctx, pool),
        Draw::Fast => fast::noise_layers(opts, shape, b, cut, opacity, tgt, user, ctx, pool),
    }
}

#[cfg(not(test))]
fn route_unblurred() -> bool {
    true
}

#[cfg(test)]
thread_local! {
    /// Off: Turbo keeps unblurred layers on Fast's merge.
    pub(crate) static ROUTE_UNBLURRED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

#[cfg(test)]
fn route_unblurred() -> bool {
    ROUTE_UNBLURRED.get()
}

#[allow(clippy::too_many_arguments)]
fn exact_noise_layers(
    opts: &NoiseLayersOpts,
    shape: &[Op],
    b: Bounds,
    cut: Bounds,
    opacity: f32,
    tgt: &mut Target,
    user: geom::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
) -> Result<(), Error> {
    let mut merged = pool.pixmap(cut.width(), cut.height())?;
    let all: Vec<usize> = (0..opts.layers.len()).collect();
    exact_layers(opts, &all, shape, b, cut, user, ctx, pool, |_, lay| {
        // tiny-skia's `draw_pixmap` bytes.
        layer::draw_pixmap(&mut merged.as_mut(), lay.as_ref(), 0, 0);
    })?;
    if opts.color_space == ColorSpace::Linear {
        layer::convert(merged.data_mut(), &layer::tables().to_srgb);
    }
    composite(tgt, &merged, cut, opacity);
    pool.give(merged.take());
    Ok(())
}

/// The layers `which` (indices into `opts.layers`, in order) as resvg makes them over the box
/// `b`: premultiplied, in the filter's colour space, each passed to `f` with its index. Fast uses
/// it for the layers it does not put on a coarse grid. The layers are made over `cut` (`b`
/// itself, or in a strip render its rows the target needs, `crate::render::window_cut`), with
/// each pixel's noise as over `b` (the stitch tile is `b`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn exact_layers(
    opts: &NoiseLayersOpts,
    which: &[usize],
    shape: &[Op],
    b: Bounds,
    cut: Bounds,
    user: geom::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
    mut f: impl FnMut(usize, &geom::Pixmap),
) -> Result<(), Error> {
    let (w, h) = (b.width(), b.height());
    let (wu, hu) = (cut.width() as usize, cut.height() as usize);
    // Rows of `cut` from `b`'s top: a pixel's place in the stitch tile.
    let dy = (cut.y0 - b.y0) as f64;
    let mut src = pool.pixmap(cut.width(), cut.height())?;
    {
        let mut st = Target {
            pm: src.as_mut(),
            ox: cut.x0 as i32,
            oy: cut.y0 as i32,
            scale: 1,
            float: None,
            rows: crate::render::cut_rows(ctx, cut),
            uncut: ctx.cut.get().then_some((b.y0, b.y1)),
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
        cut.x0 as f64 - f64::from(user.tx),
        cut.y0 as f64 - f64::from(user.ty),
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
        // The channels this source's layers read through their matrices, and alpha, which the
        // premultiplied round trip reads. The others come out 0: a matrix multiplies them by 0
        // and gives the same +0 as for any level (levels are 0 or more).
        let mut chans = [false, false, false, true];
        for m in which
            .iter()
            .filter_map(|&i| opts.layers.get(i))
            .filter(|o| o.source == l.source)
        {
            for (c, read) in chans.iter_mut().enumerate() {
                *read |= (0..4).any(|r| m.matrix[r * 5 + c] != 0.0);
            }
        }
        let mut img = pool.bytes(wu * hu * 4)?;
        let alpha = src.data();
        let shows = |x: usize, y: usize| alpha[(y * wu + x) * 4 + 3] != 0;
        let mut put = |x: usize, y: usize, mut px: [u8; 4]| {
            layer::multiply(&mut px);
            let i = (y * wu + x) * 4;
            img[i..i + 4].copy_from_slice(&px);
        };
        if p.octaves <= AXIS_OCTAVES {
            // Each column's and row's lattice per octave, made once (`ExactTurbulence::axis`).
            let xa = t.axis(wu, off.0, sx, 0.0, true, &p);
            let ya = t.axis(hu, off.1, sy, dy, false, &p);
            t.grid(&xa, 0..wu, &ya, 0..hu, &p, chans, shows, put);
        } else {
            for y in 0..hu {
                for x in (0..wu).filter(|&x| shows(x, y)) {
                    let (nx, ny) = ((x as f64 + off.0) / sx, (y as f64 + off.1) / sy);
                    put(x, y, t.pixel(nx, ny, x as f64, y as f64 + dy, &p));
                }
            }
        }
        turbs[si] = Some(img);
    }

    let mut lay = pool.pixmap(cut.width(), cut.height())?;
    for &i in which {
        let Some(l) = opts.layers.get(i) else {
            continue;
        };
        match turbs.get(l.source as usize) {
            Some(Some(t)) => lay.data_mut().copy_from_slice(t),
            _ => lay.data_mut().fill(0),
        }
        matrix_k1(lay.data_mut(), src.data(), &l.matrix, l.opacity);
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

/// resvg's `feComposite operator="arithmetic"` with only `k1` on one pixel: `k1 * c1 * c2` per
/// premultiplied channel, alpha clamped to 0..1 and colour to alpha, truncated to 8 bits;
/// transparent where the alpha is zero. Writes into `c1`.
fn k1_pixel(k1: f32, c1: &mut [u8; 4], c2: &[u8; 4]) {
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
    let a = calc(c1[3], c2[3], 1.0);
    // usvg's `approx_zero_ulps(4)`.
    if a.to_bits() & 0x7fff_ffff <= 4 {
        *c1 = [0; 4];
        return;
    }
    let r = (calc(c1[0], c2[0], a) * 255.0) as u8;
    let g = (calc(c1[1], c2[1], a) * 255.0) as u8;
    let bl = (calc(c1[2], c2[2], a) * 255.0) as u8;
    *c1 = [r, g, bl, (a * 255.0) as u8];
}

/// A layer from its turbulence, in place in `lay`: the colour matrix `m`, then [`k1_pixel`] with
/// the shape `src` (its colour channels are its alpha) at `k1`. Where the shape is opaque the two
/// are one function of the turbulence's pixel, remembered as it is met ([`layer::Memo`]) when
/// the matrix allows.
fn matrix_k1(lay: &mut [u8], src: &[u8], m: &crate::cmd::ColorMatrix, k1: f32) {
    let lay = lay.as_chunks_mut::<4>().0;
    let src = src.as_chunks::<4>().0;
    let mut memo = layer::Memo::for_matrix(m, lay.len());
    for (o, sp) in lay.iter_mut().zip(src) {
        let mut p = *o;
        match &mut memo {
            Some(memo) if sp[3] == 255 => {
                p = memo.get(p, |mut q| {
                    layer::color_matrix_pixel(&mut q, m);
                    k1_pixel(k1, &mut q, &[255; 4]);
                    q
                });
            }
            _ => {
                layer::color_matrix_pixel(&mut p, m);
                k1_pixel(k1, &mut p, sp);
            }
        }
        *o = p;
    }
}

/// Fill the output canvas with the grain tile, repeated from user space (0, 0).
pub(crate) fn grain(
    opts: &GrainOpts,
    tgt: &mut Target,
    user: geom::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
) -> Result<(), Error> {
    grain_rows(opts, tgt, user, ctx, pool, None)
}

/// The grain tile's pixel size and the pattern transform (tile pixels to device), or `None` when
/// the grain draws nothing.
fn grain_geometry(opts: &GrainOpts, user: geom::Transform) -> Option<(u32, u32, geom::Transform)> {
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
pub(crate) fn grain_blits(opts: &GrainOpts, user: geom::Transform) -> bool {
    grain_geometry(opts, user).is_none_or(|(_, _, t)| whole_pixels(t))
}

/// An unscaled, unrotated transform that moves by whole pixels.
fn whole_pixels(t: geom::Transform) -> bool {
    let whole = |v: f32| v == v.trunc() && v.abs() < 1e7;
    t.sx == 1.0 && t.sy == 1.0 && t.kx == 0.0 && t.ky == 0.0 && whole(t.tx) && whole(t.ty)
}

/// [`grain`] over device rows `rows` only (all of the target's when `None`).
pub(crate) fn grain_rows(
    opts: &GrainOpts,
    tgt: &mut Target,
    user: geom::Transform,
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
    let canvas = (ctx.width, ctx.height);
    pattern_fill(
        &mut tgt.pm,
        tile.pm.as_ref(),
        pattern,
        opacity,
        canvas,
        (tgt.ox, tgt.oy),
    );
    Ok(())
}

/// tiny-skia's `fill_rect` of the canvas (`canvas` pixels, at `-origin` in `pm`'s pixels) with
/// `tile` as a Repeat pattern (Bicubic) placed by `pattern`, at `opacity` (in 0..1): what
/// [`grain_rows`] drew with tiny-skia before round 18, the same steps in the same f32 order.
/// The rect is moved into `pm`'s pixels (with the shader) and onto each 8191-pixel tile and
/// back, as `fill_path` and `DrawTiler` move them; its corners are whole pixels, so each pixel is
/// covered fully or not at all. On each tile the pattern's transform is inverted (a tile where it
/// cannot be draws nothing); when the inverse is a translate the pattern samples the nearest
/// pixel, otherwise ([`bicubic`]) 4 x 4 pixels. Both blend in f32, source-over (`highp`).
fn pattern_fill(
    pm: &mut geom::PixmapMut,
    tile: geom::PixmapRef,
    pattern: geom::Transform,
    opacity: f32,
    canvas: (u32, u32),
    origin: (i32, i32),
) {
    const TILE: u32 = 8191;
    let Some(rect) = geom::Rect::from_xywh(0.0, 0.0, canvas.0 as f32, canvas.1 as f32) else {
        return;
    };
    let (dw, dh) = (pm.width(), pm.height());
    let tiled = dw > TILE || dh > TILE;
    let to_pm = geom::Transform::from_translate(-origin.0 as f32, -origin.1 as f32);
    let mut path = geom::PathBuilder::from_rect(rect);
    let mut shader = pattern;
    if !to_pm.is_identity() {
        // `fill_rect` with a transform is `fill_path`, which moves the path and the shader.
        let Some(p) = path.transform(to_pm) else {
            return;
        };
        path = p;
        shader = shader.post_concat(to_pm);
    }
    if !crate::draw::in_range(path.bounds(), dw, dh) {
        return;
    }
    let step = if tiled { TILE } else { dw.max(dh) };
    let sampler = Sampler::new(tile);
    let width = dw as usize;
    let data = pm.data_mut();
    for ty in (0..dh).step_by(step as usize) {
        for tx in (0..dw).step_by(step as usize) {
            let (pw, ph) = ((dw - tx).min(step), (dh - ty).min(step));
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
                span(b.left(), b.right(), pw),
                span(b.top(), b.bottom(), ph),
                shader.invert(),
            ) {
                let nearest = inv.is_identity() || inv.is_translate();
                // `push_transform` skips the identity, and a transform that is not finite.
                let stage = inv.is_finite() && !inv.is_identity();
                for r in r0..r1 {
                    let row = (ty + r) as usize * width;
                    for c in c0..c1 {
                        let d = (row + (tx + c) as usize) * 4;
                        let px = &mut data[d..d + 4];
                        // `seed_shader`, then `transform`.
                        let (x, y) = (c as f32 + 0.5, r as f32 + 0.5);
                        let (x, y) = if stage {
                            (
                                x * inv.sx + (y * inv.kx + inv.tx),
                                x * inv.ky + (y * inv.sy + inv.ty),
                            )
                        } else {
                            (x, y)
                        };
                        if nearest {
                            blend_grain(px, &sampler.repeat_gather(x, y), opacity);
                        } else {
                            over_f32(px, sampler.bicubic(x, y), opacity);
                        }
                    }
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

/// Draws the tile once and fills the canvas with it repeated, as resvg fills a shape with a
/// pattern: each pixel samples the tile at its centre, the nearest pixel when the tile lands
/// unscaled and unrotated and bicubically (tiny-skia's 4 x 4) otherwise. The samples are taken in
/// the canvas's coordinates whatever part of it `tgt` holds, so a strip's rows are the frame's.
pub(crate) fn tile(
    opts: &TileOpts,
    children: &[Op],
    tgt: &mut Target,
    user: geom::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
) -> Result<(), Error> {
    if tgt.scale > 1 {
        // The tile's pixels are device pixels (`coarse::smooth` keeps tiles off the grid).
        ctx.bail.set(true);
        return Ok(());
    }
    let opacity = draw::unit(opts.opacity);
    let Some(inv) = user.pre_concat(draw::transform(&opts.transform)).invert() else {
        return Ok(());
    };
    // The canvas's part of the rows the target keeps.
    let (ox, oy) = (i64::from(tgt.ox), i64::from(tgt.oy));
    let (r0, r1) = tgt.rows.unwrap_or((0, tgt.pm.height()));
    let (y0, y1) = (
        (oy + i64::from(r0)).max(0),
        (oy + i64::from(r1)).min(i64::from(ctx.height)),
    );
    let (x0, x1) = (
        ox.max(0),
        (ox + i64::from(tgt.pm.width())).min(i64::from(ctx.width)),
    );
    if opacity == 0.0 || children.is_empty() || !inv.is_finite() || x0 >= x1 || y0 >= y1 {
        return Ok(());
    }
    let mut pm = pool.pixmap(opts.width, opts.height)?;
    let mut inner = Target {
        pm: pm.as_mut(),
        ox: 0,
        oy: 0,
        scale: 1,
        float: None,
        rows: None,
        uncut: None,
    };
    let body = tile_ctx(opts, ctx);
    draw_ops(
        children,
        &mut inner,
        geom::Transform::default(),
        &body,
        pool,
    )?;
    let _p = profile::span(Stage::Grain);
    let s = Sampler::new(pm.as_ref());
    let stride = tgt.pm.width() as usize * 4;
    let (c0, c1) = ((x0 - ox) as usize * 4, (x1 - ox) as usize * 4);
    let centre = |v: i64| v as f32 + 0.5;
    let nearest = inv.is_identity() || inv.is_translate();
    // Nearest: each column's byte offset in a tile row, and the canvas row of tile pixels.
    let mut cols: Vec<u32> = Vec::new();
    let mut line: Vec<u8> = Vec::new();
    let near = |v: f32, limit: f32, inv: f32, max: f32| {
        Sampler::repeat(v, limit, inv).max(0.0).min(max) as usize
    };
    if nearest {
        cols.extend((x0..x1).map(|x| near(centre(x) + inv.tx, s.w, s.inv_w, s.xmax) as u32 * 4));
        line.resize(c1 - c0, 0);
    }
    let mut last = usize::MAX;
    for y in y0..y1 {
        let at = (y - oy) as usize * stride;
        let dst = &mut tgt.pm.data_mut()[at + c0..at + c1];
        let cy = centre(y);
        if nearest {
            let r = near(cy + inv.ty, s.h, s.inv_h, s.ymax);
            if r != last {
                let row = &s.data[r * s.stride * 4..(r + 1) * s.stride * 4];
                for (d, &c) in line.as_chunks_mut::<4>().0.iter_mut().zip(&cols) {
                    d.copy_from_slice(&row[c as usize..c as usize + 4]);
                }
                last = r;
            }
            blend_grain(dst, &line, opacity);
            continue;
        }
        for (d, x) in dst.as_chunks_mut::<4>().0.iter_mut().zip(x0..x1) {
            let cx = centre(x);
            let tx = cx * inv.sx + (cy * inv.kx + inv.tx);
            let ty = cx * inv.ky + (cy * inv.sy + inv.ty);
            over_f32(d, s.bicubic(tx, ty), opacity);
        }
    }
    pool.give(pm.take());
    Ok(())
}

/// A Repeat pattern's pixmap as tiny-skia's `highp` stages read it.
struct Sampler<'a> {
    data: &'a [u8],
    w: f32,
    h: f32,
    inv_w: f32,
    inv_h: f32,
    stride: usize,
    /// One ulp under the width and height (`gather`'s exclusive to inclusive).
    xmax: f32,
    ymax: f32,
}

impl<'a> Sampler<'a> {
    fn new(tile: geom::PixmapRef<'a>) -> Self {
        let (w, h) = (tile.width() as f32, tile.height() as f32);
        Sampler {
            data: tile.data(),
            w,
            h,
            inv_w: 1.0 / w,
            inv_h: 1.0 / h,
            stride: tile.width() as usize,
            xmax: f32::from_bits(w.to_bits() - 1),
            ymax: f32::from_bits(h.to_bits() - 1),
        }
    }

    /// `exclusive_repeat`: `v - floor(v / limit) * limit`, with the reciprocal.
    fn repeat(v: f32, limit: f32, inv: f32) -> f32 {
        v - (v * inv).floor() * limit
    }

    /// `gather`: the pixel at (`x`, `y`), each clamped to the pixmap, then truncated.
    fn gather(&self, x: f32, y: f32) -> [u8; 4] {
        let (x, y) = (x.max(0.0).min(self.xmax), y.max(0.0).min(self.ymax));
        let i = (y as usize * self.stride + x as usize) * 4;
        self.data[i..i + 4].try_into().unwrap()
    }

    /// The Nearest pattern's `repeat` stage, then `gather`.
    fn repeat_gather(&self, x: f32, y: f32) -> [u8; 4] {
        let x = Self::repeat(x, self.w, self.inv_w);
        let y = Self::repeat(y, self.h, self.inv_h);
        self.gather(x, y)
    }

    /// The `bicubic` stage (`sampler_4x4`, each sample repeated and gathered, weighted with
    /// `bicubic_near` and `bicubic_far`), then `clamp_0` and `clamp_a`.
    fn bicubic(&self, cx: f32, cy: f32) -> F4 {
        let fx = (cx + 0.5) - (cx + 0.5).floor();
        let fy = (cy + 0.5) - (cy + 0.5).floor();
        let near = |t: f32| t * (t * ((-21.0 / 18.0) * t + 27.0 / 18.0) + 9.0 / 18.0) + 1.0 / 18.0;
        let far = |t: f32| (t * t) * ((7.0 / 18.0) * t + -6.0 / 18.0);
        let wx = [far(1.0 - fx), near(1.0 - fx), near(fx), far(fx)];
        let wy = [far(1.0 - fy), near(1.0 - fy), near(fy), far(fy)];
        const FACTOR: f32 = 1.0 / 255.0;
        let mut sum = F4::splat(0.0);
        let mut y = cy + -1.5;
        for wy in wy {
            let ty = Self::repeat(y, self.h, self.inv_h);
            let mut x = cx + -1.5;
            for wx in wx {
                let tx = Self::repeat(x, self.w, self.inv_w);
                let p = F4::from_u8(&self.gather(tx, ty)).mul(F4::splat(FACTOR));
                sum = F4::splat(wx * wy).mul(p).add(sum);
                x += 1.0;
            }
            y += 1.0;
        }
        sum.max(F4::splat(0.0)).min(F4::splat(1.0))
    }
}

/// `scale_1_float` by `opacity` (below 1), then `source_over_rgba` and `store_8888` of the f32
/// premultiplied colour `src` onto the pixel `dst`.
fn over_f32(dst: &mut [u8], src: F4, opacity: f32) {
    let src = if opacity != 1.0 {
        src.mul(F4::splat(opacity))
    } else {
        src
    };
    let ia = F4::splat(1.0 - src.to_array()[3]);
    let v = F4::from_u8(&[dst[0], dst[1], dst[2], dst[3]])
        .mul(F4::splat(1.0 / 255.0))
        .mul(ia)
        .add(src)
        .mul(F4::splat(255.0));
    dst.copy_from_slice(&F4::pack4([v; 4])[..4]);
}

/// The grain fill without tiny-skia's pipeline when the pattern lands on whole pixels unscaled
/// (the usual case): tiny-skia then samples the tile's nearest pixel and blends in f32 (its
/// high precision pipeline), which this does the same way, per pixel, an order of magnitude
/// faster. Only device rows `rows` when given. Returns false (nothing drawn) for any other
/// transform. A tile of one alpha everywhere, at opacity 1, blends through
/// [`fixed::over_const`](crate::simd::fixed::over_const): the same bytes, about half the work.
fn blit_tile(
    tile: &Tile,
    pattern: geom::Transform,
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
    let konst = tile.alpha.filter(|_| opacity == 1.0);
    let tile = &tile.pm;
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
            let s = &srow[sx * 4..(sx + n) * 4];
            match konst {
                Some(k) => crate::simd::fixed::over_const(run, s, k),
                None => blend_grain(run, s, opacity),
            }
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
/// Tiles kept in the cache, and turbulence images kept in theirs.
const TILE_CACHE_LEN: usize = 4;

type TileKey = [u32; 31];

/// A grain tile and, when every pixel has the same alpha and [`ConstAlpha`] takes it, that
/// alpha for [`blit_tile`]'s cheaper blend (Seedwall's grain: its matrix's alpha row is a
/// constant, the grain amount).
pub(crate) struct Tile {
    pub(crate) pm: geom::Pixmap,
    pub(crate) alpha: Option<ConstAlpha>,
}

/// What a turbulence image depends on: the source and the tile's size (the first 6 and last 5
/// words of a [`TileKey`], less the colour space): not the colour matrix, so grains that
/// differ only in amount or tint share it.
type TurbKey = [u32; 10];

thread_local! {
    static TILES: RefCell<Vec<(TileKey, Rc<Tile>)>> = const { RefCell::new(Vec::new()) };
    /// Premultiplied turbulence images of cached tiles, before the colour matrix: the costly
    /// part of a tile (the f64 turbulence at every pixel), kept so a grain with another
    /// matrix on the same source makes only the matrix and the sRGB step.
    static TURBS: RefCell<Vec<(TurbKey, Rc<Vec<u8>>)>> = const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
thread_local! {
    /// Turbulence images built on this thread (tests only).
    static TURB_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Empties this thread's tile and turbulence caches (tests only).
#[cfg(test)]
pub(crate) fn clear_tile_caches() {
    TILES.with(|c| c.borrow_mut().clear());
    TURBS.with(|c| c.borrow_mut().clear());
}

/// A thread's cache: key and value pairs, oldest first.
type Cache<K, V> = std::thread::LocalKey<RefCell<Vec<(K, Rc<V>)>>>;

fn turb_key(k: &TileKey) -> TurbKey {
    let mut t = [0u32; 10];
    t[..6].copy_from_slice(&k[..6]);
    t[6..].copy_from_slice(&k[26..30]);
    t
}

/// Looks `key` up in a cache of at most [`TILE_CACHE_LEN`] entries.
fn cached<K: PartialEq, V>(cache: &'static Cache<K, V>, key: &K) -> Option<Rc<V>> {
    cache.with(|c| {
        c.borrow()
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    })
}

/// Adds `v` under `key`, dropping the oldest entry past [`TILE_CACHE_LEN`].
fn remember<K, V>(cache: &'static Cache<K, V>, key: K, v: Rc<V>) {
    cache.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= TILE_CACHE_LEN {
            c.remove(0);
        }
        c.push((key, v));
    });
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

/// The grain tile, `tw` x `th` premultiplied sRGB pixels, from the cache or rendered. A cached
/// tile's turbulence is cached too ([`TURBS`]), so a tile for another matrix on the same
/// source and size skips the turbulence.
fn grain_tile(opts: &GrainOpts, tw: u32, th: u32, pool: &mut Pool) -> Result<Rc<Tile>, Error> {
    let cacheable = u64::from(tw) * u64::from(th) <= TILE_CACHE_PIXELS;
    let key = tile_key(opts, tw, th);
    if cacheable && let Some(t) = cached(&TILES, &key) {
        return Ok(t);
    }
    // Not from the pool: a cached tile outlives the render.
    let need = (tw as usize) * (th as usize) * 4;
    if !pool.fits(need) {
        return Err(Error::Size);
    }
    let mut pm = geom::Pixmap::new(tw, th).ok_or(Error::Size)?;
    if cacheable {
        let tk = turb_key(&key);
        let turb = match cached(&TURBS, &tk) {
            Some(t) => t,
            None => {
                let mut t = vec![0u8; need];
                turbulence_tile(opts, tw as usize, th as usize, &mut t);
                let t = Rc::new(t);
                remember(&TURBS, tk, t.clone());
                t
            }
        };
        pm.data_mut().copy_from_slice(&turb);
        finish_tile(opts, pm.data_mut());
    } else {
        render_tile(opts, &mut pm);
    }
    let tile = Rc::new(Tile {
        alpha: const_alpha(pm.data()),
        pm,
    });
    if cacheable {
        remember(&TILES, key, tile.clone());
    }
    Ok(tile)
}

/// The alpha every pixel of `data` has, if one, and [`ConstAlpha`] takes it.
fn const_alpha(data: &[u8]) -> Option<ConstAlpha> {
    let px = data.as_chunks::<4>().0;
    let a = px.first()?[3];
    px.iter()
        .all(|p| p[3] == a)
        .then(|| ConstAlpha::new(a))
        .flatten()
}

/// resvg's rendering of the tile: the turbulence over the tile's pixels (noise point = pixel /
/// scale, the tile is the stitch region), premultiplied, the colour matrix, then into sRGB.
fn render_tile(opts: &GrainOpts, tile: &mut geom::Pixmap) {
    let (tw, th) = (tile.width() as usize, tile.height() as usize);
    turbulence_tile(opts, tw, th, tile.data_mut());
    finish_tile(opts, tile.data_mut());
}

/// The tile's colour matrix, then into sRGB when the grain is in linearRGB.
fn finish_tile(opts: &GrainOpts, data: &mut [u8]) {
    layer::color_matrix(data, &opts.matrix);
    if opts.color_space == ColorSpace::Linear {
        layer::convert(data, &layer::tables().to_srgb);
    }
}

/// The tile's turbulence, premultiplied, into `data` (`tw` x `th` RGBA): [`render_tile`]'s
/// first step.
fn turbulence_tile(opts: &GrainOpts, tw: usize, th: usize, data: &mut [u8]) {
    #[cfg(test)]
    TURB_BUILDS.set(TURB_BUILDS.get() + 1);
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
    for y in 0..th {
        for x in 0..tw {
            let mut px = t.pixel(x as f64 / sx, y as f64 / sy, x as f64, y as f64, &p);
            layer::multiply(&mut px);
            let i = (y * tw + x) * 4;
            data[i..i + 4].copy_from_slice(&px);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::oracle::{Own, OwnMut};
    use tiny_skia as ts;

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

    /// The fused matrix and `k1` step, memoised where it can be, gives the bytes of the two in
    /// turn pixel by pixel: turbulence pixels premultiplied and not, shapes opaque and soft,
    /// matrices reading no colour channel, one (memoised) or several, opacities 0 to 1.
    #[test]
    fn matrix_k1_is_the_matrix_then_k1() {
        let mut seed = 0x1234_5679u32;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        let n = 300_000;
        let mut turb = vec![0u8; n * 4];
        let mut src = vec![0u8; n * 4];
        for k in 0..n {
            let r = rnd().to_le_bytes();
            let a = if k % 2 == 0 { 255 } else { r[0] };
            src[k * 4..k * 4 + 4].copy_from_slice(&[a; 4]);
            let mut t = rnd().to_le_bytes();
            if k % 3 != 0 {
                for c in 0..3 {
                    t[c] = t[c].min(t[3]);
                }
            }
            turb[k * 4..k * 4 + 4].copy_from_slice(&t);
        }
        let seedwall = [
            2.4, 0.0, 0.0, 0.0, -0.7, 2.4, 0.0, 0.0, 0.0, -0.7, 2.4, 0.0, 0.0, 0.0, -0.7, 0.0, 0.0,
            0.0, 0.0, 0.08,
        ];
        let mut ms = vec![seedwall, [0.0; 20]];
        let mut m = seedwall;
        m[6] = 1.5;
        ms.push(m);
        let mut m = [0.0; 20];
        m[3] = 0.6;
        m[17] = -0.0;
        m[18] = 1.2;
        m[14] = 0.3;
        ms.push(m);
        for m in &ms {
            for k1 in [1.0, 0.63, 0.0] {
                let mut want = turb.clone();
                for (p, sp) in want
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(src.as_chunks::<4>().0)
                {
                    layer::color_matrix_pixel(p, m);
                    k1_pixel(k1, p, sp);
                }
                let mut got = turb.clone();
                matrix_k1(&mut got, &src, m, k1);
                assert!(got == want, "matrix {m:?} k1 {k1}");
            }
        }
    }

    /// Turbo renders noise layers it blurs none of as Exact does, whole and in strips, and
    /// keeps Fast's merge when one is blurred: over random scenes (one to three sources and
    /// layers, both kinds, stitched or not, matrices reading any channels, opacities, both
    /// colour spaces, shapes with soft alpha, fractional views).
    #[test]
    fn turbo_takes_exacts_merge_for_unblurred_noise_layers() {
        use crate::builder::SceneBuilder;
        use crate::cmd::{DrawOpts, NoiseLayer, NoiseSource, Paint, Region, Shape};
        use crate::render::{Quality, render, render_rows};
        let mut seed = 0x2545_f491u32;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            f64::from(seed) / f64::from(u32::MAX)
        };
        let mut routed = 0;
        for case in 0..60 {
            let (w, h) = (96 + (rnd() * 160.0) as u32, 64 + (rnd() * 120.0) as u32);
            let view = ((rnd() * 7.0 - 3.0) as f32, (rnd() * 5.0 - 2.0) as f32);
            let mut b = SceneBuilder::with_view(w, h, view.0, view.1);
            let full = Shape::Rect {
                x: -20.0,
                y: -20.0,
                w: w as f32 + 40.0,
                h: h as f32 + 40.0,
                rx: 0.0,
            };
            b.fill(
                full,
                Paint::Solid([0.2, 0.25, 0.4, 1.0]),
                DrawOpts::default(),
            );
            let sources: Vec<NoiseSource> = (0..1 + (rnd() * 3.0) as usize)
                .map(|_| NoiseSource {
                    kind: if rnd() < 0.5 {
                        NoiseKind::FractalNoise
                    } else {
                        NoiseKind::Turbulence
                    },
                    base_frequency: [(0.01 + rnd()) as f32, (0.01 + rnd()) as f32],
                    octaves: 1 + (rnd() * 3.0) as u32,
                    seed: (rnd() * 100.0) as i32 - 20,
                    stitch: rnd() < 0.6,
                })
                .collect();
            let layers: Vec<NoiseLayer> = (0..1 + (rnd() * 3.0) as usize)
                .map(|_| {
                    let mut matrix = [0f32; 20];
                    for v in matrix.iter_mut() {
                        if rnd() < 0.3 {
                            *v = (rnd() * 4.0 - 1.5) as f32;
                        }
                    }
                    NoiseLayer {
                        source: (rnd() * sources.len() as f64) as u32 % sources.len() as u32,
                        matrix,
                        opacity: (0.2 + rnd()).min(1.0) as f32,
                        blur: [0.0, 0.0, 0.0, 0.8, 1.6, 3.0][(rnd() * 6.0) as usize % 6],
                    }
                })
                .collect();
            let region = Region {
                x: (rnd() * 30.0 - 10.0) as f32,
                y: (rnd() * 30.0 - 10.0) as f32,
                w: (w as f64 * (0.5 + rnd() * 0.7)) as f32,
                h: (h as f64 * (0.5 + rnd() * 0.7)) as f32,
            };
            let unblurred = layers.iter().all(|l| l.blur < 2.0);
            let opts = NoiseLayersOpts {
                sources,
                layers,
                region,
                color_space: if rnd() < 0.7 {
                    ColorSpace::Linear
                } else {
                    ColorSpace::Srgb
                },
                opacity: (0.3 + rnd()).min(1.0) as f32,
            };
            let (cx, cy) = ((rnd() * w as f64) as f32, (rnd() * h as f64) as f32);
            let (rx, ry) = ((20.0 + rnd() * 80.0) as f32, (20.0 + rnd() * 60.0) as f32);
            let alpha = (0.3 + rnd() * 0.7) as f32;
            b.noise_layers(opts, |b| {
                b.fill(
                    Shape::Ellipse { cx, cy, rx, ry },
                    Paint::Solid([1.0, 1.0, 1.0, alpha]),
                    DrawOpts::default(),
                );
            });
            let cmds = b.finish();
            let cut = (h / 3, h / 3 + 1 + (rnd() * f64::from(h / 2)) as u32);
            let turbo = render(&cmds, Quality::Turbo, &[]).unwrap().rgba;
            let turbo_rows = render_rows(&cmds, Quality::Turbo, &[], cut).unwrap().rgba;
            ROUTE_UNBLURRED.set(false);
            let unrouted = render(&cmds, Quality::Turbo, &[]).unwrap().rgba;
            ROUTE_UNBLURRED.set(true);
            if unblurred {
                let exact = render(&cmds, Quality::Exact, &[]).unwrap().rgba;
                let exact_rows = render_rows(&cmds, Quality::Exact, &[], cut).unwrap().rgba;
                assert!(turbo == exact, "case {case}");
                assert!(turbo_rows == exact_rows, "case {case} rows {cut:?}");
                routed += 1;
            } else {
                assert!(turbo == unrouted, "case {case}");
            }
        }
        assert!(
            (10..=50).contains(&routed),
            "{routed} of 60 cases unblurred"
        );
    }

    /// Seedwall's grain at `amount` (its colour matrix's alpha row), 256 x 256 pixel tiles.
    fn seedwall_grain(amount: f32) -> GrainOpts {
        let mut matrix = [0.0; 20];
        for c in 0..3 {
            matrix[c * 5 + c] = 2.4;
            matrix[c * 5 + 4] = -0.7;
        }
        matrix[19] = amount;
        GrainOpts {
            source: crate::cmd::NoiseSource {
                kind: NoiseKind::FractalNoise,
                base_frequency: [0.85, 0.85],
                octaves: 2,
                seed: 3,
                stitch: true,
            },
            matrix,
            tile_w: 256.0,
            tile_h: 256.0,
            color_space: ColorSpace::Linear,
            opacity: 1.0,
        }
    }

    /// Two grains that differ only in their colour matrix (Seedwall's grain amount) share one
    /// turbulence build, and each tile is the bytes an uncached build gives: the turbulence,
    /// the matrix, then sRGB. A tile whose alpha is one value everywhere says so.
    #[test]
    fn grain_tiles_share_their_turbulence_across_matrices() {
        clear_tile_caches();
        let mut pool = Pool::default();
        // Turbulence images `grain_tile` builds (the reference builds below are not counted).
        let builds = std::cell::Cell::new(0);
        let mut tile_of = |opts: &GrainOpts, w: u32, h: u32| {
            let before = TURB_BUILDS.get();
            let t = grain_tile(opts, w, h, &mut pool).unwrap();
            builds.set(builds.get() + TURB_BUILDS.get() - before);
            t
        };
        for amount in [0.04f32, 0.1, 0.04, 0.3] {
            let opts = seedwall_grain(amount);
            let tile = tile_of(&opts, 256, 256);
            let mut want = geom::Pixmap::new(256, 256).unwrap();
            render_tile(&opts, &mut want);
            assert!(tile.pm.data() == want.data(), "amount {amount}");
            let a = (amount * 255.0) as u8;
            assert!(want.data().as_chunks::<4>().0.iter().all(|p| p[3] == a));
            assert_eq!(
                tile.alpha.map(|k| k.alpha()),
                crate::simd::fixed::ConstAlpha::new(a).map(|k| k.alpha())
            );
        }
        assert_eq!(builds.get(), 1, "one turbulence for every amount");
        // Another tile size or source is its own turbulence.
        let mut other = seedwall_grain(0.04);
        other.source.seed = 4;
        tile_of(&other, 256, 256);
        tile_of(&seedwall_grain(0.04), 128, 128);
        assert_eq!(builds.get(), 3);
    }

    /// A tile whose alpha varies has no constant alpha, and the grain draws through `over`.
    #[test]
    fn varying_alpha_tiles_keep_the_general_blend() {
        clear_tile_caches();
        let mut opts = seedwall_grain(0.04);
        // Alpha from the noise's alpha channel: varies over the tile.
        opts.matrix[18] = 1.0;
        opts.matrix[19] = 0.0;
        let tile = grain_tile(&opts, 64, 64, &mut Pool::default()).unwrap();
        assert!(tile.alpha.is_none());
    }

    /// The grain's pattern fill as drawn before round 18: tiny-skia's `fill_rect` of the canvas
    /// with a Bicubic Repeat `Pattern` of the tile.
    fn ts_pattern_fill(
        pm: &mut ts::Pixmap,
        tile: &ts::Pixmap,
        pattern: ts::Transform,
        opacity: f32,
        canvas: (u32, u32),
        origin: (i32, i32),
    ) {
        let paint = ts::Paint {
            shader: ts::Pattern::new(
                tile.as_ref(),
                ts::SpreadMode::Repeat,
                ts::FilterQuality::Bicubic,
                opacity,
                pattern,
            ),
            anti_alias: true,
            ..ts::Paint::default()
        };
        if let Some(r) = ts::Rect::from_xywh(0.0, 0.0, canvas.0 as f32, canvas.1 as f32) {
            let t = ts::Transform::from_translate(-origin.0 as f32, -origin.1 as f32);
            pm.fill_rect(r, &paint, t, None);
        }
    }

    /// [`pattern_fill`] draws tiny-skia's bytes: random tiles (premultiplied, 1 to 40 pixels a
    /// side), pattern transforms (scales, rotations and skews: Bicubic; fractional and whole
    /// translates: Nearest), opacities, targets with and without an origin, and targets tiny-skia
    /// tiles (8191-pixel tiles, with the canvas across the seams).
    #[test]
    fn pattern_fill_matches_tiny_skia() {
        use crate::rng::Rng;
        let mut rng = Rng::new(17.0);
        let pixmap = |rng: &mut Rng, w: u32, h: u32| {
            let mut p = ts::Pixmap::new(w, h).unwrap();
            for px in p.data_mut().as_chunks_mut::<4>().0 {
                let a = (rng.next() * 256.0) as u8;
                let c = |rng: &mut Rng| (rng.next() * (f64::from(a) + 1.0)) as u8;
                *px = [c(rng), c(rng), c(rng), a];
            }
            p
        };
        let (mut bicubic, mut nearest) = (0, 0);
        for case in 0..400 {
            let (tw, th) = (
                1 + (rng.next() * 40.0) as u32,
                1 + (rng.next() * 40.0) as u32,
            );
            let tile = pixmap(&mut rng, tw, th);
            let (dw, dh, canvas, origin) = match case % 8 {
                7 => (8200, 3, (8200, 3), (0, 0)),
                6 => (3, 8200, (3, 8200), (0, 0)),
                5 => (40, 30, (60, 50), (-10, -7)),
                4 => (30, 20, (25, 30), (12, 4)),
                _ => (
                    1 + (case % 37) as u32,
                    1 + (case % 23) as u32,
                    (37, 23),
                    (0, 0),
                ),
            };
            let canvas = if case % 8 >= 6 {
                canvas
            } else {
                (canvas.0.max(dw), canvas.1.max(dh))
            };
            let r = |rng: &mut Rng, a: f64, b: f64| rng.range(a, b) as f32;
            let pattern = match case % 4 {
                0 => ts::Transform::from_translate(
                    r(&mut rng, -50.0, 50.0),
                    r(&mut rng, -50.0, 50.0),
                ),
                1 => ts::Transform::from_row(
                    r(&mut rng, 0.6, 1.6),
                    0.0,
                    0.0,
                    r(&mut rng, 0.6, 1.6),
                    r(&mut rng, -9.0, 9.0),
                    r(&mut rng, -9.0, 9.0),
                ),
                2 => ts::Transform::from_row(
                    r(&mut rng, 0.6, 1.6),
                    r(&mut rng, -0.5, 0.5),
                    r(&mut rng, -0.5, 0.5),
                    r(&mut rng, 0.6, 1.6),
                    r(&mut rng, -9.0, 9.0),
                    r(&mut rng, -9.0, 9.0),
                ),
                _ => ts::Transform::from_translate(
                    (rng.next() * 20.0).floor() as f32,
                    (rng.next() * 20.0).floor() as f32,
                ),
            };
            let opacity = if case % 3 == 0 {
                1.0
            } else {
                rng.next() as f32
            };
            let bg = pixmap(&mut rng, dw, dh);
            let mut want = bg.clone();
            ts_pattern_fill(&mut want, &tile, pattern, opacity, canvas, origin);
            let mut got = bg.clone();
            pattern_fill(
                &mut got.own_mut(),
                tile.as_ref().own(),
                pattern.own(),
                opacity,
                canvas,
                origin,
            );
            assert!(
                got.data() == want.data(),
                "case {case}: {tw}x{th} on {dw}x{dh} {pattern:?} {opacity} {origin:?}"
            );
            let inv = pattern
                .post_translate(-origin.0 as f32, -origin.1 as f32)
                .invert()
                .unwrap();
            if inv.is_translate() || inv.is_identity() {
                nearest += 1;
            } else {
                bicubic += 1;
            }
        }
        assert!(bicubic > 150 && nearest > 150, "{bicubic} {nearest}");
    }
}
