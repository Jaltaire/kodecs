//! Linux ALSA PCM streams and device enumeration.
#![cfg(target_os = "linux")]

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
 ($(#[$attr:meta])+ $name:ident, $static_name:ident [$count:expr], $( $a:ident = $b:ident),* ,) =>
{
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
$(#[$attr])*
pub enum $name {
$(
    $a = alsa::$b as isize,
)*
}

static $static_name: [$name; $count] =
  [ $( $name::$a, )* ];

impl $name {
    /// Returns a slice of all possible values; useful for iteration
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

/// Replaces constants ending with PLAYBACK/CAPTURE as well as
/// INPUT/OUTPUT
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Direction {
	Playback,
	Capture,
}

/// Used to restrict hw parameters. In case the submitted
/// value is unavailable, in which direction should one search
/// for available values?
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum ValueOr {
	/// The value set is the submitted value, or less
	Less = -1,
	/// The value set is the submitted value, or the nearest
	Nearest = 0,
	/// The value set is the submitted value, or greater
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
