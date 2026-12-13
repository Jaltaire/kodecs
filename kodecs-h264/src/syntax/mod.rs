//! H.264 syntax: NAL units, parameter sets, and slice headers.

#[cfg(not(verus_keep_ghost))]
macro_rules! proof {
	($($proof:tt)*) => {};
}

mod bits;
mod nal;
mod parser;
mod pps;
mod scaling;
mod slice;
mod sps;
// The writer is checked by reading back what it writes, not proven.
#[cfg(not(verus_keep_ghost))]
pub(crate) mod write;

pub use bits::{BitReader, Error, escape, unescape, unescape_prefix};
pub use nal::{Nalu, NaluHeader, NaluType, split_annex_b};
pub use parser::{Parser, Unit};
pub use pps::Pps;
pub use scaling::Matrix;
pub use slice::{Marking, Mmco, Modification, SliceHeader, SliceType, Weight, WeightTable};
#[cfg(feature = "decode")]
pub(crate) use sps::MAX_FS;
pub use sps::{
	AspectRatio, Colour, Cpb, Crop, Hrd, Level, Limits, PicOrderCnt, Profile, Restriction, Sps, SpsMetadata, Timing,
	VideoSignal, Vui,
};
#[cfg(not(verus_keep_ghost))]
pub use write::{PpsBuilder, SliceHeaderBuilder, SpsBuilder};
