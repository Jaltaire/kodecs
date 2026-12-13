use crate::sys::*;
use std::fmt;

#[derive(Debug, Default, Clone, Copy)]
/// A fraction such as a frame interval in seconds, where `1/30` is 30 frames per second.
pub struct Fraction {
	/// The number above the line
	pub numerator: u32,
	/// The number below the line
	pub denominator: u32,
}

impl Fraction {
	/// The fraction `num / denom`.
	pub fn new(num: u32, denom: u32) -> Self {
		Fraction {
			numerator: num,
			denominator: denom,
		}
	}
}

impl fmt::Display for Fraction {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}/{}", self.numerator, self.denominator)
	}
}

impl From<v4l2_fract> for Fraction {
	fn from(frac: v4l2_fract) -> Self {
		Self {
			numerator: frac.numerator,
			denominator: frac.denominator,
		}
	}
}

impl From<Fraction> for v4l2_fract {
	fn from(fraction: Fraction) -> Self {
		Self {
			numerator: fraction.numerator,
			denominator: fraction.denominator,
		}
	}
}
