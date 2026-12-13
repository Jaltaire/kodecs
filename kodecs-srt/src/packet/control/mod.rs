mod loss_compression;
mod srt;

pub(crate) use srt::*;

use std::{
	convert::TryFrom,
	fmt::{self, Debug, Display, Formatter},
	iter::FromIterator,
	mem::size_of,
	net::{IpAddr, Ipv4Addr, Ipv6Addr},
	ops::{Add, Range, RangeInclusive, Sub},
};

use bitflags::bitflags;
use bytes::{Buf, BufMut};
use tracing::debug;

use crate::{
	options::{KeySize, PacketCount, PacketSize},
	protocol::time::Rtt,
};

use super::*;

use loss_compression::compress_loss_list;

/// A UDP packet carrying control information
///
/// ```text
///  0                   1                   2                   3
///  0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
///  +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
///  |1|             Type            |            Reserved           |
///  +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
///  |     |                    Additional Info                      |
///  +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
///  |                            Time Stamp                         |
///  +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
///  |                    Destination Socket ID                      |
///  +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
///  |                                                               |
///  ~                 Control Information Field                     ~
///  |                                                               |
///  +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// ```
/// (from <https://tools.ietf.org/html/draft-gg-udt-03#page-5>)
#[derive(Clone, PartialEq, Eq)]
pub struct ControlPacket {
	/// The timestamp, relative to the socket start time (wrapping every 2^32 microseconds)
	pub(crate) timestamp: TimeStamp,

	/// The dest socket ID, used for multiplexing
	pub(crate) dest_sockid: SocketId,

	/// The extra data
	pub(crate) control_type: ControlTypes,
}

impl ControlPacket {
	pub(crate) const HEADER_SIZE: usize = super::Packet::HEADER_SIZE.0 as usize;
}

/// The different kind of control packets
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum ControlTypes {
	/// The control packet for initiating connections, type 0x0
	/// Does not use Additional Info
	Handshake(HandshakeControlInfo),

	/// To keep a connection alive
	/// Does not use Additional Info or Control Info, type 0x1
	KeepAlive,

	/// ACK packet, type 0x2
	Ack(Acknowledgement),

	/// NAK packet, type 0x3
	/// Additional Info isn't used
	Nak(CompressedLossList),

	// Congestion warning packet, type 0x4
	CongestionWarning,

	/// Shutdown packet, type 0x5
	Shutdown,

	/// Acknowledgement of Acknowledgement (ACK2) 0x6
	/// Additional Info (the i32) is the ACK sequence number to acknowldege
	Ack2(FullAckSeqNumber),

	/// Drop request, type 0x7
	DropRequest {
		/// The message to drop
		/// Stored in the "addditional info" field of the packet.
		msg_to_drop: MsgNumber,

		/// The range of sequence numbers in the message to drop
		range: RangeInclusive<SeqNumber>,
	},

	// Peer error, type 0x8
	PeerError(u32),

	/// Srt control packets
	/// These use the UDT extension type 0xFF
	Srt(SrtControlPacket),
}

bitflags! {
	/// Used to describe the extension types in the packet
	struct ExtFlags: u16 {
		/// The packet has a handshake extension
		const HS = 0b1;
		/// The packet has a kmreq extension
		const KM = 0b10;
		/// The packet has a config extension (SID or smoother or filter or group)
		const CONFIG = 0b100;
	}
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub(crate) struct HsV5Info {
	/// The advertised key size (`SRTO_PBKEYLEN`), `Unspecified` without one. The key material
	/// carries the size the keys actually have.
	pub key_size: KeySize,

	/// The extension HSReq/HSResp
	pub ext_hs: Option<SrtControlPacket>,

	/// The extension KMREQ/KMRSP
	pub ext_km: Option<SrtControlPacket>,

	/// The SID
	pub sid: Option<String>,

	/// A feature the peer asked for that this crate does not implement, which refuses the
	/// connection. Never serialized.
	pub unsupported: Option<Unsupported>,
}

/// An SRT feature a peer's handshake can ask for that this crate does not implement.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Unsupported {
	/// A congestion controller other than `live`.
	Congestion,
	/// A packet filter, such as FEC.
	Filter,
	/// Connection bonding.
	Group,
}

impl Unsupported {
	/// The reason to refuse it with, matching libsrt's.
	pub(crate) fn reject_reason(self) -> RejectReason {
		match self {
			Unsupported::Congestion => CoreRejectReason::Congestion,
			Unsupported::Filter => CoreRejectReason::Filter,
			Unsupported::Group => CoreRejectReason::Group,
		}
		.into()
	}
}

/// HS-version dependenent data
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum HandshakeVsInfo {
	V4(SocketType),
	V5(HsV5Info),
}

/// The control info for handshake packets
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct HandshakeControlInfo {
	/// The initial sequence number, usually randomly initialized
	pub init_seq_num: SeqNumber,

	/// Max packet size, including UDP/IP headers. 1500 by default
	pub max_segment_size: PacketSize,

	/// Max flow window size, by default 25600
	pub max_flow_size: PacketCount,

	/// Designates where in the handshake process this packet lies
	pub shake_type: ShakeType,

	/// The socket ID that this request is originating from
	pub socket_id: SocketId,

	/// SYN cookie
	///
	/// "generates a cookie value according to the client address and a
	/// secret key and sends it back to the client. The client must then send
	/// back the same cookie to the server."
	pub syn_cookie: i32,

	/// The IP address of the connecting client
	pub peer_addr: IpAddr,

	/// The rest of the data, which is HS version specific
	pub info: HandshakeVsInfo,
}

#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub(crate) struct AckStatistics {
	/// Round trip time+variance
	pub rtt: Rtt,
	/// available buffer, in packets
	pub buffer_available: u32,
	/// receive rate, in packets/sec
	pub packet_receive_rate: Option<u32>,
	/// Estimated Link capacity in packets/sec
	pub estimated_link_capacity: Option<u32>,
	/// Receive rate, in bytes/sec
	pub data_receive_rate: Option<u32>,
}

#[derive(Clone, PartialEq, Eq, Debug, Copy, Ord, PartialOrd, Hash)]
pub(crate) struct FullAckSeqNumber(u32);

/// Data included in a ACK packet. [spec](https://datatracker.ietf.org/doc/html/draft-sharabayko-mops-srt-00#section-3.2.3)
///
/// There are three types of ACK packets:
/// * Full - includes all the fields
/// * Lite - no optional fields
/// * Small - Includes rtt, rtt_variance, and buffer_available
///
/// However, these aren't necessarily clean categories--there may be some
/// amount of overlap so full acks are allowed to have no extra info and short acks
/// are allowed to have all the info
///
/// SeqNumber is the packet sequence number that all packets have been received until (excluding)
///
#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub(crate) enum Acknowledgement {
	Lite(SeqNumber),
	Small(SeqNumber, AckStatistics),
	Full(SeqNumber, AckStatistics, FullAckSeqNumber),
}

#[derive(Clone, Eq, PartialEq, Hash)]
pub(crate) struct CompressedLossList(Vec<u32>);

/// The socket type for a handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SocketType {
	/// A stream socket, 1 when serialized
	Stream = 1,

	/// A datagram socket, 2 when serialied
	Datagram = 2,
}

/// See <https://tools.ietf.org/html/draft-gg-udt-03#page-10>
///
/// More applicably,
///
/// Note: the client-server connection uses:
/// --> INDUCTION (empty)
/// <-- INDUCTION (cookie)
/// --> CONCLUSION (cookie)
/// <-- CONCLUSION (ok)
///
/// The rendezvous HSv4 (legacy):
/// --> WAVEAHAND (effective only if peer is also connecting)
/// <-- CONCLUSION (empty) (consider yourself connected upon reception)
/// --> AGREEMENT (sent as a response for conclusion, requires no response)
///
/// The rendezvous HSv5 (using SRT extensions):
/// --> WAVEAHAND (with cookie)
/// --- (selecting INITIATOR/RESPONDER by cookie contest - comparing one another's cookie)
/// <-- CONCLUSION (without extensions, if RESPONDER, with extensions, if INITIATOR)
/// --> CONCLUSION (with response extensions, if RESPONDER)
/// <-- AGREEMENT (sent exclusively by INITIATOR upon reception of CONCLUSIOn with response extensions)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShakeType {
	/// First handshake exchange in client-server connection
	Induction,

	/// A rendezvous connection, initial connect request, 0
	Waveahand,

	/// A rendezvous connection, response to initial connect request, -1
	/// Also a regular connection client response to the second handshake
	Conclusion,

	/// Final rendezvous check, -2
	Agreement,

	/// Reject
	Rejection(RejectReason),
}

/// Transport-level handshake refusal codes in the 1000–1999 range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CoreRejectReason {
	/// A system operation failed.
	System = 1001,
	/// The peer refused the connection.
	Peer = 1002,
	/// Resource allocation failed.
	Resource = 1003,
	/// The handshake contained invalid data.
	Rogue = 1004,
	/// The listener's pending connection queue is full.
	Backlog = 1005,
	/// An internal protocol implementation error occurred.
	Ipe = 1006,
	/// The socket is closing.
	Close = 1007,
	/// The peer does not meet the minimum protocol version.
	Version = 1008,
	/// Rendezvous cookies collided.
	RdvCookie = 1009,
	/// The passphrase did not unlock the media keys.
	BadSecret = 1010,
	/// Encryption was required or unexpected.
	Unsecure = 1011,
	/// The endpoints disagree on message versus stream delivery.
	MessageApi = 1012,
	/// The congestion control modes are incompatible.
	Congestion = 1013,
	/// The packet filters are incompatible.
	Filter = 1014,
	/// The connection group settings are incompatible.
	Group = 1015,
	/// The handshake timed out.
	Timeout = 1016,
}

/// Application refusal codes in the 2000–2999 range.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerRejectReason {
	/// The service gave no specific reason.
	Fallback = 2000,
	/// The service does not recognize a stream ID key.
	KeyNotSup = 2001,
	/// The requested file path is invalid or missing.
	Filepath = 2002,
	/// The requested virtual host is unknown.
	HostNotFound = 2003,
	/// The request has invalid syntax.
	BadRequest = 2400,
	/// Authentication failed.
	Unauthorized = 2401,
	/// The service is overloaded or the caller exhausted its quota.
	Overload = 2402,
	/// The caller lacks access to the resource.
	Forbidden = 2403,
	/// The requested resource was not found.
	Notfound = 2404,
	/// The requested access mode is unavailable for this resource.
	BadMode = 2405,
	/// The service cannot satisfy the requested parameters or format.
	Unacceptable = 2406,
	/// The resource cannot currently be modified.
	Conflict = 2409,
	/// The service does not support the requested media type.
	NotSupMedia = 2415,
	/// The resource is locked against all access.
	Locked = 2423,
	/// A required session disconnected.
	FailedDepend = 2424,
	/// An unexpected server error occurred.
	InternalServerError = 2500,
	/// The server recognizes the operation but does not implement it.
	Unimplemented = 2501,
	/// The gateway's upstream endpoint rejected the connection.
	Gateway = 2502,
	/// The service is temporarily unavailable.
	Down = 2503,
	/// The service does not support the requested SRT version.
	Version = 2505,
	/// The service lacks storage for the requested archive.
	NoRoom = 2507,
}

/// Handshake refusal code. Conversion rejects values below 1,000.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
	/// Recognized transport refusal.
	Core(CoreRejectReason),
	/// Unknown transport refusal, preserving the numeric code.
	CoreUnrecognized(i32),

	/// Recognized application refusal.
	Server(ServerRejectReason),
	/// Unknown application refusal, preserving the numeric code.
	ServerUnrecognized(i32),

	/// User-defined code of 3,000 or higher.
	User(i32),
}

impl HandshakeVsInfo {
	/// Get the type (V4) or ext flags (V5)
	/// the shake_type is required to decide to encode the magic code
	fn type_flags(&self, shake_type: ShakeType) -> u32 {
		match self {
			HandshakeVsInfo::V4(ty) => *ty as u32,
			HandshakeVsInfo::V5(hs) => {
				// Induction carries the magic code instead of extension flags, and
				// serialize writes no extensions for it.
				if shake_type == ShakeType::Induction {
					return u32::from(SRT_MAGIC_CODE);
				}

				let mut flags = ExtFlags::empty();

				if hs.ext_hs.is_some() {
					flags |= ExtFlags::HS;
				}
				if hs.ext_km.is_some() {
					flags |= ExtFlags::KM;
				}
				if hs.sid.is_some() {
					flags |= ExtFlags::CONFIG;
				}
				// The upper 16 bits are the key size in bytes, shifted right by three.
				(u32::from(hs.key_size.as_raw()) >> 3 << 16) | u32::from(flags.bits())
			}
		}
	}

	/// Get the UDT version
	pub(crate) fn version(&self) -> u32 {
		match self {
			HandshakeVsInfo::V4(_) => 4,
			HandshakeVsInfo::V5 { .. } => 5,
		}
	}
}

impl SocketType {
	/// Turns a u32 into a SocketType. If the u32 wasn't valid (only 1 and 2 are valid), than it returns Err(num)
	pub(crate) fn from_u16(num: u16) -> Result<SocketType, u16> {
		match num {
			1 => Ok(SocketType::Stream),
			2 => Ok(SocketType::Datagram),
			i => Err(i),
		}
	}
}

impl ControlPacket {
	pub(crate) fn parse(buf: &mut impl Buf, is_ipv6: bool) -> Result<ControlPacket, PacketParseError> {
		let control_type = buf.try_get_u16()? << 1 >> 1; // clear first bit

		// get reserved data, which is the last two bytes of the first four bytes
		let reserved = buf.try_get_u16()?;
		let add_info = buf.try_get_u32()?;
		let timestamp = TimeStamp::from_micros(buf.try_get_u32()?);
		let dest_sockid = buf.try_get_u32()?;

		Ok(ControlPacket {
			timestamp,
			dest_sockid: SocketId(dest_sockid),
			// just match against the second byte, as everything is in that
			control_type: ControlTypes::deserialize(control_type, reserved, add_info, buf, is_ipv6)?,
		})
	}

	pub(crate) fn serialize<T: BufMut>(&self, into: &mut T) {
		// first half of first row, the control type and the 1st bit which is a one
		into.put_u16(self.control_type.id_byte() | (0b1 << 15));

		// finish that row, which is reserved
		into.put_u16(self.control_type.reserved());

		// the additonal info line
		into.put_u32(self.control_type.additional_info());

		// timestamp
		into.put_u32(self.timestamp.as_micros());

		// dest sock id
		into.put_u32(self.dest_sockid.0);

		// the rest of the info
		self.control_type.serialize(into);
	}

	pub(crate) fn wire_size(&self) -> usize {
		// 20 bytes IPv4 + 8 bytes of UDP + 16 bytes SRT header.
		Self::HEADER_SIZE
			+ match &self.control_type {
				ControlTypes::Handshake(hs) => hs.serialized_size(),
				ControlTypes::Ack(ack) => ack.serialized_size(),
				ControlTypes::Nak(nak) => nak.0.len() * size_of::<u32>(),
				ControlTypes::DropRequest { .. } => 2 * size_of::<u32>(),
				ControlTypes::Srt(srt) => usize::from(srt.size_words()) * size_of::<u32>(),
				ControlTypes::CongestionWarning
				| ControlTypes::Ack2(_)
				| ControlTypes::Shutdown
				| ControlTypes::KeepAlive
				| ControlTypes::PeerError(_) => 4,
			}
	}
}

impl Debug for ControlPacket {
	fn fmt(&self, f: &mut Formatter) -> Result<(), fmt::Error> {
		write!(
			f,
			"{{{:?} ts={:?} dst={:?}}}",
			self.control_type, self.timestamp, self.dest_sockid,
		)
	}
}

// I definitely don't totally understand this yet.
// Points of interest: handshake.h:wrapFlags
// core.cpp:8176 (processConnectionRequest -> if INDUCTION)
const SRT_MAGIC_CODE: u16 = 0x4A17;

impl ControlTypes {
	pub(crate) fn new_drop_request(msg_to_drop: MsgNumber, drop_range: Range<SeqNumber>) -> Self {
		assert!(!drop_range.is_empty());
		Self::DropRequest {
			msg_to_drop,
			range: RangeInclusive::new(drop_range.start, drop_range.end - 1),
		}
	}

	/// Deserialize a control info
	/// * `packet_type` - The packet ID byte, the second byte in the first row
	/// * `reserved` - the second 16 bytes of the first row, reserved for custom packets
	fn deserialize<T: Buf>(
		packet_type: u16,
		reserved: u16,
		extra_info: u32,
		mut buf: T,
		is_ipv6: bool,
	) -> Result<ControlTypes, PacketParseError> {
		match packet_type {
			0x0 => {
				// Handshake
				// make sure the packet is large enough -- 8 32-bit words, 1 128 (ip)
				if buf.remaining() < 8 * 4 + 16 {
					return Err(PacketParseError::NotEnoughData);
				}

				let udt_version = buf.try_get_i32()?;
				if udt_version != 4 && udt_version != 5 {
					return Err(PacketParseError::BadUdtVersion(udt_version));
				}

				// the second 32 bit word is always socket type under UDT4
				// under SRT HSv5, it is a bit more complex:
				//
				// byte 1-2: the crypto key size, rightshifted by three. For example 0b11 would translate to a crypto size of 24
				//           source: https://github.com/Haivision/srt/blob/4f7f2beb2e1e306111b9b11402049a90cb6d3787/srtcore/handshake.h#L123-L125
				let crypto_size = buf.try_get_u16()? << 3;
				// byte 3-4: the SRT_MAGIC_CODE, to make sure a client is HSv5 or the ExtFlags if this is an induction response
				//           else, this is the extension flags
				//
				// it's ok to only have the lower 16 bits here for the socket type because socket types always have a zero upper 16 bits
				let type_ext_socket_type = buf.try_get_u16()?;

				let init_seq_num = SeqNumber::new_truncate(buf.try_get_u32()?);
				let max_segment_size = PacketSize(buf.try_get_u32()? as u64);
				let max_flow_size = PacketCount(buf.try_get_u32()? as u64);
				let shake_type = match ShakeType::try_from(buf.try_get_i32()?) {
					Ok(ct) => ct,
					Err(err_ct) => return Err(PacketParseError::BadConnectionType(err_ct)),
				};
				let socket_id = SocketId(buf.try_get_u32()?);
				let syn_cookie = buf.try_get_i32()?;

				let peer_addr = if !is_ipv6 {
					let ip = buf.try_get_u32_le()?;
					buf.try_get_u32()?;
					buf.try_get_u32()?;
					buf.try_get_u32()?;
					IpAddr::from(Ipv4Addr::from(ip))
				} else {
					let mut ip_buf = [0u8; 16];
					buf.try_copy_to_slice(&mut ip_buf)?;
					IpAddr::from(Ipv6Addr::from(ip_buf))
				};

				let info = match udt_version {
					4 => HandshakeVsInfo::V4(match SocketType::from_u16(type_ext_socket_type) {
						Ok(t) => t,
						Err(e) => return Err(PacketParseError::BadSocketType(e)),
					}),
					5 => {
						if shake_type == ShakeType::Induction {
							if type_ext_socket_type != SRT_MAGIC_CODE {
								debug!("HSv5 induction response did not have SRT_MAGIC_CODE, which is suspicious")
							}

							HandshakeVsInfo::V5(HsV5Info::default())
						} else {
							// if this is not induction, this is the extension flags
							let extensions = match ExtFlags::from_bits(type_ext_socket_type) {
								Some(i) => i,
								None => {
									debug!("Unnecessary bits in extensions flags: {:b}", type_ext_socket_type);

									ExtFlags::from_bits_truncate(type_ext_socket_type)
								}
							};

							// An unknown size advertises none; the key material says what it is.
							let key_size = KeySize::try_from(crypto_size).unwrap_or_else(|_| {
								debug!("Unrecognized crypto key length: {crypto_size}");
								KeySize::Unspecified
							});
							let mut unsupported = None;
							let mut sid = None;
							let mut ext_hs = None;
							let mut ext_km = None;

							while buf.remaining() >= 4 {
								let pack_type = buf.try_get_u16()?;

								let pack_size_words = buf.try_get_u16()?;
								let pack_size = usize::from(pack_size_words) * 4;

								// As libsrt, a zero command or a block that overruns the packet ends
								// the extensions.
								if pack_type == 0 || buf.remaining() < pack_size {
									break;
								}

								let mut buffer = buf.take(pack_size);
								match pack_type {
									1 | 2 => {
										if !extensions.contains(ExtFlags::HS) {
											debug!(
												"Handshake contains handshake extension type {} without HSREQ flag!",
												pack_type
											);
										}
										if ext_hs.is_some() {
											debug!(
												"Handshake contains multiple handshake extensions, only the last will be applied!"
											);
										}
										ext_hs = Some(SrtControlPacket::parse(pack_type, &mut buffer)?);
									}
									// KMREQ and KMRSP
									3 | 4 => {
										if ext_km.is_some() {
											debug!(
												"Handshake contains multiple key material extensions, only the last will be applied!"
											);
										}
										ext_km = Some(SrtControlPacket::parse(pack_type, &mut buffer)?);
									}
									5 => {
										if !extensions.contains(ExtFlags::CONFIG) {
											debug!(
												"Handshake contains config extension type {} without CONFIG flag!",
												pack_type
											);
										}
										if let SrtControlPacket::StreamId(stream_id) =
											SrtControlPacket::parse(pack_type, &mut buffer)?
										{
											sid = Some(stream_id);
										}
									}
									// Congestion: `live`, the only controller here, is the
									// default a peer may still name.
									6 => {
										let mut name = [0u8; 4];
										if buffer.remaining() != 4 {
											unsupported = Some(Unsupported::Congestion);
										} else {
											buffer.try_copy_to_slice(&mut name)?;
											// `live` as one little-endian word.
											if name != *b"evil" {
												unsupported = Some(Unsupported::Congestion);
											}
										}
									}
									7 => unsupported = Some(Unsupported::Filter),
									8 => unsupported = Some(Unsupported::Group),
									// libsrt skips the blocks it doesn't know.
									_ => debug!("Skipping unknown handshake extension type {pack_type}"),
								}
								// Skip whatever of the extension went unread.
								buffer.advance(buffer.remaining());
								buf = buffer.into_inner();
							}

							if buf.remaining() != 0 {
								debug!("Handshake has data left, but not enough for an extension!");
							}
							if ext_hs.is_none() && extensions.contains(ExtFlags::HS) {
								debug!("Handshake has HSREQ flag, but contains no handshake extensions!");
							}

							HandshakeVsInfo::V5(HsV5Info {
								key_size,
								ext_hs,
								ext_km,
								sid,
								unsupported,
							})
						}
					}
					_ => unreachable!(), // this is already checked for above
				};

				Ok(ControlTypes::Handshake(HandshakeControlInfo {
					init_seq_num,
					max_segment_size,
					max_flow_size,
					shake_type,
					socket_id,
					syn_cookie,
					peer_addr,
					info,
				}))
			}
			0x1 => {
				// discard the "unused" packet field, if it exists
				if buf.remaining() >= 4 {
					buf.try_get_u32()?;
				}
				Ok(ControlTypes::KeepAlive)
			}
			0x2 => {
				// ACK

				// make sure there are enough bytes -- only one required field
				if buf.remaining() < 4 {
					return Err(PacketParseError::NotEnoughData);
				}

				// read control info
				let ack_number = SeqNumber::new_truncate(buf.try_get_u32()?);
				let full_ack_seq_number = FullAckSeqNumber::new(extra_info);

				let ack = if buf.remaining() < 3 * size_of::<u32>() {
					Acknowledgement::Lite(ack_number)
				} else {
					// short/full
					let (mean, variance) = (buf.try_get_i32()?, buf.try_get_i32()?);
					let rtt = Rtt::new(TimeSpan::from_micros(mean), TimeSpan::from_micros(variance))
						.ok_or(PacketParseError::NegativeRtt { mean, variance })?;
					let buffer_available = buf.try_get_u32()?;

					let packet_receive_rate = (buf.remaining() >= size_of::<u32>()).then(|| buf.get_u32());
					let estimated_link_capacity = (buf.remaining() >= size_of::<u32>()).then(|| buf.get_u32());
					let data_receive_rate = (buf.remaining() >= size_of::<u32>()).then(|| buf.get_u32());

					let stats = AckStatistics {
						rtt,
						buffer_available,
						packet_receive_rate,
						estimated_link_capacity,
						data_receive_rate,
					};

					match full_ack_seq_number {
						None => Acknowledgement::Small(ack_number, stats),
						Some(full_ack) => Acknowledgement::Full(ack_number, stats, full_ack),
					}
				};
				Ok(ControlTypes::Ack(ack))
			}
			0x3 => {
				// NAK

				let mut loss_info = Vec::new();
				while buf.remaining() >= 4 {
					loss_info.push(buf.try_get_u32()?);
				}

				Ok(ControlTypes::Nak(CompressedLossList(loss_info)))
			}
			0x4 => {
				if buf.remaining() >= 4 {
					buf.try_get_u32()?; // discard "unused" packet field
				}
				Ok(ControlTypes::CongestionWarning)
			}
			0x5 => {
				if buf.remaining() >= 4 {
					buf.try_get_u32()?; // discard "unused" packet field
				}
				Ok(ControlTypes::Shutdown)
			}
			0x6 => {
				// ACK2
				if buf.remaining() >= 4 {
					buf.try_get_u32()?; // discard "unused" packet field
				}
				if let Some(ack_seq_no) = FullAckSeqNumber::new(extra_info) {
					Ok(ControlTypes::Ack2(ack_seq_no))
				} else {
					Err(PacketParseError::ZeroAckSequenceNumber)
				}
			}
			0x7 => {
				// Drop request
				if buf.remaining() < 2 * 4 {
					return Err(PacketParseError::NotEnoughData);
				}

				let start = SeqNumber::new_truncate(buf.try_get_u32()?);
				let end = SeqNumber::new_truncate(buf.try_get_u32()?);

				Ok(ControlTypes::DropRequest {
					msg_to_drop: MsgNumber::new_truncate(extra_info), // cast is safe, just reinterpret
					range: RangeInclusive::new(start, end),
				})
			}
			0x8 => {
				// Peer error
				if buf.remaining() >= 4 {
					buf.try_get_u32()?; // discard "unused" packet field
				}
				Ok(ControlTypes::PeerError(extra_info))
			}
			0x7FFF => {
				// Srt
				Ok(ControlTypes::Srt(SrtControlPacket::parse(reserved, &mut buf)?))
			}
			x => Err(PacketParseError::BadControlType(x)),
		}
	}

	fn id_byte(&self) -> u16 {
		match *self {
			ControlTypes::Handshake(_) => 0x0,
			ControlTypes::KeepAlive => 0x1,
			ControlTypes::Ack { .. } => 0x2,
			ControlTypes::Nak(_) => 0x3,
			ControlTypes::CongestionWarning => 0x4,
			ControlTypes::Shutdown => 0x5,
			ControlTypes::Ack2(_) => 0x6,
			ControlTypes::DropRequest { .. } => 0x7,
			ControlTypes::PeerError(_) => 0x8,
			ControlTypes::Srt(_) => 0x7FFF,
		}
	}

	fn additional_info(&self) -> u32 {
		match self {
			// These types have additional info
			ControlTypes::DropRequest { msg_to_drop, .. } => msg_to_drop.as_raw(),
			ControlTypes::Ack2(a) | ControlTypes::Ack(Acknowledgement::Full(_, _, a)) => (*a).into(),
			ControlTypes::PeerError(err) => *err,
			// These do not, just use zero
			ControlTypes::Ack(_)
			| ControlTypes::Handshake(_)
			| ControlTypes::KeepAlive
			| ControlTypes::Nak(_)
			| ControlTypes::CongestionWarning
			| ControlTypes::Shutdown
			| ControlTypes::Srt(_) => 0,
		}
	}

	fn reserved(&self) -> u16 {
		match self {
			ControlTypes::Srt(srt) => srt.type_id(),
			_ => 0,
		}
	}

	fn serialize<T: BufMut>(&self, into: &mut T) {
		match self {
			ControlTypes::Handshake(c) => c.serialize(into),
			ControlTypes::Ack(ack) => ack.serialize(into),
			ControlTypes::Nak(n) => {
				for loss in n.iter_compressed() {
					into.put_u32(loss);
				}
			}
			ControlTypes::DropRequest { msg_to_drop: _, range } => {
				into.put_u32(range.start().as_raw());
				into.put_u32(range.end().as_raw());
			}
			ControlTypes::CongestionWarning
			| ControlTypes::Ack2(_)
			| ControlTypes::Shutdown
			| ControlTypes::KeepAlive
			| ControlTypes::PeerError(_) => {
				// The reference implementation appends one (4 byte) word at the end of these packets, which wireshark labels as 'Unused'
				// I have no idea why, but wireshark reports it as a "malformed packet" without it. For the record,
				// this is NOT in the UDT specification. I wonder if this was carried over from the original UDT implementation.
				// https://github.com/Haivision/srt/blob/86013826b5e0c4d8e531cf18a30c6ad4b16c1b3b/srtcore/packet.cpp#L309
				into.put_u32(0x0);
			}
			ControlTypes::Srt(srt) => {
				srt.serialize(into);
			}
		};
	}
}

impl Debug for ControlTypes {
	fn fmt(&self, f: &mut Formatter) -> Result<(), fmt::Error> {
		match self {
			ControlTypes::Handshake(hs) => write!(f, "{hs:?}"),
			ControlTypes::KeepAlive => write!(f, "KeepAlive"),
			ControlTypes::Ack(aci) => write!(f, "{aci:?}"),
			ControlTypes::Nak(nak) => {
				write!(f, "Nak({nak:?})")
			}
			ControlTypes::CongestionWarning => write!(f, "CongestionWarning"),
			ControlTypes::Shutdown => write!(f, "Shutdown"),
			ControlTypes::Ack2(ackno) => write!(f, "Ack2({})", ackno.0),
			ControlTypes::DropRequest { msg_to_drop, range } => {
				write!(f, "DropReq(msg={msg_to_drop} {range:?})")
			}
			ControlTypes::PeerError(e) => write!(f, "PeerError({e})"),
			ControlTypes::Srt(srt) => write!(f, "{srt:?}"),
		}
	}
}

impl CompressedLossList {
	pub(crate) fn try_from_iter(iter: impl Iterator<Item = SeqNumber>) -> Option<CompressedLossList> {
		let loss_list = compress_loss_list(iter).collect::<Vec<_>>();
		if loss_list.is_empty() {
			None
		} else {
			Some(CompressedLossList(loss_list))
		}
	}

	pub(crate) fn try_from_range(r: Range<SeqNumber>) -> Option<CompressedLossList> {
		if r.is_empty() {
			None
		} else if r.start + 1 == r.end {
			Some(CompressedLossList(vec![r.start.as_raw()]))
		} else {
			Some(CompressedLossList(vec![
				(1 << 31) | r.start.as_raw(),
				(r.end - 1).as_raw(),
			]))
		}
	}

	/// The loss list of consecutive `ranges`, each an entry or a two-entry range.
	pub(crate) fn try_from_ranges(ranges: impl IntoIterator<Item = Range<SeqNumber>>) -> Option<CompressedLossList> {
		let list: Vec<u32> = ranges
			.into_iter()
			.filter_map(Self::try_from_range)
			.flat_map(|range| range.0)
			.collect();
		(!list.is_empty()).then_some(CompressedLossList(list))
	}

	pub(crate) fn iter_compressed(&self) -> impl Iterator<Item = u32> + '_ {
		self.0.iter().copied()
	}

	/// The losses as inclusive `(first, last)` ranges, without expanding them.
	///
	/// A range whose last number is not after its first, or whose end is missing, counts
	/// as its first number alone.
	pub(crate) fn iter_ranges(&self) -> impl Iterator<Item = (SeqNumber, SeqNumber)> + '_ {
		let mut entries = self.0.iter().copied();
		std::iter::from_fn(move || {
			let entry = entries.next()?;
			let first = SeqNumber::new_truncate(entry & !(1 << 31));
			if entry & (1 << 31) == 0 {
				return Some((first, first));
			}
			let last = entries.next().map(SeqNumber::new_truncate).filter(|last| *last > first);
			Some((first, last.unwrap_or(first)))
		})
	}
}

impl FromIterator<SeqNumber> for CompressedLossList {
	fn from_iter<T: IntoIterator<Item = SeqNumber>>(iter: T) -> Self {
		Self::try_from_iter(iter.into_iter()).unwrap()
	}
}

impl<'a> FromIterator<&'a SeqNumber> for CompressedLossList {
	fn from_iter<T: IntoIterator<Item = &'a SeqNumber>>(iter: T) -> Self {
		Self::try_from_iter(iter.into_iter().copied()).unwrap()
	}
}

impl From<Range<SeqNumber>> for CompressedLossList {
	fn from(range: Range<SeqNumber>) -> Self {
		Self::try_from_range(range).unwrap()
	}
}

impl Debug for CompressedLossList {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		for (first, last) in self.iter_ranges() {
			if first == last {
				write!(f, "{first},")?;
			} else {
				write!(f, "{first}..={last},")?;
			}
		}
		Ok(())
	}
}

impl FullAckSeqNumber {
	pub(crate) const INITIAL: FullAckSeqNumber = FullAckSeqNumber(1);

	pub(crate) fn new(raw: u32) -> Option<FullAckSeqNumber> {
		if raw == 0 { None } else { Some(FullAckSeqNumber(raw)) }
	}
}

impl From<FullAckSeqNumber> for u32 {
	fn from(u: FullAckSeqNumber) -> Self {
		u.0
	}
}

impl Add<u32> for FullAckSeqNumber {
	type Output = FullAckSeqNumber;

	fn add(self, rhs: u32) -> Self::Output {
		// Full ACK sequence numbers use 1..=u32::MAX; zero denotes a light ACK.
		let index = u64::from(self.0 - 1) + u64::from(rhs);
		FullAckSeqNumber((index % u64::from(u32::MAX)) as u32 + 1)
	}
}

impl Sub<FullAckSeqNumber> for FullAckSeqNumber {
	type Output = usize;

	fn sub(self, rhs: FullAckSeqNumber) -> Self::Output {
		if self.0 >= rhs.0 {
			(self.0 - rhs.0) as usize
		} else {
			(u32::MAX - (rhs.0 - self.0)) as usize
		}
	}
}

impl Acknowledgement {
	pub(crate) fn ack_number(&self) -> SeqNumber {
		match self {
			Acknowledgement::Lite(seq_number)
			| Acknowledgement::Small(seq_number, _)
			| Acknowledgement::Full(seq_number, _, _) => *seq_number,
		}
	}

	pub(crate) fn full_ack_seq_number(&self) -> Option<FullAckSeqNumber> {
		match self {
			Acknowledgement::Full(_, _, full_ack_seq_number) => Some(*full_ack_seq_number),
			Acknowledgement::Lite(_) | Acknowledgement::Small(_, _) => None,
		}
	}

	pub(crate) fn rtt(&self) -> Option<Rtt> {
		match self {
			Acknowledgement::Full(_, stats, _) | Acknowledgement::Small(_, stats) => Some(stats.rtt),
			Acknowledgement::Lite(_) => None,
		}
	}

	pub(crate) fn statistics(&self) -> Option<&AckStatistics> {
		match self {
			Acknowledgement::Small(_, stats) | Acknowledgement::Full(_, stats, _) => Some(stats),
			Acknowledgement::Lite(_) => None,
		}
	}

	pub(crate) fn serialize(&self, into: &mut impl BufMut) {
		into.put_u32(self.ack_number().as_raw());
		if let Some(stats) = self.statistics() {
			into.put_i32(stats.rtt.mean().as_micros());
			into.put_i32(stats.rtt.variance().as_micros());
			into.put_u32(stats.buffer_available);

			// Make sure fields are always in the right order
			// Would rather not transmit than transmit incorrectly
			if let Some(prr) = stats.packet_receive_rate {
				into.put_u32(prr);
				if let Some(elc) = stats.estimated_link_capacity {
					into.put_u32(elc);
					if let Some(drr) = stats.data_receive_rate {
						into.put_u32(drr);
					}
				}
			}
		}
	}

	fn serialized_size(&self) -> usize {
		size_of::<u32>() // ack number
            + self.statistics().map(AckStatistics::serialized_size).unwrap_or(0)
	}
}

impl Debug for HandshakeControlInfo {
	fn fmt(&self, f: &mut Formatter) -> Result<(), fmt::Error> {
		write!(f, "HS {:?} from={:?} {:?}", self.shake_type, self.socket_id, self.info)
	}
}

impl Debug for HandshakeVsInfo {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self {
			HandshakeVsInfo::V4(stype) => write!(f, "UDT: {stype:?}"),
			HandshakeVsInfo::V5(hs) => {
				write!(f, "SRT: crypto={:?}", hs.key_size)?;
				if let Some(pack) = &hs.ext_hs {
					write!(f, " hs={pack:?}")?;
				}
				if let Some(pack) = &hs.ext_km {
					write!(f, " km={pack:?}")?;
				}
				if let Some(sid) = &hs.sid {
					write!(f, " sid={sid:?}")?;
				}
				if let Some(unsupported) = &hs.unsupported {
					write!(f, " unsupported={unsupported:?}")?;
				}
				Ok(())
			}
		}
	}
}

impl TryFrom<i32> for ShakeType {
	/// Turns an i32 into a `ConnectionType`, returning Err(num) if no valid one was passed.
	type Error = i32;
	fn try_from(value: i32) -> Result<Self, Self::Error> {
		match value {
			1 => Ok(ShakeType::Induction),
			0 => Ok(ShakeType::Waveahand),
			-1 => Ok(ShakeType::Conclusion),
			-2 => Ok(ShakeType::Agreement),
			i if i < 1000 => Err(i), // not a basic type and not a rejection code
			i => Ok(ShakeType::Rejection(RejectReason::try_from(i).unwrap())), // unwrap is safe--will always be >= 1000
		}
	}
}

impl From<ShakeType> for i32 {
	fn from(st: ShakeType) -> i32 {
		match st {
			ShakeType::Induction => 1,
			ShakeType::Waveahand => 0,
			ShakeType::Conclusion => -1,
			ShakeType::Agreement => -2,
			ShakeType::Rejection(rej) => rej.into(),
		}
	}
}

/// Returns error if value < 1000
impl TryFrom<i32> for RejectReason {
	type Error = i32;
	fn try_from(value: i32) -> Result<Self, Self::Error> {
		match value {
			v if v < 1000 => Err(v),
			v if v < 2000 => Ok(match CoreRejectReason::try_from(v) {
				Ok(rr) => RejectReason::Core(rr),
				Err(rr) => RejectReason::CoreUnrecognized(rr),
			}),
			v if v < 3000 => Ok(match ServerRejectReason::try_from(v) {
				Ok(rr) => RejectReason::Server(rr),
				Err(rr) => RejectReason::ServerUnrecognized(rr),
			}),
			v => Ok(RejectReason::User(v)),
		}
	}
}

impl From<RejectReason> for i32 {
	fn from(rr: RejectReason) -> i32 {
		match rr {
			RejectReason::Core(c) => c.into(),
			RejectReason::CoreUnrecognized(c) => c,
			RejectReason::Server(s) => s.into(),
			RejectReason::ServerUnrecognized(s) => s,
			RejectReason::User(u) => u,
		}
	}
}

impl Display for RejectReason {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self {
			RejectReason::Core(c) => write!(f, "{c}"),
			RejectReason::CoreUnrecognized(c) => write!(f, "Unrecognized core error: {c}"),
			RejectReason::Server(s) => write!(f, "{s}"),
			RejectReason::ServerUnrecognized(s) => write!(f, "Unrecognized server error: {s}"),
			RejectReason::User(u) => write!(f, "User error: {u}"),
		}
	}
}

impl From<CoreRejectReason> for RejectReason {
	fn from(rr: CoreRejectReason) -> RejectReason {
		RejectReason::Core(rr)
	}
}

impl TryFrom<i32> for CoreRejectReason {
	type Error = i32;
	fn try_from(value: i32) -> Result<Self, Self::Error> {
		use CoreRejectReason::*;
		Ok(match value {
			1001 => System,
			1002 => Peer,
			1003 => Resource,
			1004 => Rogue,
			1005 => Backlog,
			1006 => Ipe,
			1007 => Close,
			1008 => Version,
			1009 => RdvCookie,
			1010 => BadSecret,
			1011 => Unsecure,
			1012 => MessageApi,
			1013 => Congestion,
			1014 => Filter,
			1015 => Group,
			1016 => Timeout,
			other => return Err(other),
		})
	}
}

impl From<CoreRejectReason> for i32 {
	fn from(rr: CoreRejectReason) -> i32 {
		rr as i32
	}
}

impl Display for CoreRejectReason {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self {
			CoreRejectReason::System => write!(f, "broken due to system function error"),
			CoreRejectReason::Peer => write!(f, "connection was rejected by peer"),
			CoreRejectReason::Resource => write!(f, "internal problem with resource allocation"),
			CoreRejectReason::Rogue => write!(f, "incorrect data in handshake messages"),
			CoreRejectReason::Backlog => write!(f, "listener's backlog exceeded"),
			CoreRejectReason::Ipe => write!(f, "internal program error"),
			CoreRejectReason::Close => write!(f, "socket is closing"),
			CoreRejectReason::Version => {
				write!(f, "peer is older version than agent's minimum set")
			}
			CoreRejectReason::RdvCookie => write!(f, "rendezvous cookie collision"),
			CoreRejectReason::BadSecret => write!(f, "wrong password"),
			CoreRejectReason::Unsecure => write!(f, "password required or unexpected"),
			CoreRejectReason::MessageApi => write!(f, "streamapi/messageapi collision"),
			CoreRejectReason::Congestion => write!(f, "incompatible congestion-controller type"),
			CoreRejectReason::Filter => write!(f, "incompatible packet filter"),
			CoreRejectReason::Group => write!(f, "incompatible group"),
			CoreRejectReason::Timeout => write!(f, "connection timeout"),
		}
	}
}

impl From<ServerRejectReason> for RejectReason {
	fn from(rr: ServerRejectReason) -> RejectReason {
		RejectReason::Server(rr)
	}
}

impl TryFrom<i32> for ServerRejectReason {
	type Error = i32;
	fn try_from(value: i32) -> Result<Self, Self::Error> {
		Ok(match value {
			2000 => ServerRejectReason::Fallback,
			2001 => ServerRejectReason::KeyNotSup,
			2002 => ServerRejectReason::Filepath,
			2003 => ServerRejectReason::HostNotFound,
			2400 => ServerRejectReason::BadRequest,
			2401 => ServerRejectReason::Unauthorized,
			2402 => ServerRejectReason::Overload,
			2403 => ServerRejectReason::Forbidden,
			2404 => ServerRejectReason::Notfound,
			2405 => ServerRejectReason::BadMode,
			2406 => ServerRejectReason::Unacceptable,
			2409 => ServerRejectReason::Conflict,
			2415 => ServerRejectReason::NotSupMedia,
			2423 => ServerRejectReason::Locked,
			2424 => ServerRejectReason::FailedDepend,
			2500 => ServerRejectReason::InternalServerError,
			2501 => ServerRejectReason::Unimplemented,
			2502 => ServerRejectReason::Gateway,
			2503 => ServerRejectReason::Down,
			2505 => ServerRejectReason::Version,
			2507 => ServerRejectReason::NoRoom,
			unrecog => return Err(unrecog),
		})
	}
}

impl From<ServerRejectReason> for i32 {
	fn from(rr: ServerRejectReason) -> i32 {
		rr as i32
	}
}

impl Display for ServerRejectReason {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			ServerRejectReason::Fallback => write!(
				f,
				"the application wants to report some problem, but can't precisely specify it"
			),
			ServerRejectReason::KeyNotSup => write!(
				f,
				"The key used in the StreamID keyed string is not supported by the service"
			),
			ServerRejectReason::Filepath => write!(
				f,
				"The resource type designates a file and the path is either wrong syntax or not found"
			),
			ServerRejectReason::HostNotFound => {
				write!(f, "The `h` host specification was not recognized by the service")
			}
			ServerRejectReason::BadRequest => write!(
				f,
				"General syntax error in the SocketID specification (also a fallback code for undefined cases)"
			),
			ServerRejectReason::Unauthorized => write!(
				f,
				"Authentication failed, provided that the user was correctly identified and access to the required resource would be granted"
			),
			ServerRejectReason::Overload => write!(
				f,
				"The server is too heavily loaded, or you have exceeded credits for accessing the service and the resource"
			),
			ServerRejectReason::Forbidden => write!(f, "Access denied to the resource by any kind of reason"),
			ServerRejectReason::Notfound => write!(f, "Resource not found at this time"),
			ServerRejectReason::BadMode => write!(
				f,
				"The mode specified in `m` key in StreamID is not supported for this request"
			),
			ServerRejectReason::Unacceptable => write!(
				f,
				"The requested parameters specified in SocketID cannot be satisfied for the requested resource. Also when m=publish and the data format is not acceptable"
			),
			ServerRejectReason::Conflict => write!(
				f,
				"The resource being accessed is already locked for modification. This is in case of m=publish and the specified resource is currently read-only"
			),
			ServerRejectReason::NotSupMedia => write!(
				f,
				"The media type is not supported by the application. This is the `t` key that specifies the media type as stream, file and auth, possibly extended by the application"
			),
			ServerRejectReason::Locked => write!(f, "The resource being accessed is locked for any access"),
			ServerRejectReason::FailedDepend => write!(
				f,
				"The request failed because it specified a dependent session ID that has been disconnected"
			),
			ServerRejectReason::InternalServerError => write!(f, "Unexpected internal server error"),
			ServerRejectReason::Unimplemented => write!(
				f,
				"The request was recognized, but the current version doesn't support it (unimplemented)"
			),
			ServerRejectReason::Gateway => write!(
				f,
				"The server acts as a gateway and the target endpoint rejected the connection"
			),
			ServerRejectReason::Down => write!(
				f,
				"The service has been temporarily taken over by a stub reporting this error. The real service can be down for maintenance or crashed"
			),
			ServerRejectReason::Version => write!(
				f,
				"SRT version not supported. This might be either unsupported backward compatibility, or an upper value of a version"
			),
			ServerRejectReason::NoRoom => write!(
				f,
				"The data stream cannot be archived due to lacking storage space. This is in case when the request type was to send a file or the live stream to be archived"
			),
		}
	}
}

impl HandshakeControlInfo {
	fn serialized_size(&self) -> usize {
		// Eight words of version, flags, and the like, then the 16-byte peer address.
		const FIXED: usize = 8 * 4 + 16;
		let extensions = match &self.info {
			HandshakeVsInfo::V4(_) => 0,
			HandshakeVsInfo::V5(_) if self.shake_type == ShakeType::Induction => 0,
			HandshakeVsInfo::V5(info) => {
				let hs = info
					.ext_hs
					.as_ref()
					.map_or(0, |hs| 4 + usize::from(hs.size_words()) * 4);
				let km = info
					.ext_km
					.as_ref()
					.map_or(0, |km| 4 + usize::from(km.size_words()) * 4);
				let sid = info.sid.as_ref().map_or(0, |sid| 4 + sid.len().div_ceil(4) * 4);
				hs + km + sid
			}
		};
		FIXED + extensions
	}

	fn serialize(&self, into: &mut impl BufMut) {
		into.put_u32(self.info.version());
		into.put_u32(self.info.type_flags(self.shake_type));
		into.put_u32(self.init_seq_num.as_raw());
		into.put_u32(self.max_segment_size.0 as u32);
		into.put_u32(self.max_flow_size.0 as u32);
		into.put_i32(self.shake_type.into());
		into.put_u32(self.socket_id.0);
		into.put_i32(self.syn_cookie);

		match self.peer_addr {
			IpAddr::V4(four) => {
				let v = u32::from(four);
				into.put_u32_le(v);

				// the data structure reuiqres enough space for an ipv6, so pad the end with 16 - 4 = 12 bytes
				into.put(&[0; 12][..]);
			}
			IpAddr::V6(six) => {
				let v = u128::from(six);

				into.put_u128(v);
			}
		}

		// Serialize extensions, which an induction never carries (see `type_flags`).
		if let HandshakeVsInfo::V5(hs) = &self.info
			&& self.shake_type != ShakeType::Induction
		{
			for ext in [&hs.ext_hs, &hs.ext_km, &hs.sid.clone().map(SrtControlPacket::StreamId)]
				.into_iter()
				.filter_map(|s| s.as_ref())
			{
				into.put_u16(ext.type_id());
				// put the size in 32-bit integers
				into.put_u16(ext.size_words());
				ext.serialize(into);
			}
		}
	}
}

impl AckStatistics {
	fn serialized_size(&self) -> usize {
		size_of::<u32>()
			* (3 + match self {
				Self {
					packet_receive_rate: None,
					..
				} => 0,
				Self {
					estimated_link_capacity: None,
					..
				} => 1,
				Self {
					data_receive_rate: None,
					..
				} => 2,
				_ => 3,
			})
	}
}

#[cfg(test)]
mod test;
