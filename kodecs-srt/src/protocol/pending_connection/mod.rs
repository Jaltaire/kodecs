pub(crate) mod connect;
mod hsv5;
pub(crate) mod listen;

use std::{error::Error, fmt, net::SocketAddr};

use crate::{
	options::{PacketSize, StreamId},
	packet::*,
	settings::KeySettings,
};

#[non_exhaustive]
#[derive(Debug)]
pub enum ConnectError {
	IncompatibleMediaDirection,
	ControlExpected(DataPacket),
	/// A control packet other than a handshake arrived.
	HandshakeExpected,
	/// A handshake other than the induction response arrived.
	InductionExpected,
	UnexpectedHost(SocketAddr, SocketAddr),
	/// A handshake other than a conclusion arrived.
	ConclusionExpected,
	UnsupportedProtocolVersion(u32),
	InvalidHandshakeCookie(i32, i32),
	ExpectedHsResp,
	ExpectedExtFlags,
	ParseFailed(PacketParseError),
}

/// Why a listener's conclusion leaves the caller unable to connect.
#[derive(Debug)]
pub enum ConclusionError {
	/// It asked for a feature this crate does not implement.
	Unsupported(Unsupported),
	/// It negotiated a packet size too small to carry data.
	PacketSizeTooSmall(PacketSize),
	/// It did not key the connection as asked: no key material for a passphrase, or some
	/// without one.
	Unsecure,
}

impl fmt::Display for ConclusionError {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		match self {
			ConclusionError::Unsupported(feature) => write!(f, "listener asked for unsupported {feature:?}"),
			ConclusionError::PacketSizeTooSmall(size) => write!(f, "listener negotiated a packet size of {size:?}"),
			ConclusionError::Unsecure => write!(f, "listener did not match the encryption asked for"),
		}
	}
}

impl Error for ConclusionError {}

#[derive(Debug, Eq, PartialEq)]
pub struct AccessControlRequest {
	pub local_socket_id: SocketId,
	pub remote: SocketAddr,
	pub remote_socket_id: SocketId,
	pub stream_id: Option<StreamId>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum AccessControlResponse {
	/// Accept, encrypting with this connection's own passphrase if given, or else the
	/// listener's.
	Accepted(Option<KeySettings>),
	Rejected(RejectReason),
	Dropped,
}

#[derive(Debug, Eq, PartialEq)]
pub enum ConnectionReject {
	/// local rejected remote
	Rejecting(RejectReason),

	/// remote rejected local
	Rejected(RejectReason),
}

impl fmt::Display for ConnectError {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		use ConnectError::*;
		match self {
			IncompatibleMediaDirection => write!(f, "peer cannot carry the configured encrypted media direction"),
			ControlExpected(pack) => write!(f, "Expected Control packet, found {pack:?}"),
			HandshakeExpected => write!(f, "expected a handshake packet"),
			InductionExpected => write!(f, "expected an induction handshake"),
			UnexpectedHost(host, got) => {
				write!(f, "Expected packets from different host, expected: {host} found: {got}")
			}
			ConclusionExpected => write!(f, "expected a conclusion handshake"),
			UnsupportedProtocolVersion(got) => {
				write!(f, "Unsupported protocol version, expected: v5 found v{got}")
			}
			InvalidHandshakeCookie(expected, got) => {
				write!(f, "Received invalid cookie, expected {expected}, got {got}")
			}
			ExpectedHsResp => write!(f, "Initiator got handshake flags, but expected response, not request"),
			ExpectedExtFlags => write!(f, "Responder expected handshake flags, but got none"),
			ParseFailed(e) => write!(f, "Failed to parse packet: {e}"),
		}
	}
}

impl Error for ConnectError {}

impl fmt::Display for ConnectionReject {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		use ConnectionReject::*;
		match self {
			Rejecting(rr) => write!(f, "Local server rejected remote: {rr}"),
			Rejected(rr) => write!(f, "Remote rejected connection: {rr}"),
		}
	}
}

impl ConnectionReject {
	pub(crate) fn reason(&self) -> RejectReason {
		match self {
			ConnectionReject::Rejecting(r) | ConnectionReject::Rejected(r) => *r,
		}
	}
}

impl Error for ConnectionReject {}
