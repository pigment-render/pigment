//! pigment-render: the core of Pigment's drawing engine.
//!
//! `unsafe` is denied everywhere except `simd`, which wraps platform intrinsics.

#![deny(unsafe_code)]

pub mod blur;
pub mod builder;
pub mod cmd;
mod draw;
pub mod encode;
mod layer;
mod render;
pub mod rng;
#[allow(unsafe_code)]
mod simd;
pub mod turb;

pub use render::{Error, External, Image, Quality, render};
