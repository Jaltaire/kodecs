//! Scalar, non-ML Opus core, ported from libopus 1.6.1.
#![forbid(unsafe_code)]

mod celt;
mod config;
mod decoder;
mod encoder;
mod error;
pub(crate) mod math;
mod multistream;
pub mod packet;
pub(crate) mod range;
mod silk;
mod soft_clip;

pub use encoder::{Application, Encoder, Signal};
pub use error::Error;
pub use multistream::{Decoder, Mapping};
#[cfg(feature = "internals")]
pub(crate) use silk::encoder::internals as silk_internals;
#[cfg(feature = "internals")]
pub(crate) use {celt::internals as celt_internals, encoder::internals as encoder_internals};
