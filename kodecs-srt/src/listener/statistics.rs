/// Cumulative event counts since this listener started.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ListenerStatistics {
	/// Successfully parsed datagrams, including unsolicited ones.
	pub rx_packets: u64,
	/// Datagrams reported as malformed.
	pub rx_parse_errors: u64,
	/// Socket receive errors reported by the driver.
	pub rx_io_errors: u64,
	/// Packets from an address without a session that were not a handshake it could start.
	pub rx_unsolicited: u64,

	/// Successful [`Action::SendPacket`](super::Action::SendPacket) operations.
	pub tx_packets: u64,

	/// Packets successfully forwarded to installed connections.
	pub delegated_packets: u64,

	/// Access requests successfully submitted.
	pub cx_inbound: u64,
	/// Connections confirmed installed while still opening.
	pub cx_opened: u64,
	/// Successful connection removal reports.
	pub cx_dropped: u64,
	/// Refusals successfully sent, including repeated replies.
	pub cx_rejected: u64,
}
