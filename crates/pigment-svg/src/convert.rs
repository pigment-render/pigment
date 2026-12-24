//! The converter: walks the XML tree, resolves styles, references and units, and writes
//! Pigment commands.
//!
//! # How SVG maps onto Pigment
//!
//! - Transforms are flattened: every fill and stroke carries its full user-to-device matrix in
//!   `DrawOpts::transform`, and groups carry none (Pigment forbids a transform on a group with
//!   blur or a colour matrix). Gradient coordinates stay in the shape's user space, which is
//!   where Pigment's paint lives too.
//! - Group effects become up to two Pigment groups: the outer one carries opacity and the
//!   clip path, the inner one the filter and the mask. Group regions and masks are therefore in
//!   device space.
//! - Filters: a chain of `feColorMatrix` then `feGaussianBlur` (either may be absent) on
//!   `SourceGraphic` becomes a group's colour matrix and blur. A filter of `feTurbulence`
//!   primitives feeding `feColorMatrix`, an optional arithmetic `feComposite` with
//!   `SourceGraphic` (`k1` only) and an optional `feGaussianBlur` per layer, merged with
//!   `feMerge` (or a single such chain), becomes a noise layers op. Anything else is reported
//!   and the element is drawn without its filter.
//! - `clip-path` becomes a mask whose content is the clip shapes filled opaque white.
//! - A `pattern` fill whose tile is one rect filtered by `feTurbulence` (and optionally
//!   `feColorMatrix`) becomes Pigment's grain op; other patterns are reported.
//!
//! Every unsupported feature adds a warning and is skipped; nothing here panics on bad input.

use std::collections::{BTreeSet, HashMap};

use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{
    ColorMatrix, ColorSpace, DrawOpts, FillRule, GrainOpts, GroupOpts, LineCap, LineJoin,
    NoiseKind, NoiseLayer, NoiseLayersOpts, NoiseSource, Paint, Region, Segment, Shape, Spread,
    Stop, StrokeStyle,
};

use crate::css::{self, Rule};

mod pattern;
mod text;
use crate::values::{self, Length, Rgba, Tf, Unit};
use crate::xml::{Document, NodeId};

/// `use` elements nest at most this deep (also stops reference cycles).
const MAX_USE_DEPTH: usize = 32;
/// Elements visited at most, counting every `use` instance, clip path child and element
/// measured for a bounding box again: `use` of `use` fans out exponentially, so a tiny
/// document could otherwise write gigabytes or run for hours.
const MAX_INSTANCES: usize = 250_000;
/// Elements nest at most this deep in the render walk.
const MAX_DEPTH: usize = 512;
/// Containers this converter lets Pigment open at once (its decoder allows 256).
const CONTAINER_LIMIT: usize = 240;

const IDENTITY_MATRIX: ColorMatrix = [
    1.0, 0.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 1.0, 0.0,
];

/// An axis-aligned box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Rect {
    fn new(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect {
            x0: x,
            y0: y,
            x1: x + w,
            y1: y + h,
        }
    }

    fn w(&self) -> f64 {
        self.x1 - self.x0
    }

    fn h(&self) -> f64 {
        self.y1 - self.y0
    }

    fn union(a: Option<Rect>, b: Rect) -> Rect {
        match a {
            None => b,
            Some(a) => Rect {
                x0: a.x0.min(b.x0),
                y0: a.y0.min(b.y0),
                x1: a.x1.max(b.x1),
                y1: a.y1.max(b.y1),
            },
        }
    }

    fn add(r: &mut Option<Rect>, x: f64, y: f64) {
        *r = Some(Rect::union(
            *r,
            Rect {
                x0: x,
                y0: y,
                x1: x,
                y1: y,
            },
        ));
    }

    /// The device box of this box under `tf` (exact when `tf` has no rotation or skew).
    fn transformed(&self, tf: &Tf) -> Rect {
        let mut r = None;
        for (x, y) in [
            (self.x0, self.y0),
            (self.x1, self.y0),
            (self.x0, self.y1),
            (self.x1, self.y1),
        ] {
            let (px, py) = tf.apply(x, y);
            Rect::add(&mut r, px, py);
        }
        r.unwrap_or(*self)
    }

    fn region(&self) -> Region {
        region_of(self.x0, self.y0, self.x1, self.y1)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum PaintSpec {
    None,
    Color(Rgba),
    CurrentColor,
    /// A paint server reference and its fallback.
    Url(String, Option<Box<PaintSpec>>),
}

/// The cascade's result for one element. Inherited properties come from the parent; the rest
/// are reset for every element.
#[derive(Debug, Clone)]
struct Style {
    fill: PaintSpec,
    fill_opacity: f64,
    fill_rule: FillRule,
    clip_rule: FillRule,
    stroke: PaintSpec,
    stroke_opacity: f64,
    stroke_width: Length,
    linecap: LineCap,
    linejoin: LineJoin,
    miterlimit: f64,
    dasharray: Option<Vec<Length>>,
    dashoffset: Length,
    color: Rgba,
    visible: bool,
    font_size: f64,
    cif_linear: bool,
    /// Text properties (inherited): `font-family` as written, `font-style`, `font-weight`,
    /// `font-stretch` (1 to 9), `letter-spacing`, `word-spacing`, `text-anchor` and whether
    /// kerning is on.
    font_family: Option<std::rc::Rc<str>>,
    font_style: pigment_font::Style,
    font_weight: u16,
    font_stretch: u16,
    letter_spacing: Length,
    word_spacing: Length,
    anchor: text::Anchor,
    kerning: bool,
    // Not inherited.
    display: bool,
    opacity: f64,
    stop_color: PaintSpec,
    stop_opacity: f64,
    filter: Option<String>,
    mask: Option<String>,
    clip_path: Option<String>,
    transform: Option<Tf>,
    /// `transform-origin` as written (applied by [`Converter::local_transform`]).
    transform_origin: Option<String>,
    /// `background-color` (the root element only).
    background: Option<Rgba>,
}

impl Default for Style {
    fn default() -> Self {
        Style {
            fill: PaintSpec::Color([0.0, 0.0, 0.0, 1.0]),
            fill_opacity: 1.0,
            fill_rule: FillRule::NonZero,
            clip_rule: FillRule::NonZero,
            stroke: PaintSpec::None,
            stroke_opacity: 1.0,
            stroke_width: Length::new(1.0, Unit::None),
            linecap: LineCap::Butt,
            linejoin: LineJoin::Miter,
            miterlimit: 4.0,
            dasharray: None,
            dashoffset: Length::new(0.0, Unit::None),
            color: [0.0, 0.0, 0.0, 1.0],
            visible: true,
            // usvg's default (resvg's `font_size` option), not CSS's 16.
            font_size: 12.0,
            cif_linear: true,
            font_family: None,
            font_style: pigment_font::Style::Normal,
            font_weight: 400,
            font_stretch: 5,
            letter_spacing: Length::new(0.0, Unit::None),
            word_spacing: Length::new(0.0, Unit::None),
            anchor: text::Anchor::Start,
            kerning: true,
            display: true,
            opacity: 1.0,
            stop_color: PaintSpec::Color([0.0, 0.0, 0.0, 1.0]),
            stop_opacity: 1.0,
            filter: None,
            mask: None,
            clip_path: None,
            transform: None,
            transform_origin: None,
            background: None,
        }
    }
}

impl Style {
    /// The style a child starts from: inherited properties kept, the others reset.
    fn child(&self) -> Style {
        let d = Style::default();
        Style {
            display: d.display,
            opacity: d.opacity,
            stop_color: d.stop_color,
            stop_opacity: d.stop_opacity,
            filter: None,
            mask: None,
            clip_path: None,
            transform: None,
            transform_origin: None,
            background: None,
            ..self.clone()
        }
    }
}

/// Which viewport dimension a percentage refers to.
#[derive(Clone, Copy)]
enum Dir {
    X,
    Y,
    Diag,
}

/// The output of [`Converter::run`].
pub struct Output {
    pub commands: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConvertError {
    /// The root element is not `svg`.
    NotSvg,
    /// The document's width or height is not positive (or too large for Pigment).
    Size,
}

pub struct Converter<'d, 'a> {
    doc: &'d Document<'a>,
    /// The fonts text is laid out with, and the faces each font request resolved to.
    fonts: &'d [pigment_font::Face],
    font_cache: HashMap<text::FontKey, Option<usize>>,
    /// The patterns being painted, innermost last (a pattern cannot paint with itself).
    patterns: Vec<NodeId>,
    ids: HashMap<&'d str, NodeId>,
    rules: Vec<Rule>,
    warnings: BTreeSet<String>,
    /// The warnings that are notes ([`Converter::note`]): input handled as the spec or resvg does,
    /// or a small approximation. The rest dropped or misdrew content.
    notes: BTreeSet<String>,
    /// The current viewport (for percentages).
    viewport: (f64, f64),
    /// `use` elements being instantiated (cycle guard).
    use_stack: Vec<NodeId>,
    depth: usize,
    /// Pigment containers open around the current element (see `CONTAINER_LIMIT`).
    containers: usize,
    /// Elements instantiated so far (see `MAX_INSTANCES`).
    instances: usize,
}

impl<'d, 'a> Converter<'d, 'a> {
    pub fn new(doc: &'d Document<'a>, fonts: &'d [pigment_font::Face]) -> Self {
        let mut ids = HashMap::new();
        let mut rules = Vec::new();
        let mut warnings = BTreeSet::new();
        for (i, n) in doc.nodes.iter().enumerate() {
            if !matches!(n.kind, crate::xml::Kind::Element { .. }) {
                continue;
            }
            let id = i as NodeId;
            if let Some(v) = doc.attr(id, "id") {
                ids.entry(v).or_insert(id);
            }
            if doc.name(id) == "style" {
                let ty = doc.attr(id, "type").unwrap_or("text/css");
                if ty.is_empty() || ty.eq_ignore_ascii_case("text/css") {
                    let (mut r, skipped) = css::sheet(&doc.text(id));
                    let base = rules.len();
                    for rule in &mut r {
                        rule.order += base;
                    }
                    rules.extend(r);
                    warnings.extend(skipped.into_iter().map(|s| format!("unsupported {s}")));
                }
            }
        }
        Converter {
            doc,
            fonts,
            font_cache: HashMap::new(),
            patterns: Vec::new(),
            ids,
            rules,
            warnings,
            notes: BTreeSet::new(),
            viewport: (100.0, 100.0),
            use_stack: Vec::new(),
            depth: 0,
            containers: 0,
            instances: 0,
        }
    }

    /// Every warning, sorted, and the ones that are not notes (content dropped or misdrawn).
    pub fn warnings(self) -> (Vec<String>, Vec<String>) {
        let unsupported = self
            .warnings
            .iter()
            .filter(|w| !self.notes.contains(*w))
            .cloned()
            .collect();
        (self.warnings.into_iter().collect(), unsupported)
    }

    /// Something the reader cannot draw: content is dropped or drawn differently.
    fn warn(&mut self, w: impl Into<String>) {
        self.warnings.insert(w.into());
    }

    /// A warning that is not a loss: invalid or non-finite input skipped as the spec (and resvg)
    /// skips it, an unknown element, a reference cycle, or a small approximation (a region under
    /// rotation, an averaged anisotropic blur, antialiased crisp edges).
    fn note(&mut self, w: impl Into<String>) {
        let w = w.into();
        self.notes.insert(w.clone());
        self.warnings.insert(w);
    }

    pub fn run(&mut self) -> Result<Output, ConvertError> {
        let doc = self.doc;
        let root = doc.root_element().ok_or(ConvertError::NotSvg)?;
        if doc.name(root) != "svg" {
            return Err(ConvertError::NotSvg);
        }
        let style = self.style(root, &Style::default());
        let vb = self.view_box(root);
        let fs = style.font_size;
        let dim = |c: &Self, name: &str, vbd: Option<f64>| -> f64 {
            match doc.attr(root, name).and_then(values::length) {
                Some(Length {
                    value,
                    unit: Unit::Percent,
                }) => vbd.unwrap_or(100.0) * value / 100.0,
                Some(l) => c.abs_len(l, fs),
                None => vbd.unwrap_or(100.0),
            }
        };
        let mut w = dim(self, "width", vb.map(|v| v.w()));
        let mut h = dim(self, "height", vb.map(|v| v.h()));
        // Only one of width and height given, with a viewBox: keep its aspect ratio.
        if let Some(v) = vb {
            let has_w = doc.attr(root, "width").is_some();
            let has_h = doc.attr(root, "height").is_some();
            if has_w && !has_h && v.w() > 0.0 {
                h = w * v.h() / v.w();
            } else if has_h && !has_w && v.h() > 0.0 {
                w = h * v.w() / v.h();
            }
        }
        if !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite()) {
            return Err(ConvertError::Size);
        }
        let (pw, ph) = (w.ceil(), h.ceil());
        if pw > f64::from(pigment_render::cmd::MAX_SIZE)
            || ph > f64::from(pigment_render::cmd::MAX_SIZE)
        {
            return Err(ConvertError::Size);
        }
        let mut b = SceneBuilder::new(pw as u32, ph as u32);
        let mut ctm = Tf::IDENTITY;
        self.viewport = (w, h);
        if let Some(v) = vb {
            let par = doc.attr(root, "preserveAspectRatio").unwrap_or("");
            ctm = view_box_tf(v, par, w, h);
            self.viewport = (v.w(), v.h());
        }
        // The root's own transform applies outside its viewBox mapping, about the centre of
        // its box unless `transform-origin` says otherwise (CSS box rules).
        if let Some(t) = self.local_transform(&style, (w, h), (w / 2.0, h / 2.0)) {
            ctm = t.mul(&ctm);
        }
        if let Some(bg) = style.background {
            b.fill(
                Shape::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: pw as f32,
                    h: ph as f32,
                    rx: 0.0,
                },
                Paint::Solid(bg),
                DrawOpts::default(),
            );
        }
        if style.display {
            self.group_effects(&mut b, root, &style, ctm, &|c, b, ctm| {
                c.children(b, root, &style, ctm);
            });
        }
        Ok(Output {
            commands: b.finish(),
            width: pw as u32,
            height: ph as u32,
        })
    }

    fn view_box(&self, id: NodeId) -> Option<Rect> {
        let v = values::number_list(self.doc.attr(id, "viewBox")?)?;
        (v.len() == 4 && v[2] > 0.0 && v[3] > 0.0).then(|| Rect::new(v[0], v[1], v[2], v[3]))
    }

    // ---- Style -------------------------------------------------------------------------

    /// The element's computed style, cascaded from the document root (for elements reached by
    /// reference, such as gradient stops).
    fn style_of(&mut self, id: NodeId) -> Style {
        let parent = self.doc.node(id).parent;
        let ps = if parent != u32::MAX && self.doc.is_element(parent) {
            self.style_of(parent)
        } else {
            Style::default()
        };
        self.style(id, &ps)
    }

    /// The element's own transform with its `transform-origin` applied. Percentages refer to
    /// `base` (the viewport); `default` is the origin when none is given.
    fn local_transform(&self, s: &Style, base: (f64, f64), default: (f64, f64)) -> Option<Tf> {
        let t = s.transform?;
        let (ox, oy) = match &s.transform_origin {
            None => default,
            Some(o) => self.origin(o, base, s.font_size).unwrap_or(default),
        };
        if ox == 0.0 && oy == 0.0 {
            return Some(t);
        }
        Some(Tf::translate(ox, oy).mul(&t).mul(&Tf::translate(-ox, -oy)))
    }

    /// A `transform-origin` value: one or two of keywords, lengths and percentages.
    fn origin(&self, v: &str, base: (f64, f64), fs: f64) -> Option<(f64, f64)> {
        let mut x = None;
        let mut y = None;
        let items: Vec<&str> = v.split_ascii_whitespace().take(2).collect();
        let one = |c: &Self, it: &str, b: f64| -> Option<f64> {
            let l = values::length(it)?;
            Some(if l.unit == Unit::Percent {
                b * l.value / 100.0
            } else {
                c.abs_len(l, fs)
            })
        };
        for (i, it) in items.iter().enumerate() {
            match *it {
                "left" => x = Some(0.0),
                "right" => x = Some(base.0),
                "top" => y = Some(0.0),
                "bottom" => y = Some(base.1),
                "center" => {
                    if i == 0 && items.len() == 2 && matches!(items[1], "left" | "right") {
                        y = Some(base.1 / 2.0);
                    } else if x.is_none() && i == 0 {
                        x = Some(base.0 / 2.0);
                    } else {
                        y = Some(base.1 / 2.0);
                    }
                }
                _ => {
                    if i == 0 {
                        x = Some(one(self, it, base.0)?);
                    } else {
                        y = Some(one(self, it, base.1)?);
                    }
                }
            }
        }
        Some((x.unwrap_or(base.0 / 2.0), y.unwrap_or(base.1 / 2.0)))
    }

    /// The element's computed style, from its parent's.
    fn style(&mut self, id: NodeId, parent: &Style) -> Style {
        let mut s = parent.child();
        let doc = self.doc;
        // Presentation attributes, then CSS rules, then the style attribute (each later one
        // wins); `!important` declarations last.
        for a in doc.attrs(id) {
            if a.name == "transform" {
                match values::transform(&a.value) {
                    Some(t) => s.transform = Some(t),
                    None => self.note(format!("invalid transform `{}`", a.value)),
                }
                continue;
            }
            if a.name != "style" && is_property(a.name) {
                self.apply(&mut s, parent, a.name, &a.value);
            }
        }
        let style_attr = doc.attr(id, "style");
        if self.rules.is_empty() && style_attr.is_none() {
            return s;
        }
        let mut matched: Vec<(u32, usize, usize)> = Vec::new();
        for (i, r) in self.rules.iter().enumerate() {
            if r.selector.matches(doc, id) {
                matched.push((r.selector.specificity, r.order, i));
            }
        }
        matched.sort_unstable();
        let style_text = style_attr.map(css::strip_comments);
        let style_decls = style_text
            .as_deref()
            .map(css::declarations)
            .unwrap_or_default();
        let mut decls: Vec<(String, String, bool)> = Vec::new();
        for &(_, _, i) in &matched {
            decls.extend(self.rules[i].decls.iter().cloned());
        }
        decls.extend(
            style_decls
                .iter()
                .map(|d| (d.name.to_string(), d.value.to_string(), d.important)),
        );
        for important in [false, true] {
            for (name, value, imp) in &decls {
                if *imp != important {
                    continue;
                }
                if name == "transform" {
                    match values::transform(value) {
                        Some(t) => s.transform = Some(t),
                        None => self.note(format!("invalid transform `{value}`")),
                    }
                } else if is_property(name) {
                    self.apply(&mut s, parent, name, value);
                } else if name != "marker" {
                    self.warn(format!("unsupported CSS property `{name}`"));
                }
            }
        }
        s
    }

    /// Apply one declaration. Invalid values are ignored (the property keeps its inherited or
    /// initial value).
    fn apply(&mut self, s: &mut Style, parent: &Style, name: &str, value: &str) {
        let v = value.trim();
        if v == "inherit" {
            match name {
                "opacity" => s.opacity = parent.opacity,
                "stop-color" => s.stop_color = parent.stop_color.clone(),
                "stop-opacity" => s.stop_opacity = parent.stop_opacity,
                "display" => s.display = parent.display,
                _ => {} // Inherited properties already hold the parent's value.
            }
            return;
        }
        let opacity = |v: &str| -> Option<f64> {
            let l = values::length(v)?;
            match l.unit {
                Unit::None => Some(l.value.clamp(0.0, 1.0)),
                Unit::Percent => Some((l.value / 100.0).clamp(0.0, 1.0)),
                _ => None,
            }
        };
        match name {
            "fill" => {
                if let Some(p) = self.paint_spec(v) {
                    s.fill = p;
                }
            }
            "stroke" => {
                if let Some(p) = self.paint_spec(v) {
                    s.stroke = p;
                }
            }
            "fill-opacity" => s.fill_opacity = opacity(v).unwrap_or(s.fill_opacity),
            "stroke-opacity" => s.stroke_opacity = opacity(v).unwrap_or(s.stroke_opacity),
            "opacity" => s.opacity = opacity(v).unwrap_or(s.opacity),
            "stop-opacity" => s.stop_opacity = opacity(v).unwrap_or(s.stop_opacity),
            "fill-rule" | "clip-rule" => {
                let r = match v {
                    "nonzero" => Some(FillRule::NonZero),
                    "evenodd" => Some(FillRule::EvenOdd),
                    _ => None,
                };
                if let Some(r) = r {
                    if name == "fill-rule" {
                        s.fill_rule = r;
                    } else {
                        s.clip_rule = r;
                    }
                }
            }
            "stroke-width" => {
                if let Some(l) = values::length(v) {
                    // A negative width is kept and draws nothing (as resvg does).
                    s.stroke_width = l;
                }
            }
            "stroke-linecap" => {
                s.linecap = match v {
                    "butt" => LineCap::Butt,
                    "round" => LineCap::Round,
                    "square" => LineCap::Square,
                    _ => s.linecap,
                }
            }
            "stroke-linejoin" => {
                s.linejoin = match v {
                    "miter" | "miter-clip" | "arcs" => LineJoin::Miter,
                    "round" => LineJoin::Round,
                    "bevel" => LineJoin::Bevel,
                    _ => s.linejoin,
                }
            }
            "stroke-miterlimit" => {
                if let Some(m) = values::number(v).filter(|m| *m >= 1.0) {
                    s.miterlimit = m;
                }
            }
            "stroke-dasharray" => {
                if v == "none" {
                    s.dasharray = None;
                } else if let Some(l) = values::length_list(v) {
                    s.dasharray = Some(l);
                }
            }
            "stroke-dashoffset" => {
                if let Some(l) = values::length(v) {
                    s.dashoffset = l;
                }
            }
            "color" => {
                if v.eq_ignore_ascii_case("currentcolor") {
                    // Keeps the inherited colour.
                } else if let Some(c) = values::color(v) {
                    s.color = c;
                }
            }
            "stop-color" => {
                if v.eq_ignore_ascii_case("currentcolor") {
                    s.stop_color = PaintSpec::Color(s.color);
                } else if let Some(c) = values::color(v) {
                    s.stop_color = PaintSpec::Color(c);
                }
            }
            "display" => s.display = v != "none",
            "visibility" => s.visible = v == "visible",
            "font-size" => {
                if let Some(l) = values::length(v) {
                    s.font_size = match l.unit {
                        Unit::Percent => parent.font_size * l.value / 100.0,
                        Unit::Em => parent.font_size * l.value,
                        Unit::Ex => parent.font_size * l.value / 2.0,
                        _ => self.abs_len(l, parent.font_size),
                    };
                }
            }
            "color-interpolation-filters" => match v {
                "sRGB" => s.cif_linear = false,
                "linearRGB" | "auto" => s.cif_linear = true,
                _ => {}
            },
            "filter" => s.filter = (v != "none").then(|| v.to_string()),
            "mask" => s.mask = (v != "none").then(|| v.to_string()),
            "clip-path" => s.clip_path = (v != "none").then(|| v.to_string()),
            "mix-blend-mode" if v != "normal" => {
                self.warn(format!("unsupported mix-blend-mode `{v}`"))
            }
            "isolation" | "mix-blend-mode" => {}
            "paint-order"
                if v != "normal"
                    && v != "fill"
                    && v != "fill stroke"
                    && v != "fill stroke markers" =>
            {
                self.warn("unsupported paint-order")
            }
            "shape-rendering" if v == "crispEdges" || v == "optimizeSpeed" => self.note(format!(
                "unsupported shape-rendering `{v}` (drawn antialiased)"
            )),
            "vector-effect" if v != "none" => self.warn(format!("unsupported vector-effect `{v}`")),
            "marker" | "marker-start" | "marker-mid" | "marker-end" if v != "none" => {
                self.warn("unsupported markers")
            }
            "mask-type" if v == "alpha" => self.warn("unsupported mask-type `alpha`"),
            "font-family" => s.font_family = Some(v.into()),
            "font-style" => {
                s.font_style = match v {
                    "normal" => pigment_font::Style::Normal,
                    "italic" => pigment_font::Style::Italic,
                    "oblique" => pigment_font::Style::Oblique,
                    _ => s.font_style,
                }
            }
            "font-weight" => {
                // usvg's: the keywords, the nine round numbers, and bolder and lighter.
                let w = parent.font_weight;
                s.font_weight = match v {
                    "normal" => 400,
                    "bold" => 700,
                    "bolder" => (w + if w == 400 { 300 } else { 100 }).clamp(100, 900),
                    "lighter" => w
                        .saturating_sub(if w == 400 { 200 } else { 100 })
                        .clamp(100, 900),
                    _ => match v.parse::<u16>() {
                        Ok(n) if n % 100 == 0 && (100..=900).contains(&n) => n,
                        _ => s.font_weight,
                    },
                }
            }
            "font-stretch" => {
                s.font_stretch = match v {
                    "ultra-condensed" => 1,
                    "extra-condensed" => 2,
                    "narrower" | "condensed" => 3,
                    "semi-condensed" => 4,
                    "semi-expanded" => 6,
                    "wider" | "expanded" => 7,
                    "extra-expanded" => 8,
                    "ultra-expanded" => 9,
                    _ => 5,
                }
            }
            "letter-spacing" | "word-spacing" => {
                let l = if v == "normal" {
                    Some(Length::new(0.0, Unit::None))
                } else {
                    values::length(v)
                };
                if let Some(l) = l {
                    if name == "letter-spacing" {
                        s.letter_spacing = l;
                    } else {
                        s.word_spacing = l;
                    }
                }
            }
            "text-anchor" => {
                s.anchor = match v {
                    "start" => text::Anchor::Start,
                    "middle" => text::Anchor::Middle,
                    "end" => text::Anchor::End,
                    _ => s.anchor,
                }
            }
            "kerning" => s.kerning = values::length(v).is_none_or(|l| l.value != 0.0),
            "font-kerning" => s.kerning = v != "none",
            "text-decoration" if v != "none" => {
                self.warn(format!("unsupported text-decoration `{v}`"))
            }
            "dominant-baseline" | "alignment-baseline"
                if !matches!(v, "auto" | "baseline" | "alphabetic") =>
            {
                self.warn(format!("unsupported {name} `{v}`"))
            }
            "baseline-shift" if !matches!(v, "baseline" | "0") => {
                self.warn("unsupported baseline-shift")
            }
            "writing-mode" if !matches!(v, "lr" | "lr-tb" | "horizontal-tb") => {
                self.warn(format!("unsupported writing-mode `{v}`"))
            }
            "direction" if v == "rtl" => self.warn("unsupported direction `rtl`"),
            "font-variant" if v != "normal" => self.warn(format!("unsupported font-variant `{v}`")),
            "font" => self.warn("unsupported `font` shorthand"),
            "text-rendering" if v == "optimizeSpeed" => {
                self.note("unsupported text-rendering `optimizeSpeed` (drawn antialiased)")
            }
            "transform-origin" => s.transform_origin = Some(v.to_string()),
            "background-color" => s.background = values::color(v),
            _ => {}
        }
    }

    fn paint_spec(&mut self, v: &str) -> Option<PaintSpec> {
        if v == "none" {
            return Some(PaintSpec::None);
        }
        if v.eq_ignore_ascii_case("currentcolor") {
            return Some(PaintSpec::CurrentColor);
        }
        if v.starts_with("url(") {
            let close = v.find(')')?;
            let id = func_iri(&v[..=close])?;
            let rest = v[close + 1..].trim();
            let fallback = if rest.is_empty() {
                None
            } else {
                Some(Box::new(self.paint_spec(rest)?))
            };
            return Some(PaintSpec::Url(id.to_string(), fallback));
        }
        if v == "context-fill" || v == "context-stroke" {
            self.warn(format!("unsupported paint `{v}`"));
            return Some(PaintSpec::None);
        }
        values::color(v).map(PaintSpec::Color)
    }

    // ---- Units -------------------------------------------------------------------------

    /// A length with no percentage in user units (`font_size` for em and ex).
    fn abs_len(&self, l: Length, font_size: f64) -> f64 {
        l.value
            * match l.unit {
                Unit::None | Unit::Px | Unit::Percent => 1.0,
                Unit::Em => font_size,
                Unit::Ex => font_size / 2.0,
                Unit::In => 96.0,
                Unit::Cm => 96.0 / 2.54,
                Unit::Mm => 96.0 / 25.4,
                Unit::Pt => 4.0 / 3.0,
                Unit::Pc => 16.0,
            }
    }

    /// A length in user units; percentages of the current viewport.
    fn len(&self, l: Length, dir: Dir, font_size: f64) -> f64 {
        if l.unit == Unit::Percent {
            let (w, h) = self.viewport;
            let base = match dir {
                Dir::X => w,
                Dir::Y => h,
                Dir::Diag => ((w * w + h * h) / 2.0).sqrt(),
            };
            return base * l.value / 100.0;
        }
        self.abs_len(l, font_size)
    }

    fn href(&self, id: NodeId) -> Option<&'d str> {
        let doc = self.doc;
        doc.attr(id, "href").or_else(|| doc.attr(id, "xlink:href"))
    }

    /// The element of this document that `id`'s `href` names.
    fn href_target(&self, id: NodeId) -> Option<NodeId> {
        let name = self.href(id)?.trim().strip_prefix('#')?;
        self.ids.get(name).copied()
    }

    /// `id` and the elements its `href`s lead to, cycle-safe, up to the first one not named in
    /// `names`; false if such an element ended it.
    fn href_chain(&self, id: NodeId, names: &[&str]) -> (Vec<NodeId>, bool) {
        let mut chain = vec![id];
        let mut cur = id;
        while let Some(next) = self.href_target(cur) {
            if chain.contains(&next) {
                break;
            }
            if !names.contains(&self.doc.name(next)) {
                return (chain, false);
            }
            chain.push(next);
            cur = next;
        }
        (chain, true)
    }

    /// An attribute as a length in user units, or `default` when absent or invalid.
    fn attr_len(&mut self, id: NodeId, name: &str, dir: Dir, fs: f64, default: f64) -> f64 {
        match self.doc.attr(id, name) {
            None => default,
            Some(v) => match values::length(v) {
                Some(l) => self.len(l, dir, fs),
                None => {
                    self.note(format!("invalid `{name}` value `{v}`"));
                    default
                }
            },
        }
    }

    // ---- Tree walk ---------------------------------------------------------------------

    fn children(&mut self, b: &mut SceneBuilder, id: NodeId, style: &Style, ctm: Tf) {
        let doc = self.doc;
        for c in doc.children(id) {
            if doc.is_element(c) {
                self.element(b, c, style, ctm);
            }
        }
    }

    /// Count one more element instance; false (with a warning) once the budget is spent.
    fn instantiate(&mut self) -> bool {
        if self.instances >= MAX_INSTANCES {
            self.warn(format!(
                "too many elements (over {MAX_INSTANCES}, counting `use` instances); the rest is skipped"
            ));
            return false;
        }
        self.instances += 1;
        true
    }

    fn element(&mut self, b: &mut SceneBuilder, id: NodeId, parent: &Style, ctm: Tf) {
        let name = self.doc.name(id);
        match name {
            "g" | "a" | "path" | "rect" | "circle" | "ellipse" | "line" | "polyline"
            | "polygon" | "use" | "svg" | "switch" | "text" => {}
            // Not rendered directly, or nothing to draw.
            "defs" | "linearGradient" | "radialGradient" | "pattern" | "clipPath" | "mask"
            | "filter" | "symbol" | "style" | "title" | "desc" | "metadata" | "stop" => return,
            "image" | "marker" | "foreignObject" => {
                self.warn(format!("unsupported element <{name}>"));
                return;
            }
            _ => {
                if name != crate::xml::FOREIGN {
                    self.note(format!("unknown element <{name}>"));
                }
                return;
            }
        }
        if !condition_passed(self.doc, id) {
            return;
        }
        if self.depth >= MAX_DEPTH {
            self.warn("elements nest too deep; the rest is skipped");
            return;
        }
        if !self.instantiate() {
            return;
        }
        let style = self.style(id, parent);
        if !style.display {
            return;
        }
        let vp = self.viewport;
        let ctm = match self.local_transform(&style, vp, (0.0, 0.0)) {
            Some(t) => ctm.mul(&t),
            None => ctm,
        };
        if ctm.det() == 0.0 || !ctm.det().is_finite() {
            return;
        }
        if !finite(&ctm.to_matrix()) {
            self.note("non-finite geometry skipped");
            return;
        }
        self.depth += 1;
        match name {
            "use" => self.use_element(b, id, &style, ctm),
            "svg" => {
                // A nested viewport.
                let fs = style.font_size;
                let x = self.attr_len(id, "x", Dir::X, fs, 0.0);
                let y = self.attr_len(id, "y", Dir::Y, fs, 0.0);
                let w = self.attr_len(id, "width", Dir::X, fs, self.viewport.0);
                let h = self.attr_len(id, "height", Dir::Y, fs, self.viewport.1);
                if w > 0.0 && h > 0.0 {
                    let vp = Rect::new(x, y, w, h);
                    self.viewport_children(b, id, &style, ctm, vp, None);
                }
            }
            "g" | "a" => {
                self.group_effects(b, id, &style, ctm, &|c, b, ctm| {
                    c.children(b, id, &style, ctm)
                });
            }
            "text" => {
                self.group_effects(b, id, &style, ctm, &|c, b, ctm| c.text(b, id, &style, ctm));
            }
            "switch" => {
                // The first child element whose conditions pass.
                let doc = self.doc;
                if let Some(child) = doc
                    .children(id)
                    .find(|&c| doc.is_element(c) && condition_passed(doc, c))
                {
                    self.group_effects(b, id, &style, ctm, &|c, b, ctm| {
                        c.element(b, child, &style, ctm)
                    });
                }
            }
            _ => {
                self.group_effects(b, id, &style, ctm, &|c, b, ctm| c.shape(b, id, &style, ctm));
            }
        }
        self.depth -= 1;
    }

    /// Children of a nested `svg` (or an instantiated `symbol`) in the viewport `vp` (in the
    /// current user space), clipped to it unless `overflow` is visible.
    fn viewport_children(
        &mut self,
        b: &mut SceneBuilder,
        id: NodeId,
        style: &Style,
        ctm: Tf,
        vp: Rect,
        source: Option<NodeId>,
    ) {
        let src = source.unwrap_or(id);
        let mut inner = ctm.mul(&Tf::translate(vp.x0, vp.y0));
        let saved = self.viewport;
        self.viewport = (vp.w(), vp.h());
        if let Some(v) = self.view_box(src) {
            let par = self.doc.attr(src, "preserveAspectRatio").unwrap_or("");
            inner = inner.mul(&view_box_tf(v, par, vp.w(), vp.h()));
            self.viewport = (v.w(), v.h());
        }
        let overflow = self.doc.attr(src, "overflow").unwrap_or("hidden");
        let clip = !matches!(overflow, "visible" | "auto");
        self.group_effects(b, id, style, ctm, &|c, b, _| {
            if clip {
                // An antialiased clip, as resvg's clip path for a viewport.
                let rect = Shape::Rect {
                    x: vp.x0 as f32,
                    y: vp.y0 as f32,
                    w: vp.w() as f32,
                    h: vp.h() as f32,
                    rx: 0.0,
                };
                let opts = DrawOpts {
                    opacity: 1.0,
                    transform: (!ctm.is_identity()).then(|| ctm.to_matrix()),
                };
                if !finite_draw(&rect, &Paint::Solid([1.0; 4]), &opts, None) {
                    c.note("non-finite geometry skipped");
                    return;
                }
                let mask = |b: &mut SceneBuilder| {
                    b.fill(rect.clone(), Paint::Solid([1.0, 1.0, 1.0, 1.0]), opts);
                };
                // The layer is the clip's box grown by 2 pixels, as resvg's: tiny-skia
                // antialiases a curve cut at a layer edge differently from a whole one.
                let region = layer_region(vp.transformed(&ctm));
                b.group(
                    GroupOpts {
                        region: Some(region),
                        ..GroupOpts::default()
                    },
                    Some(&mask),
                    |b| c.children(b, src, style, inner),
                );
            } else {
                c.children(b, src, style, inner);
            }
        });
        self.viewport = saved;
    }

    fn use_element(&mut self, b: &mut SceneBuilder, id: NodeId, style: &Style, ctm: Tf) {
        let doc = self.doc;
        let Some(target) = self.href_target(id) else {
            if self.href(id).is_some() {
                self.note("`use` references a missing or external element");
            }
            return;
        };
        if self.use_stack.contains(&id)
            || self.use_stack.len() >= MAX_USE_DEPTH
            || is_ancestor(doc, target, id)
        {
            self.note("`use` reference cycle skipped");
            return;
        }
        let fs = style.font_size;
        let x = self.attr_len(id, "x", Dir::X, fs, 0.0);
        let y = self.attr_len(id, "y", Dir::Y, fs, 0.0);
        let inner = ctm.mul(&Tf::translate(x, y));
        self.use_stack.push(id);
        let tname = doc.name(target);
        match tname {
            "symbol" | "svg" => {
                let (vw, vh) = self.viewport;
                let w = self.attr_len(id, "width", Dir::X, fs, f64::NAN);
                let h = self.attr_len(id, "height", Dir::Y, fs, f64::NAN);
                let tw = self.attr_len(target, "width", Dir::X, fs, vw);
                let th = self.attr_len(target, "height", Dir::Y, fs, vh);
                let (w, h) = (
                    if w.is_nan() { tw } else { w },
                    if h.is_nan() { th } else { h },
                );
                let tstyle = self.style(target, style);
                if tstyle.display && w > 0.0 && h > 0.0 {
                    let (sx, sy) = if tname == "svg" {
                        (
                            self.attr_len(target, "x", Dir::X, fs, 0.0),
                            self.attr_len(target, "y", Dir::Y, fs, 0.0),
                        )
                    } else {
                        (0.0, 0.0)
                    };
                    let t = self
                        .local_transform(&tstyle, self.viewport, (0.0, 0.0))
                        .map_or(inner, |t| inner.mul(&t));
                    self.group_effects(b, id, style, ctm, &|c, b, _| {
                        c.viewport_children(b, target, &tstyle, t, Rect::new(sx, sy, w, h), None);
                    });
                }
            }
            _ => {
                self.group_effects(b, id, style, ctm, &|c, b, _| {
                    c.element(b, target, style, inner)
                });
            }
        }
        self.use_stack.pop();
    }

    /// Draw `body` with the element's group effects (opacity, filter, clip-path, mask) around
    /// it. `body` gets the converter, the builder and the CTM to draw with.
    fn group_effects(
        &mut self,
        b: &mut SceneBuilder,
        id: NodeId,
        style: &Style,
        ctm: Tf,
        body: &dyn Fn(&mut Self, &mut SceneBuilder, Tf),
    ) {
        let opacity = style.opacity;
        let filter = style
            .filter
            .clone()
            .and_then(|f| self.filter(id, &f, style, ctm));
        if matches!(filter, Some(Filter::Invisible)) {
            return;
        }
        let clip = style
            .clip_path
            .clone()
            .and_then(|c| self.clip_mask(id, &c, ctm));
        if matches!(clip, Some(None)) {
            return; // A clip path that clips everything (or a broken reference).
        }
        let mask = style.mask.clone().and_then(|m| self.mask(id, &m, ctm));
        if matches!(mask, Some(None)) {
            return;
        }
        let clip = clip.flatten();
        let mask = mask.flatten();
        if opacity >= 1.0 && filter.is_none() && clip.is_none() && mask.is_none() {
            // A shape with only opacity folds it into its draws (see `shape`).
            body(self, b, ctm);
            return;
        }
        let is_shape = !matches!(
            self.doc.name(id),
            "g" | "a" | "svg" | "use" | "switch" | "text"
        );
        if filter.is_none()
            && clip.is_none()
            && mask.is_none()
            && is_shape
            && !self.has_fill_and_stroke(style)
        {
            body(self, b, ctm);
            return;
        }
        // Pigment opens at most 256 containers at once (`cmd::MAX_DEPTH`); an element opens
        // up to four here (two groups, a mask body, and a clip or noise body).
        if self.containers + 4 > CONTAINER_LIMIT {
            self.warn("group effects nest too deep; the innermost are dropped");
            body(self, b, ctm);
            return;
        }
        self.containers += 4;
        self.effect_groups(b, style, ctm, body, opacity, filter, clip, mask);
        self.containers -= 4;
    }

    /// The groups of [`Self::group_effects`].
    #[allow(clippy::too_many_arguments)]
    fn effect_groups(
        &mut self,
        b: &mut SceneBuilder,
        style: &Style,
        ctm: Tf,
        body: &dyn Fn(&mut Self, &mut SceneBuilder, Tf),
        opacity: f64,
        filter: Option<Filter>,
        clip: Option<(Vec<u8>, Option<Rect>)>,
        mask: Option<Vec<u8>>,
    ) {
        // Outer group: opacity and clip. Inner: filter and mask.
        let draw_inner = |c: &mut Self, b: &mut SceneBuilder| match &filter {
            Some(Filter::Noise(n)) => c.noise(b, n, style, ctm, body),
            Some(Filter::Group {
                region,
                blur,
                matrix,
                linear,
            }) => {
                let opts = GroupOpts {
                    region: Some(*region),
                    blur: *blur,
                    color_matrix: *matrix,
                    color_space: if *linear {
                        ColorSpace::Linear
                    } else {
                        ColorSpace::Srgb
                    },
                    ..GroupOpts::default()
                };
                if !finite_group(&opts) {
                    c.note("non-finite filter skipped");
                    return body(c, b, ctm);
                }
                let mask_fn = mask
                    .as_ref()
                    .map(|m| move |b: &mut SceneBuilder| b.raw_ops(m));
                b.group(
                    opts,
                    mask_fn.as_ref().map(|f| f as &dyn Fn(&mut SceneBuilder)),
                    |b| body(c, b, ctm),
                );
            }
            _ => match &mask {
                Some(m) => {
                    let f = |b: &mut SceneBuilder| b.raw_ops(m);
                    b.group(GroupOpts::default(), Some(&f), |b| body(c, b, ctm));
                }
                None => body(c, b, ctm),
            },
        };
        let needs_outer = opacity < 1.0 || clip.is_some();
        if !needs_outer {
            draw_inner(self, b);
            return;
        }
        let f = clip
            .as_ref()
            .map(|m| move |b: &mut SceneBuilder| b.raw_ops(&m.0));
        // resvg's layer for a clipped group is the clip's box (grown by 2 pixels).
        let clip_region = clip.as_ref().and_then(|c| c.1).map(layer_region);
        // With both a filter and a mask, the mask goes on the filter group; with only a mask, it
        // can share the outer group when there is no clip.
        if filter.is_none()
            && clip.is_none()
            && let Some(m) = &mask
        {
            let g = |b: &mut SceneBuilder| b.raw_ops(m);
            b.group(
                GroupOpts {
                    opacity: opacity as f32,
                    ..GroupOpts::default()
                },
                Some(&g),
                |b| body(self, b, ctm),
            );
            return;
        }
        b.group(
            GroupOpts {
                opacity: opacity as f32,
                region: clip_region,
                ..GroupOpts::default()
            },
            f.as_ref().map(|f| f as &dyn Fn(&mut SceneBuilder)),
            |b| draw_inner(self, b),
        );
    }

    fn has_fill_and_stroke(&self, style: &Style) -> bool {
        style.fill != PaintSpec::None && style.stroke != PaintSpec::None
    }

    // ---- Shapes ------------------------------------------------------------------------

    /// The element's geometry in its user space. `None` when it draws nothing.
    fn geometry(&mut self, id: NodeId, fs: f64) -> Option<Shape> {
        let doc = self.doc;
        let f = |v: f64| v as f32;
        let path_shape = |segments: Vec<Segment>| Shape::Path {
            fill_rule: FillRule::NonZero,
            segments,
        };
        match doc.name(id) {
            "rect" => {
                let x = self.attr_len(id, "x", Dir::X, fs, 0.0);
                let y = self.attr_len(id, "y", Dir::Y, fs, 0.0);
                let w = self.attr_len(id, "width", Dir::X, fs, 0.0);
                let h = self.attr_len(id, "height", Dir::Y, fs, 0.0);
                if w <= 0.0 || h <= 0.0 {
                    return None;
                }
                let rx = self.radius(id, "rx", Dir::X, fs);
                let ry = self.radius(id, "ry", Dir::Y, fs);
                let (rx, ry) = match (rx, ry) {
                    (None, None) => (0.0, 0.0),
                    (Some(r), None) | (None, Some(r)) => (r, r),
                    (Some(a), Some(b)) => (a, b),
                };
                let (crx, cry) = (rx.min(w / 2.0), ry.min(h / 2.0));
                if rx == ry || crx == cry {
                    let r = if crx == cry { crx } else { rx };
                    Some(Shape::Rect {
                        x: f(x),
                        y: f(y),
                        w: f(w),
                        h: f(h),
                        rx: f(r),
                    })
                } else {
                    Some(path_shape(rect_segments(x, y, w, h, crx, cry)))
                }
            }
            "circle" | "ellipse" => {
                let cx = self.attr_len(id, "cx", Dir::X, fs, 0.0);
                let cy = self.attr_len(id, "cy", Dir::Y, fs, 0.0);
                let (rx, ry) = if doc.name(id) == "circle" {
                    let r = self.attr_len(id, "r", Dir::Diag, fs, 0.0);
                    (r, r)
                } else {
                    let rx = self.radius(id, "rx", Dir::X, fs);
                    let ry = self.radius(id, "ry", Dir::Y, fs);
                    match (rx, ry) {
                        (Some(a), Some(b)) => (a, b),
                        (Some(a), None) | (None, Some(a)) => (a, a),
                        (None, None) => (0.0, 0.0),
                    }
                };
                if rx <= 0.0 || ry <= 0.0 {
                    return None;
                }
                Some(Shape::Ellipse {
                    cx: f(cx),
                    cy: f(cy),
                    rx: f(rx),
                    ry: f(ry),
                })
            }
            "line" => {
                let x1 = self.attr_len(id, "x1", Dir::X, fs, 0.0);
                let y1 = self.attr_len(id, "y1", Dir::Y, fs, 0.0);
                let x2 = self.attr_len(id, "x2", Dir::X, fs, 0.0);
                let y2 = self.attr_len(id, "y2", Dir::Y, fs, 0.0);
                Some(path_shape(vec![
                    Segment::MoveTo(f(x1), f(y1)),
                    Segment::LineTo(f(x2), f(y2)),
                ]))
            }
            "polyline" | "polygon" => {
                let pts = values::points(doc.attr(id, "points").unwrap_or(""));
                if pts.len() < 2 {
                    return None;
                }
                let mut segs: Vec<Segment> = pts
                    .iter()
                    .enumerate()
                    .map(|(i, &(x, y))| {
                        if i == 0 {
                            Segment::MoveTo(f(x), f(y))
                        } else {
                            Segment::LineTo(f(x), f(y))
                        }
                    })
                    .collect();
                if doc.name(id) == "polygon" {
                    segs.push(Segment::Close);
                }
                Some(path_shape(segs))
            }
            "path" => {
                let segs = values::path_data(doc.attr(id, "d").unwrap_or(""));
                if segs.len() < 2 {
                    return None;
                }
                Some(path_shape(segs))
            }
            _ => None,
        }
    }

    /// `rx`/`ry`: `None` when absent, `auto` or invalid (negative counts as invalid).
    fn radius(&mut self, id: NodeId, name: &str, dir: Dir, fs: f64) -> Option<f64> {
        let v = self.doc.attr(id, name)?;
        let l = values::length(v)?;
        let r = self.len(l, dir, fs);
        (r >= 0.0).then_some(r)
    }

    fn shape(&mut self, b: &mut SceneBuilder, id: NodeId, style: &Style, ctm: Tf) {
        if !style.visible {
            return;
        }
        let fs = style.font_size;
        let Some(shape) = self.geometry(id, fs) else {
            return;
        };
        // Opacity folds into the draws when only one of fill and stroke draws.
        let fold = if self.has_fill_and_stroke(style) {
            1.0
        } else {
            style.opacity
        };
        let fill = self.doc.name(id) != "line";
        self.draw_shape(b, shape, style, ctm, fill, fold, None);
    }

    /// Fills and strokes `shape` (in the user space `ctm` maps to the device) with `style`'s
    /// paints, `fold` times their opacity. `fill` false draws only the stroke (a `line`). `bbox`
    /// is the object bounding box for paint servers (the shape's own when `None`).
    #[allow(clippy::too_many_arguments)]
    fn draw_shape(
        &mut self,
        b: &mut SceneBuilder,
        mut shape: Shape,
        style: &Style,
        ctm: Tf,
        fill: bool,
        fold: f64,
        bbox: Option<Rect>,
    ) {
        let fs = style.font_size;
        // The object bounding box, for paint servers in objectBoundingBox units.
        let bbox = if bbox.is_some() {
            bbox
        } else if matches!(style.fill, PaintSpec::Url(..))
            || matches!(style.stroke, PaintSpec::Url(..))
        {
            shape_bounds(&shape, &Tf::IDENTITY)
        } else {
            None
        };
        let transform = (!ctm.is_identity()).then(|| ctm.to_matrix());
        let opts = DrawOpts {
            opacity: fold as f32,
            transform,
        };
        if style.fill != PaintSpec::None && fill {
            if let Shape::Path { fill_rule, .. } = &mut shape {
                *fill_rule = style.fill_rule;
            }
            if let Some(g) = self.grain_fill(&style.fill) {
                let opacity = (style.fill_opacity * fold) as f32;
                self.grain(b, g, opacity, &shape, ctm);
            } else if let Some(pid) = self.pattern_of(&style.fill) {
                if let Some(area) = shape_bounds(&shape, &Tf::IDENTITY)
                    && finite_draw(&shape, &Paint::Solid([1.0; 4]), &opts, None)
                {
                    let m = shape.clone();
                    let mask =
                        move |b: &mut SceneBuilder| b.fill(m.clone(), Paint::Solid([1.0; 4]), opts);
                    let mask: Option<&dyn Fn(&mut SceneBuilder)> =
                        (!covers(b, &shape, ctm)).then_some(&mask);
                    self.pattern(b, pid, style.fill_opacity * fold, bbox, area, ctm, mask);
                }
            } else if let Some(p) = self.paint(&style.fill, style.fill_opacity, style, bbox) {
                if finite_draw(&shape, &p, &opts, None) {
                    b.fill(shape.clone(), p, opts);
                } else {
                    self.note("non-finite geometry skipped");
                }
            }
        }
        if style.stroke != PaintSpec::None {
            let width = self.len(style.stroke_width, Dir::Diag, fs);
            if width <= 0.0 {
                return;
            }
            if style.miterlimit != 4.0 && style.linejoin == LineJoin::Miter {
                self.warn("unsupported stroke-miterlimit other than 4");
            }
            let mut dash = Vec::new();
            if let Some(list) = &style.dasharray {
                let d: Vec<f64> = list.iter().map(|l| self.len(*l, Dir::Diag, fs)).collect();
                if d.iter().all(|v| *v >= 0.0) && d.iter().sum::<f64>() > 0.0 {
                    dash = d.iter().map(|v| *v as f32).collect();
                }
            }
            let stroke_style = StrokeStyle {
                width: width as f32,
                dash,
                dash_offset: self.len(style.dashoffset, Dir::Diag, fs) as f32,
                cap: style.linecap,
                join: style.linejoin,
            };
            if let Some(pid) = self.pattern_of(&style.stroke) {
                if let Some(area) = shape_bounds(&shape, &Tf::IDENTITY)
                    && finite_draw(&shape, &Paint::Solid([1.0; 4]), &opts, Some(&stroke_style))
                {
                    // Joins and caps reach at most the miter limit (4) times half the width.
                    let g = width * 2.0;
                    let area = Rect::new(
                        area.x0 - g,
                        area.y0 - g,
                        area.w() + 2.0 * g,
                        area.h() + 2.0 * g,
                    );
                    let (m, ss, o) = (shape.clone(), stroke_style.clone(), opts);
                    let mask = move |b: &mut SceneBuilder| {
                        b.stroke(m.clone(), Paint::Solid([1.0; 4]), ss.clone(), o)
                    };
                    self.pattern(
                        b,
                        pid,
                        style.stroke_opacity * fold,
                        bbox,
                        area,
                        ctm,
                        Some(&mask),
                    );
                }
            } else if let Some(p) = self.paint(&style.stroke, style.stroke_opacity, style, bbox) {
                if finite_draw(&shape, &p, &opts, Some(&stroke_style)) {
                    b.stroke(shape, p, stroke_style, opts);
                } else {
                    self.note("non-finite geometry skipped");
                }
            }
        }
    }

    /// A `pattern` fill that is film grain: a user-space tile holding one rect of the tile's
    /// size whose filter is `feTurbulence`, optionally followed by `feColorMatrix`. Pigment's
    /// grain op draws exactly that (`pigment_render::cmd::GrainOpts`).
    fn grain_fill(&mut self, spec: &PaintSpec) -> Option<GrainOpts> {
        let PaintSpec::Url(pid, _) = spec else {
            return None;
        };
        let doc = self.doc;
        let p = *self.ids.get(pid.as_str())?;
        if doc.name(p) != "pattern"
            || doc.attr(p, "patternUnits") != Some("userSpaceOnUse")
            || doc
                .attr(p, "patternContentUnits")
                .is_some_and(|u| u != "userSpaceOnUse")
            || ["viewBox", "patternTransform", "href", "xlink:href"]
                .iter()
                .any(|a| doc.attr(p, a).is_some())
        {
            return None;
        }
        let num = |id: NodeId, name: &str, d: f64| match doc.attr(id, name) {
            None => Some(d),
            Some(v) => values::length(v)
                .filter(|l| matches!(l.unit, Unit::None | Unit::Px))
                .map(|l| l.value),
        };
        let (tw, th) = (num(p, "width", 0.0)?, num(p, "height", 0.0)?);
        if num(p, "x", 0.0)? != 0.0 || num(p, "y", 0.0)? != 0.0 || tw <= 0.0 || th <= 0.0 {
            return None;
        }
        let mut kids = doc.children(p).filter(|&c| doc.is_element(c));
        let rect = kids.next()?;
        if kids.next().is_some()
            || doc.name(rect) != "rect"
            || doc.attr(rect, "transform").is_some()
            || num(rect, "x", 0.0)? != 0.0
            || num(rect, "y", 0.0)? != 0.0
            || num(rect, "width", 0.0)? != tw
            || num(rect, "height", 0.0)? != th
        {
            return None;
        }
        let f = *self.ids.get(func_iri(doc.attr(rect, "filter")?)?)?;
        if doc.name(f) != "filter" || doc.attr(f, "primitiveUnits") == Some("objectBoundingBox") {
            return None;
        }
        if doc.attr(f, "filterUnits") == Some("userSpaceOnUse")
            && (num(f, "x", -1.0)? > 0.0
                || num(f, "y", -1.0)? > 0.0
                || num(f, "x", 0.0)? + num(f, "width", 0.0)? < tw
                || num(f, "y", 0.0)? + num(f, "height", 0.0)? < th)
        {
            return None;
        }
        let prims: Vec<NodeId> = doc.children(f).filter(|&c| doc.is_element(c)).collect();
        let (turb, matrix) = match prims.as_slice() {
            [t] => (*t, None),
            [t, m] => (*t, Some(*m)),
            _ => return None,
        };
        if doc.name(turb) != "feTurbulence"
            || matrix.is_some_and(|m| {
                doc.name(m) != "feColorMatrix"
                    || doc
                        .attr(m, "in")
                        .is_some_and(|i| Some(i) != doc.attr(turb, "result"))
            })
        {
            return None;
        }
        let fstyle = self.style_of(f);
        let linear = self.style(turb, &fstyle).cif_linear;
        if let Some(m) = matrix
            && self.style(m, &fstyle).cif_linear != linear
        {
            return None;
        }
        let source = turbulence(doc, turb);
        let matrix = match matrix {
            Some(m) => self.color_matrix(m)?,
            None => IDENTITY_MATRIX,
        };
        Some(GrainOpts {
            source,
            matrix,
            tile_w: tw as f32,
            tile_h: th as f32,
            color_space: if linear {
                ColorSpace::Linear
            } else {
                ColorSpace::Srgb
            },
            opacity: 1.0,
        })
    }

    /// Draw grain over `shape` (in the user space `ctm` maps).
    fn grain(
        &mut self,
        b: &mut SceneBuilder,
        mut g: GrainOpts,
        opacity: f32,
        shape: &Shape,
        ctm: Tf,
    ) {
        g.opacity = opacity;
        let opts = DrawOpts {
            opacity: 1.0,
            transform: (!ctm.is_identity()).then(|| ctm.to_matrix()),
        };
        if !finite_grain(&g) || !finite_draw(shape, &Paint::Solid([1.0; 4]), &opts, None) {
            self.note("non-finite geometry skipped");
            return;
        }
        let draw = |b: &mut SceneBuilder| {
            if ctm.is_identity() {
                b.grain(g);
            } else {
                b.group(
                    GroupOpts {
                        transform: Some(ctm.to_matrix()),
                        ..GroupOpts::default()
                    },
                    None,
                    |b| b.grain(g),
                );
            }
        };
        if covers(b, shape, ctm) {
            draw(b);
            return;
        }
        let mask = |b: &mut SceneBuilder| b.fill(shape.clone(), Paint::Solid([1.0; 4]), opts);
        b.group(GroupOpts::default(), Some(&mask), draw);
    }

    /// The pattern `spec` names, if it names one.
    fn pattern_of(&self, spec: &PaintSpec) -> Option<NodeId> {
        let PaintSpec::Url(id, _) = spec else {
            return None;
        };
        let t = *self.ids.get(id.as_str())?;
        (self.doc.name(t) == "pattern").then_some(t)
    }

    /// Resolve a paint for a shape with bounding box `bbox`. `None` draws nothing.
    fn paint(
        &mut self,
        spec: &PaintSpec,
        opacity: f64,
        style: &Style,
        bbox: Option<Rect>,
    ) -> Option<Paint> {
        let solid = |c: Rgba| Paint::Solid([c[0], c[1], c[2], c[3] * opacity as f32]);
        match spec {
            PaintSpec::None => None,
            PaintSpec::Color(c) => Some(solid(*c)),
            PaintSpec::CurrentColor => Some(solid(style.color)),
            PaintSpec::Url(id, fallback) => {
                let target = self.ids.get(id.as_str()).copied();
                match target.map(|t| (t, self.doc.name(t))) {
                    Some((t, "linearGradient" | "radialGradient")) => {
                        match self.gradient(t, opacity, style, bbox) {
                            Ok(p) => p,
                            // An unusable gradient (no stops, an empty box): the fallback.
                            Err(()) => fallback
                                .as_ref()
                                .and_then(|f| self.paint(f, opacity, style, bbox)),
                        }
                    }
                    Some((_, name)) => {
                        self.warn(format!("unsupported paint server <{name}>"));
                        fallback
                            .as_ref()
                            .and_then(|f| self.paint(f, opacity, style, bbox))
                    }
                    None => match fallback {
                        Some(f) => self.paint(f, opacity, style, bbox),
                        None => None,
                    },
                }
            }
        }
    }

    /// The first value of `name` along the gradient's `href` chain.
    fn grad_attr(&self, chain: &[NodeId], name: &str) -> Option<&'d str> {
        chain.iter().find_map(|&g| self.doc.attr(g, name))
    }

    fn gradient(
        &mut self,
        id: NodeId,
        opacity: f64,
        style: &Style,
        bbox: Option<Rect>,
    ) -> Result<Option<Paint>, ()> {
        let doc = self.doc;
        let (chain, _) = self.href_chain(id, &["linearGradient", "radialGradient"]);
        let Some(stops_from) = chain
            .iter()
            .copied()
            .find(|&g| doc.children(g).any(|c| doc.name(c) == "stop"))
        else {
            return Err(());
        };
        let gstyle = self.style_of(stops_from);
        let mut stops: Vec<Stop> = Vec::new();
        let mut last = 0.0f32;
        for c in doc.children(stops_from) {
            if doc.name(c) != "stop" {
                continue;
            }
            let ss = self.style(c, &gstyle);
            let offset = doc
                .attr(c, "offset")
                .and_then(values::length)
                .map_or(0.0, |l| match l.unit {
                    Unit::Percent => l.value / 100.0,
                    Unit::None => l.value,
                    // Only numbers and percentages are valid.
                    _ => 0.0,
                });
            let offset = (offset.clamp(0.0, 1.0) as f32).max(last);
            last = offset;
            let color = match ss.stop_color {
                PaintSpec::Color(c) => c,
                _ => ss.color,
            };
            stops.push(Stop {
                offset,
                color: [
                    color[0],
                    color[1],
                    color[2],
                    color[3] * (ss.stop_opacity * opacity) as f32,
                ],
            });
        }
        match stops.len() {
            0 => return Err(()),
            1 => return Ok(Some(Paint::Solid(stops[0].color))),
            _ => {}
        }
        // Geometry attributes come only from gradients of the same kind.
        let geo: Vec<NodeId> = chain
            .iter()
            .copied()
            .filter(|&g| doc.name(g) == doc.name(id))
            .collect();
        let bbox_units = self.grad_attr(&chain, "gradientUnits") != Some("userSpaceOnUse");
        // A malformed or singular gradientTransform counts as none (resvg).
        let gt = self
            .grad_attr(&chain, "gradientTransform")
            .and_then(values::transform)
            .filter(|t| t.det() != 0.0 && t.det().is_finite())
            .unwrap_or(Tf::IDENTITY);
        let mut transform = gt;
        if bbox_units {
            let Some(bb) = bbox.filter(|b| b.w() > 0.0 && b.h() > 0.0) else {
                return Err(());
            };
            transform = Tf([bb.w(), 0.0, 0.0, bb.h(), bb.x0, bb.y0]).mul(&gt);
        }
        let spread = match self.grad_attr(&chain, "spreadMethod") {
            Some("reflect") => Spread::Reflect,
            Some("repeat") => Spread::Repeat,
            _ => Spread::Pad,
        };
        let fs = style.font_size;
        let coord = |c: &Self, name: &str, dir: Dir, default: f64| -> f64 {
            match c.grad_attr(&geo, name).and_then(values::length) {
                None => default,
                Some(l) if bbox_units => match l.unit {
                    Unit::Percent => l.value / 100.0,
                    _ => c.abs_len(l, fs),
                },
                Some(l) => c.len(l, dir, fs),
            }
        };
        let pct = |c: &Self, v: f64, dir: Dir| -> f64 {
            if bbox_units {
                v
            } else {
                c.len(Length::new(v * 100.0, Unit::Percent), dir, fs)
            }
        };
        let matrix = (!transform.is_identity()).then(|| transform.to_matrix());
        let f = |v: f64| v as f32;
        if doc.name(id) == "linearGradient" {
            let x1 = coord(self, "x1", Dir::X, pct(self, 0.0, Dir::X));
            let y1 = coord(self, "y1", Dir::Y, pct(self, 0.0, Dir::Y));
            let x2 = coord(self, "x2", Dir::X, pct(self, 1.0, Dir::X));
            let y2 = coord(self, "y2", Dir::Y, pct(self, 0.0, Dir::Y));
            Ok(Some(Paint::Linear {
                x1: f(x1),
                y1: f(y1),
                x2: f(x2),
                y2: f(y2),
                spread,
                transform: matrix,
                stops,
            }))
        } else {
            let cx = coord(self, "cx", Dir::X, pct(self, 0.5, Dir::X));
            let cy = coord(self, "cy", Dir::Y, pct(self, 0.5, Dir::Y));
            let r = coord(self, "r", Dir::Diag, pct(self, 0.5, Dir::Diag));
            let fx = coord(self, "fx", Dir::X, cx);
            let fy = coord(self, "fy", Dir::Y, cy);
            if self.grad_attr(&chain, "fr").is_some() {
                self.warn("unsupported radialGradient `fr`");
            }
            if r <= 0.0 {
                // SVG: the last stop's colour.
                return Ok(stops.last().map(|s| Paint::Solid(s.color)));
            }
            Ok(Some(Paint::Radial {
                cx: f(cx),
                cy: f(cy),
                r: f(r),
                fx: f(fx),
                fy: f(fy),
                spread,
                transform: matrix,
                stops,
            }))
        }
    }

    // ---- Bounding boxes ----------------------------------------------------------------

    /// The object bounding box of an element's content, in the user space mapped by `tf`.
    fn bbox(&mut self, id: NodeId, tf: Tf, depth: usize) -> Option<Rect> {
        // Measuring walks `use` instances as drawing does, so it spends the same budget.
        if depth > MAX_USE_DEPTH || !self.instantiate() {
            return None;
        }
        let doc = self.doc;
        let style = self.style(id, &Style::default());
        if !style.display {
            return None;
        }
        let tf = self
            .local_transform(&style, self.viewport, (0.0, 0.0))
            .map_or(tf, |t| tf.mul(&t));
        match doc.name(id) {
            "g" | "a" | "svg" | "symbol" => {
                let mut r = None;
                for c in doc.children(id) {
                    if doc.is_element(c)
                        && let Some(cb) = self.bbox(c, tf, depth + 1)
                    {
                        r = Some(Rect::union(r, cb));
                    }
                }
                r
            }
            "use" => {
                let fs = style.font_size;
                let x = self.attr_len(id, "x", Dir::X, fs, 0.0);
                let y = self.attr_len(id, "y", Dir::Y, fs, 0.0);
                let t = self.href_target(id)?;
                if is_ancestor(doc, t, id) {
                    return None;
                }
                self.bbox(t, tf.mul(&Tf::translate(x, y)), depth + 1)
            }
            _ => {
                let shape = self.geometry(id, style.font_size)?;
                shape_bounds(&shape, &tf)
            }
        }
    }

    // ---- Filters -----------------------------------------------------------------------

    /// Resolve `filter` on element `id` into something Pigment can draw.
    fn filter(&mut self, id: NodeId, value: &str, style: &Style, ctm: Tf) -> Option<Filter> {
        let doc = self.doc;
        let Some(fid) = func_iri(value) else {
            self.warn(format!("unsupported filter value `{value}`"));
            return None;
        };
        let Some(&f) = self.ids.get(fid) else {
            // A reference to a missing filter: the element is not rendered (SVG, resvg).
            return Some(Filter::Invisible);
        };
        if doc.name(f) != "filter" {
            return Some(Filter::Invisible);
        }
        let fstyle = self.style(f, style);
        let fs = style.font_size;
        // Filter region.
        let user_units = doc.attr(f, "filterUnits") == Some("userSpaceOnUse");
        let prim_bbox = doc.attr(f, "primitiveUnits") == Some("objectBoundingBox");
        let bbox = self.bbox(id, Tf::IDENTITY, 0);
        let region = if user_units {
            let x = self.attr_len(
                f,
                "x",
                Dir::X,
                fs,
                self.len(Length::new(-10.0, Unit::Percent), Dir::X, fs),
            );
            let y = self.attr_len(
                f,
                "y",
                Dir::Y,
                fs,
                self.len(Length::new(-10.0, Unit::Percent), Dir::Y, fs),
            );
            let w = self.attr_len(
                f,
                "width",
                Dir::X,
                fs,
                self.len(Length::new(120.0, Unit::Percent), Dir::X, fs),
            );
            let h = self.attr_len(
                f,
                "height",
                Dir::Y,
                fs,
                self.len(Length::new(120.0, Unit::Percent), Dir::Y, fs),
            );
            Rect::new(x, y, w, h)
        } else {
            let Some(bb) = bbox.filter(|b| b.w() > 0.0 && b.h() > 0.0) else {
                return Some(Filter::Invisible);
            };
            let frac = |name: &str, d: f64| {
                doc.attr(f, name).and_then(values::length).map_or(d, |l| {
                    if l.unit == Unit::Percent {
                        l.value / 100.0
                    } else {
                        l.value
                    }
                })
            };
            Rect::new(
                bb.x0 + frac("x", -0.1) * bb.w(),
                bb.y0 + frac("y", -0.1) * bb.h(),
                frac("width", 1.2) * bb.w(),
                frac("height", 1.2) * bb.h(),
            )
        };
        if region.w() <= 0.0 || region.h() <= 0.0 {
            return Some(Filter::Invisible);
        }
        let prims: Vec<NodeId> = doc.children(f).filter(|&c| doc.is_element(c)).collect();
        if prims.is_empty() {
            // An empty filter: the element is not rendered.
            return Some(Filter::Invisible);
        }
        // primitiveUnits=objectBoundingBox scales lengths (the blur's deviation) by the box,
        // as usvg does; turbulence frequencies are not scaled.
        let prim_scale = if prim_bbox {
            match bbox {
                Some(bb) if bb.w() > 0.0 && bb.h() > 0.0 => (bb.w(), bb.h()),
                _ => return Some(Filter::Invisible),
            }
        } else {
            (1.0, 1.0)
        };
        for &p in &prims {
            if ["x", "y", "width", "height"]
                .iter()
                .any(|a| doc.attr(p, a).is_some())
            {
                self.warn("unsupported filter primitive subregion (ignored)");
            }
        }
        let names: Vec<&str> = prims.iter().map(|&p| doc.name(p)).collect();
        let linear_of = |c: &mut Self, p: NodeId| c.style(p, &fstyle).cif_linear;
        if names
            .iter()
            .all(|n| matches!(*n, "feColorMatrix" | "feGaussianBlur"))
            && names.len() <= 2
        {
            // Matrix then blur, each on the previous result.
            let mut matrix = None;
            let mut blur = 0.0f64;
            let mut linear = None;
            let mut prev: Option<&str> = None;
            for (k, &p) in prims.iter().enumerate() {
                let input = doc.attr(p, "in");
                let ok_in = match (k, input) {
                    (_, None) => true,
                    (0, Some("SourceGraphic")) => true,
                    (_, Some(i)) => prev == Some(i) && k > 0,
                };
                if !ok_in {
                    self.warn(format!(
                        "unsupported filter input `{}`",
                        input.unwrap_or("")
                    ));
                    return None;
                }
                let lin = linear_of(self, p);
                if linear.is_some_and(|l| l != lin) {
                    self.warn("unsupported mixed color-interpolation-filters");
                    return None;
                }
                linear = Some(lin);
                prev = doc.attr(p, "result");
                match names[k] {
                    "feColorMatrix" if k == 0 => matrix = Some(self.color_matrix(p)?),
                    "feGaussianBlur" if blur == 0.0 => {
                        let sd = values::number_list(doc.attr(p, "stdDeviation").unwrap_or("0"))
                            .unwrap_or_default();
                        let (sx, sy) = match sd.as_slice() {
                            [a] => (*a, *a),
                            [a, b] => (*a, *b),
                            _ => (0.0, 0.0),
                        };
                        // A negative or zero deviation passes the input through.
                        let (sx, sy) = if sx <= 0.0 || sy <= 0.0 {
                            if sx > 0.0 || sy > 0.0 {
                                self.warn("unsupported one-axis blur");
                            }
                            (0.0, 0.0)
                        } else {
                            (sx, sy)
                        };
                        // resvg scales each deviation by tiny-skia's Transform::get_scale and
                        // blurs along the device axes, over the device box of the filter region
                        // (rotated or not), as this does.
                        let [ta, tb, tc, td, _, _] = ctm.0;
                        let (kx, ky) = (ta.hypot(tc), tb.hypot(td));
                        let (dx, dy) = (sx * prim_scale.0 * kx, sy * prim_scale.1 * ky);
                        if (dx - dy).abs() > 1e-3 * dx.max(dy) {
                            self.note("unsupported anisotropic blur (averaged)");
                        }
                        blur = (dx * dy).sqrt();
                    }
                    _ => {
                        self.warn("unsupported filter chain");
                        return None;
                    }
                }
            }
            return Some(Filter::Group {
                region: region.transformed(&ctm).region(),
                blur: blur as f32,
                matrix,
                linear: linear.unwrap_or(true),
            });
        }
        if names.contains(&"feTurbulence") {
            return self.noise_filter(&prims, &names, region, &fstyle, prim_scale);
        }
        let unsupported: Vec<&str> = names
            .iter()
            .copied()
            .filter(|n| !matches!(*n, "feColorMatrix" | "feGaussianBlur"))
            .collect();
        self.warn(format!(
            "unsupported filter primitives: {}",
            unsupported.join(", ")
        ));
        None
    }

    fn color_matrix(&mut self, p: NodeId) -> Option<ColorMatrix> {
        let doc = self.doc;
        let ty = doc.attr(p, "type").unwrap_or("matrix");
        let vals = doc.attr(p, "values").and_then(values::number_list);
        let m: ColorMatrix = match ty {
            "matrix" => match vals {
                Some(v) if v.len() == 20 => {
                    let mut m = [0.0f32; 20];
                    for (d, s) in m.iter_mut().zip(&v) {
                        *d = *s as f32;
                    }
                    m
                }
                _ => IDENTITY_MATRIX,
            },
            "saturate" => {
                let s = match vals.as_deref() {
                    Some([s]) => *s,
                    None => 1.0,
                    _ => 1.0,
                } as f32;
                let s = s.max(0.0);
                [
                    0.213 + 0.787 * s,
                    0.715 - 0.715 * s,
                    0.072 - 0.072 * s,
                    0.0,
                    0.0,
                    0.213 - 0.213 * s,
                    0.715 + 0.285 * s,
                    0.072 - 0.072 * s,
                    0.0,
                    0.0,
                    0.213 - 0.213 * s,
                    0.715 - 0.715 * s,
                    0.072 + 0.928 * s,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    0.0,
                ]
            }
            "hueRotate" => {
                let a = match vals.as_deref() {
                    Some([a]) => *a,
                    _ => 0.0,
                };
                let (s, c) = a.to_radians().sin_cos();
                let (s, c) = (s as f32, c as f32);
                [
                    0.213 + c * 0.787 - s * 0.213,
                    0.715 - c * 0.715 - s * 0.715,
                    0.072 - c * 0.072 + s * 0.928,
                    0.0,
                    0.0,
                    0.213 - c * 0.213 + s * 0.143,
                    0.715 + c * 0.285 + s * 0.140,
                    0.072 - c * 0.072 - s * 0.283,
                    0.0,
                    0.0,
                    0.213 - c * 0.213 - s * 0.787,
                    0.715 - c * 0.715 + s * 0.715,
                    0.072 + c * 0.928 + s * 0.072,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    0.0,
                ]
            }
            "luminanceToAlpha" => [
                0.0, 0.0, 0.0, 0.0, 0.0, //
                0.0, 0.0, 0.0, 0.0, 0.0, //
                0.0, 0.0, 0.0, 0.0, 0.0, //
                0.2125, 0.7154, 0.0721, 0.0, 0.0,
            ],
            _ => {
                self.warn(format!("unsupported feColorMatrix type `{ty}`"));
                return None;
            }
        };
        Some(m)
    }

    /// Turbulence filters: sources, then per layer `feColorMatrix` (optional), an arithmetic
    /// `feComposite` with `SourceGraphic` (optional), and `feGaussianBlur` (optional), then
    /// `feMerge` of the layers (or one layer, last).
    fn noise_filter(
        &mut self,
        prims: &[NodeId],
        names: &[&str],
        region: Rect,
        fstyle: &Style,
        prim_scale: (f64, f64),
    ) -> Option<Filter> {
        let doc = self.doc;
        let mut sources: Vec<(Option<&str>, NoiseSource)> = Vec::new();
        // Results by name: (layer index into `layers`) or a source index.
        #[derive(Clone, Copy)]
        enum Res {
            Source(usize),
            Layer(usize),
        }
        let mut results: HashMap<&str, Res> = HashMap::new();
        let mut layers: Vec<(NoiseLayer, bool)> = Vec::new(); // (layer, composited with source)
        let mut last: Option<Res> = None;
        let mut merged: Option<Vec<usize>> = None;
        let mut linear = None;
        for (k, &p) in prims.iter().enumerate() {
            let lin = self.style(p, fstyle).cif_linear;
            if names[k] != "feMerge" && linear.is_some_and(|l| l != lin) {
                self.warn("unsupported mixed color-interpolation-filters");
                return None;
            }
            if names[k] != "feMerge" {
                linear = Some(lin);
            }
            let input = |c: &Self, name: &str| -> Option<Option<Res>> {
                match doc.attr(p, name) {
                    None => Some(last),
                    Some("SourceGraphic") => Some(None),
                    Some(r) => results.get(r).copied().map(Some).or_else(|| {
                        let _ = c;
                        None
                    }),
                }
            };
            let out = match names[k] {
                "feTurbulence" => {
                    let src = turbulence(doc, p);
                    sources.push((doc.attr(p, "result"), src));
                    Res::Source(sources.len() - 1)
                }
                "feColorMatrix" => {
                    let Some(Some(Res::Source(s))) = input(self, "in") else {
                        self.warn("unsupported turbulence filter graph");
                        return None;
                    };
                    let m = self.color_matrix(p)?;
                    layers.push((
                        NoiseLayer {
                            source: s as u32,
                            matrix: m,
                            opacity: 1.0,
                            blur: 0.0,
                        },
                        false,
                    ));
                    Res::Layer(layers.len() - 1)
                }
                "feComposite" => {
                    let a = input(self, "in");
                    let b = input(self, "in2");
                    let k1 = doc.attr(p, "k1").and_then(values::number).unwrap_or(0.0);
                    let others = ["k2", "k3", "k4"]
                        .iter()
                        .any(|n| doc.attr(p, n).and_then(values::number).unwrap_or(0.0) != 0.0);
                    let l = match (a, b) {
                        (Some(Some(Res::Layer(l))), Some(None))
                        | (Some(None), Some(Some(Res::Layer(l)))) => l,
                        (Some(Some(Res::Source(s))), Some(None))
                        | (Some(None), Some(Some(Res::Source(s)))) => {
                            layers.push((
                                NoiseLayer {
                                    source: s as u32,
                                    matrix: IDENTITY_MATRIX,
                                    opacity: 1.0,
                                    blur: 0.0,
                                },
                                false,
                            ));
                            layers.len() - 1
                        }
                        _ => {
                            self.warn("unsupported turbulence filter graph");
                            return None;
                        }
                    };
                    if doc.attr(p, "operator") != Some("arithmetic") || others || layers[l].1 {
                        self.warn(
                            "unsupported feComposite (only arithmetic k1 with SourceGraphic)",
                        );
                        return None;
                    }
                    layers[l].0.opacity *= k1 as f32;
                    layers[l].1 = true;
                    Res::Layer(l)
                }
                "feGaussianBlur" => {
                    let l = match input(self, "in") {
                        Some(Some(Res::Layer(l))) => l,
                        _ => {
                            self.warn("unsupported turbulence filter graph");
                            return None;
                        }
                    };
                    let sd = values::number_list(doc.attr(p, "stdDeviation").unwrap_or("0"))
                        .unwrap_or_default();
                    let s = match sd.as_slice() {
                        [a] => *a,
                        [a, b] if a == b => *a,
                        _ => {
                            self.warn("unsupported anisotropic blur");
                            return None;
                        }
                    };
                    if layers[l].0.blur != 0.0 {
                        self.warn("unsupported turbulence filter graph");
                        return None;
                    }
                    if prim_scale.0 != prim_scale.1 {
                        self.note("unsupported anisotropic blur (averaged)");
                    }
                    layers[l].0.blur = (s.max(0.0) * (prim_scale.0 * prim_scale.1).sqrt()) as f32;
                    Res::Layer(l)
                }
                "feMerge" => {
                    let mut list = Vec::new();
                    for n in doc.children(p) {
                        if doc.name(n) != "feMergeNode" {
                            continue;
                        }
                        match doc.attr(n, "in").and_then(|r| results.get(r)) {
                            Some(Res::Layer(l)) => list.push(*l),
                            Some(Res::Source(s)) => {
                                layers.push((
                                    NoiseLayer {
                                        source: *s as u32,
                                        matrix: IDENTITY_MATRIX,
                                        opacity: 1.0,
                                        blur: 0.0,
                                    },
                                    false,
                                ));
                                list.push(layers.len() - 1);
                            }
                            None => {
                                self.warn("unsupported turbulence filter graph");
                                return None;
                            }
                        }
                    }
                    merged = Some(list);
                    if k + 1 != prims.len() {
                        self.warn("unsupported turbulence filter graph");
                        return None;
                    }
                    continue;
                }
                other => {
                    self.warn(format!(
                        "unsupported filter primitive {other} with feTurbulence"
                    ));
                    return None;
                }
            };
            if let Some(r) = doc.attr(p, "result") {
                results.insert(r, out);
            }
            last = Some(out);
        }
        let order: Vec<usize> = match merged {
            Some(m) => m,
            None => match last {
                Some(Res::Layer(l)) => vec![l],
                Some(Res::Source(s)) => {
                    layers.push((
                        NoiseLayer {
                            source: s as u32,
                            matrix: IDENTITY_MATRIX,
                            opacity: 1.0,
                            blur: 0.0,
                        },
                        false,
                    ));
                    vec![layers.len() - 1]
                }
                None => return None,
            },
        };
        // Pigment multiplies every layer by the shape's alpha. Layers that never meet
        // SourceGraphic are drawn over the whole region (the shape is the region box); mixing
        // the two kinds is not expressible.
        let composited: Vec<bool> = order.iter().map(|&l| layers[l].1).collect();
        let with_shape = composited.iter().all(|c| *c);
        if !with_shape && composited.iter().any(|c| *c) {
            self.warn("unsupported turbulence filter graph (mixed layers)");
            return None;
        }
        Some(Filter::Noise(NoiseFilter {
            opts: NoiseLayersOpts {
                sources: sources.into_iter().map(|s| s.1).collect(),
                layers: order.iter().map(|&l| layers[l].0).collect(),
                region: region.region(),
                color_space: if linear.unwrap_or(true) {
                    ColorSpace::Linear
                } else {
                    ColorSpace::Srgb
                },
                opacity: 1.0,
            },
            with_shape,
            region,
        }))
    }

    /// Draw a noise filter. The noise is in the element's user space, so a non-identity CTM
    /// goes on a plain group around it.
    fn noise(
        &mut self,
        b: &mut SceneBuilder,
        n: &NoiseFilter,
        _style: &Style,
        ctm: Tf,
        body: &dyn Fn(&mut Self, &mut SceneBuilder, Tf),
    ) {
        if !finite_noise(&n.opts) {
            self.note("non-finite filter skipped");
            return body(self, b, ctm);
        }
        let draw = |c: &mut Self, b: &mut SceneBuilder| {
            b.noise_layers(n.opts.clone(), |b| {
                if n.with_shape {
                    body(c, b, Tf::IDENTITY);
                } else {
                    // The filter region (SVG: in user space; resvg differs under skew or
                    // rotation, where it filters in a scale-only space).
                    // Clamped to finite values, as every region is.
                    let r = n.region.region();
                    b.fill(
                        Shape::Rect {
                            x: r.x,
                            y: r.y,
                            w: r.w,
                            h: r.h,
                            rx: 0.0,
                        },
                        Paint::Solid([1.0, 1.0, 1.0, 1.0]),
                        DrawOpts::default(),
                    );
                }
            });
        };
        if ctm.is_identity() {
            draw(self, b);
        } else {
            b.group(
                GroupOpts {
                    transform: Some(ctm.to_matrix()),
                    ..GroupOpts::default()
                },
                None,
                |b| draw(self, b),
            );
        }
    }

    // ---- Clips and masks ---------------------------------------------------------------

    /// The ops of a clip-path's mask. `None`: not supported (draw unclipped). `Some(None)`:
    /// clips everything away.
    /// The ops of a clip path's mask and the device box of its shapes. `None`: not supported
    /// (draw unclipped). `Some(None)`: clips everything away.
    #[allow(clippy::type_complexity)]
    fn clip_mask(
        &mut self,
        id: NodeId,
        value: &str,
        ctm: Tf,
    ) -> Option<Option<(Vec<u8>, Option<Rect>)>> {
        let doc = self.doc;
        let cid = func_iri(value)?;
        let Some(&c) = self.ids.get(cid) else {
            return Some(None);
        };
        if doc.name(c) != "clipPath" {
            return Some(None);
        }
        let cstyle = self.style(c, &Style::default());
        if cstyle.clip_path.is_some() {
            self.warn("unsupported clip-path on clipPath");
        }
        let mut tf = ctm;
        if let Some(t) = self.local_transform(&cstyle, self.viewport, (0.0, 0.0)) {
            tf = tf.mul(&t);
        }
        if doc.attr(c, "clipPathUnits") == Some("objectBoundingBox") {
            let bb = self
                .bbox(id, Tf::IDENTITY, 0)
                .filter(|b| b.w() > 0.0 && b.h() > 0.0)?;
            tf = tf.mul(&Tf([bb.w(), 0.0, 0.0, bb.h(), bb.x0, bb.y0]));
        }
        let mut mb = SceneBuilder::new(1, 1);
        let mut bounds = None;
        for ch in doc.children(c) {
            if !doc.is_element(ch) {
                continue;
            }
            self.clip_child(&mut mb, ch, &cstyle, tf, 0, &mut bounds);
        }
        Some(Some((mb.finish(), bounds)))
    }

    fn clip_child(
        &mut self,
        b: &mut SceneBuilder,
        id: NodeId,
        parent: &Style,
        tf: Tf,
        depth: usize,
        bounds: &mut Option<Rect>,
    ) {
        let doc = self.doc;
        if depth > MAX_USE_DEPTH || !self.instantiate() {
            return;
        }
        let style = self.style(id, parent);
        if !style.display || !style.visible {
            return;
        }
        let tf = self
            .local_transform(&style, self.viewport, (0.0, 0.0))
            .map_or(tf, |t| tf.mul(&t));
        if style.clip_path.is_some() {
            self.warn("unsupported clip-path on a clip path child");
        }
        match doc.name(id) {
            "use" => {
                let fs = style.font_size;
                let x = self.attr_len(id, "x", Dir::X, fs, 0.0);
                let y = self.attr_len(id, "y", Dir::Y, fs, 0.0);
                if let Some(t) = self.href_target(id)
                    && matches!(
                        doc.name(t),
                        "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon"
                    )
                {
                    self.clip_child(
                        b,
                        t,
                        &style,
                        tf.mul(&Tf::translate(x, y)),
                        depth + 1,
                        bounds,
                    );
                }
            }
            "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" => {
                let Some(mut shape) = self.geometry(id, style.font_size) else {
                    return;
                };
                if let Some(r) = shape_bounds(&shape, &tf) {
                    *bounds = Some(Rect::union(*bounds, r));
                }
                if let Shape::Path { fill_rule, .. } = &mut shape {
                    *fill_rule = style.clip_rule;
                }
                let paint = Paint::Solid([1.0, 1.0, 1.0, 1.0]);
                let opts = DrawOpts {
                    opacity: 1.0,
                    transform: (!tf.is_identity()).then(|| tf.to_matrix()),
                };
                if finite_draw(&shape, &paint, &opts, None) {
                    b.fill(shape, paint, opts);
                } else {
                    self.note("non-finite geometry skipped");
                }
            }
            "text" => self.warn("unsupported element <text>"),
            _ => {}
        }
    }

    /// The ops of a mask. `None`: not supported (draw unmasked). `Some(None)`: masks
    /// everything away.
    fn mask(&mut self, id: NodeId, value: &str, ctm: Tf) -> Option<Option<Vec<u8>>> {
        let doc = self.doc;
        let mid = func_iri(value)?;
        let Some(&m) = self.ids.get(mid) else {
            return Some(None);
        };
        if doc.name(m) != "mask" {
            return Some(None);
        }
        if self.use_stack.contains(&m) {
            self.note("mask reference cycle");
            return Some(None);
        }
        let mstyle = self.style(m, &Style::default());
        if mstyle.mask.is_some() {
            self.warn("unsupported mask on mask");
        }
        let bbox = self.bbox(id, Tf::IDENTITY, 0);
        let user = doc.attr(m, "maskUnits") == Some("userSpaceOnUse");
        let fs = mstyle.font_size;
        let region = if user {
            let x = self.attr_len(
                m,
                "x",
                Dir::X,
                fs,
                self.len(Length::new(-10.0, Unit::Percent), Dir::X, fs),
            );
            let y = self.attr_len(
                m,
                "y",
                Dir::Y,
                fs,
                self.len(Length::new(-10.0, Unit::Percent), Dir::Y, fs),
            );
            let w = self.attr_len(
                m,
                "width",
                Dir::X,
                fs,
                self.len(Length::new(120.0, Unit::Percent), Dir::X, fs),
            );
            let h = self.attr_len(
                m,
                "height",
                Dir::Y,
                fs,
                self.len(Length::new(120.0, Unit::Percent), Dir::Y, fs),
            );
            Rect::new(x, y, w, h)
        } else {
            let bb = bbox.filter(|b| b.w() > 0.0 && b.h() > 0.0)?;
            let frac = |name: &str, d: f64| {
                doc.attr(m, name).and_then(values::length).map_or(d, |l| {
                    if l.unit == Unit::Percent {
                        l.value / 100.0
                    } else {
                        l.value
                    }
                })
            };
            Rect::new(
                bb.x0 + frac("x", -0.1) * bb.w(),
                bb.y0 + frac("y", -0.1) * bb.h(),
                frac("width", 1.2) * bb.w(),
                frac("height", 1.2) * bb.h(),
            )
        };
        if region.w() <= 0.0 || region.h() <= 0.0 {
            return Some(None);
        }
        let mut tf = ctm;
        if doc.attr(m, "maskContentUnits") == Some("objectBoundingBox") {
            let bb = bbox.filter(|b| b.w() > 0.0 && b.h() > 0.0)?;
            tf = tf.mul(&Tf([bb.w(), 0.0, 0.0, bb.h(), bb.x0, bb.y0]));
        }
        if !ctm.is_axis_aligned() {
            self.note("mask region under rotation is approximated by its bounding box");
        }
        let mut mb = SceneBuilder::new(1, 1);
        self.use_stack.push(m);
        let dev = region.transformed(&ctm).region();
        mb.group(
            GroupOpts {
                region: Some(dev),
                ..GroupOpts::default()
            },
            None,
            |b| self.children(b, m, &mstyle, tf),
        );
        self.use_stack.pop();
        Some(Some(mb.finish()))
    }
}

/// What a `filter` resolved to.
enum Filter {
    /// The element is not drawn (an invalid reference, an empty region, ...).
    Invisible,
    /// A group with blur and/or a colour matrix over `region` (device space).
    Group {
        region: Region,
        blur: f32,
        matrix: Option<ColorMatrix>,
        linear: bool,
    },
    Noise(NoiseFilter),
}

struct NoiseFilter {
    opts: NoiseLayersOpts,
    /// The layers are multiplied by the element's alpha (else the region box is the shape).
    with_shape: bool,
    /// The filter region in the element's user space.
    region: Rect,
}

/// An `feTurbulence` primitive's noise source, read as usvg does: a negative base frequency
/// counts as 0, `numOctaves` is rounded and at least 0.
fn turbulence(doc: &Document, p: NodeId) -> NoiseSource {
    let bf = values::number_list(doc.attr(p, "baseFrequency").unwrap_or("0")).unwrap_or_default();
    let (fx, fy) = match bf.as_slice() {
        [a] => (*a, *a),
        [a, b] => (*a, *b),
        _ => (0.0, 0.0),
    };
    let (fx, fy) = if fx < 0.0 || fy < 0.0 {
        (0.0, 0.0)
    } else {
        (fx, fy)
    };
    let octaves = doc
        .attr(p, "numOctaves")
        .and_then(values::number)
        .unwrap_or(1.0)
        .round()
        // Octave n adds noise at amplitude 2^-n: past 24 it is below 8-bit (and f32) precision.
        .min(MAX_OCTAVES);
    let seed = doc.attr(p, "seed").and_then(values::number).unwrap_or(0.0);
    NoiseSource {
        kind: if doc.attr(p, "type") == Some("fractalNoise") {
            NoiseKind::FractalNoise
        } else {
            NoiseKind::Turbulence
        },
        base_frequency: [fx as f32, fy as f32],
        octaves: octaves.clamp(0.0, f64::from(u32::MAX)) as u32,
        seed: seed.trunc() as i32,
        stitch: doc.attr(p, "stitchTiles") == Some("stitch"),
    }
}

/// `numOctaves` is clamped to this (see `turbulence`).
const MAX_OCTAVES: f64 = 24.0;

/// The pixel box resvg gives a layer for content bounded by `r` (device space): rounded out
/// and grown by 2 pixels each side.
fn layer_region(r: Rect) -> Region {
    let (x, y) = (r.x0.floor() - 2.0, r.y0.floor() - 2.0);
    region_of(x, y, x + r.w().ceil() + 4.0, y + r.h().ceil() + 4.0)
}

/// Coordinates of regions are clamped to this: far beyond any canvas (Pigment's is at most
/// 8192 pixels), and always finite as f32.
const REGION_LIMIT: f64 = 1e7;

/// The region from (x0, y0) to (x1, y1), clamped to finite values (NaN counts as 0).
fn region_of(x0: f64, y0: f64, x1: f64, y1: f64) -> Region {
    let c = |v: f64| {
        if v.is_nan() {
            0.0
        } else {
            v.clamp(-REGION_LIMIT, REGION_LIMIT)
        }
    };
    let (x0, y0, x1, y1) = (c(x0), c(y0), c(x1), c(y1));
    Region {
        x: x0 as f32,
        y: y0 as f32,
        w: (x1 - x0).max(0.0) as f32,
        h: (y1 - y0).max(0.0) as f32,
    }
}

// ---- Finite checks: Pigment's decoder rejects any non-finite f32, and an f64 that is finite
// can still overflow when cast. Each draw is checked before it is written; one that fails is
// skipped with a warning, so `convert` never returns a buffer that `render` rejects.

fn finite(v: &[f32]) -> bool {
    v.iter().all(|v| v.is_finite())
}

fn finite_matrix(m: &Option<pigment_render::cmd::Matrix>) -> bool {
    m.as_ref().is_none_or(|m| finite(m))
}

fn finite_shape(s: &Shape) -> bool {
    match s {
        Shape::Rect { x, y, w, h, rx } => finite(&[*x, *y, *w, *h, *rx]),
        Shape::Ellipse { cx, cy, rx, ry } => finite(&[*cx, *cy, *rx, *ry]),
        Shape::Path { segments, .. } => segments.iter().all(|s| match *s {
            Segment::MoveTo(a, b) | Segment::LineTo(a, b) => finite(&[a, b]),
            Segment::QuadTo(a, b, c, d) => finite(&[a, b, c, d]),
            Segment::CubicTo(a, b, c, d, e, f) => finite(&[a, b, c, d, e, f]),
            Segment::Close => true,
        }),
    }
}

fn finite_stops(stops: &[Stop]) -> bool {
    stops
        .iter()
        .all(|s| s.offset.is_finite() && finite(&s.color))
}

fn finite_paint(p: &Paint) -> bool {
    match p {
        Paint::Solid(c) => finite(c),
        Paint::Linear {
            x1,
            y1,
            x2,
            y2,
            transform,
            stops,
            ..
        } => finite(&[*x1, *y1, *x2, *y2]) && finite_matrix(transform) && finite_stops(stops),
        Paint::Radial {
            cx,
            cy,
            r,
            fx,
            fy,
            transform,
            stops,
            ..
        } => finite(&[*cx, *cy, *r, *fx, *fy]) && finite_matrix(transform) && finite_stops(stops),
    }
}

/// Whether a fill (or, with `stroke`, a stroke) can be written.
fn finite_draw(
    shape: &Shape,
    paint: &Paint,
    opts: &DrawOpts,
    stroke: Option<&StrokeStyle>,
) -> bool {
    finite_shape(shape)
        && finite_paint(paint)
        && opts.opacity.is_finite()
        && finite_matrix(&opts.transform)
        && stroke.is_none_or(|s| finite(&[s.width, s.dash_offset]) && finite(&s.dash))
}

fn finite_group(g: &GroupOpts) -> bool {
    finite(&[g.opacity, g.blur])
        && finite_matrix(&g.transform)
        && g.color_matrix.as_ref().is_none_or(|m| finite(m))
}

fn finite_source(s: &NoiseSource) -> bool {
    finite(&s.base_frequency)
}

fn finite_noise(n: &NoiseLayersOpts) -> bool {
    n.opacity.is_finite()
        && n.sources.iter().all(finite_source)
        && n.layers
            .iter()
            .all(|l| finite(&l.matrix) && finite(&[l.opacity, l.blur]))
}

/// Whether `shape` is a rect over the whole canvas: painting the canvas then needs no mask.
fn covers(b: &SceneBuilder, shape: &Shape, ctm: Tf) -> bool {
    let Shape::Rect { x, y, w, h, rx } = *shape else {
        return false;
    };
    let d = Rect::new(f64::from(x), f64::from(y), f64::from(w), f64::from(h)).transformed(&ctm);
    rx <= 0.0
        && ctm.is_axis_aligned()
        && d.x0 <= 0.0
        && d.y0 <= 0.0
        && d.x1 >= f64::from(b.width())
        && d.y1 >= f64::from(b.height())
}

fn finite_grain(g: &GrainOpts) -> bool {
    finite_source(&g.source) && finite(&g.matrix) && finite(&[g.tile_w, g.tile_h, g.opacity])
}

/// The id in `url(#id)` (quotes allowed), or `None`.
fn func_iri(v: &str) -> Option<&str> {
    let inner = v.trim().strip_prefix("url(")?.strip_suffix(')')?.trim();
    let inner = inner.trim_matches(|c| c == '"' || c == '\'');
    inner.strip_prefix('#').map(str::trim)
}

/// Whether `a` is `b` or one of its ancestors.
fn is_ancestor(doc: &Document, a: NodeId, b: NodeId) -> bool {
    let mut p = b;
    while p != u32::MAX {
        if p == a {
            return true;
        }
        p = doc.node(p).parent;
    }
    false
}

/// SVG 1.1 conditional processing, as usvg does it: `requiredExtensions` always fails,
/// `requiredFeatures` passes for the SVG 1.1 static feature strings, and `systemLanguage` matches
/// the language "en" (exactly, or as the prefix before a `-`).
fn condition_passed(doc: &Document, id: NodeId) -> bool {
    const FEATURES: &[&str] = &[
        "SVGDOM-static",
        "SVG-static",
        "CoreAttribute",
        "Structure",
        "BasicStructure",
        "ContainerAttribute",
        "ConditionalProcessing",
        "Image",
        "Style",
        "Shape",
        "Text",
        "BasicText",
        "PaintAttribute",
        "BasicPaintAttribute",
        "OpacityAttribute",
        "GraphicsAttribute",
        "BasicGraphicsAttribute",
        "Marker",
        "Gradient",
        "Pattern",
        "Clip",
        "BasicClip",
        "Mask",
        "Filter",
        "BasicFilter",
        "XlinkAttribute",
    ];
    if doc.attr(id, "requiredExtensions").is_some() {
        return false;
    }
    if let Some(f) = doc.attr(id, "requiredFeatures") {
        let ok = f.split(' ').all(|f| {
            f.strip_prefix("http://www.w3.org/TR/SVG11/feature#")
                .is_some_and(|n| FEATURES.contains(&n))
        });
        if !ok {
            return false;
        }
    }
    if let Some(langs) = doc.attr(id, "systemLanguage") {
        return langs
            .split(',')
            .map(str::trim)
            .any(|l| l == "en" || l.split_once('-').is_some_and(|(p, _)| p == "en"));
    }
    true
}

/// Whether `name` is a presentation attribute this reader looks at.
fn is_property(name: &str) -> bool {
    matches!(
        name,
        "fill"
            | "fill-opacity"
            | "fill-rule"
            | "clip-rule"
            | "stroke"
            | "stroke-width"
            | "stroke-opacity"
            | "stroke-linecap"
            | "stroke-linejoin"
            | "stroke-miterlimit"
            | "stroke-dasharray"
            | "stroke-dashoffset"
            | "opacity"
            | "color"
            | "display"
            | "visibility"
            | "stop-color"
            | "stop-opacity"
            | "filter"
            | "mask"
            | "clip-path"
            | "font-size"
            | "color-interpolation-filters"
            | "mix-blend-mode"
            | "isolation"
            | "paint-order"
            | "shape-rendering"
            | "vector-effect"
            | "marker"
            | "marker-start"
            | "marker-mid"
            | "marker-end"
            | "mask-type"
            | "transform-origin"
            | "background-color"
            | "font-family"
            | "font-style"
            | "font-weight"
            | "font-stretch"
            | "letter-spacing"
            | "word-spacing"
            | "text-anchor"
            | "kerning"
            | "font-kerning"
            | "text-decoration"
            | "dominant-baseline"
            | "alignment-baseline"
            | "baseline-shift"
            | "writing-mode"
            | "direction"
            | "font-variant"
            | "font"
            | "text-rendering"
    )
}

/// The viewBox transform (SVG 1.1, 7.8) into a `w` x `h` viewport at the origin.
fn view_box_tf(vb: Rect, par: &str, w: f64, h: f64) -> Tf {
    let mut it = par.split_ascii_whitespace();
    let mut align = it.next().unwrap_or("xMidYMid");
    if align == "defer" {
        align = it.next().unwrap_or("xMidYMid");
    }
    let slice = it.next() == Some("slice");
    let (sx, sy) = (w / vb.w(), h / vb.h());
    if align == "none" {
        return Tf::scale(sx, sy).mul(&Tf::translate(-vb.x0, -vb.y0));
    }
    let s = if slice { sx.max(sy) } else { sx.min(sy) };
    let (cw, ch) = (vb.w() * s, vb.h() * s);
    let ax = if align.starts_with("xMid") {
        0.5
    } else if align.starts_with("xMax") {
        1.0
    } else {
        0.0
    };
    let ay = if align.ends_with("YMid") {
        0.5
    } else if align.ends_with("YMax") {
        1.0
    } else {
        0.0
    };
    Tf::translate((w - cw) * ax, (h - ch) * ay)
        .mul(&Tf::scale(s, s))
        .mul(&Tf::translate(-vb.x0, -vb.y0))
}

/// A rect's outline as segments (rounded corners as quarter-ellipse arcs).
fn rect_segments(x: f64, y: f64, w: f64, h: f64, rx: f64, ry: f64) -> Vec<Segment> {
    let f = |v: f64| v as f32;
    if rx <= 0.0 || ry <= 0.0 {
        return vec![
            Segment::MoveTo(f(x), f(y)),
            Segment::LineTo(f(x + w), f(y)),
            Segment::LineTo(f(x + w), f(y + h)),
            Segment::LineTo(f(x), f(y + h)),
            Segment::Close,
        ];
    }
    let mut s = vec![Segment::MoveTo(f(x + rx), f(y))];
    s.push(Segment::LineTo(f(x + w - rx), f(y)));
    values::arc_to(
        &mut s,
        (x + w - rx, y),
        rx,
        ry,
        0.0,
        false,
        true,
        (x + w, y + ry),
    );
    s.push(Segment::LineTo(f(x + w), f(y + h - ry)));
    values::arc_to(
        &mut s,
        (x + w, y + h - ry),
        rx,
        ry,
        0.0,
        false,
        true,
        (x + w - rx, y + h),
    );
    s.push(Segment::LineTo(f(x + rx), f(y + h)));
    values::arc_to(
        &mut s,
        (x + rx, y + h),
        rx,
        ry,
        0.0,
        false,
        true,
        (x, y + h - ry),
    );
    s.push(Segment::LineTo(f(x), f(y + ry)));
    values::arc_to(&mut s, (x, y + ry), rx, ry, 0.0, false, true, (x + rx, y));
    s.push(Segment::Close);
    s
}

/// The tight bounds of a shape mapped by `tf`.
fn shape_bounds(shape: &Shape, tf: &Tf) -> Option<Rect> {
    match *shape {
        Shape::Rect { x, y, w, h, rx } => {
            let (x, y, w, h, rx) = (
                f64::from(x),
                f64::from(y),
                f64::from(w),
                f64::from(h),
                f64::from(rx.max(0.0)),
            );
            if rx > 0.0 && !tf.is_axis_aligned() {
                segment_bounds(
                    &rect_segments(x, y, w, h, rx.min(w / 2.0), rx.min(h / 2.0)),
                    tf,
                )
            } else {
                Some(Rect::new(x, y, w, h).transformed(tf))
            }
        }
        Shape::Ellipse { cx, cy, rx, ry } => {
            // The exact box of an affine image of an ellipse.
            let [a, b, c, d, _, _] = tf.0;
            let (rx, ry) = (f64::from(rx), f64::from(ry));
            let (px, py) = tf.apply(f64::from(cx), f64::from(cy));
            let hx = (a * rx).hypot(c * ry);
            let hy = (b * rx).hypot(d * ry);
            Some(Rect {
                x0: px - hx,
                y0: py - hy,
                x1: px + hx,
                y1: py + hy,
            })
        }
        Shape::Path { ref segments, .. } => segment_bounds(segments, tf),
    }
}

/// The tight bounds of segments mapped by `tf` (curve extrema included).
fn segment_bounds(segs: &[Segment], tf: &Tf) -> Option<Rect> {
    let mut r = None;
    let (mut cx, mut cy) = (0.0f64, 0.0f64);
    let (mut sx, mut sy) = (0.0f64, 0.0f64);
    let p = |x: f32, y: f32| tf.apply(f64::from(x), f64::from(y));
    for s in segs {
        match *s {
            Segment::MoveTo(x, y) => {
                (cx, cy) = p(x, y);
                (sx, sy) = (cx, cy);
                Rect::add(&mut r, cx, cy);
            }
            Segment::LineTo(x, y) => {
                (cx, cy) = p(x, y);
                Rect::add(&mut r, cx, cy);
            }
            Segment::QuadTo(x1, y1, x, y) => {
                let (ax, ay) = p(x1, y1);
                let (bx, by) = p(x, y);
                for (p0, p1, p2) in [(cx, ax, bx), (cy, ay, by)] {
                    let d = p0 - 2.0 * p1 + p2;
                    if d != 0.0 {
                        let t = (p0 - p1) / d;
                        if t > 0.0 && t < 1.0 {
                            let (qx, qy) = quad_at(cx, cy, ax, ay, bx, by, t);
                            Rect::add(&mut r, qx, qy);
                        }
                    }
                }
                (cx, cy) = (bx, by);
                Rect::add(&mut r, cx, cy);
            }
            Segment::CubicTo(x1, y1, x2, y2, x, y) => {
                let (ax, ay) = p(x1, y1);
                let (bx, by) = p(x2, y2);
                let (ex, ey) = p(x, y);
                for (p0, p1, p2, p3) in [(cx, ax, bx, ex), (cy, ay, by, ey)] {
                    // Roots of the derivative: a t^2 + b t + c.
                    let a = -p0 + 3.0 * p1 - 3.0 * p2 + p3;
                    let b = 2.0 * (p0 - 2.0 * p1 + p2);
                    let c = p1 - p0;
                    let mut ts = [f64::NAN; 2];
                    if a.abs() < 1e-12 {
                        if b.abs() > 1e-12 {
                            ts[0] = -c / b;
                        }
                    } else {
                        let disc = b * b - 4.0 * a * c;
                        if disc >= 0.0 {
                            let q = disc.sqrt();
                            ts = [(-b + q) / (2.0 * a), (-b - q) / (2.0 * a)];
                        }
                    }
                    for t in ts {
                        if t > 0.0 && t < 1.0 {
                            let (qx, qy) = cubic_at(cx, cy, ax, ay, bx, by, ex, ey, t);
                            Rect::add(&mut r, qx, qy);
                        }
                    }
                }
                (cx, cy) = (ex, ey);
                Rect::add(&mut r, cx, cy);
            }
            Segment::Close => {
                (cx, cy) = (sx, sy);
            }
        }
    }
    r
}

fn quad_at(x0: f64, y0: f64, x1: f64, y1: f64, x2: f64, y2: f64, t: f64) -> (f64, f64) {
    let u = 1.0 - t;
    (
        u * u * x0 + 2.0 * u * t * x1 + t * t * x2,
        u * u * y0 + 2.0 * u * t * y1 + t * t * y2,
    )
}

#[allow(clippy::too_many_arguments)]
fn cubic_at(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    x3: f64,
    y3: f64,
    t: f64,
) -> (f64, f64) {
    let u = 1.0 - t;
    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    (
        a * x0 + b * x1 + c * x2 + d * x3,
        a * y0 + b * y1 + c * y2 + d * y3,
    )
}
