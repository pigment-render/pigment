//! Keeps `fixtures/smoke.bin` (the scene `tests/smoke.mjs` renders) in step with the builder.
//! Run with `UPDATE_FIXTURES=1` to rewrite it.

use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{DrawOpts, Paint, Shape};
use pigment_render::{Quality, render};

fn scene() -> Vec<u8> {
    let mut b = SceneBuilder::new(64, 48);
    b.fill(
        Shape::Rect {
            x: 0.0,
            y: 0.0,
            w: 64.0,
            h: 48.0,
            rx: 0.0,
        },
        Paint::Solid([0.05, 0.05, 0.1, 1.0]),
        DrawOpts::default(),
    );
    b.fill(
        Shape::Ellipse {
            cx: 32.0,
            cy: 24.0,
            rx: 20.0,
            ry: 12.0,
        },
        Paint::Solid([0.9, 0.4, 0.2, 1.0]),
        DrawOpts::default(),
    );
    b.finish()
}

#[test]
fn smoke_fixture_is_current_and_renders() {
    let bytes = scene();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/smoke.bin");
    if std::env::var_os("UPDATE_FIXTURES").is_some() || !path.exists() {
        std::fs::write(&path, &bytes).unwrap();
    }
    assert_eq!(
        std::fs::read(&path).unwrap(),
        bytes,
        "fixtures/smoke.bin is stale"
    );
    let img = render(&bytes, Quality::Exact, &[]).unwrap();
    assert_eq!((img.width, img.height), (64, 48));
}
