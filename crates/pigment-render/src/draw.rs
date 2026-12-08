//! Fills and strokes: turns the decoded [`Shape`], [`Paint`] and [`StrokeStyle`] into tiny-skia
//! paths, shaders and strokes and draws them antialiased with source-over.
//!
//! The decoder checks only the format, so everything here tolerates well formed but degenerate
//! values (SVG's rules): a rect or ellipse with no area, an empty path, a stroke width of zero, a
//! gradient with no stops or a singular transform draws nothing. Colours, opacities and stop
//! offsets are clamped to 0..1. Nothing here panics.

use tiny_skia as ts;

use crate::cmd::{
    Color, DrawOpts, FillRule, LineCap, LineJoin, Matrix, Paint, Segment, Shape, Spread, Stop,
    StrokeStyle,
};
use crate::profile::{self, Stage};
use crate::raster;

/// SVG's default `stroke-miterlimit`.
const MITER_LIMIT: f32 = 4.0;

/// An SVG-order matrix as a tiny-skia transform.
pub(crate) fn transform(m: &Matrix) -> ts::Transform {
    ts::Transform::from_row(m[0], m[1], m[2], m[3], m[4], m[5])
}

/// Fill `shape` with `paint`. `base` maps user space to device pixels before `opts.transform`.
pub(crate) fn fill(
    canvas: &mut ts::PixmapMut,
    shape: &Shape,
    paint: &Paint,
    opts: &DrawOpts,
    base: ts::Transform,
) {
    // Opened before the outline is built, so building it counts toward the draw's stage.
    let p = profile::span_top(|| Stage::Fill);
    let Some(ts) = full_transform(opts, base) else {
        return;
    };
    if let &Shape::Ellipse { cx, cy, rx, ry } = shape
        && rx > 0.0
        && ry > 0.0
        && let Some(paint) = raster_paint(paint, opts.opacity, ts)
        && let Some(o) = raster::Outline::ellipse_within(
            cx,
            cy,
            rx,
            ry,
            ts,
            canvas.width(),
            canvas.height(),
            match paint {
                raster::Paint::Solid(_) => raster::MAX_SOLID_SIDE,
                raster::Paint::Radial(_) => raster::MAX_SIDE,
            },
        )
    {
        // An ellipse inside the pixmap with a solid paint, or a small one with a simple radial
        // paint: tiny-skia's bytes without its general pipeline (`crate::raster`).
        profile::retag(&p, || area_stage(o.area));
        raster::fill(canvas, &o, &paint);
        return;
    }
    if let &Shape::Rect { x, y, w, h, rx } = shape
        && rx.max(0.0) == 0.0
        && let Some(rect) = ts::Rect::from_xywh(x, y, w, h)
        && raster::covers(rect, ts, canvas.width(), canvas.height())
        && let Some(raster::Paint::Radial(g)) = raster_paint(paint, opts.opacity, ts)
    {
        // A radial gradient over the whole canvas (the nebula's sky): tiny-skia's bytes, the
        // colour straight per pixel (`crate::raster::fill_cover`).
        raster::fill_cover(canvas, &g);
        return;
    }
    let Some(path) = path(shape) else {
        return;
    };
    let Some(paint) = ts_paint(paint, opts.opacity) else {
        return;
    };
    profile::retag(&p, || path_stage(&path, ts));
    canvas.fill_path(&path, &paint, fill_rule(shape), ts, None);
}

/// `paint` at `opacity` for `crate::raster`, when it is one it copies: a solid colour, or a
/// radial gradient with its focus on its centre, pad spread and a few stops, drawn with `ts`.
/// `None` for any other paint, or one that paints nothing (tiny-skia then draws it, or nothing).
fn raster_paint(paint: &Paint, opacity: f32, ts: ts::Transform) -> Option<raster::Paint> {
    let opacity = unit(opacity);
    if opacity == 0.0 {
        return None;
    }
    match paint {
        Paint::Solid(c) => Some(raster::Paint::Solid(color(c, opacity)?)),
        Paint::Radial {
            cx,
            cy,
            r,
            fx,
            fy,
            spread: Spread::Pad,
            transform: t,
            stops,
        } if *r > 0.0 && (2..=raster::MAX_STOPS).contains(&stops.len()) => {
            // As `ts_stops`: clamped colours with opacity, offsets made non-decreasing.
            let mut list = [(0f32, ts::Color::TRANSPARENT); raster::MAX_STOPS];
            let mut prev = 0.0f32;
            for (slot, s) in list.iter_mut().zip(stops) {
                prev = unit(s.offset).max(prev);
                *slot = (prev, color(&s.color, opacity)?);
            }
            let g = raster::Radial::new(
                ts::Point::from_xy(*fx, *fy),
                ts::Point::from_xy(*cx, *cy),
                *r,
                gradient_transform(t)?,
                &list[..stops.len()],
                ts,
            )?;
            Some(raster::Paint::Radial(g))
        }
        _ => None,
    }
}

/// Stroke `shape` with `paint`. The fill rule of a path is ignored.
pub(crate) fn stroke(
    canvas: &mut ts::PixmapMut,
    shape: &Shape,
    paint: &Paint,
    style: &StrokeStyle,
    opts: &DrawOpts,
    base: ts::Transform,
) {
    let p = profile::span_top(|| Stage::Fill);
    let Some(ts) = full_transform(opts, base) else {
        return;
    };
    let Some(stroke) = ts_stroke(style) else {
        return;
    };
    let Some(path) = path(shape) else {
        return;
    };
    let Some(paint) = ts_paint(paint, opts.opacity) else {
        return;
    };
    profile::retag(&p, || path_stage(&path, ts));
    canvas.stroke_path(&path, &paint, &stroke, ts, None);
}

/// The profile stage of a top-level path: `Stars` when its device box is small.
fn path_stage(path: &ts::Path, ts: ts::Transform) -> Stage {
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
    base: ts::Transform,
) -> Option<ts::Rect> {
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
pub(crate) fn full_transform(opts: &DrawOpts, base: ts::Transform) -> Option<ts::Transform> {
    let ts = match &opts.transform {
        Some(m) => base.pre_concat(transform(m)),
        None => base,
    };
    invertible(ts).then_some(ts)
}

/// Finite with a finite inverse. tiny-skia's `invert` alone is not enough: for a scale-translate
/// matrix with a zero scale it returns an infinite inverse instead of `None`.
pub(crate) fn invertible(ts: ts::Transform) -> bool {
    ts.is_finite() && ts.invert().is_some_and(|inv| inv.is_finite())
}

fn fill_rule(shape: &Shape) -> ts::FillRule {
    match shape {
        Shape::Path {
            fill_rule: FillRule::EvenOdd,
            ..
        } => ts::FillRule::EvenOdd,
        _ => ts::FillRule::Winding,
    }
}

/// The outline of `shape` in user space, or `None` when it has nothing to draw.
fn path(shape: &Shape) -> Option<ts::Path> {
    let mut pb = ts::PathBuilder::new();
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
                pb.push_rect(ts::Rect::from_xywh(x, y, w, h)?);
            }
        }
        Shape::Ellipse { cx, cy, rx, ry } => {
            if rx <= 0.0 || ry <= 0.0 {
                return None;
            }
            ellipse(&mut pb, cx, cy, rx, ry);
        }
        Shape::Path { ref segments, .. } => {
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
    }
    pb.finish()
}

/// Four quarter-ellipse arcs, starting at the rightmost point and going clockwise (on screen),
/// as usvg converts `<ellipse>`.
pub(crate) fn ellipse(pb: &mut ts::PathBuilder, cx: f32, cy: f32, rx: f32, ry: f32) {
    pb.move_to(cx + rx, cy);
    arc_to(pb, rx, ry, cx, cy + ry);
    arc_to(pb, rx, ry, cx - rx, cy);
    arc_to(pb, rx, ry, cx, cy - ry);
    arc_to(pb, rx, ry, cx + rx, cy);
    pb.close();
}

/// A rect with quarter-ellipse corners, in usvg's order: top edge first, clockwise on screen.
fn rounded_rect(pb: &mut ts::PathBuilder, x: f32, y: f32, w: f32, h: f32, rx: f32, ry: f32) {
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
fn arc_to(pb: &mut ts::PathBuilder, rx: f32, ry: f32, x: f32, y: f32) {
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
            LineJoin::Miter => ts::LineJoin::Miter,
            LineJoin::Round => ts::LineJoin::Round,
            LineJoin::Bevel => ts::LineJoin::Bevel,
        },
        dash: dash(&style.dash, style.dash_offset),
    })
}

/// SVG `stroke-dasharray`: an odd list repeats once to make it even; an empty list, a negative
/// entry or a zero total means a solid stroke.
fn dash(array: &[f32], offset: f32) -> Option<ts::StrokeDash> {
    if array.is_empty() || array.iter().any(|&d| d < 0.0) {
        return None;
    }
    let mut list = array.to_vec();
    if list.len() % 2 == 1 {
        list.extend_from_slice(array);
    }
    ts::StrokeDash::new(list, offset)
}

/// tiny-skia's paint for `paint` at `opacity`, or `None` when it paints nothing.
fn ts_paint(paint: &Paint, opacity: f32) -> Option<ts::Paint<'static>> {
    let opacity = unit(opacity);
    if opacity == 0.0 {
        return None;
    }
    let shader = match paint {
        Paint::Solid(c) => ts::Shader::SolidColor(color(c, opacity)?),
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
                    spread_mode(*spread),
                    gradient_transform(t)?,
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
                    spread_mode(*spread),
                    gradient_transform(t)?,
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

/// The gradient's own transform, or `None` when it is singular (the gradient paints nothing).
fn gradient_transform(t: &Option<Matrix>) -> Option<ts::Transform> {
    let ts = t.as_ref().map_or(ts::Transform::identity(), transform);
    invertible(ts).then_some(ts)
}

/// Stops with clamped colours and offsets made non-decreasing (SVG: each offset is at least the
/// one before it), with `opacity` folded into alpha, and the last stop's colour. `None` when there
/// are none.
fn ts_stops(stops: &[Stop], opacity: f32) -> Option<(Vec<ts::GradientStop>, ts::Color)> {
    let last = color(&stops.last()?.color, opacity)?;
    let mut prev = 0.0f32;
    let stops = stops
        .iter()
        .map(|s| {
            prev = unit(s.offset).max(prev);
            Some(ts::GradientStop::new(prev, color(&s.color, opacity)?))
        })
        .collect::<Option<Vec<_>>>()?;
    Some((stops, last))
}

/// A straight-alpha colour, each channel clamped to 0..1, with `opacity` folded into alpha.
fn color(c: &Color, opacity: f32) -> Option<ts::Color> {
    ts::Color::from_rgba(unit(c[0]), unit(c[1]), unit(c[2]), unit(c[3]) * opacity)
}

fn spread_mode(s: Spread) -> ts::SpreadMode {
    match s {
        Spread::Pad => ts::SpreadMode::Pad,
        Spread::Reflect => ts::SpreadMode::Reflect,
        Spread::Repeat => ts::SpreadMode::Repeat,
    }
}

/// Clamp to 0..1. Decoded numbers are finite, so no NaN reaches here.
pub(crate) fn unit(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}
