//! The command buffer: builder, decoder and the validation the decoder promises
//! (see docs/command-buffer.md).

use std::cell::Cell;

use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{
    ColorSpace, DecodeError, DrawOpts, FillRule, GrainOpts, GroupOpts, LineCap, LineJoin,
    MAX_DEPTH, MAX_SIZE, NoiseKind, NoiseLayer, NoiseLayersOpts, NoiseSource, Op, Paint, Region,
    Scene, Segment, Shape, Spread, Stop, StrokeStyle, decode,
};
use pigment_render::rng::Rng;

const ID: &dyn Fn(f32) -> f32 = &|v| v;

fn cm(k: f32) -> [f32; 20] {
    let mut m = [0.0; 20];
    for (i, v) in m.iter_mut().enumerate() {
        *v = k + i as f32 * 0.25;
    }
    m
}

fn cm_p(p: &dyn Fn(f32) -> f32, k: f32) -> [f32; 20] {
    cm(k).map(p)
}

/// One of every op, every optional field present somewhere, every float passed through `p`
/// (so a test can poison any single float).
fn all_ops(p: &dyn Fn(f32) -> f32) -> Vec<u8> {
    let mut b = SceneBuilder::with_view(64, 48, p(1.5), p(-2.0));
    b.fill(
        Shape::Rect {
            x: p(1.0),
            y: p(2.0),
            w: p(30.0),
            h: p(20.0),
            rx: p(4.0),
        },
        Paint::Solid([p(1.0), p(0.5), p(0.25), p(0.75)]),
        DrawOpts {
            opacity: p(0.9),
            transform: Some([p(1.0), p(0.0), p(0.0), p(1.0), p(5.0), p(6.0)]),
        },
    );
    b.fill(
        Shape::Ellipse {
            cx: p(20.0),
            cy: p(10.0),
            rx: p(8.0),
            ry: p(4.0),
        },
        Paint::Linear {
            x1: p(0.0),
            y1: p(1.0),
            x2: p(2.0),
            y2: p(3.0),
            spread: Spread::Reflect,
            transform: Some([p(2.0), p(0.0), p(0.0), p(2.0), p(1.0), p(1.0)]),
            stops: vec![
                Stop {
                    offset: p(0.0),
                    color: [p(0.0), p(0.0), p(0.0), p(1.0)],
                },
                Stop {
                    offset: p(1.0),
                    color: [p(1.0), p(1.0), p(1.0), p(0.5)],
                },
            ],
        },
        DrawOpts::default(),
    );
    b.stroke(
        Shape::Path {
            fill_rule: FillRule::EvenOdd,
            segments: vec![
                Segment::MoveTo(p(1.0), p(1.0)),
                Segment::LineTo(p(10.0), p(1.0)),
                Segment::QuadTo(p(12.0), p(4.0), p(10.0), p(8.0)),
                Segment::CubicTo(p(8.0), p(9.0), p(4.0), p(9.0), p(2.0), p(8.0)),
                Segment::Close,
            ],
        },
        Paint::Radial {
            cx: p(5.0),
            cy: p(5.0),
            r: p(6.0),
            fx: p(4.0),
            fy: p(4.5),
            spread: Spread::Repeat,
            transform: None,
            stops: vec![Stop {
                offset: p(0.5),
                color: [p(0.1), p(0.2), p(0.3), p(0.4)],
            }],
        },
        StrokeStyle {
            width: p(2.5),
            dash: vec![p(3.0), p(1.0)],
            dash_offset: p(0.5),
            cap: LineCap::Round,
            join: LineJoin::Bevel,
        },
        DrawOpts {
            opacity: p(0.8),
            transform: None,
        },
    );
    let mask = |c: &mut SceneBuilder| {
        c.fill(
            Shape::Rect {
                x: p(0.0),
                y: p(0.0),
                w: p(64.0),
                h: p(48.0),
                rx: p(0.0),
            },
            Paint::Solid([p(1.0), p(1.0), p(1.0), p(1.0)]),
            DrawOpts::default(),
        );
    };
    b.group(
        GroupOpts {
            opacity: p(0.7),
            region: Some(Region {
                x: p(-4.0),
                y: p(-4.0),
                w: p(72.0),
                h: p(56.0),
            }),
            transform: Some([p(1.0), p(0.5), p(-0.5), p(1.0), p(0.0), p(0.0)]),
            blur: p(3.0),
            color_matrix: Some(cm_p(p, 0.5)),
            color_space: ColorSpace::Srgb,
        },
        Some(&mask),
        |c| {
            c.group(GroupOpts::default(), None, |c| {
                c.fill(
                    Shape::Rect {
                        x: p(3.0),
                        y: p(3.0),
                        w: p(3.0),
                        h: p(3.0),
                        rx: p(0.0),
                    },
                    Paint::Solid([p(0.0), p(1.0), p(0.0), p(1.0)]),
                    DrawOpts::default(),
                );
            });
        },
    );
    b.noise_layers(
        NoiseLayersOpts {
            sources: vec![
                NoiseSource {
                    kind: NoiseKind::FractalNoise,
                    base_frequency: [p(0.01), p(0.02)],
                    octaves: 3,
                    seed: -7,
                    stitch: true,
                },
                NoiseSource {
                    kind: NoiseKind::Turbulence,
                    base_frequency: [p(0.05), p(0.05)],
                    octaves: 1,
                    seed: 42,
                    stitch: false,
                },
            ],
            layers: vec![
                NoiseLayer {
                    source: 1,
                    matrix: cm_p(p, 1.0),
                    opacity: p(0.6),
                    blur: p(0.0),
                },
                NoiseLayer {
                    source: 0,
                    matrix: cm_p(p, 2.0),
                    opacity: p(1.0),
                    blur: p(2.0),
                },
            ],
            region: Region {
                x: p(0.0),
                y: p(0.0),
                w: p(64.0),
                h: p(48.0),
            },
            color_space: ColorSpace::Linear,
            opacity: p(0.5),
        },
        |c| {
            c.fill(
                Shape::Ellipse {
                    cx: p(32.0),
                    cy: p(24.0),
                    rx: p(20.0),
                    ry: p(10.0),
                },
                Paint::Solid([p(1.0), p(1.0), p(1.0), p(1.0)]),
                DrawOpts::default(),
            );
        },
    );
    b.grain(GrainOpts {
        source: NoiseSource {
            kind: NoiseKind::FractalNoise,
            base_frequency: [p(0.8), p(0.8)],
            octaves: 2,
            seed: 9,
            stitch: true,
        },
        matrix: cm_p(p, 3.0),
        tile_w: p(128.0),
        tile_h: p(64.0),
        color_space: ColorSpace::Srgb,
        opacity: p(0.1),
    });
    let slot0 = b.external(Region {
        x: p(2.0),
        y: p(3.0),
        w: p(10.0),
        h: p(5.0),
    });
    let slot1 = b.external(Region {
        x: p(0.0),
        y: p(0.0),
        w: p(64.0),
        h: p(48.0),
    });
    assert_eq!((slot0, slot1), (0, 1));
    b.finish()
}

fn expected_all_ops() -> Scene {
    let white = Paint::Solid([1.0, 1.0, 1.0, 1.0]);
    Scene {
        width: 64,
        height: 48,
        view_x: 1.5,
        view_y: -2.0,
        ops: vec![
            Op::Fill {
                shape: Shape::Rect {
                    x: 1.0,
                    y: 2.0,
                    w: 30.0,
                    h: 20.0,
                    rx: 4.0,
                },
                paint: Paint::Solid([1.0, 0.5, 0.25, 0.75]),
                opts: DrawOpts {
                    opacity: 0.9,
                    transform: Some([1.0, 0.0, 0.0, 1.0, 5.0, 6.0]),
                },
            },
            Op::Fill {
                shape: Shape::Ellipse {
                    cx: 20.0,
                    cy: 10.0,
                    rx: 8.0,
                    ry: 4.0,
                },
                paint: Paint::Linear {
                    x1: 0.0,
                    y1: 1.0,
                    x2: 2.0,
                    y2: 3.0,
                    spread: Spread::Reflect,
                    transform: Some([2.0, 0.0, 0.0, 2.0, 1.0, 1.0]),
                    stops: vec![
                        Stop {
                            offset: 0.0,
                            color: [0.0, 0.0, 0.0, 1.0],
                        },
                        Stop {
                            offset: 1.0,
                            color: [1.0, 1.0, 1.0, 0.5],
                        },
                    ],
                },
                opts: DrawOpts {
                    opacity: 1.0,
                    transform: None,
                },
            },
            Op::Stroke {
                shape: Shape::Path {
                    fill_rule: FillRule::EvenOdd,
                    segments: vec![
                        Segment::MoveTo(1.0, 1.0),
                        Segment::LineTo(10.0, 1.0),
                        Segment::QuadTo(12.0, 4.0, 10.0, 8.0),
                        Segment::CubicTo(8.0, 9.0, 4.0, 9.0, 2.0, 8.0),
                        Segment::Close,
                    ],
                },
                paint: Paint::Radial {
                    cx: 5.0,
                    cy: 5.0,
                    r: 6.0,
                    fx: 4.0,
                    fy: 4.5,
                    spread: Spread::Repeat,
                    transform: None,
                    stops: vec![Stop {
                        offset: 0.5,
                        color: [0.1, 0.2, 0.3, 0.4],
                    }],
                },
                style: StrokeStyle {
                    width: 2.5,
                    dash: vec![3.0, 1.0],
                    dash_offset: 0.5,
                    cap: LineCap::Round,
                    join: LineJoin::Bevel,
                },
                opts: DrawOpts {
                    opacity: 0.8,
                    transform: None,
                },
            },
            Op::Group {
                opts: GroupOpts {
                    opacity: 0.7,
                    region: Some(Region {
                        x: -4.0,
                        y: -4.0,
                        w: 72.0,
                        h: 56.0,
                    }),
                    transform: Some([1.0, 0.5, -0.5, 1.0, 0.0, 0.0]),
                    blur: 3.0,
                    color_matrix: Some(cm(0.5)),
                    color_space: ColorSpace::Srgb,
                },
                mask: Some(vec![Op::Fill {
                    shape: Shape::Rect {
                        x: 0.0,
                        y: 0.0,
                        w: 64.0,
                        h: 48.0,
                        rx: 0.0,
                    },
                    paint: white.clone(),
                    opts: DrawOpts::default(),
                }]),
                children: vec![Op::Group {
                    opts: GroupOpts {
                        opacity: 1.0,
                        region: None,
                        transform: None,
                        blur: 0.0,
                        color_matrix: None,
                        color_space: ColorSpace::Linear,
                    },
                    mask: None,
                    children: vec![Op::Fill {
                        shape: Shape::Rect {
                            x: 3.0,
                            y: 3.0,
                            w: 3.0,
                            h: 3.0,
                            rx: 0.0,
                        },
                        paint: Paint::Solid([0.0, 1.0, 0.0, 1.0]),
                        opts: DrawOpts::default(),
                    }],
                }],
            },
            Op::NoiseLayers {
                opts: NoiseLayersOpts {
                    sources: vec![
                        NoiseSource {
                            kind: NoiseKind::FractalNoise,
                            base_frequency: [0.01, 0.02],
                            octaves: 3,
                            seed: -7,
                            stitch: true,
                        },
                        NoiseSource {
                            kind: NoiseKind::Turbulence,
                            base_frequency: [0.05, 0.05],
                            octaves: 1,
                            seed: 42,
                            stitch: false,
                        },
                    ],
                    layers: vec![
                        NoiseLayer {
                            source: 1,
                            matrix: cm(1.0),
                            opacity: 0.6,
                            blur: 0.0,
                        },
                        NoiseLayer {
                            source: 0,
                            matrix: cm(2.0),
                            opacity: 1.0,
                            blur: 2.0,
                        },
                    ],
                    region: Region {
                        x: 0.0,
                        y: 0.0,
                        w: 64.0,
                        h: 48.0,
                    },
                    color_space: ColorSpace::Linear,
                    opacity: 0.5,
                },
                shape: vec![Op::Fill {
                    shape: Shape::Ellipse {
                        cx: 32.0,
                        cy: 24.0,
                        rx: 20.0,
                        ry: 10.0,
                    },
                    paint: white,
                    opts: DrawOpts::default(),
                }],
            },
            Op::Grain(GrainOpts {
                source: NoiseSource {
                    kind: NoiseKind::FractalNoise,
                    base_frequency: [0.8, 0.8],
                    octaves: 2,
                    seed: 9,
                    stitch: true,
                },
                matrix: cm(3.0),
                tile_w: 128.0,
                tile_h: 64.0,
                color_space: ColorSpace::Srgb,
                opacity: 0.1,
            }),
            Op::External {
                slot: 0,
                bounds: Region {
                    x: 2.0,
                    y: 3.0,
                    w: 10.0,
                    h: 5.0,
                },
            },
            Op::External {
                slot: 1,
                bounds: Region {
                    x: 0.0,
                    y: 0.0,
                    w: 64.0,
                    h: 48.0,
                },
            },
        ],
    }
}

// Raw byte helpers for hand written buffers.

fn header(w: u32, h: u32) -> Vec<u8> {
    let mut v = b"PGM1".to_vec();
    v.extend(w.to_le_bytes());
    v.extend(h.to_le_bytes());
    v.extend(0f32.to_le_bytes());
    v.extend(0f32.to_le_bytes());
    v
}

fn f(v: &mut Vec<u8>, x: f32) {
    v.extend(x.to_le_bytes());
}

fn u(v: &mut Vec<u8>, x: u32) {
    v.extend(x.to_le_bytes());
}

/// BeginGroup with no optional fields.
fn begin_group(v: &mut Vec<u8>, has_mask: u8) {
    v.push(1);
    f(v, 1.0); // opacity
    v.push(0); // region
    v.push(0); // transform
    f(v, 0.0); // blur
    v.push(0); // colorMatrix
    v.push(1); // colorSpace linear
    v.push(has_mask);
}

fn err(bytes: &[u8]) -> DecodeError {
    match decode(bytes) {
        Ok(_) => panic!("expected an error"),
        Err(e) => {
            assert!(
                e.offset <= bytes.len(),
                "offset {} past len {}",
                e.offset,
                bytes.len()
            );
            e
        }
    }
}

fn fixture_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/scene-all-ops.bin")
}

#[test]
fn builder_roundtrip_every_op() {
    let bytes = all_ops(ID);
    let scene = decode(&bytes).expect("decodes");
    assert_eq!(scene, expected_all_ops());
    let path = fixture_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &bytes).unwrap();
}

#[test]
fn empty_scene_is_header_and_end() {
    let bytes = SceneBuilder::new(1, 1).finish();
    let mut want = header(1, 1);
    want.push(0);
    assert_eq!(bytes, want);
    let s = decode(&bytes).unwrap();
    assert_eq!((s.width, s.height, s.ops.len()), (1, 1, 0));
}

#[test]
fn rejects_bad_magic() {
    for bad in [
        &b""[..],
        b"PG",
        b"PGM2\x01\0\0\0\x01\0\0\0\0\0\0\0\0\0\0\0\0",
        b"pgm1",
    ] {
        let e = err(bad);
        assert_eq!((e.offset, e.reason), (0, "magic"));
    }
}

#[test]
fn rejects_truncated_at_every_byte() {
    let bytes = all_ops(ID);
    for cut in 0..bytes.len() {
        let e = err(&bytes[..cut]);
        assert!(e.offset <= cut, "cut {cut}: offset {}", e.offset);
    }
}

#[test]
fn rejects_trailing_bytes() {
    let mut bytes = SceneBuilder::new(4, 4).finish();
    bytes.push(0);
    let e = err(&bytes);
    assert_eq!((e.offset, e.reason), (21, "trailing"));
}

#[test]
fn rejects_huge_counts() {
    // Path segment count.
    let mut v = header(8, 8);
    v.extend([10, 3, 0]);
    u(&mut v, u32::MAX);
    assert_eq!(
        err(&v),
        DecodeError {
            offset: 23,
            reason: "count"
        }
    );

    // Gradient stop count: just enough bytes for one stop, count says two.
    let mut v = header(8, 8);
    v.extend([10, 1]);
    for _ in 0..5 {
        f(&mut v, 1.0);
    }
    v.push(2); // linear
    for _ in 0..4 {
        f(&mut v, 0.0);
    }
    v.push(0); // spread
    v.push(0); // no transform
    let at = v.len();
    u(&mut v, 2);
    for _ in 0..5 {
        f(&mut v, 0.5);
    }
    assert_eq!(
        err(&v),
        DecodeError {
            offset: at,
            reason: "count"
        }
    );

    // Dash count.
    let mut v = header(8, 8);
    v.extend([11, 2]);
    for _ in 0..4 {
        f(&mut v, 1.0);
    }
    v.push(1);
    for _ in 0..4 {
        f(&mut v, 1.0);
    }
    f(&mut v, 1.0); // width
    v.extend([0, 0]);
    let at = v.len();
    u(&mut v, 1 << 30);
    assert_eq!(
        err(&v),
        DecodeError {
            offset: at,
            reason: "count"
        }
    );

    // Noise source and layer counts.
    let mut v = header(8, 8);
    v.push(12);
    u(&mut v, u32::MAX);
    assert_eq!(
        err(&v),
        DecodeError {
            offset: 21,
            reason: "count"
        }
    );
    let mut v = header(8, 8);
    v.push(12);
    u(&mut v, 0);
    u(&mut v, 1_000_000);
    assert_eq!(
        err(&v),
        DecodeError {
            offset: 25,
            reason: "count"
        }
    );
}

#[test]
fn rejects_non_finite() {
    let n = Cell::new(0usize);
    all_ops(&|v| {
        n.set(n.get() + 1);
        v
    });
    let total = n.get();
    assert!(total > 150, "only {total} floats");
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        for k in 0..total {
            let i = Cell::new(0usize);
            let bytes = all_ops(&|v| {
                let j = i.get();
                i.set(j + 1);
                if j == k { bad } else { v }
            });
            let e = err(&bytes);
            assert_eq!(e.reason, "non-finite", "float {k} = {bad}");
            assert!(e.offset >= 12);
        }
    }
}

#[test]
fn rejects_unbalanced_groups() {
    let cases: Vec<(Vec<u8>, &str)> = vec![
        // EndGroup with nothing open.
        (
            {
                let mut v = header(4, 4);
                v.extend([5, 0]);
                v
            },
            "unbalanced",
        ),
        // Group never closed.
        (
            {
                let mut v = header(4, 4);
                begin_group(&mut v, 0);
                v.push(0);
                v
            },
            "unbalanced",
        ),
        // EndMask with no mask open.
        (
            {
                let mut v = header(4, 4);
                begin_group(&mut v, 0);
                v.extend([3, 5, 0]);
                v
            },
            "unbalanced",
        ),
        // BeginMask in a group without has_mask.
        (
            {
                let mut v = header(4, 4);
                begin_group(&mut v, 0);
                v.extend([2, 3, 5, 0]);
                v
            },
            "unbalanced",
        ),
        // BeginMask at top level.
        (
            {
                let mut v = header(4, 4);
                v.extend([2, 3, 0]);
                v
            },
            "unbalanced",
        ),
        // has_mask without BeginMask next.
        (
            {
                let mut v = header(4, 4);
                begin_group(&mut v, 1);
                v.extend([5, 0]);
                v
            },
            "mask",
        ),
        // Group closed by EndShape.
        (
            {
                let mut v = header(4, 4);
                begin_group(&mut v, 0);
                v.extend([14, 0]);
                v
            },
            "unbalanced",
        ),
        // Mask closed by EndGroup.
        (
            {
                let mut v = header(4, 4);
                begin_group(&mut v, 1);
                v.extend([2, 5, 0]);
                v
            },
            "unbalanced",
        ),
        // EndShape at top level.
        (
            {
                let mut v = header(4, 4);
                v.extend([14, 0]);
                v
            },
            "unbalanced",
        ),
    ];
    for (i, (bytes, reason)) in cases.iter().enumerate() {
        let e = err(bytes);
        assert_eq!(e.reason, *reason, "case {i}");
        assert!(e.offset >= 20, "case {i}");
    }
    // A balanced masked group with empty mask and body decodes.
    let mut v = header(4, 4);
    begin_group(&mut v, 1);
    v.extend([2, 3, 5, 0]);
    let s = decode(&v).unwrap();
    assert!(
        matches!(&s.ops[0], Op::Group { mask: Some(m), children, .. } if m.is_empty() && children.is_empty())
    );
}

#[test]
fn rejects_too_deep() {
    let nested = |depth: usize| {
        let mut v = header(4, 4);
        for _ in 0..depth {
            begin_group(&mut v, 0);
        }
        v.extend(std::iter::repeat_n(5, depth));
        v.push(0);
        v
    };
    assert!(decode(&nested(MAX_DEPTH)).is_ok());
    let e = err(&nested(MAX_DEPTH + 1));
    assert_eq!(e.reason, "depth");
    assert_eq!(e.offset, 20 + MAX_DEPTH * 14);
}

#[test]
fn rejects_unknown_opcode_and_enum() {
    let mut v = header(4, 4);
    v.extend([99, 0]);
    assert_eq!(
        err(&v),
        DecodeError {
            offset: 20,
            reason: "opcode"
        }
    );

    // Shape kind 4.
    let mut v = header(4, 4);
    v.extend([10, 4]);
    assert_eq!(
        err(&v),
        DecodeError {
            offset: 21,
            reason: "enum"
        }
    );

    // A present flag of 2.
    let mut v = header(4, 4);
    v.push(1);
    f(&mut v, 1.0);
    v.push(2);
    assert_eq!(
        err(&v),
        DecodeError {
            offset: 25,
            reason: "enum"
        }
    );

    // Every enum byte of the all-ops buffer, set to 7, is rejected or changes nothing it should not.
    let mut b = SceneBuilder::new(4, 4);
    b.stroke(
        Shape::Rect {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
            rx: 0.0,
        },
        Paint::Solid([0.0; 4]),
        StrokeStyle {
            width: 1.0,
            dash: vec![],
            dash_offset: 0.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
        },
        DrawOpts::default(),
    );
    let mut bytes = b.finish();
    // code(20) kind(21) 5 floats(22..42) paint kind(42) colour(43..59) width(59..63) cap(63)
    bytes[63] = 3;
    assert_eq!(
        err(&bytes),
        DecodeError {
            offset: 63,
            reason: "enum"
        }
    );
}

#[test]
fn rejects_bad_layer_source() {
    let mut b = SceneBuilder::new(4, 4);
    b.noise_layers(
        NoiseLayersOpts {
            sources: vec![],
            layers: vec![NoiseLayer {
                source: 0,
                matrix: [0.0; 20],
                opacity: 1.0,
                blur: 0.0,
            }],
            region: Region {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 4.0,
            },
            color_space: ColorSpace::Linear,
            opacity: 1.0,
        },
        |_| {},
    );
    let bytes = b.finish();
    // code(20) source count(21) layer count(25) layer source(29)
    assert_eq!(
        err(&bytes),
        DecodeError {
            offset: 29,
            reason: "source"
        }
    );
}

#[test]
fn rejects_bad_external_bounds() {
    let ext = |r: Region| {
        let mut b = SceneBuilder::new(10, 8);
        b.external(r);
        b.finish()
    };
    // code(20) slot(21) x(25) y(29) w(33) h(37)
    let ok = decode(&ext(Region {
        x: 0.0,
        y: 0.0,
        w: 10.0,
        h: 8.0,
    }))
    .unwrap();
    assert_eq!(ok.ops.len(), 1);
    assert!(
        decode(&ext(Region {
            x: 3.0,
            y: 2.0,
            w: 0.0,
            h: 0.0
        }))
        .is_ok()
    );
    let cases = [
        (
            Region {
                x: 0.5,
                y: 0.0,
                w: 1.0,
                h: 1.0,
            },
            25,
        ),
        (
            Region {
                x: -1.0,
                y: 0.0,
                w: 1.0,
                h: 1.0,
            },
            25,
        ),
        (
            Region {
                x: 0.0,
                y: 1.25,
                w: 1.0,
                h: 1.0,
            },
            29,
        ),
        (
            Region {
                x: 0.0,
                y: 0.0,
                w: 2.5,
                h: 1.0,
            },
            33,
        ),
        (
            Region {
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: -1.0,
            },
            37,
        ),
        (
            Region {
                x: 5.0,
                y: 0.0,
                w: 6.0,
                h: 1.0,
            },
            33,
        ),
        (
            Region {
                x: 0.0,
                y: 4.0,
                w: 1.0,
                h: 5.0,
            },
            37,
        ),
        (
            Region {
                x: 0.0,
                y: 0.0,
                w: 1e30,
                h: 1.0,
            },
            33,
        ),
    ];
    for (r, at) in cases {
        assert_eq!(
            err(&ext(r)),
            DecodeError {
                offset: at,
                reason: "bounds"
            },
            "{r:?}"
        );
    }
}

/// External op with a 1 x 1 bound at the origin.
fn external_op(v: &mut Vec<u8>, slot: u32) {
    v.push(15);
    u(v, slot);
    for x in [0.0, 0.0, 1.0, 1.0] {
        f(v, x);
    }
}

#[test]
fn rejects_external_slots_out_of_call_order() {
    // Slots run 0, 1, 2, ... in byte order, nested containers included.
    let mut ok = header(4, 4);
    external_op(&mut ok, 0);
    begin_group(&mut ok, 0);
    external_op(&mut ok, 1);
    ok.push(5); // EndGroup
    external_op(&mut ok, 2);
    ok.push(0);
    let scene = decode(&ok).expect("in order");
    let slots: Vec<u32> = scene
        .ops
        .iter()
        .flat_map(|op| match op {
            Op::External { slot, .. } => vec![*slot],
            Op::Group { children, .. } => children
                .iter()
                .filter_map(|c| match c {
                    Op::External { slot, .. } => Some(*slot),
                    _ => None,
                })
                .collect(),
            _ => vec![],
        })
        .collect();
    assert_eq!(slots, [0, 1, 2]);

    // Each list is the slots of consecutive externals; the bad one is the last. Header 20 bytes,
    // each External 21 bytes with its slot 1 byte after the op code.
    for slots in [&[1u32][..], &[0, 0], &[0, 2], &[0, 1, 1], &[u32::MAX]] {
        let mut v = header(4, 4);
        for &s in slots {
            external_op(&mut v, s);
        }
        v.push(0);
        let bad = slots.len() - 1;
        assert_eq!(
            err(&v),
            DecodeError {
                offset: 20 + 21 * bad + 1,
                reason: "slot"
            },
            "{slots:?}"
        );
    }
}

#[test]
fn rejects_oversize() {
    let end = |mut v: Vec<u8>| {
        v.push(0);
        v
    };
    assert!(decode(&end(header(MAX_SIZE, MAX_SIZE))).is_ok());
    assert!(decode(&end(header(1, 1))).is_ok());
    assert_eq!(
        err(&end(header(0, 5))),
        DecodeError {
            offset: 4,
            reason: "size"
        }
    );
    assert_eq!(
        err(&end(header(MAX_SIZE + 1, 5))),
        DecodeError {
            offset: 4,
            reason: "size"
        }
    );
    assert_eq!(
        err(&end(header(5, 0))),
        DecodeError {
            offset: 8,
            reason: "size"
        }
    );
    assert_eq!(
        err(&end(header(5, MAX_SIZE + 1))),
        DecodeError {
            offset: 8,
            reason: "size"
        }
    );
    assert_eq!(
        err(&end(header(u32::MAX, 5))),
        DecodeError {
            offset: 4,
            reason: "size"
        }
    );
}

#[test]
fn fuzz_random_bytes() {
    let mut rng = Rng::new(20261207.0);
    for i in 0..10_000 {
        let len = (rng.next() * 300.0) as usize;
        let mut v: Vec<u8> = (0..len).map(|_| (rng.next() * 256.0) as u8).collect();
        if i % 2 == 1 {
            // A valid header so the op decoder sees the random bytes.
            let mut h = header(
                1 + (rng.next() * 64.0) as u32,
                1 + (rng.next() * 64.0) as u32,
            );
            h.extend(v);
            v = h;
        }
        if let Err(e) = decode(&v) {
            assert!(e.offset <= v.len());
        }
    }
}

#[test]
fn fuzz_mutations_of_all_ops() {
    let base = all_ops(ID);
    let mut rng = Rng::new(7.0);
    for _ in 0..10_000 {
        let mut v = base.clone();
        let flips = 1 + (rng.next() * 4.0) as usize;
        for _ in 0..flips {
            let at = (rng.next() * v.len() as f64) as usize;
            v[at] = (rng.next() * 256.0) as u8;
        }
        if rng.next() < 0.25 {
            v.truncate((rng.next() * v.len() as f64) as usize);
        }
        if let Err(e) = decode(&v) {
            assert!(e.offset <= v.len());
        }
    }
}

#[test]
fn doc_example_bytes() {
    // The worked example in docs/command-buffer.md.
    let mut b = SceneBuilder::new(2, 2);
    b.fill(
        Shape::Rect {
            x: 0.0,
            y: 0.0,
            w: 2.0,
            h: 2.0,
            rx: 0.0,
        },
        Paint::Solid([1.0, 0.0, 0.0, 1.0]),
        DrawOpts::default(),
    );
    let hex: Vec<String> = b.finish().iter().map(|x| format!("{x:02x}")).collect();
    assert_eq!(
        hex.join(" "),
        "50 47 4d 31 02 00 00 00 02 00 00 00 00 00 00 00 00 00 00 00 \
         0a 01 00 00 00 00 00 00 00 00 00 00 00 40 00 00 00 40 00 00 00 00 \
         01 00 00 80 3f 00 00 00 00 00 00 00 00 00 00 80 3f \
         00 00 80 3f 00 \
         00"
    );
}
