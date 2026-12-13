#![warn(missing_docs)]

//! H.265 bitstream syntax: NAL units, video, sequence, and picture parameter sets with their
//! VUI and HRD, and slice segment headers, read.
//!
//! Section numbers refer to ITU-T H.265 (V10, 07/2024). The parsing started as
//! [discord/cros-codecs](https://github.com/discord/cros-codecs) (BSD-3-Clause), a fork of
//! ChromiumOS's cros-codecs, and was made to refuse malformed input with an [`Error`] instead
//! of panicking, since a bitstream is untrusted. Bits are read with kodecs-h264's reader, whose
//! exp-Golomb and emulation prevention syntax H.265 shares; it stays out of this crate's API.
//!
//! ```
//! // libx265's Main SPS for 64x64 pictures at 30 fps.
//! let sps = kodecs_h265::Sps::parse(&[
//!     0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00,
//!     0x1e, 0xa0, 0x20, 0x81, 0x05, 0x96, 0x56, 0x59, 0x24, 0xca, 0xf0, 0x16, 0x80, 0x80, 0x00, 0x00, 0x03,
//!     0x00, 0x80, 0x00, 0x00, 0x0f, 0x04,
//! ], 1 << 20)?;
//! assert_eq!((sps.width(), sps.height()), (64, 64));
//! assert_eq!(sps.profile_tier_level.general.profile_idc, 1);
//! assert_eq!((sps.vui_parameters.num_units_in_tick, sps.vui_parameters.time_scale), (1, 30));
//! # Ok::<(), kodecs_h265::Error>(())
//! ```

mod bits;
mod error;
#[cfg(any(test, fuzzing))]
#[doc(hidden)]
pub mod fuzz;
mod hrd;
mod nal;
mod parser;
mod pps;
mod ptl;
mod rps;
mod scaling;
mod slice;
mod sps;
mod vps;

pub use error::{Error, Result};
pub use hrd::{CpbSpec, Hrd, SubLayerHrd};
pub use nal::{Nalu, NaluHeader, NaluType};
pub use parser::Parser;
pub use pps::{Pps, PpsRangeExtension, PpsSccExtension};
pub use ptl::{Level, Profile, ProfileInfo, ProfileTierLevel};
pub use rps::ShortTermRefPicSet;
pub use scaling::ScalingLists;
pub use slice::{PredWeightTable, RefPicListModification, Slice, SliceHeader, SliceType};
pub use sps::{Point, Rect, Sps, SpsRangeExtension, SpsSccExtension, Vui};
pub use vps::Vps;

#[cfg(test)]
mod tests;
