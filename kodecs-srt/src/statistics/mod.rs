pub use super::listener::ListenerStatistics;

use std::time::Duration;

/// Statistics for one side of an SRT connection.
///
/// Packet and byte counts accumulate over the connection. Wire sizes assume 20 bytes
/// of IPv4, 8 bytes of UDP and 16 bytes of SRT headers, even on IPv6. The buffer
/// fields describe the last statistics update.
#[derive(Debug, Eq, PartialEq, Default, Clone)]
#[non_exhaustive]
pub struct SocketStatistics {
	/// Time since the connection start time established in the handshake.
	pub elapsed_time: Duration, // msTimeStamp

	/// Data and control packets handed to the driver for transmission.
	pub tx_all_packets: u64,
	/// Data and control packets received from the peer for this socket ID.
	pub rx_all_packets: u64,

	/// Wire bytes for [`Self::tx_all_packets`].
	pub tx_all_bytes: u64,
	/// Wire bytes for [`Self::rx_all_packets`].
	pub rx_all_bytes: u64,

	/// Data packets encrypted for their first transmission.
	pub tx_encrypted_data: u64,
	/// Data packets with at least one byte decrypted, including retransmissions.
	pub rx_decrypted_data: u64,

	/// Corrections to the receiver's estimate of the peer clock.
	pub rx_clock_adjustments: u64,

	/// ACK2 packets that yielded no round-trip time sample.
	pub rx_ack2_errors: i64,

	/// Datagrams that did not parse as SRT packets.
	pub rx_parse_errors: u64,
	/// Packets from another address or for another socket id, and control packets a live
	/// connection has no use for, all ignored.
	pub rx_unsolicited: u64,

	/// Data packets handed to the driver, including retransmissions.
	pub tx_data: u64, // pktSentTotal

	/// Data packets processed by the receiver, including retransmissions and rejected packets.
	pub rx_data: u64, // pktRecvTotal

	/// Data packets queued for their first transmission.
	pub tx_unique_data: u64, // pktSentUniqueTotal

	/// Data packets accepted into the receive buffer, counting only the first successful
	/// arrival of each sequence number. A retransmission can fill a gap.
	pub rx_unique_data: u64, // pktRecvUniqueTotal

	/// Sent packets still in the buffer that the peer reports missing in a NAK.
	/// A later NAK can count the same packet again. Retransmission timeouts alone add nothing.
	pub tx_loss_data: u64, // pktSndLossTotal

	/// Sequence numbers skipped when a packet opens a gap in the receive buffer.
	/// Filling a gap later leaves this count unchanged. See [RFC 4737](https://www.rfc-editor.org/rfc/rfc4737.html)
	/// for the distinction between reordering and loss.
	pub rx_loss_data: u64, // pktRcvLossTotal

	/// Data packets queued for retransmission, counting each attempt.
	pub tx_retransmit_data: u64, // pktRetransTotal

	/// Arrivals marked as retransmissions by the peer, even if the receiver discards them.
	pub rx_retransmit_data: u64, // pktRcvRetransTotal

	/// The total number of sent ACK (Acknowledgement) control packets.
	pub tx_ack: u64, // pktSentACKTotal

	/// The total number of received ACK (Acknowledgement) control packets.
	pub rx_ack: u64, // pktRecvACKTotal

	/// Lightweight acknowledgements included in [`Self::tx_ack`].
	pub tx_light_ack: u64,

	/// Lightweight acknowledgements included in [`Self::rx_ack`].
	pub rx_light_ack: u64,

	/// The total number of sent NAK (Negative Acknowledgement) control packets.
	pub tx_nak: u64, // pktSentNAKTotal

	/// The total number of received NAK (Negative Acknowledgement) control packets.
	pub rx_nak: u64, // pktRecvNAKTotal

	/// The total number of sent ACK2 (Acknowledgement Acknowledgement) control packets.
	pub tx_ack2: u64,

	/// The total number of received ACK2 (Acknowledgement Acknowledgement) control packets.
	pub rx_ack2: u64,

	/// Data packets evicted from a full send buffer or discarded by
	/// [too-late packet drop](https://datatracker.ietf.org/doc/html/draft-sharabayko-srt-00#section-4.6).
	///
	/// When the peer negotiates late drops, the sender drops a message once its oldest
	/// buffered packet exceeds the greater of one second and 125% of the send TSBPD latency.
	pub tx_dropped_data: u64, // pktSndDropTotal

	/// Sequences made permanently undeliverable by a drop request, a playout skip, or an
	/// empty receiver resynchronizing past its forward window with too-late drop on.
	pub rx_dropped_data: u64, // pktRcvDropTotal

	/// The total number of packets that failed to be decrypted at the receiver side.
	pub rx_decrypt_errors: u64, // pktRcvUndecryptTotal

	/// Wire bytes for [`Self::tx_data`].
	pub tx_bytes: u64, // byteSentTotal

	/// Wire bytes for [`Self::rx_data`].
	pub rx_bytes: u64, // byteRecvTotal

	/// Wire bytes for [`Self::rx_unique_data`].
	pub rx_unique_bytes: u64, // byteRecvUniqueTotal

	/// Estimated wire bytes for [`Self::rx_loss_data`], using the mean size of accepted
	/// packets at the time each gap opens.
	pub rx_loss_bytes: u64, // byteRcvLossTotal

	/// Wire bytes for [`Self::tx_dropped_data`].
	pub tx_dropped_bytes: u64, // byteSndDropTotal

	/// Estimated wire bytes made permanently undeliverable, using the mean received packet size.
	pub rx_dropped_bytes: u64,
	/// Wire bytes for [`Self::rx_rejected_data`].
	pub rx_rejected_bytes: u64,
	/// Data packets exceeding the negotiated payload size or the forward receive window.
	///
	/// With too-late drop on, an empty receiver accepts a packet past its window instead and
	/// counts the skipped sequences in [`Self::rx_dropped_data`].
	pub rx_rejected_data: u64,

	/// Wire bytes for [`Self::rx_decrypt_errors`].
	pub rx_decrypt_error_bytes: u64, // byteRcvUndecryptTotal

	/// Packets in the sender's buffer, sent or not, that are not yet acknowledged or dropped.
	pub tx_buffered_data: u64, // pktSndBuf

	/// Wire bytes for [`Self::tx_buffered_data`].
	pub tx_buffered_bytes: u64, // byteSndBuf

	/// The timespan of packets in the sender's buffer.
	pub tx_buffered_time: Duration, // msSndBuf

	/// The timespan of acknowledged packets in the receiver's buffer.
	///
	/// A packet can be acknowledged, but not yet ready to play. This range includes all packets
	/// regardless of whether they are ready to play or not.
	pub rx_acknowledged_time: Duration, // msRcvBuf

	/// Arrivals with sequence numbers behind the start of the receive buffer, including
	/// retransmissions of packets already released or skipped.
	pub rx_belated_data: u64, // pktRcvBelated
}

impl SocketStatistics {
	pub(crate) fn record_receiver_drops(&mut self, total: u64) {
		let mean_size = self.rx_bytes.checked_div(self.rx_data).unwrap_or_default();
		self.rx_dropped_bytes += (total - self.rx_dropped_data) * mean_size;
		self.rx_dropped_data = total;
	}

	/// Starts all counters and durations at zero.
	pub fn new() -> Self {
		Self::default()
	}
}
