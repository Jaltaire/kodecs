use bitflags::bitflags;
use std::{fmt, mem};

use crate::fraction::Fraction;
use crate::parameters::Capabilities;
use crate::sys::*;

bitflags! {
	/// Capture modes (`V4L2_MODE_*`); unknown bits from a newer kernel are kept.
	#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
	pub struct Modes: u32 {
		/// High-quality still imaging, which may lower the frame rate
		const HIGH_QUALITY      = 0x1000;
	}
}

impl From<u32> for Modes {
	fn from(caps: u32) -> Self {
		Self::from_bits_retain(caps)
	}
}

impl From<Modes> for u32 {
	fn from(modes: Modes) -> Self {
		modes.bits()
	}
}

impl fmt::Display for Modes {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Debug::fmt(self, f)
	}
}

#[derive(Debug, Copy, Clone)]
/// Capture streaming parameters, negotiated with
/// [`Capture::set_params`](crate::video::Capture::set_params).
pub struct Parameters {
	/// What the driver supports; ignored when setting
	pub capabilities: Capabilities,
	/// The capture mode
	pub modes: Modes,
	/// Seconds between frames, honored only with [`Capabilities::TIME_PER_FRAME`]
	pub interval: Fraction,
}

impl Parameters {
	/// A request for frames `frac` seconds apart, with no capture mode.
	pub fn new(frac: Fraction) -> Self {
		Parameters {
			capabilities: Capabilities::from(0),
			modes: Modes::from(0),
			interval: frac,
		}
	}
}

impl fmt::Display for Parameters {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		writeln!(f, "capabilities : {}", self.capabilities)?;
		writeln!(f, "modes        : {}", self.modes)?;
		writeln!(f, "interval     : {} [s]", self.interval)?;
		Ok(())
	}
}

impl From<v4l2_captureparm> for Parameters {
	fn from(params: v4l2_captureparm) -> Self {
		Self {
			capabilities: Capabilities::from(params.capability),
			modes: Modes::from(params.capturemode),
			interval: Fraction::from(params.timeperframe),
		}
	}
}

impl From<Parameters> for v4l2_captureparm {
	fn from(parameters: Parameters) -> Self {
		Self {
			capability: parameters.capabilities.into(),
			capturemode: parameters.modes.into(),
			timeperframe: parameters.interval.into(),
			// SAFETY: `v4l2_captureparm` is integers, valid as zeros.
			..unsafe { mem::zeroed() }
		}
	}
}
