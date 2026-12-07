//! Platform SIMD wrappers. The only module where `unsafe` is allowed.

mod f4;

pub(crate) use f4::F4;
