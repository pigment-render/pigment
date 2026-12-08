//! Platform SIMD wrappers. The only module where `unsafe` is allowed.

pub(crate) mod checksum;
mod f4;
pub(crate) mod fixed;
pub(crate) mod lanes;
pub(crate) mod pack;

pub(crate) use f4::F4;
