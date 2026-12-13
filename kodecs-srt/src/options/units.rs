use std::{
	ops::{Div, Mul},
	time::Duration,
};

use derive_more::{Add, Deref, Display, Into, Mul, Sub};

/// Amount of data in bytes.
#[derive(Debug, Deref, Display, Into, Mul, Copy, Clone, Eq, PartialEq, Ord, PartialOrd)]
#[display("{_0} bytes")]
pub struct ByteCount(pub u64);

impl From<ByteCount> for usize {
	fn from(value: ByteCount) -> Self {
		value.0 as usize
	}
}

impl Div<PacketSize> for ByteCount {
	type Output = PacketCount;

	/// The whole packets of `rhs` that fit, none if it is empty.
	fn div(self, rhs: PacketSize) -> Self::Output {
		PacketCount(self.0.checked_div(rhs.0).unwrap_or(0))
	}
}

/// Size of one packet in bytes.
#[derive(Debug, Deref, Display, Into, Add, Sub, Copy, Clone, Eq, PartialEq, Ord, PartialOrd)]
#[display("{_0} bytes")]
pub struct PacketSize(pub u64);

impl From<PacketSize> for usize {
	fn from(value: PacketSize) -> Self {
		value.0 as usize
	}
}

/// Number of packets.
#[derive(Debug, Deref, Display, Into, Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash)]
#[display("{_0} packets")]
pub struct PacketCount(pub u64);

impl From<PacketCount> for usize {
	fn from(value: PacketCount) -> Self {
		value.0 as usize
	}
}

impl Mul<PacketCount> for PacketSize {
	type Output = ByteCount;

	fn mul(self, rhs: PacketCount) -> Self::Output {
		ByteCount(self.0 * rhs.0)
	}
}

impl Mul<PacketSize> for PacketCount {
	type Output = ByteCount;

	fn mul(self, rhs: PacketSize) -> Self::Output {
		rhs * self
	}
}

impl PacketCount {
	/// The packets sent every `packet_spacing` in `window`, saturating, and none at a spacing
	/// below a microsecond.
	pub fn for_time_window(window: Duration, packet_spacing: Duration) -> PacketCount {
		let count = window.as_micros().checked_div(packet_spacing.as_micros()).unwrap_or(0);
		PacketCount(u64::try_from(count).unwrap_or(u64::MAX))
	}
}

/// Throughput in bytes per second.
#[derive(Debug, Deref, Display, Into, Copy, Clone, Eq, PartialEq, Ord, PartialOrd)]
#[display("{_0} bytes/s")]
pub struct DataRate(pub u64);

impl Mul<Duration> for DataRate {
	type Output = ByteCount;

	#[expect(
		clippy::suspicious_arithmetic_impl,
		reason = "a rate per second scales microseconds down"
	)]
	fn mul(self, rhs: Duration) -> Self::Output {
		let bytes_nearest_second = self.0.saturating_mul(rhs.as_secs());
		let bytes_scaled_for_micros = self.0.saturating_mul(u64::from(rhs.subsec_micros()));
		let bytes_remaining_micros = bytes_scaled_for_micros / 1_000_000;
		ByteCount(bytes_nearest_second.saturating_add(bytes_remaining_micros))
	}
}

impl Mul<DataRate> for Duration {
	type Output = ByteCount;

	fn mul(self, rhs: DataRate) -> Self::Output {
		rhs * self
	}
}

impl DataRate {
	/// Return decimal megabytes per second (one million bytes per unit).
	pub fn as_mbps_f64(&self) -> f64 {
		self.0 as f64 / 1_000_000.
	}
}

/// Throughput in packets per second.
#[derive(Debug, Deref, Display, Into, Copy, Clone, Eq, PartialEq, Ord, PartialOrd)]
#[display("{_0} packets/s")]
pub struct PacketRate(pub u64);

impl Mul<Duration> for PacketRate {
	type Output = PacketCount;

	#[expect(
		clippy::suspicious_arithmetic_impl,
		reason = "a rate per second scales microseconds down"
	)]
	fn mul(self, rhs: Duration) -> Self::Output {
		let packets_nearest_second = self.0.saturating_mul(rhs.as_secs());
		let packets_scaled_for_micros = self.0.saturating_mul(u64::from(rhs.subsec_micros()));
		let packets_remaining_micros = packets_scaled_for_micros / 1_000_000;
		PacketCount(packets_nearest_second.saturating_add(packets_remaining_micros))
	}
}

impl Mul<PacketRate> for Duration {
	type Output = PacketCount;

	fn mul(self, rhs: PacketRate) -> Self::Output {
		rhs * self
	}
}

impl Div<PacketRate> for DataRate {
	type Output = PacketSize;

	/// The mean packet size, zero at no packet rate.
	fn div(self, rhs: PacketRate) -> Self::Output {
		PacketSize(self.0.checked_div(rhs.0).unwrap_or(0))
	}
}

/// Time between successive packets.
#[derive(Debug, Deref, Display, Into, Copy, Clone, Eq, PartialEq, Ord, PartialOrd)]
#[display("{} s/p", "_0.as_secs_f64()")]
pub struct PacketPeriod(pub Duration);

impl Mul<PacketCount> for PacketPeriod {
	type Output = Duration;

	fn mul(self, rhs: PacketCount) -> Self::Output {
		self.0.saturating_mul(u32::try_from(rhs.0).unwrap_or(u32::MAX))
	}
}

impl Mul<PacketPeriod> for PacketCount {
	type Output = Duration;

	fn mul(self, rhs: PacketPeriod) -> Self::Output {
		rhs * self
	}
}

impl PacketPeriod {
	/// Compute the interval in whole microseconds, or `None` for zero throughput or an interval below one microsecond.
	pub fn try_from(data_rate: DataRate, packet_size: PacketSize) -> Option<Duration> {
		// multiply size to adjust data rate to microseconds (i.e. x 1,000,000)
		let period = packet_size.0.saturating_mul(1_000_000).checked_div(data_rate.0)?;
		(period > 0).then(|| Duration::from_micros(period))
	}
}

/// Whole percentage points, with 100 representing the full amount.
#[derive(Debug, Deref, Display, Into, Add, Copy, Clone, Eq, PartialEq, Ord, PartialOrd)]
#[display("{_0}%")]
pub struct Percent(pub u64);

impl Mul<DataRate> for Percent {
	type Output = DataRate;

	#[expect(clippy::suspicious_arithmetic_impl, reason = "a percentage scales by hundredths")]
	fn mul(self, rhs: DataRate) -> Self::Output {
		DataRate(self.0.saturating_mul(rhs.0) / 100)
	}
}

impl Mul<Percent> for DataRate {
	type Output = DataRate;

	fn mul(self, rhs: Percent) -> Self::Output {
		rhs * self
	}
}

#[cfg(test)]
mod test;

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn data_rate_and_duration_multiplication() {
		let data_rate = DataRate(1_000_000);
		let period = Duration::from_millis(1);

		let bytes = data_rate * period;

		assert_eq!(bytes, ByteCount(1_000))
	}

	#[test]
	fn packet_rate_and_duration_multiplication() {
		let packet_rate = PacketRate(1_000_000);
		let period = Duration::from_millis(1);

		let packets = packet_rate * period;

		assert_eq!(packets, PacketCount(1_000))
	}

	#[test]
	fn packet_period_from_data_rate_and_packet_size() {
		let data_rate = DataRate(20_000);
		let packet_size = PacketSize(500);

		let period = PacketPeriod::try_from(data_rate, packet_size);

		assert_eq!(period, Some(Duration::from_millis(25)))
	}
}
