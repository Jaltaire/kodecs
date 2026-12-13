//! Linux ALSA PCM streams and device enumeration.
//!
//! libasound is loaded at runtime: call [`load`] to probe for it, or the unsafe [`load_from`]
//! to pick a path first. Open a stream with [`PCM::open`], negotiate it with
//! [`pcm::HwParams`] and [`pcm::SwParams`], then transfer samples through [`PCM::io_checked`].
//! Enumerate devices with [`card::Iter`], [`ctl::DeviceIter`] and [`device_name::HintIter`].
//!
//! Play silence, recovering from underruns:
//!
//! ```no_run
//! use kodecs_alsa::pcm::{Access, Format, HwParams};
//! use kodecs_alsa::{Direction, PCM, ValueOr};
//!
//! # fn main() -> kodecs_alsa::Result<()> {
//! kodecs_alsa::load()?;
//! let mut pcm = PCM::open(c"default", Direction::Playback, false)?;
//! let hw = HwParams::any(&pcm)?;
//! hw.set_access(Access::RWInterleaved)?;
//! hw.set_format(Format::s16())?;
//! hw.set_channels(2)?;
//! let rate = hw.set_rate_near(48_000, ValueOr::Nearest)?;
//! pcm.hw_params(&hw)?;
//! drop(hw);
//!
//! // Ten milliseconds of stereo frames at a time, for one second.
//! let silence = vec![0_i16; 2 * (rate as usize / 100)];
//! for _ in 0..100 {
//!     let mut pending = &silence[..];
//!     while !pending.is_empty() {
//!         let io = pcm.io_checked::<i16>()?;
//!         match io.writei(pending) {
//!             // A signal or underrun can cut a write short; retry the rest.
//!             Ok(frames) => pending = &pending[2 * frames..],
//!             Err(err) => {
//!                 // `io` borrows the stream mutably, so release it before recovering.
//!                 drop(io);
//!                 pcm.try_recover(err, false)?;
//!             }
//!         }
//!     }
//! }
//! pcm.drain()?;
//! # Ok(())
//! # }
//! ```
#![cfg(target_os = "linux")]
#![warn(missing_docs)]

#[expect(clippy::allow_attributes, reason = "bindgen output")]
#[allow(
	non_camel_case_types,
	non_snake_case,
	non_upper_case_globals,
	dead_code,
	unused_imports,
	clippy::all,
	reason = "bindgen output follows the C headers"
)]
mod alsa;
mod loader;
use loader::loaded;
pub use loader::{LoadError, load, load_from};

#[macro_use]
mod error;
pub use error::{Error, Result};

macro_rules! alsa_enum {
 ($(#[$attr:meta])+ $name:ident, $static_name:ident [$count:expr], $( $(#[$vattr:meta])* $a:ident = $b:ident),* ,) =>
{
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
$(#[$attr])*
pub enum $name {
$(
    $(#[$vattr])*
    $a = alsa::$b as isize,
)*
}

static $static_name: [$name; $count] =
  [ $( $name::$a, )* ];

impl $name {
    /// Every variant, in declaration order.
    pub fn all() -> &'static [$name] { &$static_name[..] }

    #[expect(clippy::allow_attributes, reason = "some enum expansions use this conversion")]
    #[allow(dead_code, reason = "only enums read back from ALSA need conversion")]
    fn from_c_int(c: ::libc::c_int, s: &'static str) -> Result<$name> {
        Self::all().iter().copied().find(|&x| c == x as ::libc::c_int)
            .ok_or_else(|| Error::unsupported(s))
    }


}

}
}

/// The direction a PCM stream moves samples, replacing ALSA's `PLAYBACK`/`CAPTURE` and
/// `OUTPUT`/`INPUT` constants.
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Direction {
	/// The application writes samples that the device plays.
	Playback,
	/// The device records samples that the application reads.
	Capture,
}

/// ALSA's sub-unit direction for a hardware parameter value: the target lies just below, at, or
/// just above the submitted value.
///
/// The `*_near` setters in [`pcm::HwParams`] use it to choose among supported values around the
/// target; the exact setters restrict the space to it. Pass [`ValueOr::Nearest`] for the value
/// itself.
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum ValueOr {
	/// Just below the submitted value.
	Less = -1,
	/// The submitted value itself.
	Nearest = 0,
	/// Just above the submitted value.
	Greater = 1,
}

pub mod card;
pub use card::Card;
pub mod ctl;
pub use ctl::Ctl;
pub mod device_name;
pub mod pcm;
pub use pcm::PCM;
pub mod poll;
