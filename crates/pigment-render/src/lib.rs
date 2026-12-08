//! pigment-render: the core of Pigment's drawing engine.
//!
//! `unsafe` is denied everywhere except `simd`, which wraps platform intrinsics.

#![deny(unsafe_code)]

mod arc;
pub mod blur;
pub mod builder;
pub mod cmd;
#[doc(hidden)]
pub mod coarse;
mod draw;
mod effects;
pub mod encode;
mod fast;
mod layer;
pub mod profile;
mod raster;
mod render;
pub mod rng;
// Test and bench scenes only; never reachable from the WASM exports, so LTO drops them there.
// (Kept out of wasm32 for a while in round 11, wrongly blamed for rustc's crash: see
// docs/rustc-wasm-crash.md.)
#[doc(hidden)]
pub mod scenes;
#[allow(unsafe_code)]
mod simd;
pub mod turb;

pub use render::{Error, External, Image, Quality, render, render_png};
