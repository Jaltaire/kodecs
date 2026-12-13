use std::time::Duration;

use super::*;

/// Local playout delay, receive buffering and late packet policy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Receiver {
	/// Minimum playout delay, up to 65,535 milliseconds. The larger of this value and
	/// the sender's requested peer latency determines the negotiated delay.
	pub latency: Duration,

	/// Receive capacity in bytes, at least 46,592 and at most the flow window in packets
	/// times the maximum segment size in bytes. Converted to whole payloads at setup.
	pub buffer_size: ByteCount,

	/// Allow playout to skip missing packets that missed their delivery deadline.
	pub too_late_packet_drop: bool,
}

impl Default for Receiver {
	fn default() -> Self {
		Self {
			latency: Duration::from_millis(120),
			buffer_size: ByteCount(8192 * 1500),
			too_late_packet_drop: true,
		}
	}
}

impl Validation for Receiver {
	type Error = OptionsError;

	fn is_valid(&self) -> Result<(), Self::Error> {
		use OptionsError::*;
		if self.buffer_size < ByteCount(46592) {
			Err(ReceiveBufferMin(self.buffer_size))
		} else if self.latency > MAX_LATENCY {
			Err(LatencyOutOfRange(self.latency))
		} else {
			Ok(())
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	use OptionsError::*;

	#[test]
	fn validation() {
		let result = Receiver {
			buffer_size: ByteCount(46591),
			..Default::default()
		};

		assert_eq!(result.is_valid(), Err(ReceiveBufferMin(ByteCount(46591))));

		let latency = MAX_LATENCY + Duration::from_millis(1);
		let result = Receiver {
			latency,
			..Default::default()
		};
		assert_eq!(result.is_valid(), Err(LatencyOutOfRange(latency)));
		let result = Receiver {
			latency: MAX_LATENCY,
			..Default::default()
		};
		assert!(result.is_valid().is_ok());
	}
}
