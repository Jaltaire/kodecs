use std::{
	fmt::{self, Formatter},
	time::Duration,
};

use bitflags::bitflags;
use bytes::{Buf, BufMut};
use tracing::debug;

use crate::{options::SrtVersion, packet::PacketParseError};

/// The SRT-specific control packets this crate speaks, carried as `ControlTypes::Srt` or as
/// handshake extensions.
///
/// Congestion (6), filter (7), and group (8) extensions are not represented: a handshake
/// carrying one is refused (see `HsV5Info::unsupported`), and a standalone one fails to parse.
#[derive(Clone, Eq, PartialEq)]
pub(crate) enum SrtControlPacket {
	/// SRT handshake reject
	/// ID = 0
	Reject,

	/// SRT handshake request
	/// ID = 1
	HandshakeRequest(SrtHandshake),

	/// SRT handshake response
	/// ID = 2
	HandshakeResponse(SrtHandshake),

	/// Key material request: the sender's stream keys, at the handshake or a key refresh.
	/// ID = 3
	KeyRefreshRequest(Box<KeyingMaterialMessage>),

	/// Key material response: the request echoed back once its keys unwrapped.
	/// ID = 4
	KeyRefreshResponse(Box<KeyingMaterialMessage>),

	/// Stream identifier
	/// ID = 5
	StreamId(String),
}

/// The SRT handshake object
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(crate) struct SrtHandshake {
	/// The SRT version
	/// Serialized just as the u32 that SrtVersion serialized to
	pub version: SrtVersion,

	/// SRT connection init flags
	pub flags: SrtShakeFlags,

	/// The peer's TSBPD latency (latency to send at)
	/// This is serialized as the upper 16 bits of the third 32-bit word
	/// source: <https://github.com/Haivision/srt/blob/4f7f2beb2e1e306111b9b11402049a90cb6d3787/srtcore/core.cpp#L1341-L1353>
	pub send_latency: Duration,

	/// The TSBPD latency (latency to recv at)
	/// This is serialized as the lower 16 bits of the third 32-bit word
	/// see csrtcc.cpp:132 in the reference implementation
	pub recv_latency: Duration,
}

bitflags! {
	#[derive(Copy, Clone, Debug, Eq, PartialEq)]
	pub struct SrtShakeFlags: u32 {
		/// Timestamp-based Packet delivery real-time data sender
		const TSBPDSND = 0x1;

		/// Timestamp-based Packet delivery real-time data receiver
		const TSBPDRCV = 0x2;

		/// HaiCrypt AES-128/192/256-CTR
		/// also represents if it supports the encryption flags in the data packet
		const HAICRYPT = 0x4;

		/// Drop real-time data packets too late to be processed in time
		const TLPKTDROP = 0x8;

		/// Periodic NAK report
		const NAKREPORT = 0x10;

		/// One bit in payload packet msgno is "retransmitted" flag
		const REXMITFLG = 0x20;

		/// This entity supports stream ID packets
		const STREAM = 0x40;

		const PACKET_FILTER = 0x80;

		// currently implemented flags
		const SUPPORTED = Self::TSBPDSND.bits() | Self::TSBPDRCV.bits() | Self::HAICRYPT.bits() | Self::REXMITFLG.bits();
	}
}

/// A keying material message (KMmsg): the stream encryption keys, wrapped under a key derived
/// from the passphrase and the salt.
#[derive(Clone, Eq, PartialEq, Hash)]
pub(crate) struct KeyingMaterialMessage {
	pub pt: PacketType,
	/// The keys `wrapped_keys` holds, never empty.
	pub key_flags: KeyFlags,
	pub keki: u32,
	pub cipher: CipherType,
	pub auth: Auth,
	/// 16 bytes once parsed.
	pub salt: Vec<u8>,
	/// One 16, 24, or 32-byte key per flag, wrapped (RFC 3394) into 8 more bytes.
	pub wrapped_keys: Vec<u8>,
}

impl fmt::Debug for KeyingMaterialMessage {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.debug_struct("KeyingMaterialMessage")
			.field("pt", &self.pt)
			.field("key_flags", &self.key_flags)
			.field("keki", &self.keki)
			.field("cipher", &self.cipher)
			.field("auth", &self.auth)
			.finish()
	}
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum Auth {
	None = 0,
}

impl TryFrom<u8> for Auth {
	type Error = PacketParseError;
	fn try_from(value: u8) -> Result<Self, Self::Error> {
		match value {
			0 => Ok(Auth::None),
			e => Err(PacketParseError::BadAuth(e)),
		}
	}
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StreamEncapsulation {
	Udp = 1,
	Srt = 2,
}

impl TryFrom<u8> for StreamEncapsulation {
	type Error = PacketParseError;
	fn try_from(value: u8) -> Result<Self, Self::Error> {
		Ok(match value {
			1 => StreamEncapsulation::Udp,
			2 => StreamEncapsulation::Srt,
			e => return Err(PacketParseError::BadStreamEncapsulation(e)),
		})
	}
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum PacketType {
	/// Media Stream Message (MSmsg)
	MediaStream = 1,
	/// Keying Material Message (KMmsg)
	KeyingMaterial = 2,
}

impl TryFrom<u8> for PacketType {
	type Error = PacketParseError;
	fn try_from(value: u8) -> Result<Self, Self::Error> {
		match value {
			1 => Ok(PacketType::MediaStream),
			2 => Ok(PacketType::KeyingMaterial),
			err => Err(PacketParseError::BadKeyPacketType(err)),
		}
	}
}

bitflags! {
	#[derive(Clone, Copy, Eq, PartialEq, Debug, Hash)]
	pub struct KeyFlags : u8 {
		const EVEN = 0b01;
		const ODD = 0b10;
	}
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum CipherType {
	None = 0,
	Ecb = 1,
	Ctr = 2,
	Cbc = 3,
}

impl TryFrom<u8> for CipherType {
	type Error = PacketParseError;
	fn try_from(value: u8) -> Result<Self, Self::Error> {
		match value {
			0 => Ok(CipherType::None),
			1 => Ok(CipherType::Ecb),
			2 => Ok(CipherType::Ctr),
			3 => Ok(CipherType::Cbc),
			e => Err(PacketParseError::BadCipherKind(e)),
		}
	}
}

impl KeyingMaterialMessage {
	/// "HAI" in hcrypt_msg.h's 5-bit letters.
	const SIGN: u16 = ((b'H' - b'@') as u16) << 10 | ((b'A' - b'@') as u16) << 5 | (b'I' - b'@') as u16;

	/// The salt length libsrt sends and expects.
	pub(crate) const SALT_LEN: usize = 16;

	/// The bytes of each key, from 16, 24, or 32.
	pub(crate) fn key_len(&self) -> usize {
		let keys = self.key_flags.bits().count_ones() as usize;
		self.wrapped_keys.len().saturating_sub(8).checked_div(keys).unwrap_or(0)
	}

	pub(crate) fn parse(buf: &mut impl Buf) -> Result<KeyingMaterialMessage, PacketParseError> {
		// first 32-bit word:
		//
		//  0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
		// +-+-+-+-+-+-+-+-|-+-+-+-+-+-+-+-|-+-+-+-+-+-+-+-|-+-+-+-+-+-+-+-+
		// |0|Vers |   PT  |             Sign              |    resv   |KF |
		let vers_pt = buf.try_get_u8()?;

		// The first bit is zero and the version is 1.
		if vers_pt >> 4 != 1 {
			return Err(PacketParseError::BadSrtExtensionMessage);
		}
		let pt = PacketType::try_from(vers_pt & 0b0000_1111)?;

		let sign = buf.try_get_u16()?;
		if sign != Self::SIGN {
			return Err(PacketParseError::BadKeySign(sign));
		}

		// six reserved bits, then the key flags
		let key_flags = KeyFlags::from_bits_truncate(buf.try_get_u8()?);
		if key_flags.is_empty() {
			return Err(PacketParseError::BadSrtExtensionMessage);
		}

		let keki = buf.try_get_u32()?;

		// third 32-bit word:
		//
		//  0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
		// +-+-+-+-+-+-+-+-|-+-+-+-+-+-+-+-|-+-+-+-+-+-+-+-|-+-+-+-+-+-+-+-+
		// |    Cipher     |      Auth     |      SE       |     Resv1     |
		let cipher = CipherType::try_from(buf.try_get_u8()?)?;
		let auth = Auth::try_from(buf.try_get_u8()?)?;
		if StreamEncapsulation::try_from(buf.try_get_u8()?)? != StreamEncapsulation::Srt {
			return Err(PacketParseError::StreamEncapsulationNotSrt);
		}
		let _resv1 = buf.try_get_u8()?;

		// fourth 32-bit word:
		//
		//  0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
		// +-+-+-+-+-+-+-+-|-+-+-+-+-+-+-+-|-+-+-+-+-+-+-+-|-+-+-+-+-+-+-+-+
		// |             Resv2             |     Slen/4    |     Klen/4    |
		let _resv2 = buf.try_get_u16()?;
		let salt_len = usize::from(buf.try_get_u8()?) * 4;
		let key_len = usize::from(buf.try_get_u8()?) * 4;

		if salt_len != Self::SALT_LEN {
			return Err(PacketParseError::BadSrtExtensionMessage);
		}
		if !matches!(key_len, 16 | 24 | 32) {
			return Err(PacketParseError::BadCryptoLength(key_len as u32));
		}

		let mut salt = vec![0; salt_len];
		buf.try_copy_to_slice(&mut salt)?;

		// One key per flag, plus the 8-byte wrap integrity block.
		let mut wrapped_keys = vec![0; key_len * key_flags.bits().count_ones() as usize + 8];
		buf.try_copy_to_slice(&mut wrapped_keys)?;

		Ok(KeyingMaterialMessage {
			pt,
			key_flags,
			keki,
			cipher,
			auth,
			salt,
			wrapped_keys,
		})
	}

	fn serialize<T: BufMut>(&self, into: &mut T) {
		into.put_u8(1 << 4 | self.pt as u8);
		into.put_u16(Self::SIGN);
		// rightmost bit of KF is even, other is odd
		into.put_u8(self.key_flags.bits());
		into.put_u32(self.keki);
		into.put_u8(self.cipher as u8);
		into.put_u8(self.auth as u8);
		into.put_u8(StreamEncapsulation::Srt as u8);
		into.put_u8(0); // resv1
		into.put_u16(0); // resv2
		into.put_u8((self.salt.len() / 4) as u8);
		into.put_u8((self.key_len() / 4) as u8);
		into.put(&self.salt[..]);
		into.put(&self.wrapped_keys[..]);
	}

	/// The serialized size in 32-bit words.
	fn size_words(&self) -> u16 {
		(4 + self.salt.len().div_ceil(4) + self.wrapped_keys.len().div_ceil(4)) as u16
	}
}

fn le_bytes_to_string(le_bytes: &mut impl Buf) -> Result<String, PacketParseError> {
	// An empty string still takes one padded word, so zero words is malformed.
	if le_bytes.remaining() == 0 || !le_bytes.remaining().is_multiple_of(4) {
		return Err(PacketParseError::NotEnoughData);
	}

	let mut str_bytes = Vec::with_capacity(le_bytes.remaining());

	while le_bytes.remaining() > 4 {
		str_bytes.extend(le_bytes.try_get_u32_le()?.to_be_bytes());
	}

	// make sure to skip padding bytes if any for the last word
	match le_bytes.try_get_u32_le()?.to_be_bytes() {
		[a, 0, 0, 0] => str_bytes.push(a),
		[a, b, 0, 0] => str_bytes.extend([a, b]),
		[a, b, c, 0] => str_bytes.extend([a, b, c]),
		[a, b, c, d] => str_bytes.extend([a, b, c, d]),
	}

	String::from_utf8(str_bytes).map_err(|e| PacketParseError::StreamTypeNotUtf8(e.utf8_error()))
}

fn string_to_le_bytes(str: &str, into: &mut impl BufMut) {
	let (words, remainder) = str.as_bytes().as_chunks::<4>();
	for &[a, b, c, d] in words {
		into.put(&[d, c, b, a][..]);
	}

	// add padding bytes for the final word if needed
	match *remainder {
		[a, b, c] => into.put(&[0, c, b, a][..]),
		[a, b] => into.put(&[0, 0, b, a][..]),
		[a] => into.put(&[0, 0, 0, a][..]),
		[] => {} // exact multiple of 4
		_ => unreachable!(),
	}
}

impl SrtControlPacket {
	pub(crate) fn parse<T: Buf>(packet_type: u16, buf: &mut T) -> Result<SrtControlPacket, PacketParseError> {
		use self::SrtControlPacket::*;

		match packet_type {
			0 => Ok(Reject),
			1 => Ok(HandshakeRequest(SrtHandshake::parse(buf)?)),
			2 => Ok(HandshakeResponse(SrtHandshake::parse(buf)?)),
			3 => Ok(KeyRefreshRequest(Box::new(KeyingMaterialMessage::parse(buf)?))),
			4 => Ok(KeyRefreshResponse(Box::new(KeyingMaterialMessage::parse(buf)?))),
			5 => {
				// the stream id string is stored as 32-bit little endian words
				// https://tools.ietf.org/html/draft-sharabayko-mops-srt-01#section-3.2.1.3
				le_bytes_to_string(buf).map(StreamId)
			}
			_ => Err(PacketParseError::UnsupportedSrtExtensionType(packet_type)),
		}
	}

	/// Get the value to fill the reserved area with
	pub(crate) fn type_id(&self) -> u16 {
		use self::SrtControlPacket::*;

		match self {
			Reject => 0,
			HandshakeRequest(_) => 1,
			HandshakeResponse(_) => 2,
			KeyRefreshRequest(_) => 3,
			KeyRefreshResponse(_) => 4,
			StreamId(_) => 5,
		}
	}

	pub(crate) fn serialize<T: BufMut>(&self, into: &mut T) {
		use self::SrtControlPacket::*;

		match self {
			HandshakeRequest(s) | HandshakeResponse(s) => {
				s.serialize(into);
			}
			KeyRefreshRequest(k) | KeyRefreshResponse(k) => k.serialize(into),
			Reject => {}
			StreamId(str) => {
				// the stream id string is stored as 32-bit little endian words
				// https://tools.ietf.org/html/draft-sharabayko-mops-srt-01#section-3.2.1.3
				string_to_le_bytes(str, into);
			}
		}
	}

	// size in 32-bit words
	pub(crate) fn size_words(&self) -> u16 {
		use self::SrtControlPacket::*;

		match self {
			Reject => 0,
			// 3 32-bit words, version, flags, latency
			HandshakeRequest(_) | HandshakeResponse(_) => 3,
			KeyRefreshRequest(k) | KeyRefreshResponse(k) => k.size_words(),
			// Round up to the nearest word. A stream id is at most 512 bytes (`StreamId`), so
			// this fits.
			StreamId(str) => str.len().div_ceil(4) as u16,
		}
	}
}

impl SrtHandshake {
	pub(crate) fn parse<T: Buf>(buf: &mut T) -> Result<SrtHandshake, PacketParseError> {
		if buf.remaining() < 12 {
			return Err(PacketParseError::NotEnoughData);
		}

		let version = SrtVersion::parse(buf.try_get_u32()?);

		let shake_flags = buf.try_get_u32()?;
		let flags = match SrtShakeFlags::from_bits(shake_flags) {
			Some(i) => i,
			None => {
				debug!("Unrecognized SRT flags: 0b{:b}", shake_flags);
				SrtShakeFlags::from_bits_truncate(shake_flags)
			}
		};
		let peer_latency = buf.try_get_u16()?;
		let latency = buf.try_get_u16()?;

		Ok(SrtHandshake {
			version,
			flags,
			send_latency: Duration::from_millis(u64::from(peer_latency)),
			recv_latency: Duration::from_millis(u64::from(latency)),
		})
	}

	pub(crate) fn serialize<T: BufMut>(&self, into: &mut T) {
		into.put_u32(self.version.to_u32());
		into.put_u32(self.flags.bits());
		// upper 16 bits are peer latency
		into.put_u16(self.send_latency.as_millis() as u16); // TODO: handle overflow

		// lower 16 is latency
		into.put_u16(self.recv_latency.as_millis() as u16); // TODO: handle overflow
	}
}

impl fmt::Debug for SrtControlPacket {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self {
			SrtControlPacket::Reject => write!(f, "reject"),
			SrtControlPacket::HandshakeRequest(req) => write!(f, "hsreq={req:?}"),
			SrtControlPacket::HandshakeResponse(resp) => write!(f, "hsresp={resp:?}"),
			SrtControlPacket::KeyRefreshRequest(req) => write!(f, "kmreq={req:?}"),
			SrtControlPacket::KeyRefreshResponse(resp) => write!(f, "kmresp={resp:?}"),
			SrtControlPacket::StreamId(sid) => write!(f, "streamid={sid}"),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::{SrtControlPacket, SrtHandshake, SrtShakeFlags};

	use crate::{options::*, packet::*};

	use std::{io::Cursor, time::Duration};

	#[test]
	fn deser_ser_shake() {
		let handshake = Packet::Control(ControlPacket {
			timestamp: TimeStamp::from_micros(123_141),
			dest_sockid: SocketId(123),
			control_type: ControlTypes::Srt(SrtControlPacket::HandshakeRequest(SrtHandshake {
				version: SrtVersion::CURRENT,
				flags: SrtShakeFlags::empty(),
				send_latency: Duration::from_millis(4000),
				recv_latency: Duration::from_millis(3000),
			})),
		});

		let mut buf = Vec::new();
		handshake.serialize(&mut buf);

		let deserialized = Packet::parse(&mut Cursor::new(buf), false).unwrap();

		assert_eq!(handshake, deserialized);
	}

	#[test]
	fn ser_deser_sid() {
		let sid = Packet::Control(ControlPacket {
			timestamp: TimeStamp::from_micros(123),
			dest_sockid: SocketId(1234),
			control_type: ControlTypes::Srt(SrtControlPacket::StreamId("Hellohelloheloo".into())),
		});

		let mut buf = Vec::new();
		sid.serialize(&mut buf);

		let deser = Packet::parse(&mut Cursor::new(buf), false).unwrap();

		assert_eq!(sid, deser);
	}
}
