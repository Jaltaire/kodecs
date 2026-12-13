use std::{
	cmp::Ordering,
	fmt,
	num::Wrapping,
	ops::{Add, Div, Mul, Neg, Sub},
	time::Duration,
};

use crate::Instant;

/// Timestamp in us after creation
/// These wrap every 2^32 microseconds
#[derive(Copy, Clone, PartialEq, Eq, Hash)]
pub(crate) struct TimeStamp(Wrapping<u32>);

/// Signed duration in us, e.g. RTT
#[derive(Copy, Clone, PartialEq, Eq, Ord, PartialOrd, Hash)]
pub(crate) struct TimeSpan(i32);

impl TimeSpan {
	#[cfg(test)]
	pub(crate) const MAX: TimeSpan = TimeSpan::from_micros(i32::MAX);
	#[cfg(test)]
	pub(crate) const MIN: TimeSpan = TimeSpan::from_micros(i32::MIN);
	pub(crate) const ZERO: TimeSpan = TimeSpan::from_micros(0);

	/// The signed time from `begin` to `end`, saturating at a span's range.
	pub(crate) fn from_interval(begin: Instant, end: Instant) -> Self {
		if begin <= end {
			Self::saturating_from(end - begin)
		} else {
			-Self::saturating_from(begin - end)
		}
	}

	/// A duration as a span, saturating at the longest one.
	pub(crate) fn saturating_from(duration: Duration) -> Self {
		Self(i32::try_from(duration.as_micros()).unwrap_or(i32::MAX))
	}

	pub(crate) const fn from_micros(us: i32) -> Self {
		Self(us)
	}

	pub(crate) const fn from_millis(ms: i32) -> Self {
		Self(ms.saturating_mul(1_000))
	}

	/// The span as a duration, or zero if it is negative.
	pub(crate) fn as_duration(self) -> Duration {
		Duration::from_micros(u64::try_from(self.0).unwrap_or(0))
	}

	pub(crate) const fn as_micros(self) -> i32 {
		self.0
	}

	pub(crate) fn as_secs_f64(self) -> f64 {
		self.0 as f64 / 1e6
	}
}

impl TimeStamp {
	#[cfg(test)]
	pub(crate) const MAX: TimeStamp = TimeStamp::from_micros(u32::MAX);
	pub(crate) const MIN: TimeStamp = TimeStamp::from_micros(u32::MIN);

	pub(crate) const fn from_micros(us: u32) -> Self {
		Self(Wrapping(us))
	}

	pub(crate) const fn as_micros(self) -> u32 {
		(self.0).0
	}
}

impl fmt::Debug for TimeStamp {
	fn fmt(&self, f: &mut fmt::Formatter) -> Result<(), fmt::Error> {
		let time = (self.0).0;
		let mins = time / 1_000_000 / 60 % 60;
		let secs = time / 1_000_000 % 60;
		let micros = time % 1_000_000;
		write!(f, "{mins:02}:{secs:02}.{micros:06}")
	}
}

impl PartialOrd<TimeStamp> for TimeStamp {
	fn partial_cmp(&self, other: &TimeStamp) -> Option<Ordering> {
		Some(self.cmp(other))
	}
}

impl Ord for TimeStamp {
	fn cmp(&self, other: &Self) -> Ordering {
		// this is a "best effort" implementation, and goes for close
		// if timestamps are very far apart, this will not work (and cannot)
		(*self - *other).as_micros().cmp(&0)
	}
}

impl Add<TimeSpan> for TimeStamp {
	type Output = TimeStamp;

	fn add(self, rhs: TimeSpan) -> Self::Output {
		if rhs < TimeSpan::ZERO {
			TimeStamp(self.0 - Wrapping(rhs.0.unsigned_abs()))
		} else {
			TimeStamp(self.0 + Wrapping(rhs.0 as u32))
		}
	}
}

impl Sub<TimeSpan> for TimeStamp {
	type Output = TimeStamp;

	fn sub(self, rhs: TimeSpan) -> Self::Output {
		if rhs < TimeSpan::ZERO {
			TimeStamp(self.0 + Wrapping(rhs.0.unsigned_abs()))
		} else {
			TimeStamp(self.0 - Wrapping(rhs.0 as u32))
		}
	}
}

impl Add<Duration> for TimeStamp {
	type Output = TimeStamp;

	fn add(self, rhs: Duration) -> Self::Output {
		// The clock wraps every 2^32 microseconds, so only the low bits move it.
		Self(self.0 + Wrapping(rhs.as_micros() as u32))
	}
}

impl Sub<Duration> for TimeStamp {
	type Output = TimeStamp;

	fn sub(self, rhs: Duration) -> Self::Output {
		Self(self.0 - Wrapping(rhs.as_micros() as u32))
	}
}

impl Sub<TimeStamp> for TimeStamp {
	type Output = TimeSpan;

	fn sub(self, rhs: TimeStamp) -> TimeSpan {
		// This is also a "best effort" implementation, and cannot be precise
		TimeSpan((self.0 - rhs.0).0 as i32)
	}
}

impl fmt::Debug for TimeSpan {
	fn fmt(&self, f: &mut fmt::Formatter) -> Result<(), fmt::Error> {
		let sign = if self.0 < 0 { "-" } else { "" };
		let magnitude = self.0.unsigned_abs();
		let mins = magnitude / 1_000_000 / 60 % 60;
		let secs = magnitude / 1_000_000 % 60;
		let micros = magnitude % 1_000_000;
		write!(f, "{sign}{mins:02}:{secs:02}.{micros:06}")
	}
}

// Span arithmetic saturates: a peer's timestamps and RTTs reach every one of these.
impl Neg for TimeSpan {
	type Output = TimeSpan;

	fn neg(self) -> Self::Output {
		Self(self.0.saturating_neg())
	}
}

impl Mul<i32> for TimeSpan {
	type Output = TimeSpan;

	fn mul(self, rhs: i32) -> Self::Output {
		Self(self.0.saturating_mul(rhs))
	}
}

impl Mul<TimeSpan> for i32 {
	type Output = TimeSpan;

	fn mul(self, rhs: TimeSpan) -> Self::Output {
		rhs * self
	}
}

impl Div<i32> for TimeSpan {
	type Output = TimeSpan;

	/// Divides, saturating; dividing by zero panics as for an integer.
	fn div(self, rhs: i32) -> Self::Output {
		Self(self.0.saturating_div(rhs))
	}
}

impl Add<TimeSpan> for TimeSpan {
	type Output = TimeSpan;

	fn add(self, rhs: TimeSpan) -> Self::Output {
		Self(self.0.saturating_add(rhs.0))
	}
}

impl Sub<TimeSpan> for TimeSpan {
	type Output = TimeSpan;

	fn sub(self, rhs: TimeSpan) -> Self::Output {
		Self(self.0.saturating_sub(rhs.0))
	}
}

impl Add<Duration> for TimeSpan {
	type Output = TimeSpan;

	fn add(self, rhs: Duration) -> Self::Output {
		self + TimeSpan::saturating_from(rhs)
	}
}

impl Sub<Duration> for TimeSpan {
	type Output = TimeSpan;

	fn sub(self, rhs: Duration) -> Self::Output {
		self - TimeSpan::saturating_from(rhs)
	}
}

impl Add<TimeSpan> for Duration {
	type Output = Duration;

	fn add(self, rhs: TimeSpan) -> Self::Output {
		let magnitude = Duration::from_micros(u64::from(rhs.as_micros().unsigned_abs()));
		if rhs > TimeSpan::ZERO {
			self.saturating_add(magnitude)
		} else {
			self.saturating_sub(magnitude)
		}
	}
}

impl Sub<TimeSpan> for Duration {
	type Output = Duration;

	fn sub(self, rhs: TimeSpan) -> Self::Output {
		self.add(-rhs)
	}
}

/// Moves an instant by a signed span, saturating at the clock's range.
fn offset(instant: Instant, micros: i64) -> Instant {
	let magnitude = Duration::from_micros(micros.unsigned_abs());
	if micros >= 0 {
		instant.saturating_add(magnitude)
	} else {
		instant.saturating_sub(magnitude)
	}
}

impl Add<TimeSpan> for Instant {
	type Output = Instant;

	fn add(self, rhs: TimeSpan) -> Self::Output {
		offset(self, i64::from(rhs.as_micros()))
	}
}

#[cfg(test)]
mod test;
