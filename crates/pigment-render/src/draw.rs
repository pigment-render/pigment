//! Fills and strokes: turns the decoded [`Shape`], [`Paint`] and [`StrokeStyle`] into tiny-skia
//! paths, shaders and strokes and draws them antialiased with source-over.
//!
//! The decoder checks only the format, so everything here tolerates well formed but degenerate
//! values (SVG's rules): a rect or ellipse with no area, an empty path, a stroke width of zero, a
//! gradient with no stops or a singular transform draws nothing. Colours, opacities and stop
//! offsets are clamped to 0..1. Nothing here panics: a path so large that tiny-skia's fill would
//! index past the pixmap (it numbers rows and sizes its coverage runs in `i32` from the path's
//! box, which wraps or saturates for a box reaching about 2^29 pixels out) draws nothing
//! ([`in_range`]). tiny-skia, and so resvg, panics on many such paths and draws wrong coverage
//! on the rest (one row of a 20-row rect, say); telling the two apart would take its own scan
//! conversion, so declining all of them is a deliberate deviation (docs/command-buffer.md, "Far
//! paths").

use crate::geom;

use crate::cmd::{
    Color, DrawOpts, FillRule, LineCap, Matrix, Paint, Segment, Shape, Spread, Stop, StrokeStyle,
};
use crate::profile::{self, Stage};
use crate::raster;
use crate::turbo_raster;

/// SVG's default `stroke-miterlimit`.
const MITER_LIMIT: f32 = 4.0;

/// An SVG-order matrix as a tiny-skia transform.
pub(crate) fn transform(m: &Matrix) -> geom::Transform {
    geom::Transform::from_row(m[0], m[1], m[2], m[3], m[4], m[5])
}

/// Fill `shape` with `paint`. `base` maps user space to device pixels before `opts.transform`.
pub(crate) fn fill(
    canvas: &mut geom::PixmapMut,
    shape: &Shape,
    paint: &Paint,
    opts: &DrawOpts,
    base: geom::Transform,
) {
    // Opened before the outline is built, so building it counts toward the draw's stage.
    let p = profile::span_top(|| Stage::Fill);
    let Some(ts) = full_transform(opts, base) else {
        return;
    };
    let cmd_paint = paint;
    if let &Shape::Ellipse { cx, cy, rx, ry } = shape
        && rx > 0.0
        && ry > 0.0
        && let Some(paint) = raster_paint(paint, opts.opacity, ts)
    {
        // In Turbo a small solid one (a star) goes straight from its arcs to its spans, with
        // the exact path's bytes, and a radial one fading at its rim (a glow, the core) is
        // shaded from a table of its paint at opacity 1, scaled per pixel: one table for every
        // glow (`crate::turbo_raster`).
        if turbo_raster::on() {
            let done = match &paint {
                raster::Paint::Solid(c) => turbo_raster::star(canvas, (cx, cy, rx, ry), ts, *c),
                raster::Paint::Radial(g) => {
                    let at_one = || match raster_paint(cmd_paint, 1.0, ts) {
                        Some(raster::Paint::Radial(g1)) => Some((g1, unit(opts.opacity))),
                        _ => None,
                    };
                    turbo_raster::ellipse(canvas, cx, cy, rx, ry, ts, g, at_one)
                }
                raster::Paint::Gradient(_) => false,
            };
            if done {
                // The device area of the ellipse's box, as near as the outline's (rotated or
                // skewed: the transform's determinant).
                profile::retag(&p, || {
                    area_stage((4.0 * rx * ry * (ts.sx * ts.sy - ts.kx * ts.ky)).abs())
                });
                return;
            }
        }
        if let Some(o) = raster::Outline::ellipse_within(
            cx,
            cy,
            rx,
            ry,
            ts,
            canvas.width(),
            canvas.height(),
            match paint {
                raster::Paint::Solid(_) => raster::MAX_SOLID_SIDE,
                raster::Paint::Radial(_) | raster::Paint::Gradient(_) => raster::MAX_RADIAL_SIDE,
            },
        ) {
            // An ellipse inside the pixmap with a solid paint, or a small one with a simple radial
            // paint: tiny-skia's bytes without its general pipeline (`crate::raster`). In Turbo a
            // solid one `star` declined (a degenerate arc) keeps them by `dot`.
            profile::retag(&p, || area_stage(o.area));
            if let raster::Paint::Solid(c) = paint
                && turbo_raster::on()
                && turbo_raster::dot(canvas, &o, c)
            {
                return;
            }
            raster::fill(canvas, &o, &paint);
            return;
        }
    }
    if let &Shape::Rect { x, y, w, h, rx } = shape
        && rx.max(0.0) == 0.0
        && let Some(rect) = geom::Rect::from_xywh(x, y, w, h)
        && raster::covers(rect, ts, canvas.width(), canvas.height())
        && near(rect, ts)
        && let Some(mine) = raster_paint(paint, opts.opacity, ts)
    {
        // A rect over the whole canvas (the nebula's sky, a mask's white): tiny-skia's bytes,
        // every pixel at full coverage (`crate::raster::fill_cover`, `fill_cover_solid`). A rect
        // reaching past `PAIR_EXTENT` takes the general fill, which (as tiny-skia's) drops one
        // reaching about 5.4e8 pixels out.
        match mine {
            raster::Paint::Radial(g) => {
                if !(turbo_raster::on() && turbo_raster::fill_cover(canvas, &g, None)) {
                    raster::fill_cover(canvas, &g, None)
                }
            }
            raster::Paint::Gradient(g) => crate::gradient::fill_cover(canvas, &g),
            raster::Paint::Solid(c) => raster::fill_cover_solid(canvas, c),
        }
        return;
    }
    let Some(path) = path_near(shape, ts, canvas.height(), 2.0) else {
        return;
    };
    // `None` only where tiny-skia's shader draws nothing (or, for one degenerate gradient, where
    // tiny-skia panics: docs/command-buffer.md, "Paints tiny-skia cannot make").
    let Some(mine) = raster_paint(paint, opts.opacity, ts) else {
        return;
    };
    profile::retag(&p, || path_stage(&path, ts));
    // `mine` paints an untiled pixmap (and every tile of a solid); on a pixmap tiny-skia tiles,
    // `tiled` builds each tile's gradient moved to it, and a tile whose paint is `None` is skipped.
    fill_path(
        canvas,
        &path,
        &mine,
        &mut tiled(paint, opts.opacity, ts),
        even_odd(shape),
        ts,
    );
}

/// For [`fill_path`] on a tiled pixmap: `paint` at `opacity` for each tile, its gradient moved as
/// tiny-skia moves the shader (by the fill's transform `ts`, then the tile moves so far).
fn tiled(
    paint: &Paint,
    opacity: f32,
    ts: geom::Transform,
) -> impl FnMut(&[geom::Transform]) -> Option<raster::Paint> {
    let mut all = Vec::new();
    move |moves| {
        all.clear();
        if !ts.is_identity() {
            all.push(ts);
        }
        all.extend_from_slice(moves);
        let hair = Hair {
            opacity: None,
            moves: &all,
        };
        own_paint(paint, opacity, ts, Some(hair))
    }
}

/// tiny-skia's anti-aliased `fill_path` of `path` (user space) under `ts`, drawn by
/// `crate::raster::fill_path` with `mine` (and `tile_paint` per tile of a pixmap over 8191 pixels
/// a side), except that a path it would walk past the pixmap with draws nothing (see
/// [`in_range`]). The steps it takes for a transform are taken here (the path moved to device
/// space, then filled with the identity), so the bytes are its own.
fn fill_path(
    canvas: &mut geom::PixmapMut,
    path: &geom::Path,
    mine: &raster::Paint,
    tile_paint: &mut dyn FnMut(&[geom::Transform]) -> Option<raster::Paint>,
    even_odd: bool,
    ts: geom::Transform,
) {
    let moved;
    let path = if ts.is_identity() {
        path
    } else {
        let Some(p) = path.clone().transform(ts) else {
            return;
        };
        moved = p;
        &moved
    };
    if !in_range(path.bounds(), canvas.width(), canvas.height()) {
        return;
    }
    raster::fill_path(canvas, path, even_odd, mine, tile_paint);
}

/// tiny-skia's largest tile side: it fills a wider or taller pixmap one tile at a time.
const TILE: u32 = 8191;

/// Whether tiny-skia's anti-aliased fill of a device-space path with bounds `b` on a `w` x `h`
/// pixmap stays on it. From the path's box, rounded out to `i32`, it numbers supersampled rows
/// (four per pixel) and sizes its coverage runs. A box reaching about 2^29 pixels above or below
/// the pixmap wraps the row numbers, and the walk starts or stops on the wrong row: past the
/// pixmap's bottom it panics (an index past the pixmap in `lowp::load_dst`, a trap in WASM), and
/// on the pixmap it walks edges from rows they do not start on (a panic in `AlphaRuns`). A box
/// wider than `i32::MAX` has its width saturated, so its runs can end short of spans on the
/// pixmap (a panic in `AlphaRuns` too). Its steps are copied: the tiles, each with the path
/// moved onto it (the bounds move as the points do, since rounding is monotonic), the box
/// (`round_out`), the clip, the shift and the clamp to the tile. `false` when on some tile the
/// wrapped rows differ from the true ones (and do not end the fill before the walk), or the box
/// ends left of the path on the tile. This is wider than "tiny-skia would panic": a wrapped walk
/// whose stale edges stay on the runs, or a saturated box whose spans on the pixmap's rows stay
/// left of its end, draws (wrong coverage, or the right pixels) where this declines
/// (`tests/r_robust.rs`, `far_*`). Exactness would need tiny-skia's edge builder and walk.
pub(crate) fn in_range(b: geom::Rect, w: u32, h: u32) -> bool {
    let tiled = w > TILE || h > TILE;
    let (mut l, mut t, mut r, mut bt) = (b.left(), b.top(), b.right(), b.bottom());
    let mut y = 0;
    while y < h {
        let th = if tiled { (h - y).min(TILE) } else { h };
        let mut x = 0;
        while x < w {
            let tw = if tiled { (w - x).min(TILE) } else { w };
            let (dx, dy) = (x as f32, y as f32);
            [l, r] = [l, r].map(|v| v + -dx);
            [t, bt] = [t, bt].map(|v| v + -dy);
            if !tile_in_range(l, t, r, bt, tw, th) {
                return false;
            }
            [l, r] = [l, r].map(|v| v + dx);
            [t, bt] = [t, bt].map(|v| v + dy);
            x += tw;
        }
        y += th;
    }
    true
}

/// The largest `i32` an `f32` holds exactly: tiny-skia's float to int casts saturate here.
const SATURATE: f32 = 2_147_483_520.0;

/// One tile of [`in_range`]: `scan::path_aa::fill_path` and `scan::path::fill_path_impl`.
fn tile_in_range(l: f32, t: f32, r: f32, b: f32, tw: u32, th: u32) -> bool {
    let Some(ir) =
        geom::Rect::from_ltrb(l.floor(), t.floor(), r.ceil(), b.ceil()).and_then(|r| r.round_out())
    else {
        return true;
    };
    let Some(clip) = geom::IntRect::from_xywh(0, 0, tw, th) else {
        return true;
    };
    // Off the tile: nothing is walked. (A tile is at most 8191 pixels, so neither the fallback
    // for boxes past 8191 nor the 32767 clip limit applies.)
    if ir.intersect(&clip).is_none() {
        return true;
    }
    // The box's width saturates at `i32::MAX`, which can end it short of the path's right edge
    // on the tile: the walk's coverage runs, as wide as the box, then end before spans reaching
    // past it (an index past them in `AlphaRuns`). As `round_out` rounds the right edge.
    let right = r.ceil().clamp(-SATURATE, SATURATE) as i32;
    if ir.right() < right.min(tw as i32) {
        return false;
    }
    let contained = ir.x() >= 0 && ir.y() >= 0 && clip.contains(&ir);
    let rows = (th << 2) as i32;
    // The rows walked: from the first to the last (tiny-skia shifts in `i32`, which wraps).
    let walk = |start: i64, stop: i64| {
        if contained {
            (start, stop)
        } else {
            (start.max(0), stop.min(i64::from(rows)))
        }
    };
    let wrapped = walk(
        i64::from(ir.y().wrapping_shl(2)),
        i64::from(ir.bottom().wrapping_shl(2)),
    );
    // A negative row ends the fill before the walk.
    wrapped.0 < 0
        || wrapped.1 < 0
        || wrapped == walk(i64::from(ir.y()) << 2, i64::from(ir.bottom()) << 2)
}

/// The farthest device coordinate (pixels) of a rect [`fill_pair`] draws: 2^24, far inside where
/// tiny-skia's fill of a covering rect still covers every pixel (up to about 5.4e8, measured);
/// `fill_pair_matches_two_fills` checks at and past it.
const PAIR_EXTENT: f32 = (1 << 24) as f32;

/// Whether `rect`'s device extents under `ts` (a scale and translate, mapped as
/// `crate::raster::covers` maps them) are all within [`PAIR_EXTENT`] pixels: past it, a
/// covering rect is left to the general anti-aliased fill, which drops a rect reaching about
/// 5.4e8 pixels out (`crate::raster::fill_cover` would not know).
fn near(rect: geom::Rect, ts: geom::Transform) -> bool {
    let ends = [
        rect.left() * ts.sx + ts.tx,
        rect.right() * ts.sx + ts.tx,
        rect.top() * ts.sy + ts.ty,
        rect.bottom() * ts.sy + ts.ty,
    ];
    ends.iter().all(|v| v.abs() <= PAIR_EXTENT)
}

/// Fill `under`, then `over`, in one pass when that gives the same bytes, and say whether it
/// did (else nothing is drawn): `under` an opaque solid square-cornered rect and `over` a
/// radial rect that [`fill`] draws with `crate::raster::fill_cover`, both covering the canvas
/// (a background and the sky over it). Under such a fill every pixel holds its colour (tiny-skia
/// covers each pixel fully and writes the opaque colour), so `over` is drawn onto that colour
/// without reading the canvas.
pub(crate) fn fill_pair(
    canvas: &mut geom::PixmapMut,
    under: (&Shape, &Paint, &DrawOpts),
    over: (&Shape, &Paint, &DrawOpts),
    base: geom::Transform,
) -> bool {
    let _p = profile::span_top(|| Stage::Fill);
    let (w, h) = (canvas.width(), canvas.height());
    // The transform of a square-cornered rect that covers the canvas.
    let covering = |shape: &Shape, opts: &DrawOpts| {
        let &Shape::Rect {
            x,
            y,
            w: rw,
            h: rh,
            rx,
        } = shape
        else {
            return None;
        };
        let ts = full_transform(opts, base)?;
        let rect = geom::Rect::from_xywh(x, y, rw, rh)?;
        (rx.max(0.0) == 0.0 && raster::covers(rect, ts, w, h) && near(rect, ts)).then_some(ts)
    };
    let Paint::Solid(c) = under.1 else {
        return false;
    };
    let Some(u) = covering(under.0, under.2)
        .and_then(|_| color(c, unit(under.2.opacity)))
        .filter(|u| u.is_opaque())
    else {
        return false;
    };
    let Some(ts) = covering(over.0, over.2) else {
        return false;
    };
    let Some(raster::Paint::Radial(g)) = raster_paint(over.1, over.2.opacity, ts) else {
        return false;
    };
    // Opaque: premultiplying changes nothing.
    let u = u.to_color_u8();
    if !(turbo_raster::on() && turbo_raster::fill_cover(canvas, &g, Some(u))) {
        raster::fill_cover(canvas, &g, Some(u));
    }
    true
}

/// `paint` at `opacity` for `crate::raster`, drawn with `ts`: the shader tiny-skia makes (`ts_paint`),
/// as `crate::raster` or `crate::gradient` copies it (a solid colour, any linear or radial
/// gradient). `None` exactly when `ts_paint` is `None` or tiny-skia's shader draws nothing.
fn raster_paint(paint: &Paint, opacity: f32, ts: geom::Transform) -> Option<raster::Paint> {
    own_paint(paint, opacity, ts, None)
}

/// How [`own_paint`] makes a hairline's paint: as tiny-skia's `stroke_path` changes it.
#[derive(Copy, Clone)]
struct Hair<'a> {
    /// `Shader::apply_opacity` of the thin-stroke coverage, after the shader is made: each
    /// colour's alpha (a gradient's stops, or the solid colour) times it.
    opacity: Option<f32>,
    /// `Shader::transform`s of a tiled pixmap (the fill's transform, then the tile's moves),
    /// each `post_concat`ed onto the gradient's transform in turn; the shader is then drawn
    /// with the identity. Empty: drawn with the fill's transform, as a fill is.
    moves: &'a [geom::Transform],
}

/// [`raster_paint`], or (`hair`) a hairline's paint, which is never `crate::raster::Radial`.
fn own_paint(
    paint: &Paint,
    opacity: f32,
    ts: geom::Transform,
    hair: Option<Hair>,
) -> Option<raster::Paint> {
    use crate::gradient::{self, INLINE_STOPS, Shader};
    let opacity = unit(opacity);
    if opacity == 0.0 {
        return None;
    }
    let hair_opacity = hair.and_then(|h| h.opacity);
    let finish = |mut c: geom::Color| {
        if let Some(o) = hair_opacity {
            c.apply_opacity(o);
        }
        raster::Paint::Solid(c)
    };
    // The gradient transform and the transform it is drawn with.
    let place = |gt: geom::Transform| match hair {
        Some(h) if !h.moves.is_empty() => (
            h.moves.iter().fold(gt, |a, m| a.post_concat(*m)),
            geom::Transform::identity(),
        ),
        _ => (gt, ts),
    };
    // The stops on the stack, or past `INLINE_STOPS` on the heap.
    let (mut small, mut big) = ([(0f32, geom::Color::TRANSPARENT); INLINE_STOPS], Vec::new());
    // The gradient's geometry: a linear one's ends, or a radial one's focus, centre and radius.
    let (list, geometry, spread, gt, device) = match paint {
        Paint::Solid(c) => return Some(finish(color(c, opacity)?)),
        Paint::Linear {
            x1,
            y1,
            x2,
            y2,
            spread,
            transform: t,
            stops,
        } => {
            let (list, last) = own_stops(stops, opacity, &mut small, &mut big)?;
            if x1 == x2 && y1 == y2 {
                // SVG: a zero length vector paints the last stop's colour.
                return Some(finish(last));
            }
            let (gt, device) = place(gradient_transform(t)?);
            let ends = (
                geom::Point::from_xy(*x1, *y1),
                geom::Point::from_xy(*x2, *y2),
                None,
            );
            (list, ends, *spread, gt, device)
        }
        Paint::Radial {
            cx,
            cy,
            r,
            fx,
            fy,
            spread,
            transform: t,
            stops,
        } => {
            let (list, last) = own_stops(stops, opacity, &mut small, &mut big)?;
            if *r <= 0.0 {
                // SVG: a zero radius paints the last stop's colour.
                return Some(finish(last));
            }
            let (focus, centre) = (
                geom::Point::from_xy(*fx, *fy),
                geom::Point::from_xy(*cx, *cy),
            );
            let (gt, device) = place(gradient_transform(t)?);
            // The simple radial (focus on the centre, pad, a few stops) has its own faster copy.
            if hair.is_none()
                && *spread == Spread::Pad
                && stops.len() <= raster::MAX_STOPS
                && let Some(g) = raster::Radial::new(focus, centre, *r, gt, list, device)
            {
                return Some(raster::Paint::Radial(g));
            }
            (list, (focus, centre, Some(*r)), *spread, gt, device)
        }
    };
    let mode = spread;
    let make = |l: &[(f32, geom::Color)]| match geometry {
        (p1, p2, None) => gradient::linear(p1, p2, l, mode, gt, device),
        (focus, centre, Some(r)) => gradient::radial(focus, centre, r, l, mode, gt, device),
    };
    let Some(o) = hair_opacity else {
        return Some(match make(list)? {
            Shader::Solid(c) => raster::Paint::Solid(c),
            Shader::Gradient(g) => raster::Paint::Gradient(g),
        });
    };
    // `apply_opacity` scales a gradient's stops. For a solid the factory makes, scaling first
    // is the same, except for the average a degenerate reflected or repeated linear gradient
    // paints: tiny-skia scales that after averaging, so it is made again from the stops as
    // they were.
    for s in list.iter_mut() {
        s.1.apply_opacity(o);
    }
    Some(match make(list)? {
        Shader::Gradient(g) => raster::Paint::Gradient(g),
        Shader::Solid(_) if matches!(paint, Paint::Linear { .. }) && spread != Spread::Pad => {
            let (mut small, mut big) =
                ([(0f32, geom::Color::TRANSPARENT); INLINE_STOPS], Vec::new());
            let stops = match paint {
                Paint::Linear { stops, .. } => stops,
                _ => return None,
            };
            let (list, _) = own_stops(stops, opacity, &mut small, &mut big)?;
            match make(list)? {
                Shader::Solid(c) => finish(c),
                Shader::Gradient(g) => raster::Paint::Gradient(g),
            }
        }
        Shader::Solid(c) => raster::Paint::Solid(c),
    })
}

/// `stops` as `ts_stops` makes them (clamped colours with `opacity`, offsets made
/// non-decreasing), in `small` (or `big`, when there are more), and the last stop's colour.
/// `None` when there are none, or a colour is not valid (as `ts_stops`).
fn own_stops<'a>(
    stops: &[Stop],
    opacity: f32,
    small: &'a mut [(f32, geom::Color); crate::gradient::INLINE_STOPS],
    big: &'a mut Vec<(f32, geom::Color)>,
) -> Option<(&'a mut [(f32, geom::Color)], geom::Color)> {
    let list = match small.get_mut(..stops.len()) {
        Some(l) => l,
        None => {
            big.resize(stops.len(), (0.0, geom::Color::TRANSPARENT));
            &mut big[..]
        }
    };
    let last = color(&stops.last()?.color, opacity)?;
    let mut prev = 0.0f32;
    for (slot, s) in list.iter_mut().zip(stops) {
        prev = unit(s.offset).max(prev);
        *slot = (prev, color(&s.color, opacity)?);
    }
    Some((list, last))
}

/// Stroke `shape` with `paint`. The fill rule of a path is ignored.
pub(crate) fn stroke(
    canvas: &mut geom::PixmapMut,
    shape: &Shape,
    paint: &Paint,
    style: &StrokeStyle,
    opts: &DrawOpts,
    base: geom::Transform,
) {
    let p = profile::span_top(|| Stage::Fill);
    let Some(ts) = full_transform(opts, base) else {
        return;
    };
    let Some(stroke) = stroke_style(style) else {
        return;
    };
    let dash = dash(&style.dash, style.dash_offset);
    // An undashed hairline in a strip: only its contours near the strip's rows (a segment and its
    // cap reach a pixel or two past its points).
    let near = dash.is_none() && hairline(stroke.width, ts).is_some();
    let Some(path) = (if near {
        path_near(shape, ts, canvas.height(), 4.0)
    } else {
        path(shape)
    }) else {
        return;
    };
    profile::retag(&p, || path_stage(&path, ts));
    // tiny-skia's `stroke_path`: dash, then a hairline, or an outline filled.
    let res_scale = ts.resolution_scale();
    if let Some(coverage) = hairline(stroke.width, ts) {
        hair(
            canvas,
            &path,
            dash.as_ref(),
            res_scale,
            coverage,
            paint,
            style.cap,
            opts,
            ts,
        );
        return;
    }
    // The outline is `crate::stroke`'s (tiny-skia's points), which skips one the fill would
    // draw nothing of.
    let Some(outline) = crate::stroke::outline(
        &path,
        dash.as_ref(),
        &stroke,
        ts,
        res_scale,
        canvas.width(),
        canvas.height(),
        // A strip render's canvas: contours off its rows are not stroked.
        canvas.height() <= TILE && crate::raster::Uncut::get(canvas.height()).is_some(),
    ) else {
        return;
    };
    let Some(mine) = raster_paint(paint, opts.opacity, ts) else {
        return;
    };
    // As in `fill`: `mine` for an untiled pixmap or a solid, `tiled` for each tile's gradient.
    let tile_paint = &mut tiled(paint, opts.opacity, ts);
    fill_path(canvas, &outline, &mine, tile_paint, false, ts);
}

/// The hairline branch of tiny-skia's `stroke_path` for `path` (user space) with `paint`, its
/// coverage `coverage` (the stroke's mapped width, at most a pixel): `path` dashed, its paint's
/// colours scaled as tiny-skia scales them for a coverage under 1, the path and the shader moved
/// to device space (and onto each 8191-pixel tile of a larger pixmap, as `DrawTiler` moves
/// them), then drawn by `crate::hairline`. A paint is `None` only where tiny-skia's shader
/// draws nothing.
#[allow(clippy::too_many_arguments)]
fn hair(
    canvas: &mut geom::PixmapMut,
    path: &geom::Path,
    dash: Option<&crate::dash::Dash>,
    res_scale: f32,
    coverage: f32,
    paint: &Paint,
    cap: LineCap,
    opts: &DrawOpts,
    ts: geom::Transform,
) -> Option<()> {
    use crate::hairline::{self, Shade};
    let dashed;
    let path = match dash {
        Some(d) => {
            let verbs = &mut Vec::new();
            crate::stroke::verbs_of(path, verbs);
            let points = path.points();
            dashed = crate::dash::dash(crate::stroke::Verbs { verbs, points }, d, res_scale)?
                .finish()?;
            &dashed
        }
        None => path,
    };
    // tiny-skia's pre-scaled coverage (`(coverage * 256) as i32`, then `(255 * scale) >> 8`).
    let opacity =
        (coverage != 1.0).then(|| ((255 * (coverage * 256.0) as i32) >> 8) as f32 / 255.0);
    let moved;
    let path = if ts.is_identity() {
        path
    } else {
        moved = path.clone().transform(ts)?;
        &moved
    };
    let (w, h) = (canvas.width(), canvas.height());
    let px = canvas.data_mut().as_chunks_mut::<4>().0;
    let draw = |px: &mut [[u8; 4]], path: &geom::Path, tile, mine: Option<raster::Paint>| {
        let shade = match &mine {
            Some(raster::Paint::Solid(c)) => Shade::solid(*c),
            Some(raster::Paint::Gradient(g)) => Shade::Gradient(g),
            _ => return,
        };
        hairline::stroke(px, w, tile, path, cap, &shade);
    };
    if w <= TILE && h <= TILE {
        let mine = own_paint(
            paint,
            opts.opacity,
            ts,
            Some(Hair {
                opacity,
                moves: &[],
            }),
        );
        draw(px, path, (0, 0, w, h), mine);
        return Some(());
    }
    // `DrawTiler`: the path and the shader moved onto each tile and back, by rows.
    let mut moves = Vec::new();
    if !ts.is_identity() {
        moves.push(ts);
    }
    let mut owned = path.clone();
    for y in (0..h).step_by(TILE as usize) {
        for x in (0..w).step_by(TILE as usize) {
            let to = geom::Transform::from_translate(-(x as f32), -(y as f32));
            owned = owned.transform(to)?;
            moves.push(to);
            let hair = Hair {
                opacity,
                moves: &moves,
            };
            let mine = own_paint(paint, opts.opacity, ts, Some(hair));
            let tile = (x, y, (w - x).min(TILE), (h - y).min(TILE));
            draw(px, &owned, tile, mine);
            let back = geom::Transform::from_translate(x as f32, y as f32);
            owned = owned.transform(back)?;
            moves.push(back);
        }
    }
    Some(())
}

/// tiny-skia's `treat_as_hairline` for an anti-aliased stroke of positive width: the stroke's
/// coverage (the average of the width mapped by `ts` without its translation, both ways) when
/// both are at most a pixel, else `None`.
fn hairline(width: f32, mut ts: geom::Transform) -> Option<f32> {
    let fast_len = |p: geom::Point| {
        let (x, y) = (p.x.abs(), p.y.abs());
        let (x, y) = if x < y { (y, x) } else { (x, y) };
        x + y * 0.5
    };
    ts.tx = 0.0;
    ts.ty = 0.0;
    let mut points = [
        geom::Point::from_xy(width, 0.0),
        geom::Point::from_xy(0.0, width),
    ];
    ts.map_points(&mut points);
    let (len0, len1) = (fast_len(points[0]), fast_len(points[1]));
    (len0 <= 1.0 && len1 <= 1.0).then_some((len0 + len1) * 0.5)
}

/// The profile stage of a top-level path: `Stars` when its device box is small.
fn path_stage(path: &geom::Path, ts: geom::Transform) -> Stage {
    let area = path
        .bounds()
        .transform(ts)
        .map_or(0.0, |r| r.width() * r.height());
    area_stage(area)
}

/// The profile stage of a top-level path with a device box of `area` pixels.
fn area_stage(area: f32) -> Stage {
    if area < profile::SMALL_PATH_PX {
        Stage::Stars
    } else {
        Stage::Fill
    }
}

/// A device-space box holding every pixel a fill (`stroke` `None`) or stroke of `shape` can touch,
/// before antialiasing. Conservative: control points bound curves, and a stroke grows the box by
/// half its width times the miter limit (which covers joins and square caps). `None` when the
/// shape draws nothing.
pub(crate) fn bounds(
    shape: &Shape,
    stroke: Option<&StrokeStyle>,
    opts: &DrawOpts,
    base: geom::Transform,
) -> Option<geom::Rect> {
    let ts = full_transform(opts, base)?;
    let mut r = path(shape)?.bounds();
    if let Some(s) = stroke {
        if s.width <= 0.0 {
            return None;
        }
        let e = s.width / 2.0 * MITER_LIMIT;
        r = r.outset(e, e)?;
    }
    r.transform(ts)
}

/// `base * opts.transform`, or `None` when it is singular or not finite (nothing would show).
pub(crate) fn full_transform(opts: &DrawOpts, base: geom::Transform) -> Option<geom::Transform> {
    let ts = match &opts.transform {
        Some(m) => base.pre_concat(transform(m)),
        None => base,
    };
    invertible(ts).then_some(ts)
}

/// Finite with a finite inverse. tiny-skia's `invert` alone is not enough: for a scale-translate
/// matrix with a zero scale it returns an infinite inverse instead of `None`.
pub(crate) fn invertible(ts: geom::Transform) -> bool {
    ts.is_finite() && ts.invert().is_some_and(|inv| inv.is_finite())
}

/// Whether `shape` fills by the even-odd rule (else non-zero).
fn even_odd(shape: &Shape) -> bool {
    matches!(
        shape,
        Shape::Path {
            fill_rule: FillRule::EvenOdd,
            ..
        }
    )
}

/// The outline of `shape` in user space, or `None` when it has nothing to draw.
/// `path(shape)` for a strip render's canvas `h` rows high (`crate::raster::Uncut` set): a path's
/// contours (each from its move) whose points, mapped by `ts`, lie wholly `reach` rows or more above
/// or below the canvas are left out, so they are not built, mapped or walked. A fill's or a
/// hairline's pixels lie within a row or two of its points (a curve within its points' hull), so
/// such a contour adds nothing on the strip's rows. Anywhere else, the whole path.
fn path_near(shape: &Shape, ts: geom::Transform, h: u32, reach: f32) -> Option<geom::Path> {
    let Shape::Path { ref segments, .. } = *shape else {
        return path(shape);
    };
    if h > TILE || crate::raster::Uncut::get(h).is_none() {
        return path(shape);
    }
    let (lo, hi) = (-reach, h as f32 + reach);
    let row = |x: f32, y: f32| ts.ky * x + ts.sy * y + ts.ty;
    // Each contour: its first segment and whether it can reach the canvas's rows.
    let mut keep = Vec::new();
    let (mut start, mut y0, mut y1) = (0, f32::INFINITY, f32::NEG_INFINITY);
    let end = |start: usize, y0: f32, y1: f32, keep: &mut Vec<(usize, bool)>| {
        // Not finite (or NaN): kept, for the path builder to judge.
        let off = (y1 < lo || y0 > hi) && y0.is_finite() && y1.is_finite();
        keep.push((start, !off));
    };
    for (i, s) in segments.iter().enumerate() {
        let pts: &[(f32, f32)] = match *s {
            Segment::MoveTo(x, y) => {
                if i > 0 {
                    end(start, y0, y1, &mut keep);
                }
                (start, y0, y1) = (i, f32::INFINITY, f32::NEG_INFINITY);
                &[(x, y)]
            }
            Segment::LineTo(x, y) => &[(x, y)],
            Segment::QuadTo(a, b, x, y) => &[(a, b), (x, y)],
            Segment::CubicTo(a, b, c, d, x, y) => &[(a, b), (c, d), (x, y)],
            Segment::Close => &[],
        };
        for &(x, y) in pts {
            let r = row(x, y);
            y0 = y0.min(r);
            y1 = y1.max(r);
            if r.is_nan() {
                (y0, y1) = (f32::NAN, f32::NAN);
            }
        }
    }
    end(start, y0, y1, &mut keep);
    if keep.iter().all(|&(_, k)| k) {
        return path(shape);
    }
    let mut pb = geom::PathBuilder::new();
    let mut next = keep.iter().skip(1).map(|&(i, _)| i).chain([segments.len()]);
    for &(from, k) in &keep {
        let to = next.next().unwrap_or(segments.len());
        if !k {
            continue;
        }
        push_segments(&mut pb, &segments[from..to]);
    }
    pb.finish()
}

fn push_segments(pb: &mut geom::PathBuilder, segments: &[Segment]) {
    for s in segments {
        match *s {
            Segment::MoveTo(x, y) => pb.move_to(x, y),
            Segment::LineTo(x, y) => pb.line_to(x, y),
            Segment::QuadTo(x1, y1, x, y) => pb.quad_to(x1, y1, x, y),
            Segment::CubicTo(x1, y1, x2, y2, x, y) => pb.cubic_to(x1, y1, x2, y2, x, y),
            Segment::Close => pb.close(),
        }
    }
}

pub(crate) fn path(shape: &Shape) -> Option<geom::Path> {
    let mut pb = geom::PathBuilder::new();
    match *shape {
        Shape::Rect { x, y, w, h, rx } => {
            if w <= 0.0 || h <= 0.0 {
                return None;
            }
            // SVG: `ry` defaults to `rx`, a negative radius counts as none, and each radius is at
            // most half the side.
            let rx = rx.max(0.0);
            let (rx, ry) = (rx.min(w / 2.0), rx.min(h / 2.0));
            if rx > 0.0 && ry > 0.0 {
                rounded_rect(&mut pb, x, y, w, h, rx, ry);
            } else {
                pb.push_rect(geom::Rect::from_xywh(x, y, w, h)?);
            }
        }
        Shape::Ellipse { cx, cy, rx, ry } => {
            if rx <= 0.0 || ry <= 0.0 {
                return None;
            }
            ellipse(&mut pb, cx, cy, rx, ry);
        }
        Shape::Path { ref segments, .. } => push_segments(&mut pb, segments),
    }
    pb.finish()
}

/// Four quarter-ellipse arcs, starting at the rightmost point and going clockwise (on screen),
/// as usvg converts `<ellipse>`.
pub(crate) fn ellipse(pb: &mut geom::PathBuilder, cx: f32, cy: f32, rx: f32, ry: f32) {
    pb.move_to(cx + rx, cy);
    arc_to(pb, rx, ry, cx, cy + ry);
    arc_to(pb, rx, ry, cx - rx, cy);
    arc_to(pb, rx, ry, cx, cy - ry);
    arc_to(pb, rx, ry, cx + rx, cy);
    pb.close();
}

/// A rect with quarter-ellipse corners, in usvg's order: top edge first, clockwise on screen.
fn rounded_rect(pb: &mut geom::PathBuilder, x: f32, y: f32, w: f32, h: f32, rx: f32, ry: f32) {
    pb.move_to(x + rx, y);
    pb.line_to(x + w - rx, y);
    arc_to(pb, rx, ry, x + w, y + ry);
    pb.line_to(x + w, y + h - ry);
    arc_to(pb, rx, ry, x + w - rx, y + h);
    pb.line_to(x + rx, y + h);
    arc_to(pb, rx, ry, x, y + h - ry);
    pb.line_to(x, y + ry);
    arc_to(pb, rx, ry, x + rx, y);
    pb.close();
}

/// SVG's small clockwise arc from the last point to `(x, y)`, as the cubics usvg makes of it
/// (`crate::arc`, in f64). Small curves far from the origin cover pixels differently when the
/// control points are rounded differently, so this copies usvg rather than using a handle constant.
fn arc_to(pb: &mut geom::PathBuilder, rx: f32, ry: f32, x: f32, y: f32) {
    let Some(from) = pb.last_point() else {
        return;
    };
    let curved = crate::arc::to_cubics(
        (f64::from(from.x), f64::from(from.y)),
        (f64::from(x), f64::from(y)),
        (f64::from(rx), f64::from(ry)),
        0.0,
        false,
        true,
        0.1,
        |p1, p2, p| {
            pb.cubic_to(
                p1.0 as f32,
                p1.1 as f32,
                p2.0 as f32,
                p2.1 as f32,
                p.0 as f32,
                p.1 as f32,
            );
        },
    );
    if !curved {
        pb.line_to(x, y);
    }
}

/// The stroker's parameters for `style` (SVG's miter limit), or `None` when the width is not
/// positive.
fn stroke_style(style: &StrokeStyle) -> Option<crate::stroke::Style> {
    (style.width > 0.0).then_some(crate::stroke::Style {
        width: style.width,
        miter_limit: MITER_LIMIT,
        cap: style.cap,
        join: style.join,
    })
}

/// SVG `stroke-dasharray`: an odd list repeats once to make it even; an empty list, a negative
/// entry or a zero total means a solid stroke (tiny-skia's `StrokeDash::new`, as
/// `crate::dash::Dash::new`).
fn dash(array: &[f32], offset: f32) -> Option<crate::dash::Dash> {
    if array.is_empty() || array.iter().any(|&d| d < 0.0) {
        return None;
    }
    let mut list = array.to_vec();
    if list.len() % 2 == 1 {
        list.extend_from_slice(array);
    }
    crate::dash::Dash::new(list, offset)
}

/// The gradient's own transform, or `None` when it is singular (the gradient paints nothing).
fn gradient_transform(t: &Option<Matrix>) -> Option<geom::Transform> {
    let ts = t.as_ref().map_or(geom::Transform::identity(), transform);
    invertible(ts).then_some(ts)
}

/// A straight-alpha colour, each channel clamped to 0..1, with `opacity` folded into alpha.
fn color(c: &Color, opacity: f32) -> Option<geom::Color> {
    geom::Color::from_rgba(unit(c[0]), unit(c[1]), unit(c[2]), unit(c[3]) * opacity)
}

/// Clamp to 0..1. Decoded numbers are finite, so no NaN reaches here.
pub(crate) fn unit(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::cmd::Stop;
    use crate::geom::oracle::{Own, OwnMut, Ts};
    use crate::rng::Rng;
    use tiny_skia as ts;

    /// tiny-skia's paint for `paint` at `opacity`, or `None` when it paints nothing: the oracle
    /// [`own_paint`] is tested against.
    pub(crate) fn ts_paint(paint: &Paint, opacity: f32) -> Option<ts::Paint<'static>> {
        let opacity = unit(opacity);
        if opacity == 0.0 {
            return None;
        }
        let shader = match paint {
            Paint::Solid(c) => ts::Shader::SolidColor(ts_color(c, opacity)?),
            Paint::Linear {
                x1,
                y1,
                x2,
                y2,
                spread,
                transform: t,
                stops,
            } => {
                let (stops, last) = ts_stops(stops, opacity)?;
                if x1 == x2 && y1 == y2 {
                    // SVG: a zero length vector paints the last stop's colour.
                    ts::Shader::SolidColor(last)
                } else {
                    ts::LinearGradient::new(
                        ts::Point::from_xy(*x1, *y1),
                        ts::Point::from_xy(*x2, *y2),
                        stops,
                        ts_spread(*spread),
                        ts_transform(gradient_transform(t)?),
                    )?
                }
            }
            Paint::Radial {
                cx,
                cy,
                r,
                fx,
                fy,
                spread,
                transform: t,
                stops,
            } => {
                let (stops, last) = ts_stops(stops, opacity)?;
                if *r <= 0.0 {
                    // SVG: a zero radius paints the last stop's colour.
                    ts::Shader::SolidColor(last)
                } else {
                    ts::RadialGradient::new(
                        ts::Point::from_xy(*fx, *fy),
                        0.0,
                        ts::Point::from_xy(*cx, *cy),
                        *r,
                        stops,
                        ts_spread(*spread),
                        ts_transform(gradient_transform(t)?),
                    )?
                }
            }
        };
        Some(ts::Paint {
            shader,
            anti_alias: true,
            ..ts::Paint::default()
        })
    }

    /// Stops with clamped colours and offsets made non-decreasing (SVG: each offset is at least the
    /// one before it), with `opacity` folded into alpha, and the last stop's colour. `None` when there
    /// are none.
    fn ts_stops(stops: &[Stop], opacity: f32) -> Option<(Vec<ts::GradientStop>, ts::Color)> {
        let last = ts_color(&stops.last()?.color, opacity)?;
        let mut prev = 0.0f32;
        let stops = stops
            .iter()
            .map(|s| {
                prev = unit(s.offset).max(prev);
                Some(ts::GradientStop::new(prev, ts_color(&s.color, opacity)?))
            })
            .collect::<Option<Vec<_>>>()?;
        Some((stops, last))
    }

    /// tiny-skia's spread mode for `s`.
    pub(crate) fn ts_spread(s: Spread) -> ts::SpreadMode {
        match s {
            Spread::Pad => ts::SpreadMode::Pad,
            Spread::Reflect => ts::SpreadMode::Reflect,
            Spread::Repeat => ts::SpreadMode::Repeat,
        }
    }

    /// A straight-alpha colour as tiny-skia's (`color`, for the oracle).
    pub(crate) fn ts_color(c: &Color, opacity: f32) -> Option<ts::Color> {
        let c = color(c, opacity)?;
        ts::Color::from_rgba(c.red(), c.green(), c.blue(), c.alpha())
    }

    /// A transform as tiny-skia's.
    pub(crate) fn ts_transform(t: geom::Transform) -> ts::Transform {
        ts::Transform::from_row(t.sx, t.ky, t.kx, t.sy, t.tx, t.ty)
    }

    /// tiny-skia's stroke for `style`, or `None` when the width is not positive.
    fn ts_stroke(style: &StrokeStyle) -> Option<ts::Stroke> {
        if style.width <= 0.0 {
            return None;
        }
        Some(ts::Stroke {
            width: style.width,
            miter_limit: MITER_LIMIT,
            line_cap: match style.cap {
                LineCap::Butt => ts::LineCap::Butt,
                LineCap::Round => ts::LineCap::Round,
                LineCap::Square => ts::LineCap::Square,
            },
            line_join: match style.join {
                crate::cmd::LineJoin::Miter => ts::LineJoin::Miter,
                crate::cmd::LineJoin::Round => ts::LineJoin::Round,
                crate::cmd::LineJoin::Bevel => ts::LineJoin::Bevel,
            },
            // Dashed by `crate::dash`.
            dash: None,
        })
    }

    /// `fill_pair` draws the bytes of `fill(under)` then `fill(over)` whenever it draws, and
    /// nothing when it declines: random backgrounds, covering and short rects, scale and
    /// translate or rotated transforms, opaque and translucent solids, opacities, and radials
    /// with 2 to 4 stops, opaque or not, with the focus on or off the centre.
    #[test]
    fn fill_pair_matches_two_fills() {
        let mut rng = Rng::new(29.0);
        let (mut paired, mut declined) = (0, 0);
        for i in 0..600 {
            let w = 1 + (rng.next() * 160.0) as u32;
            let h = 1 + (rng.next() * 120.0) as u32;
            let base = match i % 5 {
                0 => ts::Transform::identity(),
                1 => ts::Transform::from_scale(0.5, 0.5),
                2 => ts::Transform::from_row(
                    rng.range(0.25, 2.0) as f32,
                    0.0,
                    0.0,
                    rng.range(0.25, 2.0) as f32,
                    rng.range(-9.0, 9.0) as f32,
                    rng.range(-9.0, 9.0) as f32,
                ),
                3 => ts::Transform::from_translate(-0.5, -1.5).post_scale(0.5, 0.5),
                _ => ts::Transform::from_rotate(rng.range(0.0, 3.0) as f32),
            };
            // A rect over the canvas in user space, sometimes a little short of an edge.
            let rect = |r: &mut Rng| {
                let inv = base.invert().unwrap();
                let mut p = [
                    ts::Point::from_xy(0.0, 0.0),
                    ts::Point::from_xy(w as f32, h as f32),
                ];
                inv.map_points(&mut p);
                let grow = r.range(-0.6, 30.0) as f32;
                let (x0, x1) = (p[0].x.min(p[1].x) - grow, p[0].x.max(p[1].x) + grow);
                let (y0, y1) = (p[0].y.min(p[1].y) - grow, p[0].y.max(p[1].y) + grow);
                let rx = if r.next() < 0.1 { 2.0 } else { 0.0 };
                Shape::Rect {
                    x: x0,
                    y: y0,
                    w: x1 - x0,
                    h: y1 - y0,
                    rx,
                }
            };
            let under_shape = rect(&mut rng);
            let over_shape = rect(&mut rng);
            let col = |r: &mut Rng, opaque: bool| {
                let a = if opaque { 1.0 } else { r.next() as f32 };
                [r.next() as f32, r.next() as f32, r.next() as f32, a]
            };
            let opaque = rng.next() < 0.8;
            let under_paint = Paint::Solid(col(&mut rng, opaque));
            let under_opts = DrawOpts {
                opacity: if rng.next() < 0.85 { 1.0 } else { 0.7 },
                transform: None,
            };
            let n = 2 + (rng.next() * 3.0) as usize;
            let stops = (0..n)
                .map(|k| {
                    let opaque = rng.next() < 0.3;
                    Stop {
                        offset: if k + 1 == n { 1.0 } else { k as f32 / n as f32 },
                        color: col(&mut rng, opaque),
                    }
                })
                .collect();
            let (cx, cy) = (rng.next() as f32, rng.next() as f32);
            let off = rng.next() < 0.1;
            let over_paint = Paint::Radial {
                cx,
                cy,
                r: rng.range(0.2, 1.0) as f32,
                fx: if off { cx + 0.1 } else { cx },
                fy: cy,
                spread: Spread::Pad,
                transform: Some([w as f32, 0.0, 0.0, h as f32, 0.0, 0.0]),
                stops,
            };
            let over_opts = DrawOpts {
                opacity: if rng.next() < 0.85 { 1.0 } else { 0.6 },
                transform: None,
            };
            let mut bg = ts::Pixmap::new(w, h).unwrap();
            for p in bg.data_mut().as_chunks_mut::<4>().0 {
                let a = (rng.next() * 256.0) as u8;
                *p = [0, 1, 2, 3].map(|k| {
                    if k == 3 {
                        a
                    } else {
                        (rng.next() * (f64::from(a) + 1.0)) as u8
                    }
                });
            }
            let mut want = bg.clone();
            fill(
                &mut want.own_mut(),
                &under_shape,
                &under_paint,
                &under_opts,
                base.own(),
            );
            fill(
                &mut want.own_mut(),
                &over_shape,
                &over_paint,
                &over_opts,
                base.own(),
            );
            let mut got = bg.clone();
            let under = (&under_shape, &under_paint, &under_opts);
            let over = (&over_shape, &over_paint, &over_opts);
            if fill_pair(&mut got.own_mut(), under, over, base.own()) {
                assert!(got.data() == want.data(), "case {i}");
                paired += 1;
            } else {
                assert!(got.data() == bg.data(), "case {i} drew while declining");
                declined += 1;
            }
        }
        assert!(paired > 150 && declined > 150, "{paired} {declined}");

        // A background reaching far past the canvas: paired up to `PAIR_EXTENT` device pixels
        // out (identity, and half scale), declined past it, the bytes of two fills either way
        // (tiny-skia drops the background itself at 1e9).
        let over_shape = Shape::Rect {
            x: 0.0,
            y: 0.0,
            w: 40.0,
            h: 30.0,
            rx: 0.0,
        };
        let over_paint = Paint::Radial {
            cx: 0.4,
            cy: 0.4,
            r: 0.8,
            fx: 0.4,
            fy: 0.4,
            spread: Spread::Pad,
            transform: Some([40.0, 0.0, 0.0, 30.0, 0.0, 0.0]),
            stops: vec![
                Stop {
                    offset: 0.0,
                    color: [0.1, 0.2, 0.3, 1.0],
                },
                Stop {
                    offset: 1.0,
                    color: [0.0, 1.0, 0.0, 0.2],
                },
            ],
        };
        let under_paint = Paint::Solid([1.0, 0.0, 0.0, 1.0]);
        let o = DrawOpts::default();
        let half = ts::Transform::from_scale(0.5, 0.5);
        let id = ts::Transform::identity();
        let (b, past) = (PAIR_EXTENT, PAIR_EXTENT.next_up());
        for (m, base, pairs) in [
            (b, id, true),
            (b.next_down(), id, true),
            (2.0 * b, half, true),
            (past, id, false),
            (2.0 * past, half, false),
            (1e9, id, false),
        ] {
            let under_shape = Shape::Rect {
                x: -m,
                y: -m,
                w: 2.0 * m,
                h: 2.0 * m,
                rx: 0.0,
            };
            let (w, h) = (40, 30);
            let over_shape = if base == half {
                Shape::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 80.0,
                    h: 60.0,
                    rx: 0.0,
                }
            } else {
                over_shape.clone()
            };
            let mut bg = ts::Pixmap::new(w, h).unwrap();
            bg.fill(ts::Color::from_rgba8(10, 200, 30, 255));
            let mut want = bg.clone();
            fill(
                &mut want.own_mut(),
                &under_shape,
                &under_paint,
                &o,
                base.own(),
            );
            fill(
                &mut want.own_mut(),
                &over_shape,
                &over_paint,
                &o,
                base.own(),
            );
            let mut got = bg.clone();
            let under = (&under_shape, &under_paint, &o);
            let over = (&over_shape, &over_paint, &o);
            let drew = fill_pair(&mut got.own_mut(), under, over, base.own());
            assert_eq!(drew, pairs, "extent {m}");
            if !drew {
                fill(
                    &mut got.own_mut(),
                    &under_shape,
                    &under_paint,
                    &o,
                    base.own(),
                );
                fill(&mut got.own_mut(), &over_shape, &over_paint, &o, base.own());
            }
            assert!(got.data() == want.data(), "extent {m}");
        }
    }

    /// The sky path (`fill` of a radial rect covering the canvas) draws tiny-skia's bytes at
    /// every extent: through `raster::fill_cover` up to `PAIR_EXTENT` device pixels, through
    /// tiny-skia past it. From 2^24 up to 5.3e8 `fill_cover` gives tiny-skia's bytes too (so the
    /// bound changes nothing there); at 1e9 tiny-skia draws nothing, as `fill` now does, where
    /// `fill_cover` painted the canvas.
    #[test]
    fn sky_matches_tiny_skia_at_every_extent() {
        let (w, h) = (40u32, 30u32);
        let paint = Paint::Radial {
            cx: 0.4,
            cy: 0.4,
            r: 0.8,
            fx: 0.4,
            fy: 0.4,
            spread: Spread::Pad,
            transform: Some([40.0, 0.0, 0.0, 30.0, 0.0, 0.0]),
            stops: vec![
                Stop {
                    offset: 0.0,
                    color: [0.1, 0.2, 0.3, 1.0],
                },
                Stop {
                    offset: 1.0,
                    color: [0.0, 1.0, 0.0, 0.2],
                },
            ],
        };
        let o = DrawOpts::default();
        let mut extents = vec![PAIR_EXTENT.next_down(), PAIR_EXTENT, PAIR_EXTENT.next_up()];
        let mut m = PAIR_EXTENT;
        while m < 5.3e8 {
            extents.extend([m.next_down(), m, m.next_up()]);
            m *= 1.05;
        }
        let mut bg = ts::Pixmap::new(w, h).unwrap();
        bg.fill(ts::Color::from_rgba8(10, 200, 30, 255));
        for base in [
            ts::Transform::identity(),
            ts::Transform::from_scale(0.5, 0.5),
        ] {
            let k = 1.0 / base.sx;
            for (m, same) in extents.iter().map(|&m| (m, true)).chain([(1e9, false)]) {
                let shape = Shape::Rect {
                    x: -m * k,
                    y: -m * k,
                    w: 2.0 * m * k,
                    h: 2.0 * m * k,
                    rx: 0.0,
                };
                let mut want = bg.clone();
                let path = path(&shape).unwrap();
                let tp = ts_paint(&paint, 1.0).unwrap();
                want.fill_path(&path.ts(), &tp, ts::FillRule::Winding, base, None);
                let mut got = bg.clone();
                fill(&mut got.own_mut(), &shape, &paint, &o, base.own());
                assert!(got.data() == want.data(), "extent {m}");
                // What the sky path drew before it was bounded.
                let Some(raster::Paint::Radial(g)) = raster_paint(&paint, 1.0, base.own()) else {
                    panic!()
                };
                let mut old = bg.clone();
                raster::fill_cover(&mut old.own_mut(), &g, None);
                assert_eq!(old.data() == want.data(), same, "extent {m}");
            }
        }
    }

    /// `in_range` holds for every box within 2^26 pixels of the origin, on small, tall,
    /// edge-sized and tiled pixmaps (one and many tiles): the guard declines nothing near.
    #[test]
    fn in_range_holds_within_far() {
        let f = NEAR;
        let ends = [
            -f,
            -f.next_down() / 2.0,
            -4_194_304.5,
            -16_382.0,
            -8191.5,
            -0.25,
            0.0,
            7.75,
            8190.5,
            8191.0,
            16_383.5,
            1e6,
            f / 2.0,
            f,
        ];
        for (w, h) in [
            (1, 1),
            (40, 30),
            (8191, 8191),
            (8200, 3),
            (3, 8200),
            (16_400, 16_400),
            (100_000, 70_000),
        ] {
            for (i, &l) in ends.iter().enumerate() {
                for &r in &ends[i + 1..] {
                    for (j, &t) in ends.iter().enumerate() {
                        for &b in &ends[j + 1..] {
                            let rect = ts::Rect::from_ltrb(l, t, r, b).unwrap();
                            assert!(in_range(rect.own(), w, h), "{rect:?} on {w}x{h}");
                        }
                    }
                }
            }
        }
    }

    /// 2^26 pixels: within it `in_range` always holds (`in_range_holds_within_far`).
    const NEAR: f32 = (1 << 26) as f32;

    /// [`fill_path`] with a solid colour, as `fill` calls it.
    fn fill_solid(pm: &mut ts::PixmapMut, path: &ts::Path, c: ts::Color, ts: ts::Transform) {
        let mine = raster::Paint::Solid(c.own());
        fill_path(
            &mut pm.own_mut(),
            &path.own(),
            &mine,
            &mut |_| None,
            false,
            ts.own(),
        );
    }

    /// The far paths of [`far_path`] at extents within 2^26 pixels (clipped, and tiled on the
    /// 8200-wide pixmap): tiny-skia's bytes.
    #[test]
    fn far_paths_within_far_match_tiny_skia() {
        let c = ts::Color::from_rgba8(200, 10, 10, 200);
        let paint = ts::Paint {
            shader: ts::Shader::SolidColor(c),
            anti_alias: true,
            ..ts::Paint::default()
        };
        let mut own = 0;
        for kind in 0..FAR_KINDS {
            for t in [40.0, 1e4, 4.19e6, 4.2e6, 3e7, NEAR / 1.5] {
                for &(w, h) in &FAR_SIZES {
                    let (path, ts) = far_path(kind, t);
                    let dev = path.clone().transform(ts).unwrap();
                    let b = dev.bounds();
                    // Kind 8 reaches 2e9 pixels at every extent: `far_paths_match_tiny_skia`'s.
                    if !in_range(b.own(), w, h) {
                        continue;
                    }
                    own += 1;
                    let mut got = ts::Pixmap::new(w, h).unwrap();
                    fill_solid(&mut got.as_mut(), &path, c, ts);
                    let mut want = ts::Pixmap::new(w, h).unwrap();
                    want.fill_path(&path, &paint, ts::FillRule::Winding, ts, None);
                    assert!(got.data() == want.data(), "kind {kind} extent {t} {w}x{h}");
                }
            }
        }
        assert!(own > 200, "{own}");
    }

    /// On pixmaps tiny-skia tiles (8192 pixels or more a side), fills and strokes with random
    /// solid and gradient paints across the seams between tiles: each gradient is moved per
    /// tile as tiny-skia moves its shader (`tiled`), with tiny-skia's bytes.
    #[test]
    fn tiled_gradients_match_tiny_skia() {
        use crate::cmd::{LineCap, LineJoin, StrokeStyle};
        let mut rng = Rng::new(91.0);
        let (mut gradients, mut strokes) = (0, 0);
        let pixmaps = [
            (8200u32, 24u32, (8191.0f32, 0.0f32)),
            (24, 8200, (0.0, 8191.0)),
            (16_400, 12, (16_382.0, 0.0)),
        ];
        for (w, h, seam) in pixmaps {
            let mut bg = ts::Pixmap::new(w, h).unwrap();
            bg.fill(ts::Color::from_rgba8(20, 90, 160, 200));
            for i in 0..60 {
                let paint = crate::hairline::tests::random_paint(&mut rng, 40.0);
                let s = rng.range(0.5, 1.5) as f32;
                let skew = if i % 2 == 0 {
                    0.0
                } else {
                    rng.range(-0.3, 0.3) as f32
                };
                let at = |v: f32, rng: &mut Rng| v - 20.0 * s + rng.range(-12.0, 12.0) as f32;
                let (tx, ty) = (at(seam.0, &mut rng), at(seam.1, &mut rng));
                let base = ts::Transform::from_row(s, 0.0, skew, s, tx, ty);
                let shape = match i % 3 {
                    0 => Shape::Rect {
                        x: 0.0,
                        y: 0.0,
                        w: 40.0,
                        h: 30.0,
                        rx: 0.0,
                    },
                    1 => Shape::Ellipse {
                        cx: 20.0,
                        cy: 15.0,
                        rx: 20.0,
                        ry: 12.0,
                    },
                    _ => Shape::Rect {
                        x: 2.0,
                        y: 3.0,
                        w: 36.0,
                        h: 25.0,
                        rx: 6.0,
                    },
                };
                let opacity = if i % 4 == 0 { rng.next() as f32 } else { 1.0 };
                let opts = DrawOpts {
                    opacity,
                    transform: None,
                };
                let Some(tsp) = ts_paint(&paint, opacity) else {
                    continue;
                };
                gradients += usize::from(!matches!(paint, Paint::Solid(_)));
                let p = path(&shape).unwrap();
                let (mut want, mut got) = (bg.clone(), bg.clone());
                if i % 5 == 4 {
                    let style = StrokeStyle {
                        width: rng.range(1.5, 6.0) as f32,
                        dash: Vec::new(),
                        dash_offset: 0.0,
                        cap: LineCap::Butt,
                        join: LineJoin::Miter,
                    };
                    want.stroke_path(&p.ts(), &tsp, &ts_stroke(&style).unwrap(), base, None);
                    stroke(
                        &mut got.own_mut(),
                        &shape,
                        &paint,
                        &style,
                        &opts,
                        base.own(),
                    );
                    strokes += 1;
                } else {
                    want.fill_path(&p.ts(), &tsp, ts::FillRule::Winding, base, None);
                    fill(&mut got.own_mut(), &shape, &paint, &opts, base.own());
                }
                assert!(
                    got.data() == want.data(),
                    "{w}x{h} case {i}: {paint:?} {base:?}"
                );
            }
        }
        assert!(gradients > 100 && strokes > 20, "{gradients} {strokes}");
    }

    /// A device-space path reaching `t` pixels out (`kind` picks which way), and its transform.
    fn far_path(kind: u32, t: f32) -> (ts::Path, ts::Transform) {
        let mut pb = ts::PathBuilder::new();
        let mut ts = ts::Transform::identity();
        match kind {
            0 => pb.push_rect(ts::Rect::from_ltrb(5.0, -t, 15.0, t).unwrap()),
            1 => pb.push_rect(ts::Rect::from_ltrb(5.0, -t, 15.0, 20.0).unwrap()),
            2 => pb.push_rect(ts::Rect::from_ltrb(5.0, 5.0, 15.0, t).unwrap()),
            3 => pb.push_rect(ts::Rect::from_ltrb(-t, 5.0, t, 15.0).unwrap()),
            4 => {
                pb.move_to(3.0, -t);
                pb.line_to(30.0, 25.0);
                pb.line_to(7.0, 28.0);
                pb.close();
            }
            5 => {
                pb.move_to(-7.0, t);
                pb.cubic_to(40.0, -t, -20.0, t, 30.0, -t);
                pb.close();
            }
            7 => pb.push_rect(ts::Rect::from_ltrb(-t, 0.5, t, 2.5).unwrap()),
            8 => {
                // The fuzz test's: a sliver from far right to far left across the pixmap.
                pb.move_to(0.0, 0.0);
                pb.line_to(2e9, 1.4464523);
                pb.line_to(-t, 37.96109);
                pb.close();
            }
            9 => {
                // A sliver on the left of the pixmap only, from a box wider than `i32::MAX`.
                pb.move_to(-t, 0.0);
                pb.line_to(t, 0.0);
                pb.line_to(-t, 1e-6 * t);
                pb.close();
            }
            _ => {
                // The same rect as kind 1, a thousandth the size, scaled up by the transform.
                pb.push_rect(ts::Rect::from_ltrb(0.005, -t / 1e3, 0.015, 0.02).unwrap());
                ts = ts::Transform::from_scale(1e3, 1e3);
            }
        }
        (pb.finish().unwrap(), ts)
    }

    const FAR_KINDS: u32 = 10;

    /// Extents around where tiny-skia's supersampled rows wrap (2^29, 2^30 and 2^31 pixels).
    fn far_extents() -> Vec<f32> {
        let mut v = vec![
            1e8, 5.3e8, 5.5e8, 7e8, 1.08e9, 1.5e9, 1.74e9, 2e9, 3e9, 1e10, 1e20,
        ];
        for p in [29, 30, 31] {
            let c = (1u64 << p) as f32;
            v.extend([c.next_down(), c, c.next_up(), c - 64.0, c + 128.0]);
        }
        v
    }

    /// Pixmap sizes: small, tall (rows that wrap can land on it), wide enough to be tiled, and
    /// wider than the 127 columns a saturated box can end at.
    const FAR_SIZES: [(u32, u32); 4] = [(40, 30), (40, 100), (8200, 3), (300, 40)];

    /// Run by `far_paths_match_tiny_skia` in a child process: tiny-skia's own fill of one far
    /// path (`R_FAR="kind extent size"`), printing whether it drew. A panic aborts the child
    /// (tiny-skia panics again while unwinding), which the parent reads as a panic.
    #[test]
    #[ignore]
    fn far_path_child() {
        let Ok(arg) = std::env::var("R_FAR") else {
            return;
        };
        let v: Vec<&str> = arg.split(' ').collect();
        let (kind, t, size) = (
            v[0].parse().unwrap(),
            v[1].parse().unwrap(),
            v[2].parse::<usize>().unwrap(),
        );
        let (w, h) = FAR_SIZES[size];
        let (path, ts) = far_path(kind, t);
        let mut pm = ts::Pixmap::new(w, h).unwrap();
        let paint = ts::Paint {
            shader: ts::Shader::SolidColor(ts::Color::from_rgba8(200, 10, 10, 200)),
            anti_alias: true,
            ..ts::Paint::default()
        };
        pm.fill_path(&path, &paint, ts::FillRule::Winding, ts, None);
        let drew = pm.data().iter().any(|&b| b != 0);
        println!("R_FAR_RESULT {drew}");
    }

    /// `fill_path` against tiny-skia's own fill, for paths reaching past where tiny-skia's
    /// supersampled row numbers wrap. Where `fill_path` draws, its bytes are tiny-skia's (drawn
    /// in this process, so a panic there fails the test). Where it declines, tiny-skia, run in
    /// a child process, either panics or draws nothing.
    #[test]
    fn far_paths_match_tiny_skia() {
        let paint = ts::Paint {
            shader: ts::Shader::SolidColor(ts::Color::from_rgba8(200, 10, 10, 200)),
            anti_alias: true,
            ..ts::Paint::default()
        };
        let exe = std::env::current_exe().unwrap();
        let (mut drawn, mut declined, mut panics) = (0, 0, 0);
        for kind in 0..FAR_KINDS {
            for &t in &far_extents() {
                for (size, &(w, h)) in FAR_SIZES.iter().enumerate() {
                    let (path, ts) = far_path(kind, t);
                    let mut got = ts::Pixmap::new(w, h).unwrap();
                    let c = ts::Color::from_rgba8(200, 10, 10, 200);
                    fill_solid(&mut got.as_mut(), &path, c, ts);
                    let dev = path.clone().transform(ts).unwrap();
                    if in_range(dev.bounds().own(), w, h) {
                        let mut want = ts::Pixmap::new(w, h).unwrap();
                        want.fill_path(&path, &paint, ts::FillRule::Winding, ts, None);
                        assert!(
                            got.data() == want.data(),
                            "kind {kind} extent {t} size {size}"
                        );
                        drawn += 1;
                        continue;
                    }
                    assert!(got.data().iter().all(|&b| b == 0));
                    let out = std::process::Command::new(&exe)
                        .args(["--ignored", "--exact", "draw::tests::far_path_child"])
                        .args(["--nocapture", "--test-threads=1"])
                        .env("R_FAR", format!("{kind} {t} {size}"))
                        .output()
                        .unwrap();
                    let text = String::from_utf8_lossy(&out.stdout);
                    match text.lines().find_map(|l| l.strip_prefix("R_FAR_RESULT ")) {
                        Some("false") => {}
                        Some(_) => panic!("kind {kind} extent {t} size {size}: tiny-skia drew"),
                        None => panics += 1,
                    }
                    declined += 1;
                }
            }
        }
        // 709 drawn, 331 declined, every one a panic in tiny-skia. On other paths a declined fill
        // is one tiny-skia draws (the deliberate deviation `tests/r_robust.rs` pins, `far_*`).
        assert!(
            drawn > 700 && declined > 300 && panics == declined,
            "{drawn} {declined} {panics}"
        );
    }

    /// No paint is declined where tiny-skia draws: for random paints (solids, linear and radial
    /// gradients with 1 to 64 stops, every spread, gradient transforms from ordinary to so small
    /// that the device-to-gradient transform is not finite), opacities and drawing transforms,
    /// [`own_paint`] (a fill's, and a hairline's, tiled or not) is `None` whenever [`ts_paint`]
    /// is, and only when it is, or when tiny-skia's fill with that paint leaves the pixmap as it was. Fills of the
    /// same paints through [`fill`] draw tiny-skia's bytes.
    #[test]
    fn paints_decline_only_where_tiny_skia_draws_nothing() {
        let mut rng = Rng::new(57.0);
        let (mut many, mut skipped, mut empty) = (0, 0, 0);
        crate::gradient::tests::SKIPPED.set(0);
        for i in 0..4_000 {
            let paint = crate::hairline::tests::random_paint(&mut rng, 40.0);
            let opacity = if i % 3 == 0 { rng.next() as f32 } else { 1.0 };
            let s = rng.range(0.3, 2.0) as f32;
            let base = ts::Transform::from_row(
                s,
                0.0,
                // A skew half the time (a scale and translate inverts without a determinant
                // test, so only then can the gradient's inverse overflow).
                if i % 2 == 0 {
                    0.0
                } else {
                    rng.range(-0.3, 0.3) as f32
                },
                s,
                rng.range(-20.0, 20.0) as f32,
                rng.range(-20.0, 20.0) as f32,
            );
            let tsp = ts_paint(&paint, opacity);
            let moves = [base, ts::Transform::from_translate(-8191.0, 0.0)];
            let mine = [
                own_paint(&paint, opacity, base.own(), None),
                own_paint(
                    &paint,
                    opacity,
                    base.own(),
                    Some(Hair {
                        opacity: Some(0.5),
                        moves: &[],
                    }),
                ),
                own_paint(
                    &paint,
                    opacity,
                    base.own(),
                    Some(Hair {
                        opacity: None,
                        moves: &moves.map(|m| m.own()),
                    }),
                ),
            ];
            if let Paint::Linear { stops, .. } | Paint::Radial { stops, .. } = &paint {
                many += usize::from(stops.len() > crate::gradient::INLINE_STOPS);
                let t = match &paint {
                    Paint::Linear { transform, .. } | Paint::Radial { transform, .. } => transform,
                    Paint::Solid(_) => &None,
                };
                skipped += usize::from(t.is_some_and(|m| m[0] < 1e-30));
            }
            let shape = Shape::Rect {
                x: 2.0,
                y: 3.0,
                w: 30.0,
                h: 25.0,
                rx: 0.0,
            };
            let mut bg = ts::Pixmap::new(40, 36).unwrap();
            bg.fill(ts::Color::from_rgba8(20, 90, 160, 200));
            let mut want = bg.clone();
            if let Some(p) = &tsp {
                want.fill_path(
                    &(path(&shape).unwrap()).ts(),
                    p,
                    ts::FillRule::Winding,
                    base,
                    None,
                );
            }
            // Nothing gates on tiny-skia's paint at runtime: where it makes none, neither does
            // this.
            assert!(
                tsp.is_some() || mine.iter().all(Option::is_none),
                "case {i}: drew where tiny-skia makes no paint: {paint:?} {base:?}"
            );
            for m in &mine {
                if m.is_none() {
                    assert!(
                        tsp.is_none() || want.data() == bg.data(),
                        "case {i}: declined where tiny-skia draws: {paint:?} {base:?}"
                    );
                    empty += 1;
                }
            }
            let mut got = bg.clone();
            let opts = DrawOpts {
                opacity,
                transform: None,
            };
            fill(&mut got.own_mut(), &shape, &paint, &opts, base.own());
            assert!(
                got.data() == want.data(),
                "case {i}: fill {paint:?} {base:?}"
            );
        }
        let no_stage = crate::gradient::tests::SKIPPED.get();
        println!(
            "{many} many stops, {skipped} tiny transforms, {no_stage} without a transform stage, {empty} empty"
        );
        assert!(
            many > 300 && skipped > 50 && no_stage > 50,
            "{many} {skipped} {no_stage}"
        );
    }
}
