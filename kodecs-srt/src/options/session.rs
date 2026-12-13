use std::time::Duration;

use super::*;

/// Transport limits and reporting interval shared by both media directions.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Session {
	/// Maximum peer silence, a positive duration defaulting to five seconds. On expiry
	/// the connection stops network I/O and drains media for up to twice the receive latency.
	pub peer_idle_timeout: Duration,

	/// Maximum IP packet size in bytes including headers, from 76 to 1,500.
	/// The handshake selects the smaller of the two endpoints' limits.
	pub max_segment_size: PacketSize,

	/// Time between connection statistics reports, at least 200 milliseconds.
	pub statistics_interval: Duration,
}

impl Default for Session {
	fn default() -> Self {
		Self {
			peer_idle_timeout: Duration::from_secs(5),
			max_segment_size: PacketSize(1500),
			statistics_interval: Duration::from_secs(1),
		}
	}
}

impl Validation for Session {
	type Error = OptionsError;

	fn is_valid(&self) -> Result<(), Self::Error> {
		use OptionsError::*;
		if !(76..=1500).contains(&self.max_segment_size.0) {
			Err(MaxSegmentSizeOutOfRange(self.max_segment_size))
		} else if self.statistics_interval < Duration::from_millis(200) {
			Err(StatisticsIntervalOutOfRange(self.statistics_interval))
		} else if self.peer_idle_timeout.is_zero() {
			Err(PeerIdleTimeoutZero)
		} else {
			Ok(())
		}
	}
}
