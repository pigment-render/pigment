//! pigment-render: the core of Pigment's drawing engine.
//!
//! `unsafe` is denied everywhere except `simd`, which wraps platform intrinsics.

#![deny(unsafe_code)]

mod arc;
pub mod blur;
pub mod builder;
mod clip;
pub mod cmd;
#[doc(hidden)]
pub mod coarse;
pub mod cost;
mod dash;
mod deflate;
mod draw;
mod effects;
pub mod encode;
mod fast;
mod geom;
mod gradient;
mod hairline;
mod layer;
// Seedwall's nebula generator: builds its command buffer in Rust (track X1, round 23). Only in
// the nebula build (feature `nebula`).
#[cfg(feature = "nebula")]
pub mod nebula;
pub mod profile;
mod raster;
mod render;
pub mod rng;
mod stroke;
// Test and bench scenes only; never reachable from the WASM exports, so LTO drops them there.
#[doc(hidden)]
pub mod scenes;
#[allow(unsafe_code)]
mod simd;
pub mod turb;
mod turbo_raster;

pub use render::{
    Error, External, Image, Quality, render, render_png, render_png_strip, render_rows,
};
