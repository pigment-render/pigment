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

/// SVG's default `stroke-miterlimit`.
const MITER_LIMIT: f32 = 4.0;
/// Bezier handle length for a quarter ellipse, as a fraction of the radius.
const KAPPA: f32 = 0.552_284_8;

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
    let Some(ts) = full_transform(opts, base) else {
        return;
    };
    let Some(path) = path(shape) else {
        return;
    };
    let Some(paint) = ts_paint(paint, opts.opacity) else {
        return;
    };
    canvas.fill_path(&path, &paint, fill_rule(shape), ts, None);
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
    canvas.stroke_path(&path, &paint, &stroke, ts, None);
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
fn full_transform(opts: &DrawOpts, base: ts::Transform) -> Option<ts::Transform> {
    let ts = match &opts.transform {
        Some(m) => base.pre_concat(transform(m)),
        None => base,
    };
    invertible(ts).then_some(ts)
}

/// Finite with a finite inverse. tiny-skia's `invert` alone is not enough: for a scale-translate
/// matrix with a zero scale it returns an infinite inverse instead of `None`.
fn invertible(ts: ts::Transform) -> bool {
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

/// Four quarter-ellipse cubics, starting at the rightmost point and going clockwise (on screen),
/// the way usvg converts `<ellipse>` (an arc per quadrant).
fn ellipse(pb: &mut ts::PathBuilder, cx: f32, cy: f32, rx: f32, ry: f32) {
    let (kx, ky) = (rx * KAPPA, ry * KAPPA);
    pb.move_to(cx + rx, cy);
    pb.cubic_to(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry);
    pb.cubic_to(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy);
    pb.cubic_to(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry);
    pb.cubic_to(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy);
    pb.close();
}

/// A rect with quarter-ellipse corners, in SVG's order: top edge first, clockwise on screen.
fn rounded_rect(pb: &mut ts::PathBuilder, x: f32, y: f32, w: f32, h: f32, rx: f32, ry: f32) {
    let (r, b) = (x + w, y + h);
    let (kx, ky) = (rx * KAPPA, ry * KAPPA);
    pb.move_to(x + rx, y);
    pb.line_to(r - rx, y);
    pb.cubic_to(r - rx + kx, y, r, y + ry - ky, r, y + ry);
    pb.line_to(r, b - ry);
    pb.cubic_to(r, b - ry + ky, r - rx + kx, b, r - rx, b);
    pb.line_to(x + rx, b);
    pb.cubic_to(x + rx - kx, b, x, b - ry + ky, x, b - ry);
    pb.line_to(x, y + ry);
    pb.cubic_to(x, y + ry - ky, x + rx - kx, y, x + rx, y);
    pb.close();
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
