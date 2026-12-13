use std::{default::Default, time::Duration};

use super::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sender {
	// OptName	Since	Restrict	Type	Units	Default	Range	Dir	Entity
	// SRTO_PEERLATENCY	1.3.0	pre	int32_t	ms	0	0..	RW	GSD
	/// SRTO_PEERLATENCY
	/// The latency value (as described in SRTO_RCVLATENCY) provided by the sender side as a minimum
	/// value for the receiver.
	///
	/// Reading the value of the option on an unconnected socket reports the configured value.
	/// Reading the value on a connected socket reports the effective receiver buffering latency of
	/// the peer.
	///
	/// The SRTO_PEERLATENCY option in versions prior to 1.3.0 is only available as SRTO_LATENCY.
	///
	/// See also SRTO_LATENCY.
	pub peer_latency: Duration,

	/// SRTO_SNDBUF
	/// Sender Buffer Size. See SRTO_RCVBUF for more information.
	///
	/// Defaults to libsrt's 8192 packets of the default MSS's payload: a buffer much smaller
	/// than one keyframe holds the sender behind it until the receiver acknowledges.
	pub buffer_size: ByteCount,

	// SRTO_OHEADBW - see LiveBandwidthMode
	// SRTO_MAXBW - see LiveBandwidthMode
	// SRTO_INPUTBW - see LiveBandwidthMode
	// SRTO_MININPUTBW - see LiveBandwidthMode
	pub bandwidth: LiveBandwidthMode,

	/// SRTO_FC - Flow Control Window Size - unit: packets, default 25600, range: 32..
	/// Flow Control limits the maximum number of packets "in flight" - payload (data) packets that
	/// were sent but reception is not yet acknowledged with an ACK control packet. It also includes
	/// data packets already received, but that can't be acknowledged due to loss of preceding data
	/// packet(s). In other words, if a data packet with sequence number A was lost, then
	/// acknowledgement of the following SRTO_FC packets is blocked until packet A is either
	/// successfully retransmitted or dropped by the Too-Late Packet Drop mechanism. Thus the sender
	/// will have SRTO_FC packets in flight, and will not be allowed to send further data packets.
	/// Therefore, when establishing the value of SRTO_FC, it is recommend taking into consideration
	/// possible delays due to packet loss and retransmission.
	///
	/// There is a restriction that the receiver buffer size (SRTO_RCVBUF) must not be greater than
	/// SRTO_FC (#700). Therefore, it is recommended to set the value of SRTO_FC first, and then the
	/// value of SRTO_RCVBUF.
	///
	/// The default flow control window size is 25600 packets. It is approximately:
	/// - 270 Mbits of payload in the default live streaming configuration with an SRT payload size
	///   of 1316 bytes;
	/// - 300 Mbits of payload with an SRT payload size of 1456 bytes.
	///
	/// The minimum number of packets in flight should be (assuming max payload size):
	/// `FCmin = bps / 8 × RTTsec / (MSS - 44)`, where:
	/// - bps - is the payload bitrate of the stream in bits per second;
	/// - RTTsec - RTT of the network connection in seconds;
	/// - MSS - Maximum segment size (aka MTU), see SRTO_MSS;
	/// - 44 - size of headers (20 bytes IPv4 + 8 bytes of UDP + 16 bytes of SRT packet header).
	/// - To avoid blocking the sending of further packets in case of packet loss, the recommended
	///   flow control window is
	/// - FC = bps / 8 × (RTTsec + latency_sec) / (MSS - 44), where latency_sec is the receiver
	///   buffering delay (SRTO_RCVLATENCY) in seconds.
	pub flow_control_window_size: PacketCount,

	/// SRTO_PAYLOADSIZE
	/// Sets the maximum declared size of a single call to sending function in Live mode. When set
	/// to 0, there's no limit for a single sending call.
	///
	/// For Live mode: Default value is 1316, but can be increased up to 1456. Note that with the
	/// SRTO_PACKETFILTER option additional header space is usually required, which decreases the
	/// maximum possible value for SRTO_PAYLOADSIZE.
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
