use std::{io, io::ErrorKind, net::IpAddr, time::Duration};

use thiserror::Error;

use crate::options::*;

// https://github.com/Haivision/srt/blob/master/docs/API/API-socket-options.md#list-of-options
/// An invalid socket option or incompatible combination of options.
#[derive(Error, Clone, Debug, Eq, PartialEq)]
pub enum OptionsError {
	/// Refresh and pre-announcement counts in packets. Refresh must be below 2³¹ and at least
	/// twice the nonzero pre-announcement count.
	#[error("KM Refresh Period ({0}) must be below 2^31 and at least twice the nonzero KM Pre Announce Period ({1}).")]
	KeyMaterialRefresh(PacketCount, PacketCount),
	/// Passphrase length in bytes outside 10–79.
	#[error("Invalid password length: {0}. The password must be minimum 10 and maximum 79 characters long.")]
	PassphraseLength(usize),
	/// Key length in bytes other than 0, 16, 24 or 32.
	#[error("Invalid encryption key size: {0}. Valid sizes are 16, 24, or 32 bytes.")]
	InvalidKeySize(u16),

	/// Maximum IP packet size outside 76–1500 bytes.
	#[error("MSS out of range: {0}. The supported range is 76 to 1500 bytes.")]
	MaxSegmentSizeOutOfRange(PacketSize),

	/// Receive capacity below 46,592 bytes.
	#[error("Receive buffer too small {0}")]
	ReceiveBufferMin(ByteCount),

	/// Receive capacity exceeds the flow window multiplied by the maximum segment size.
	#[error(
		"Receive buffer too big - buffer: {buffer}, max_segment: {max_segment}, flow_control_window: {flow_control_window}"
	)]
	ReceiveBufferTooLarge {
		/// Requested receive capacity in bytes.
		buffer: ByteCount,
		/// Maximum bytes per segment, including headers.
		max_segment: PacketSize,
		/// Maximum number of outstanding packets.
		flow_control_window: PacketCount,
	},

	/// Flow window smaller than 32 packets.
	#[error("Sender flow_control_window_size {0} is less than the minimum 32 packets")]
	FlowControlWindowMin(PacketCount),

	/// The listener has no specific local port.
	#[error("A specific local port is required to listen for incoming callers.")]
	LocalPortRequiredToListen,

	/// Remote and local IP addresses use different families.
	#[error("Mismatched remote address and local address family. remote: {0} local {1}")]
	MismatchedAddressFamilies(IpAddr, IpAddr),

	/// The peer address is invalid.
	#[error("Invalid remote address")]
	InvalidRemoteAddress,

	/// The local bind address is invalid.
	#[error("Invalid local address")]
	InvalidLocalAddress,

	/// The caller's stream identifier is invalid.
	#[error("Invalid Stream Id {0}")]
	InvalidStreamId(StreamIdError),

	/// Connection statistics interval below 200 milliseconds.
	#[error("Statistics interval is out of range: {0:?}. The minimum interval is 200ms.")]
	StatisticsIntervalOutOfRange(Duration),

	/// Latency exceeds the handshake maximum of 65,535 milliseconds.
	#[error("Latency {0:?} doesn't fit the handshake's 16-bit millisecond field.")]
	LatencyOutOfRange(Duration),

	/// The idle timeout must be positive.
	#[error("The peer idle timeout must be nonzero.")]
	PeerIdleTimeoutZero,

	/// Send capacity below 46,592 bytes.
	#[error("Send buffer too small {0}")]
	SendBufferMin(ByteCount),
}

/// The largest latency the handshake carries: its fields are 16-bit milliseconds.
pub(crate) const MAX_LATENCY: Duration = Duration::from_millis(u16::MAX as u64);

impl From<OptionsError> for io::Error {
	fn from(error: OptionsError) -> Self {
		Self::new(ErrorKind::InvalidInput, error)
	}
}
