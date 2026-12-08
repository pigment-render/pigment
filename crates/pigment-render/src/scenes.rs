//! Benchmark and parity scenes, each written twice from one description: as a command buffer
//! (through [`SceneBuilder`]) and as the equivalent SVG, so resvg can render the reference.
//!
//! [`Dual`] is the writer; [`nebula_violet`] is the speed-gate scene (Ruling R2): an approximation
//! of Seedwall's nebula `violet` preset (Seedwall/src/generators/nebula.ts and
//! `docs/contract-check/nebula.draw.ts`), drawn in the same order with the same rng calls. Not a
//! stable API: it exists for `tests/effects.rs` and the `nebula-bench` binary.

use std::fmt::Write as _;

use crate::builder::SceneBuilder;
use crate::cmd::{
    ColorSpace, DrawOpts, GrainOpts, GroupOpts, Matrix, NoiseKind, NoiseLayer, NoiseLayersOpts,
    NoiseSource, Paint, Region, Segment, Shape, Spread, Stop,
};
use crate::rng::Rng;

/// A scene as a command buffer plus the SVG document that means the same picture.
pub struct Scene {
    pub width: u32,
    pub height: u32,
    pub cmds: Vec<u8>,
    pub svg: String,
}

/// A paint both writers understand.
#[derive(Clone, Debug)]
pub enum DualPaint {
    /// `0xrrggbb` with straight alpha.
    Solid(u32, f32),
    /// A radial gradient in objectBoundingBox units (`cx`, `cy`, `r` as fractions of the shape's
    /// box), stops as `(offset, 0xrrggbb, opacity)`.
    RadialBox {
        cx: f32,
        cy: f32,
        r: f32,
        stops: Vec<(f32, u32, f32)>,
    },
}

/// Writes every call to a [`SceneBuilder`] and to an SVG body at once.
pub struct Dual {
    pub b: SceneBuilder,
    defs: String,
    body: String,
    next_id: usize,
    gradients: Vec<(String, String)>,
}

fn rgb(c: u32) -> [f32; 3] {
    let ch = |s: u32| ((c >> s) & 0xff) as f32 / 255.0;
    [ch(16), ch(8), ch(0)]
}

fn css(c: u32) -> String {
    format!("#{c:06x}")
}

fn cs_attr(cs: ColorSpace) -> &'static str {
    match cs {
        ColorSpace::Srgb => "sRGB",
        ColorSpace::Linear => "linearRGB",
    }
}

fn matrix_attr(m: &Matrix) -> String {
    format!(
        "matrix({} {} {} {} {} {})",
        m[0], m[1], m[2], m[3], m[4], m[5]
    )
}

impl Dual {
    pub fn new(width: u32, height: u32) -> Self {
        Dual {
            b: SceneBuilder::new(width, height),
            defs: String::new(),
            body: String::new(),
            next_id: 0,
            gradients: Vec::new(),
        }
    }

    fn id(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        format!("{prefix}{}", self.next_id)
    }

    /// The paint for Pigment (box units resolved against `bbox` = x, y, w, h) and the SVG `fill`
    /// attributes. A shape's opacity multiplies its paint (Pigment's `DrawOpts::opacity`, a
    /// canvas `globalAlpha`), so it goes into `fill-opacity`: SVG's `opacity` would draw the
    /// shape in a layer first, which rounds differently.
    fn paint(&mut self, p: &DualPaint, bbox: [f32; 4], opacity: f32) -> (Paint, String) {
        let fill_opacity = |a: f32| {
            if a == 1.0 {
                String::new()
            } else {
                format!(r#" fill-opacity="{a}""#)
            }
        };
        match p {
            DualPaint::Solid(c, a) => {
                let [r, g, b] = rgb(*c);
                let attr = format!(r#"fill="{}"{}"#, css(*c), fill_opacity(*a * opacity));
                (Paint::Solid([r, g, b, *a]), attr)
            }
            DualPaint::RadialBox { cx, cy, r, stops } => {
                let mut def = format!(r#"cx="{cx}" cy="{cy}" r="{r}">"#);
                for (o, c, a) in stops {
                    let _ = write!(
                        def,
                        r#"<stop offset="{o}" stop-color="{}" stop-opacity="{a}"/>"#,
                        css(*c)
                    );
                }
                let id = match self.gradients.iter().find(|(d, _)| *d == def) {
                    Some((_, id)) => id.clone(),
                    None => {
                        let id = self.id("g");
                        let _ = write!(
                            self.defs,
                            r#"<radialGradient id="{id}" {def}</radialGradient>"#
                        );
                        self.gradients.push((def, id.clone()));
                        id
                    }
                };
                let [bx, by, bw, bh] = bbox;
                let paint = Paint::Radial {
                    cx: *cx,
                    cy: *cy,
                    r: *r,
                    fx: *cx,
                    fy: *cy,
                    spread: Spread::Pad,
                    transform: Some([bw, 0.0, 0.0, bh, bx, by]),
                    stops: stops
                        .iter()
                        .map(|&(offset, c, a)| {
                            let [r, g, b] = rgb(c);
                            Stop {
                                offset,
                                color: [r, g, b, a],
                            }
                        })
                        .collect(),
                };
                (
                    paint,
                    format!(r#"fill="url(#{id})"{}"#, fill_opacity(opacity)),
                )
            }
        }
    }

    fn opts_attr(opacity: f32, transform: Option<Matrix>) -> String {
        let mut s = String::new();
        if opacity != 1.0 {
            let _ = write!(s, r#" opacity="{opacity}""#);
        }
        if let Some(m) = transform {
            let _ = write!(s, r#" transform="{}""#, matrix_attr(&m));
        }
        s
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, paint: &DualPaint, opacity: f32) {
        let (p, fill) = self.paint(paint, [x, y, w, h], opacity);
        self.b.fill(
            Shape::Rect {
                x,
                y,
                w,
                h,
                rx: 0.0,
            },
            p,
            DrawOpts {
                opacity,
                transform: None,
            },
        );
        let o = Self::opts_attr(1.0, None);
        let _ = write!(
            self.body,
            r#"<rect x="{x}" y="{y}" width="{w}" height="{h}" {fill}{o}/>"#
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ellipse(
        &mut self,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        paint: &DualPaint,
        opacity: f32,
        transform: Option<Matrix>,
    ) {
        let (p, fill) = self.paint(paint, [cx - rx, cy - ry, 2.0 * rx, 2.0 * ry], opacity);
        self.b.fill(
            Shape::Ellipse { cx, cy, rx, ry },
            p,
            DrawOpts { opacity, transform },
        );
        let o = Self::opts_attr(1.0, transform);
        let _ = write!(
            self.body,
            r#"<ellipse cx="{cx}" cy="{cy}" rx="{rx}" ry="{ry}" {fill}{o}/>"#
        );
    }

    /// A closed polygon (all `LineTo`s), solid.
    pub fn polygon(&mut self, rings: &[Vec<(f32, f32)>], color: u32, opacity: f32) {
        let mut segs = Vec::new();
        let mut d = String::new();
        for ring in rings {
            for (i, &(x, y)) in ring.iter().enumerate() {
                if i == 0 {
                    segs.push(Segment::MoveTo(x, y));
                    let _ = write!(d, "M{x} {y}");
                } else {
                    segs.push(Segment::LineTo(x, y));
                    let _ = write!(d, "L{x} {y}");
                }
            }
            segs.push(Segment::Close);
            d.push('Z');
        }
        let (p, fill) = self.paint(&DualPaint::Solid(color, 1.0), [0.0; 4], opacity);
        self.b.fill(
            Shape::Path {
                fill_rule: Default::default(),
                segments: segs,
            },
            p,
            DrawOpts {
                opacity,
                transform: None,
            },
        );
        let o = Self::opts_attr(1.0, None);
        let _ = write!(self.body, r#"<path d="{d}" {fill}{o}/>"#);
    }

    /// A group with a blur (and region, colour space, opacity); no mask, no colour matrix.
    pub fn blur_group(
        &mut self,
        opacity: f32,
        blur: f32,
        region: Region,
        cs: ColorSpace,
        body: impl FnOnce(&mut Dual),
    ) {
        let id = self.id("f");
        let _ = write!(
            self.defs,
            r#"<filter id="{id}" filterUnits="userSpaceOnUse" x="{}" y="{}" width="{}" height="{}" color-interpolation-filters="{}"><feGaussianBlur stdDeviation="{blur}"/></filter>"#,
            region.x,
            region.y,
            region.w,
            region.h,
            cs_attr(cs)
        );
        let o = Self::opts_attr(opacity, None);
        let _ = write!(self.body, r#"<g filter="url(#{id})"{o}>"#);
        let opts = GroupOpts {
            opacity,
            region: Some(region),
            blur,
            color_space: cs,
            ..GroupOpts::default()
        };
        // The builder takes the body as a closure over the builder alone, so the SVG half is
        // written by a second writer that shares this one's ids and defs.
        let mut inner = Dual {
            b: SceneBuilder::new(self.b.width(), self.b.height()),
            defs: std::mem::take(&mut self.defs),
            body: String::new(),
            next_id: self.next_id,
            gradients: std::mem::take(&mut self.gradients),
        };
        body(&mut inner);
        let ops = inner.b.finish();
        self.b.group(opts, None, |b| b.raw_ops(&ops));
        self.defs = inner.defs;
        self.gradients = inner.gradients;
        self.next_id = inner.next_id;
        self.body.push_str(&inner.body);
        self.body.push_str("</g>");
    }

    /// Noise layers (Ruling R5): the shape body is drawn by `shape` (paint it white).
    pub fn noise_layers(&mut self, opts: NoiseLayersOpts, shape: impl FnOnce(&mut Dual)) {
        let id = self.id("n");
        let r = opts.region;
        let mut f = format!(
            r#"<filter id="{id}" filterUnits="userSpaceOnUse" x="{}" y="{}" width="{}" height="{}" color-interpolation-filters="{}">"#,
            r.x,
            r.y,
            r.w,
            r.h,
            cs_attr(opts.color_space)
        );
        for (i, s) in opts.sources.iter().enumerate() {
            let kind = match s.kind {
                NoiseKind::Turbulence => "turbulence",
                NoiseKind::FractalNoise => "fractalNoise",
            };
            let stitch = if s.stitch {
                r#" stitchTiles="stitch""#
            } else {
                ""
            };
            let _ = write!(
                f,
                r#"<feTurbulence type="{kind}" baseFrequency="{} {}" numOctaves="{}" seed="{}"{stitch} result="s{i}"/>"#,
                s.base_frequency[0], s.base_frequency[1], s.octaves, s.seed
            );
        }
        for (i, l) in opts.layers.iter().enumerate() {
            let m: Vec<String> = l.matrix.iter().map(|v| v.to_string()).collect();
            let _ = write!(
                f,
                r#"<feColorMatrix in="s{}" type="matrix" values="{}"/>"#,
                l.source,
                m.join(" ")
            );
            if l.blur > 0.0 {
                let _ = write!(
                    f,
                    r#"<feComposite in2="SourceGraphic" operator="arithmetic" k1="{}"/><feGaussianBlur stdDeviation="{}" result="l{i}"/>"#,
                    l.opacity, l.blur
                );
            } else {
                let _ = write!(
                    f,
                    r#"<feComposite in2="SourceGraphic" operator="arithmetic" k1="{}" result="l{i}"/>"#,
                    l.opacity
                );
            }
        }
        f.push_str("<feMerge>");
        for i in 0..opts.layers.len() {
            let _ = write!(f, r#"<feMergeNode in="l{i}"/>"#);
        }
        f.push_str("</feMerge></filter>");
        self.defs.push_str(&f);
        let o = Self::opts_attr(opts.opacity, None);
        let _ = write!(self.body, r#"<g filter="url(#{id})"{o}>"#);
        let mut inner = Dual {
            b: SceneBuilder::new(self.b.width(), self.b.height()),
            defs: std::mem::take(&mut self.defs),
            body: String::new(),
            next_id: self.next_id,
            gradients: std::mem::take(&mut self.gradients),
        };
        shape(&mut inner);
        let ops = inner.b.finish();
        self.b.noise_layers(opts, |b| b.raw_ops(&ops));
        self.defs = inner.defs;
        self.gradients = inner.gradients;
        self.next_id = inner.next_id;
        self.body.push_str(&inner.body);
        self.body.push_str("</g>");
    }

    /// Grain over the whole canvas: an SVG pattern tile holding a rect filled by the filter.
    pub fn grain(&mut self, opts: GrainOpts) {
        let (w, h) = (self.b.width(), self.b.height());
        let fid = self.id("gf");
        let pid = self.id("gp");
        let s = opts.source;
        let kind = match s.kind {
            NoiseKind::Turbulence => "turbulence",
            NoiseKind::FractalNoise => "fractalNoise",
        };
        let stitch = if s.stitch {
            r#" stitchTiles="stitch""#
        } else {
            ""
        };
        let m: Vec<String> = opts.matrix.iter().map(|v| v.to_string()).collect();
        let (tw, th) = (opts.tile_w, opts.tile_h);
        let _ = write!(
            self.defs,
            r##"<filter id="{fid}" filterUnits="userSpaceOnUse" x="0" y="0" width="{tw}" height="{th}" color-interpolation-filters="{}"><feTurbulence type="{kind}" baseFrequency="{} {}" numOctaves="{}" seed="{}"{stitch}/><feColorMatrix type="matrix" values="{}"/></filter><pattern id="{pid}" patternUnits="userSpaceOnUse" width="{tw}" height="{th}"><rect width="{tw}" height="{th}" fill="#fff" filter="url(#{fid})"/></pattern>"##,
            cs_attr(opts.color_space),
            s.base_frequency[0],
            s.base_frequency[1],
            s.octaves,
            s.seed,
            m.join(" ")
        );
        let o = if opts.opacity != 1.0 {
            format!(r#" fill-opacity="{}""#, opts.opacity)
        } else {
            String::new()
        };
        let _ = write!(
            self.body,
            r#"<rect width="{w}" height="{h}" fill="url(#{pid})"{o}/>"#
        );
        self.b.grain(opts);
    }

    pub fn finish(self) -> Scene {
        let (w, h) = (self.b.width(), self.b.height());
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}"><defs>{}</defs>{}</svg>"#,
            self.defs, self.body
        );
        Scene {
            width: w,
            height: h,
            cmds: self.b.finish(),
            svg,
        }
    }
}

/// SVG's `rotate(deg cx cy)`.
pub fn rotate_about(deg: f32, cx: f32, cy: f32) -> Matrix {
    // In f64 and rounded: f32 `sin_cos` lowers to `__sincosf_stret` in release but separate
    // `sinf`/`cosf` in debug, 1 ulp apart on some angles, so debug and release goldens differed.
    let r = f64::from(deg.to_radians());
    let (s, c) = (r.sin() as f32, r.cos() as f32);
    [c, s, -s, c, cx - c * cx + s * cy, cy - s * cx - c * cy]
}

/// Seedwall's `mix` of two `0xrrggbb` colours (channels rounded).
pub fn mix(a: u32, b: u32, t: f64) -> u32 {
    let ch = |c: u32, s: u32| f64::from((c >> s) & 0xff);
    let m = |s: u32| ((ch(a, s) + (ch(b, s) - ch(a, s)) * t).round() as u32).min(255);
    (m(16) << 16) | (m(8) << 8) | m(0)
}

/// nebula's `tintMatrix`: one flat colour whose alpha is `gain * channel - cut`.
pub fn tint_matrix(c: u32, gain: f32, cut: f32, channel: usize) -> [f32; 20] {
    let [r, g, b] = rgb(c);
    let mut m = [0.0; 20];
    m[4] = r;
    m[9] = g;
    m[14] = b;
    m[15 + channel] = gain;
    m[19] = -cut;
    m
}

/// Seedwall's `n()`: round to 2 decimals.
fn n2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

const WHITE: u32 = 0xffffff;

/// The white `nb-blob` gradient.
pub fn blob_paint() -> DualPaint {
    DualPaint::RadialBox {
        cx: 0.5,
        cy: 0.5,
        r: 0.5,
        stops: vec![
            (0.0, WHITE, 1.0),
            (0.3, WHITE, 0.75),
            (0.65, WHITE, 0.3),
            (1.0, WHITE, 0.0),
        ],
    }
}

/// Which parts of [`nebula_violet_parts`] to draw (the sky always is). The random draws do not
/// depend on it, so each part is the same wherever it is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NebulaParts {
    pub haze: bool,
    pub gas: bool,
    pub core: bool,
    pub stars: bool,
    pub grain: bool,
}

impl NebulaParts {
    pub const ALL: NebulaParts = NebulaParts {
        haze: true,
        gas: true,
        core: true,
        stars: true,
        grain: true,
    };
    pub const SKY: NebulaParts = NebulaParts {
        haze: false,
        gas: false,
        core: false,
        stars: false,
        grain: false,
    };
}

/// Seedwall's nebula `violet` preset (cloud shape, seed 7, no text) at `w` x `h`: background,
/// sky gradient, blurred haze, the gas noise layers (two sources, five layers), core, small and
/// bright stars with sparkles, and the 256 grain tile.
pub fn nebula_violet(w: u32, h: u32) -> Scene {
    nebula_violet_parts(w, h, NebulaParts::ALL)
}

/// [`nebula_violet`] with only some of its parts (for timing each part).
pub fn nebula_violet_parts(w: u32, h: u32, parts: NebulaParts) -> Scene {
    let (wf, hf) = (f64::from(w), f64::from(h));
    let u = wf.min(hf) / 100.0;
    let (bg, c1, c2, c3, star) = (0x06040f, 0x6a2bd9, 0xe0459b, 0x3f8cff, 0xfff4e8);
    let (clouds, scale, n_stars_k, grain): (f64, f64, f64, f32) = (0.7, 1.0, 1.0, 0.04);
    let mut rng = Rng::new(7.0);
    let mut d = Dual::new(w, h);

    let landscape = w >= h;
    let cx = wf * rng.range(0.38, 0.62);
    let cy = hf * rng.range(0.38, 0.6);
    let ang = if landscape {
        0.0
    } else {
        std::f64::consts::FRAC_PI_2
    } + rng.range(-0.6, 0.6);
    let len = 0.28 * wf.max(hf);
    let a = (cx - ang.cos() * len, cy - ang.sin() * len);
    let b = (cx + ang.cos() * len, cy + ang.sin() * len);
    let along = |t: f64| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
    let length = (b.0 - a.0).hypot(b.1 - a.1);
    let size_u = 30.0 * scale;
    let count = 6usize.max((length / (size_u * u * 0.45)).ceil() as usize);
    let bend = rng.range(-0.12, 0.12) * length;
    let nx = -(b.1 - a.1) / length;
    let ny = (b.0 - a.0) / length;
    let (mut x0b, mut y0b, mut x1b, mut y1b) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    // (x, y, rx, ry, angle)
    let mut blobs = Vec::with_capacity(count);
    for i in 0..count {
        let t = i as f64 / (count - 1) as f64;
        let (x0, y0) = along(t);
        let off = (t * std::f64::consts::PI).sin() * bend + rng.range(-0.7, 0.7) * size_u * u;
        let (x, y) = (x0 + nx * off, y0 + ny * off);
        let fullness = 0.55 + 0.45 * (t * std::f64::consts::PI).sin();
        let r = size_u * u * rng.range(0.45, 1.2) * fullness;
        let rx = r * rng.range(1.0, 1.6);
        x0b = x0b.min(x - rx);
        y0b = y0b.min(y - rx);
        x1b = x1b.max(x + rx);
        y1b = y1b.max(y + rx);
        blobs.push((
            x as f32,
            y as f32,
            rx as f32,
            r as f32,
            n2(rng.range(0.0, 180.0)) as f32,
        ));
    }
    let pad = 4.0 * u;
    let fx = (x0b - pad).floor().max(0.0);
    let fy = (y0b - pad).floor().max(0.0);
    let fw = (wf.min((x1b + pad).ceil()) - fx).max(1.0);
    let fh = (hf.min((y1b + pad).ceil()) - fy).max(1.0);
    let gas_region = Region {
        x: fx as f32,
        y: fy as f32,
        w: fw as f32,
        h: fh as f32,
    };
    let full = Region {
        x: 0.0,
        y: 0.0,
        w: w as f32,
        h: h as f32,
    };
    let draw_blobs = |d: &mut Dual, paint: &DualPaint| {
        for &(x, y, rx, ry, deg) in &blobs {
            d.ellipse(x, y, rx, ry, paint, 1.0, Some(rotate_about(deg, x, y)));
        }
    };

    let freq = 1.0 / (size_u * u * 0.55);
    let seeds: Vec<i32> = (0..4)
        .map(|_| (rng.next() * 9999.0).floor() as i32)
        .collect();
    rng.next(); // dust
    let fq = |f: f64| ((f * 1e6).round() / 1e6) as f32;
    let more = 0.25 * clouds;
    let dark = mix(bg, 0x000000, 0.4);
    // (source, channel, colour, gain, cut, blur in u, opacity)
    let layers = [
        (
            0u32,
            0usize,
            c1,
            2.4,
            0.95 - more,
            0.8,
            (0.55 + 0.45 * clouds).min(1.0),
        ),
        (
            0,
            1,
            c3,
            3.0,
            1.35 - more,
            0.8,
            (0.55 + 0.45 * clouds).min(1.0),
        ),
        (
            1,
            0,
            c2,
            -3.2,
            -0.95 - more,
            0.25,
            (0.4 + 0.45 * clouds).min(1.0),
        ),
        (
            1,
            1,
            mix(c2, WHITE, 0.45),
            -4.0,
            -0.7 - more,
            0.25,
            (0.4 + 0.45 * clouds).min(1.0),
        ),
        (0, 2, dark, 4.0, 2.1, 1.2, 0.75),
    ];
    let gas = NoiseLayersOpts {
        sources: vec![
            NoiseSource {
                kind: NoiseKind::FractalNoise,
                base_frequency: [fq(freq * 0.9); 2],
                octaves: 2,
                seed: seeds[0],
                stitch: false,
            },
            NoiseSource {
                kind: NoiseKind::Turbulence,
                base_frequency: [fq(freq * 1.1); 2],
                octaves: 4,
                seed: seeds[2],
                stitch: false,
            },
        ],
        layers: layers
            .iter()
            .map(|&(source, ch, col, gain, cut, blur, op)| NoiseLayer {
                source,
                matrix: tint_matrix(col, gain as f32, cut as f32, ch),
                opacity: op as f32,
                blur: (blur * u) as f32,
            })
            .collect(),
        region: gas_region,
        color_space: ColorSpace::Srgb,
        opacity: 1.0,
    };

    // Stars, in render's rng order.
    let area_u = (wf / u) * (hf / u);
    let n_stars = (area_u * 0.03 * n_stars_k).round() as usize;
    let tints = [star, star, WHITE, 0xcfe0ff, 0xffe2bf, mix(star, c3, 0.4)];
    let glow = DualPaint::RadialBox {
        cx: 0.5,
        cy: 0.5,
        r: 0.5,
        stops: vec![(0.0, WHITE, 0.9), (0.12, star, 0.35), (1.0, star, 0.0)],
    };
    enum Star {
        Dot(f32, f32, f32, u32, f32),
        Glow(f32, f32, f32, f32),
        Sparkle(Vec<Vec<(f32, f32)>>, u32),
    }
    let mut small = Vec::new();
    let mut bright = Vec::new();
    for _ in 0..n_stars {
        let x = rng.next() * wf;
        let y = rng.next() * hf;
        let m = rng.next().powi(14);
        let r = (0.06 + 0.4 * m) * u;
        let col = rng.pick(&tints);
        let op = rng.range(0.2, 0.7) + 0.3 * m;
        if m > 0.45 {
            bright.push(Star::Glow(
                x as f32,
                y as f32,
                (r * 6.0) as f32,
                (0.25 + 0.5 * m) as f32,
            ));
            if m > 0.8 {
                let (s, t) = (r * 10.0, r * 0.22);
                let p = |a: f64, b: f64| (n2(a) as f32, n2(b) as f32);
                bright.push(Star::Sparkle(
                    vec![
                        vec![p(x - s, y), p(x, y - t), p(x + s, y), p(x, y + t)],
                        vec![p(x, y - s), p(x + t, y), p(x, y + s), p(x - t, y)],
                    ],
                    col,
                ));
            }
            bright.push(Star::Dot(x as f32, y as f32, r as f32, col, 1.0));
        } else {
            small.push(Star::Dot(x as f32, y as f32, r as f32, col, n2(op) as f32));
        }
    }
    let n_dust = (area_u * 0.07 * n_stars_k).round() as usize;
    for _ in 0..n_dust {
        let x = rng.next() * wf;
        let y = rng.next() * hf;
        let r = rng.range(0.04, 0.1) * u;
        let op = rng.range(0.15, 0.6);
        small.push(Star::Dot(x as f32, y as f32, r as f32, star, n2(op) as f32));
    }

    // Core.
    let t = rng.range(0.4, 0.6);
    let (kx, ky) = along(t);
    let kr = (size_u * u * 0.75) as f32;
    let core = DualPaint::RadialBox {
        cx: 0.5,
        cy: 0.5,
        r: 0.5,
        stops: vec![
            (0.0, WHITE, 1.0),
            (0.06, mix(c2, WHITE, 0.75), 0.9),
            (0.3, c2, 0.35),
            (1.0, c1, 0.0),
        ],
    };

    // Draw, in render's document order.
    d.rect(
        0.0,
        0.0,
        w as f32,
        h as f32,
        &DualPaint::Solid(bg, 1.0),
        1.0,
    );
    let sky = DualPaint::RadialBox {
        cx: ((a.0 + b.0) / 2.0 / wf) as f32,
        cy: ((a.1 + b.1) / 2.0 / hf) as f32,
        r: 0.8,
        stops: vec![(0.0, mix(bg, c1, 0.12), 1.0), (1.0, bg, 0.0)],
    };
    d.rect(0.0, 0.0, w as f32, h as f32, &sky, 1.0);
    let c1_half = DualPaint::Solid(c1, 0.5);
    if parts.haze {
        d.blur_group(
            (0.35 * clouds) as f32,
            (size_u * u * 0.6) as f32,
            full,
            ColorSpace::Linear,
            |d| draw_blobs(d, &c1_half),
        );
    }
    let blob = blob_paint();
    if parts.gas {
        d.noise_layers(gas, |d| draw_blobs(d, &blob));
    }
    if parts.core {
        d.ellipse(kx as f32, ky as f32, kr, kr, &core, 1.0, None);
    }
    for s in small.iter().chain(&bright) {
        if !parts.stars {
            break;
        }
        match s {
            Star::Dot(x, y, r, c, op) => {
                d.ellipse(*x, *y, *r, *r, &DualPaint::Solid(*c, 1.0), *op, None)
            }
            Star::Glow(x, y, r, op) => d.ellipse(*x, *y, *r, *r, &glow, *op, None),
            Star::Sparkle(rings, c) => d.polygon(rings, *c, 0.45),
        }
    }
    if parts.grain {
        d.grain(GrainOpts {
            source: NoiseSource {
                kind: NoiseKind::FractalNoise,
                base_frequency: [0.85, 0.85],
                octaves: 2,
                seed: 3,
                stitch: true,
            },
            matrix: [
                2.4, 0.0, 0.0, 0.0, -0.7, //
                2.4, 0.0, 0.0, 0.0, -0.7, //
                2.4, 0.0, 0.0, 0.0, -0.7, //
                0.0, 0.0, 0.0, 0.0, grain,
            ],
            tile_w: 256.0,
            tile_h: 256.0,
            color_space: ColorSpace::Linear,
            opacity: 1.0,
        });
    }
    d.finish()
}
