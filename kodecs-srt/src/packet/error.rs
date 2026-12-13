use std::{error::Error, fmt, str::Utf8Error};

/// A datagram could not be decoded. Discard it and continue with the next datagram.
#[derive(Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum PacketParseError {
	/// A required field extends past the end of the datagram.
	NotEnoughData,
	/// Unsupported UDT handshake version.
	BadUdtVersion(i32),
	/// Invalid handshake type or rejection code.
	BadConnectionType(i32),
	/// Unknown socket type in the handshake.
	BadSocketType(u16),
	/// Unknown control packet type.
	BadControlType(u16),
	/// Unsupported SRT extension identifier.
	UnsupportedSrtExtensionType(u16),
	/// Malformed SRT extension contents.
	BadSrtExtensionMessage, // could be split
	/// Invalid media key length in bytes.
	BadCryptoLength(u32),
	/// Unknown cipher identifier.
	BadCipherKind(u8),
	/// Invalid key material packet type.
	BadKeyPacketType(u8),
	/// Incorrect key material signature.
	BadKeySign(u16),
	/// Unknown authentication algorithm.
	BadAuth(u8),
	/// Unknown stream encapsulation identifier.
	BadStreamEncapsulation(u8),
	/// The key material specifies a different transport.
	StreamEncapsulationNotSrt,
	/// Invalid key selector in a data packet.
	BadDataEncryption(u8),
	/// A text field contains invalid UTF-8.
	StreamTypeNotUtf8(Utf8Error),
	/// An acknowledgement sequence number that must be nonzero was zero.
	ZeroAckSequenceNumber,
	/// Invalid packet filter specification.
	BadFilter(String),
	/// An ACK reporting a negative round-trip time or variance, in microseconds.
	NegativeRtt {
		/// Reported round-trip time in microseconds.
		mean: i32,
		/// Reported round-trip time variation in microseconds.
		variance: i32,
	},
}

impl fmt::Display for PacketParseError {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		<Self as fmt::Debug>::fmt(self, f)
	}
}

impl Error for PacketParseError {}

impl From<bytes::TryGetError> for PacketParseError {
	fn from(_: bytes::TryGetError) -> Self {
		PacketParseError::NotEnoughData
	}
}
