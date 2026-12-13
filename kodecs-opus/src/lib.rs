//! Opus in safe Rust, ported from scalar libopus 1.6.1.
//!
//! [`Decoder`] supports mono, stereo, and multistream [`Mapping`]s, and [`Encoder`] mono and
//! stereo. The [`packet`] module reads packet framing.
//!
//! Every codec module forbids `unsafe` code. The one exception runs some of that safe code
//! compiled for the CPU's SIMD, such as AVX2, where the target's baseline lacks it.
#![deny(unsafe_code)]

#[cfg(feature = "internals")]
pub mod internals;
mod kernels;
mod safe;

pub use kernels::scalar;
pub use safe::{Application, Decoder, Encoder, Error, Mapping, Signal, packet};
