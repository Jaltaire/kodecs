use std::fmt;

use libc::time_t;

#[derive(Debug, Default, Clone, Copy)]
/// A `timeval`-style timestamp; [`buffer::Flags`](crate::buffer::Flags) names its clock.
pub struct Timestamp {
	/// Whole seconds
	pub sec: time_t,
	/// Microseconds past `sec`, below one million
	pub usec: time_t,
}

impl fmt::Display for Timestamp {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let floating: f64 = self.sec as f64 + self.usec as f64 / 1_000_000.0;
		write!(f, "{} [s]", floating)
	}
}
