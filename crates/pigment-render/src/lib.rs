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
// Test and bench scenes only; never reachable from the WASM exports. Kept out of wasm32 builds:
// their constant trig (`sin`, `cos` on fixed angles) makes LLVM's InstCombine crash at random
// there (`ConstantFoldCall` through `foldOpIntoPhi`), and the module adds nothing to them.
#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
pub mod scenes;
#[allow(unsafe_code)]
mod simd;
pub mod turb;

pub use render::{Error, External, Image, Quality, render, render_png};
