// Packet structures
// see https://tools.ietf.org/html/draft-gg-udt-03#page-5

pub(crate) mod control;
mod data;
mod error;
mod modular_num;
mod msg_number;
mod seq_number;
mod socket_id;
mod time;

pub(crate) use control::*;
pub(crate) use data::*;
pub(crate) use msg_number::*;
pub(crate) use seq_number::*;
pub(crate) use time::*;

pub use control::ControlPacket;
pub use data::DataPacket;
pub use error::*;
pub use socket_id::*;

use std::{
	fmt::{self, Debug, Formatter},
	io,
	net::SocketAddr,
};

use bytes::{Buf, BufMut};

use super::options::PacketSize;

/// One SRT packet carried in a UDP datagram.
#[derive(Clone, PartialEq, Eq)]
pub enum Packet {
	/// A media message or one fragment of it.
	Data(DataPacket),
	/// Handshake, feedback or other transport control traffic.
	Control(ControlPacket),
}

impl Packet {
	const IPV4_HEADER_SIZE: u64 = 20;
	const UDP_HEADER_SIZE: u64 = 8;
	const SRT_HEADER_SIZE: u64 = 16;

	pub(crate) const HEADER_SIZE: PacketSize =
		PacketSize(Self::IPV4_HEADER_SIZE + Self::UDP_HEADER_SIZE + Self::SRT_HEADER_SIZE);

	/// Read the destination socket ID from the SRT header.
	pub fn dest_sockid(&self) -> SocketId {
		match *self {
			Packet::Data(DataPacket { dest_sockid, .. }) | Packet::Control(ControlPacket { dest_sockid, .. }) => {
				dest_sockid
			}
		}
	}

	pub(crate) fn control(&self) -> Option<&ControlPacket> {
		if let Packet::Control(c) = self { Some(c) } else { None }
	}

	/// Wire size of the packet, including IP+UDP+SRT headers
	pub(crate) fn wire_size(&self) -> usize {
		match self {
			Packet::Data(d) => d.wire_size(),
			Packet::Control(c) => c.wire_size(),
		}
	}

	/// Parse one UDP payload, using `is_ipv6` to interpret the handshake address.
	///
	/// Returns [`PacketParseError`] for truncated, malformed or unsupported fields.
	/// The buffer may advance even on error. Discard the rest of that datagram.
	pub fn parse<T: Buf>(buf: &mut T, is_ipv6: bool) -> Result<Packet, PacketParseError> {
		// Buffer must be at least 16 bytes,
		// the length of a header packet
		if buf.remaining() < 16 {
			return Err(PacketParseError::NotEnoughData);
		}

		// peek at the first byte to check if it's data or control
		let first = buf.chunk()[0];

		// Check if the first bit is one or zero;
		// if it's one it's a cotnrol packet,
		// if zero it's a data packet
		Ok(if (first & 0x80) == 0 {
			Packet::Data(DataPacket::parse(buf)?)
		} else {
			Packet::Control(ControlPacket::parse(buf, is_ipv6)?)
		})
	}

	/// Append the UDP payload, including its SRT header.
	///
	/// # Panics
	/// A fixed-size destination can panic if it lacks space for the packet.
	pub fn serialize<T: BufMut>(&self, into: &mut T) {
		match *self {
			Packet::Control(ref control) => {
				control.serialize(into);
			}
			Packet::Data(ref data) => {
				data.serialize(into);
			}
		}
	}
}

impl From<DataPacket> for Packet {
	fn from(dp: DataPacket) -> Self {
		Packet::Data(dp)
	}
}

impl From<ControlPacket> for Packet {
	fn from(cp: ControlPacket) -> Self {
		Packet::Control(cp)
	}
}

impl Debug for Packet {
	fn fmt(&self, f: &mut Formatter) -> Result<(), fmt::Error> {
		match self {
			Packet::Data(dp) => write!(f, "{dp:?}"),
			Packet::Control(cp) => write!(f, "{cp:?}"),
		}
	}
}

/// Why a driver could not supply a received packet.
#[derive(Debug)]
pub enum ReceivePacketError {
	/// The datagram arrived but failed SRT decoding.
	Parse(PacketParseError),
	/// The socket failed to receive a datagram.
	Io(io::Error),
}

impl From<io::Error> for ReceivePacketError {
	fn from(error: io::Error) -> Self {
		ReceivePacketError::Io(error)
	}
}

impl From<PacketParseError> for ReceivePacketError {
	fn from(error: PacketParseError) -> Self {
		ReceivePacketError::Parse(error)
	}
}

impl fmt::Display for ReceivePacketError {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		use ReceivePacketError::*;
		match self {
			Parse(e) => <PacketParseError as fmt::Display>::fmt(e, f),
			Io(e) => <io::Error as fmt::Display>::fmt(e, f),
		}
	}
}

impl std::error::Error for ReceivePacketError {
	fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
		use ReceivePacketError::*;
		match self {
			Parse(e) => Some(e),
			Io(e) => Some(e),
		}
	}
}

// NOTE: Eq, PartialEq are only here to accommodate structural comparison in tests without losing
//  the ability to surface network errors for logging purposes, improve on this as needed, but don't
//  remove.
impl Eq for ReceivePacketError {}
impl PartialEq for ReceivePacketError {
	fn eq(&self, other: &Self) -> bool {
		use ReceivePacketError::*;
		match (self, other) {
			(Parse(s), Parse(o)) => s.eq(o),
			(Io(s), Io(o)) => s.kind().eq(&o.kind()) && s.raw_os_error().eq(&o.raw_os_error()),
			_ => false,
		}
	}
}

/// One decoded UDP payload and source address, or the receive or parsing error.
pub type ReceivePacketResult = Result<(Packet, SocketAddr), ReceivePacketError>;
