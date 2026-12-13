use std::{default::Default, time::Duration};

use super::*;

/// Outgoing media buffering, packetization and pacing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sender {
	/// Minimum playout delay requested of the peer, up to 65,535 milliseconds.
	pub peer_latency: Duration,

	/// Send capacity in bytes, at least 46,592. Defaults to 8,192 payloads of 1,456 bytes.
	/// Leave room for a full keyframe alongside unacknowledged packets. When the buffer
	/// fills, each new packet evicts the oldest one.
	pub buffer_size: ByteCount,

	/// Rate limit for outgoing traffic, including retransmissions.
	pub bandwidth: LiveBandwidthMode,

	/// Flow control window in packets, at least 32. Defaults to 25,600.
	/// The receive capacity cannot exceed this many maximum-sized segments.
	pub flow_control_window_size: PacketCount,

	/// Maximum data payload per packet in bytes, defaulting to 1,316. Zero uses all the
	/// space left after headers in the negotiated segment. Larger messages are split.
	pub max_payload_size: PacketSize,
}

impl Default for Sender {
	fn default() -> Self {
		Self {
			peer_latency: Duration::from_millis(120),
			buffer_size: ByteCount(8192 * 1456),
			bandwidth: Default::default(),
			flow_control_window_size: PacketCount(25600),
			max_payload_size: PacketSize(1316),
		}
	}
}

impl Validation for Sender {
	type Error = OptionsError;

	fn is_valid(&self) -> Result<(), Self::Error> {
		use OptionsError::*;
		if self.flow_control_window_size < PacketCount(32) {
			Err(FlowControlWindowMin(self.flow_control_window_size))
		} else if self.buffer_size < ByteCount(46592) {
			// 32 full packets, as the receive buffer's floor: an empty buffer would hold
			// nothing yet never evict.
			Err(SendBufferMin(self.buffer_size))
		} else if self.peer_latency > MAX_LATENCY {
			Err(LatencyOutOfRange(self.peer_latency))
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
		let result = Sender {
			flow_control_window_size: PacketCount(31),
			..Default::default()
		};

		assert_eq!(result.is_valid(), Err(FlowControlWindowMin(PacketCount(31))));

		let result = Sender {
			buffer_size: ByteCount(0),
			..Default::default()
		};
		assert_eq!(result.is_valid(), Err(SendBufferMin(ByteCount(0))));
	}
}
