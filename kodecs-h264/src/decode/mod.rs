//! The decoder for progressive 8-bit 4:2:0 streams up to High profile.
//!
//! Verus proves the modules outside `verus_keep_ghost`'s gate: the residual and macroblock
//! parsers, reference picture management, picture sizing, and motion compensation's kernel
//! calls. The rest is safe Rust, its panic-freedom on hostile input tested by fuzzing.

#[cfg(not(verus_keep_ghost))]
macro_rules! proof {
	($($proof:tt)*) => {};
}

pub(crate) mod cavlc;
pub(crate) mod macroblock;
pub(crate) mod mc;
pub(crate) mod picture;
mod refs;
pub(crate) mod tables;

#[cfg(not(verus_keep_ghost))]
pub(crate) mod cabac;
#[cfg(not(verus_keep_ghost))]
pub(crate) mod deblock;
#[cfg(not(verus_keep_ghost))]
mod decoder;
#[cfg(not(verus_keep_ghost))]
pub(crate) mod intra;
#[cfg(not(verus_keep_ghost))]
pub(crate) mod slice;
#[cfg(not(verus_keep_ghost))]
pub(crate) mod state;
#[cfg(not(verus_keep_ghost))]
pub(crate) mod transform;
#[cfg(not(verus_keep_ghost))]
mod unescape;

#[cfg(not(verus_keep_ghost))]
pub use decoder::{Decoder, Decoding};
#[cfg(all(any(test, fuzzing), not(verus_keep_ghost)))]
pub use mc::fuzz::{Memory, kernels};
pub use picture::{Picture, PlaneRef};
