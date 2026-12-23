//! `pattern` paint: the tile's content drawn again at every tile position the painted shape
//! reaches, inside a group masked by the shape. Pigment has no image paint, so the tile is
//! repeated as geometry rather than as pixels.
//!
//! The tile follows resvg 0.41 (Seedwall's rasteriser), which renders the tile into a pixmap of
//! `round(width x sx)` by `round(height x sy)` pixels (sx, sy: the scale of the path's transform
//! times `patternTransform`, as tiny-skia measures it) and repeats that pixmap. So the period in
//! pattern space is `round(width x sx) / sx`, not quite `width`, and the content is clipped to
//! that period. resvg samples the pixmap bicubically unless the device transform is a translation
//! (then nearest, which this matches exactly); a rotated or scaled pattern differs from resvg
//! along the tile's pixel edges only.
//!
//! usvg's rules: `patternUnits` (default objectBoundingBox) for x, y, width and height,
//! `patternContentUnits` (default userSpaceOnUse; ignored with a `viewBox`), `viewBox` with
//! `preserveAspectRatio`, `patternTransform`, and every attribute and the content inherited along
//! the `href` chain. A pattern with no size or no content paints nothing.

use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{GroupOpts, Paint, Shape};

use super::{Converter, Rect, Style, view_box_tf};
use crate::values::{self, Tf, Unit};
use crate::xml::NodeId;

/// The most tiles one painted shape draws: more is listed as unsupported and skipped.
const MAX_TILES: usize = 20_000;

/// The tile content's bounds may exceed the tile by this much (in tile units) without a clip.
const CLIP_SLACK: f64 = 1e-6;

impl Converter<'_, '_> {
    /// Paints the shape `mask` draws (in device space, as it would be drawn) with pattern `pid`:
    /// `area` is the painted region in the user space `ctm` maps to the device (the shape's
    /// bounds, grown by the stroke), `bbox` the object bounding box.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pattern(
        &mut self,
        b: &mut SceneBuilder,
        pid: NodeId,
        opacity: f64,
        bbox: Option<Rect>,
        area: Rect,
        ctm: Tf,
        mask: &dyn Fn(&mut SceneBuilder),
    ) {
        let doc = self.doc;
        if self.patterns.contains(&pid) {
            self.note("pattern that paints with itself skipped");
            return;
        }
        // The href chain, cycle-safe; a link to anything but a pattern ends it (usvg drops the
        // pattern then).
        let mut chain = vec![pid];
        let mut cur = pid;
        while let Some(h) = doc
            .attr(cur, "href")
            .or_else(|| doc.attr(cur, "xlink:href"))
        {
            let Some(&next) = h.trim().strip_prefix('#').and_then(|h| self.ids.get(h)) else {
                break;
            };
            if chain.contains(&next) {
                break;
            }
            if doc.name(next) != "pattern" {
                return;
            }
            chain.push(next);
            cur = next;
        }
        let attr = |name: &str| chain.iter().find_map(|&p| doc.attr(p, name));
        let Some(content) = chain
            .iter()
            .copied()
            .find(|&p| doc.children(p).any(|c| doc.is_element(c)))
        else {
            return;
        };
        let bbox_units = attr("patternUnits") != Some("userSpaceOnUse");
        let content_bbox = attr("patternContentUnits") == Some("objectBoundingBox");
        let view_box = chain.iter().find_map(|&p| self.view_box(p));
        let bb = bbox.filter(|r| r.w() > 0.0 && r.h() > 0.0);
        if (bbox_units || (content_bbox && view_box.is_none())) && bb.is_none() {
            return;
        }
        let pstyle = self.style_of(pid);
        let fs = pstyle.font_size;
        let num = |c: &Self, name: &str, horizontal: bool| -> f64 {
            let l = attr(name).and_then(values::length);
            if bbox_units {
                let v = match l {
                    None => 0.0,
                    Some(l) if l.unit == Unit::Percent => l.value / 100.0,
                    Some(l) => c.abs_len(l, fs),
                };
                let bb = bb.unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0));
                if horizontal {
                    bb.x0 + v * bb.w()
                } else {
                    bb.y0 + v * bb.h()
                }
            } else {
                l.map_or(0.0, |l| {
                    c.len(
                        l,
                        if horizontal {
                            super::Dir::X
                        } else {
                            super::Dir::Y
                        },
                        fs,
                    )
                })
            }
        };
        let size = |c: &Self, name: &str, horizontal: bool| -> f64 {
            let Some(l) = attr(name).and_then(values::length) else {
                return 0.0;
            };
            if bbox_units {
                let v = match l.unit {
                    Unit::Percent => l.value / 100.0,
                    _ => c.abs_len(l, fs),
                };
                let bb = bb.unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0));
                v * if horizontal { bb.w() } else { bb.h() }
            } else {
                c.len(
                    l,
                    if horizontal {
                        super::Dir::X
                    } else {
                        super::Dir::Y
                    },
                    fs,
                )
            }
        };
        let (x, y) = (num(self, "x", true), num(self, "y", false));
        let (w, h) = (size(self, "width", true), size(self, "height", false));
        if !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite() && x.is_finite() && y.is_finite())
        {
            return;
        }
        // A malformed or singular patternTransform counts as none (as gradientTransform).
        let pt = attr("patternTransform")
            .and_then(values::transform)
            .filter(|t| t.det() != 0.0 && t.det().is_finite())
            .unwrap_or(Tf::IDENTITY);
        let base = ctm.mul(&pt);
        // tiny-skia's Transform::get_scale.
        let [a, bb_, c, d, _, _] = base.0;
        let (sx, sy) = (a.hypot(c), bb_.hypot(d));
        let (px, py) = ((w * sx).round(), (h * sy).round());
        if !(px >= 1.0 && py >= 1.0 && sx > 0.0 && sy > 0.0) {
            return;
        }
        let (tw, th) = (px / sx, py / sy);
        let inner = match view_box {
            Some(vb) => view_box_tf(vb, attr("preserveAspectRatio").unwrap_or("xMidYMid"), w, h),
            None if content_bbox => {
                let bb = bb.unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0));
                Tf::scale(bb.w(), bb.h())
            }
            None => Tf::IDENTITY,
        };
        // The device area the shape can paint, cut to the canvas, back in pattern space.
        let (cw, ch) = (f64::from(b.width()), f64::from(b.height()));
        let dev = area.transformed(&ctm);
        let (dx0, dy0, dx1, dy1) = (
            dev.x0.max(0.0),
            dev.y0.max(0.0),
            dev.x1.min(cw),
            dev.y1.min(ch),
        );
        if !(dx0 < dx1 && dy0 < dy1) {
            return;
        }
        let Some(inv) = invert(&base) else {
            return;
        };
        let back = Rect::new(dx0, dy0, dx1 - dx0, dy1 - dy0).transformed(&inv);
        let (i0, i1) = (((back.x0 - x) / tw).floor(), ((back.x1 - x) / tw).ceil());
        let (j0, j1) = (((back.y0 - y) / th).floor(), ((back.y1 - y) / th).ceil());
        let tiles = (i1 - i0).max(0.0) * (j1 - j0).max(0.0);
        if !tiles.is_finite() || tiles > MAX_TILES as f64 {
            self.warn(format!(
                "unsupported pattern: over {MAX_TILES} tiles to paint one shape"
            ));
            return;
        }
        if tiles == 0.0 {
            return;
        }
        // The content needs the tile's clip only where it reaches past the tile.
        self.patterns.push(pid);
        let mut reach: Option<Rect> = None;
        for k in doc.children(content) {
            if doc.is_element(k)
                && let Some(r) = self.bbox(k, inner, 0)
            {
                reach = Some(Rect::union(reach, r));
            }
        }
        let clip = attr("overflow").is_none_or(|o| !matches!(o.trim(), "visible" | "auto"))
            && reach.is_some_and(|r| {
                r.x0 < -CLIP_SLACK
                    || r.y0 < -CLIP_SLACK
                    || r.x1 > tw + CLIP_SLACK
                    || r.y1 > th + CLIP_SLACK
            });
        let opts = GroupOpts {
            opacity: opacity as f32,
            ..GroupOpts::default()
        };
        let (i0, i1, j0, j1) = (i0 as i64, i1 as i64, j0 as i64, j1 as i64);
        let cstyle = if content == pid {
            pstyle
        } else {
            self.style_of(content)
        };
        b.group(opts, Some(mask), |b| {
            for j in j0..j1 {
                for i in i0..i1 {
                    let at = base.mul(&Tf::translate(x + i as f64 * tw, y + j as f64 * th));
                    let tile = at.mul(&inner);
                    if clip {
                        let rect = Shape::Rect {
                            x: 0.0,
                            y: 0.0,
                            w: tw as f32,
                            h: th as f32,
                            rx: 0.0,
                        };
                        let ropts = pigment_render::cmd::DrawOpts {
                            opacity: 1.0,
                            transform: Some(at.to_matrix()),
                        };
                        let m = move |b: &mut SceneBuilder| {
                            b.fill(rect.clone(), Paint::Solid([1.0; 4]), ropts)
                        };
                        b.group(GroupOpts::default(), Some(&m), |b| {
                            self.pattern_content(b, content, &cstyle, tile)
                        });
                    } else {
                        self.pattern_content(b, content, &cstyle, tile);
                    }
                }
            }
        });
        self.patterns.pop();
    }

    fn pattern_content(&mut self, b: &mut SceneBuilder, content: NodeId, style: &Style, tf: Tf) {
        self.children(b, content, style, tf);
    }
}

/// The inverse of an affine transform, if it has one.
fn invert(t: &Tf) -> Option<Tf> {
    let [a, b, c, d, e, f] = t.0;
    let det = a * d - b * c;
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    let r = 1.0 / det;
    Some(Tf([
        d * r,
        -b * r,
        -c * r,
        a * r,
        (c * f - d * e) * r,
        (b * e - a * f) * r,
    ]))
}
