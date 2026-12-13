use super::chunk_header::{ChunkHeader, ChunkHeaderFormat};
use crate::chunk_io::ChunkSerializationError;
use crate::messages::{MessagePayload, RtmpMessage};
use crate::time::RtmpTimestamp;

const INITIAL_MAX_CHUNK_SIZE: u32 = 128;
const MAX_INITIAL_TIMESTAMP: u32 = 16777215;
const MAX_MESSAGE_LENGTH: usize = 16777215;
/// Outbound messages use chunk stream IDs `FIRST_CSID..FIRST_CSID + CSIDS`.
const FIRST_CSID: u8 = 2;
const CSIDS: usize = 5;
/// A one-byte basic header, an 11-byte type 0 header, and an extended timestamp.
const MAX_HEADER_LENGTH: usize = 16;
/// A type 3 continuation's basic header and extended timestamp.
const MAX_CONTINUATION_HEADER_LENGTH: usize = 5;

/// An outbound data packet containing the at least one RTMP chunk with a single RTMP message.
/// The packet can be flagged as droppable because video and audio packets may be allowed to be
/// dropped if there is not enough bandwidth for the current bitrate.  This allows live video
/// to be kept in real time and to prevent getting backed up when redistributing live video when
/// the network conditions don't allow the current bitrate.
#[derive(Debug, PartialEq)]
pub struct Packet {
	/// The serialized chunks, ready to write to the peer in order.
	pub bytes: Vec<u8>,
	/// The caller may skip this packet under backpressure without corrupting later chunks,
	/// as set by [`ChunkSerializer::serialize`].
	pub can_be_dropped: bool,
}

/// Allows serializing RTMP messages into RTMP chunks.
///
/// Due to the nature of the RTMP chunking protocol, the same serializer should be used
/// for all messages that need to be sent to the same peer.
pub struct ChunkSerializer {
	previous_headers: [Option<ChunkHeader>; CSIDS],
	max_chunk_size: u32,
}

impl Default for ChunkSerializer {
	fn default() -> Self {
		Self::new()
	}
}

impl ChunkSerializer {
	/// Creates a new `ChunkSerializer`.
	///
	/// By default (per the RTMP specification) the serializer will break any message into RTMP
	/// chunks with a max size of 128.  To change this amount a call to `set_max_chunk_size()` is
	/// required.
	pub fn new() -> ChunkSerializer {
		ChunkSerializer {
			max_chunk_size: INITIAL_MAX_CHUNK_SIZE,
			previous_headers: Default::default(),
		}
	}

	/// Changes the maximum amount of bytes from RTMP messages that can be in a single RTMP chunk.
	///
	/// Changing the maximum chunk size requires notifying the receiver of the change, as it will
	/// affect every chunk you send out from here on out.  Therefore, when this method is called
	/// we automatically serialize a `SetChunkSize` RTMP message to be sent to the peer.  This
	/// packet *must* be sent and cannot be ignored.
	pub fn set_max_chunk_size(
		&mut self,
		new_size: u32,
		time: RtmpTimestamp,
	) -> Result<Packet, ChunkSerializationError> {
		// Zero would never advance through a payload, splitting it into empty chunks forever.
		if !(1..=super::MAX_CHUNK_SIZE).contains(&new_size) {
			return Err(ChunkSerializationError::InvalidMaxChunkSize {
				attempted_chunk_size: new_size,
			});
		}

		let set_chunk_size_message = RtmpMessage::SetChunkSize { size: new_size };
		let message_payload = MessagePayload::from_rtmp_message(set_chunk_size_message, time, 0)?;
		let packet = self.serialize(&message_payload, true, false)?;

		self.max_chunk_size = new_size;
		Ok(packet)
	}

	/// Turns an RTMP message payload into binary data (representing RTMP chunks) that can be
	/// sent over the network.
	///
	/// The RTMP chunk format has a basic form of header compression it utilizes.  If a chunk
	/// is sent with some header information, and the next chunk to be generated has a lot of
	/// similar header information, than the subsequent chunk can ommit some information and flag
	/// itself as requiring information from the previous chunk.
	///
	/// This compression can be bypassed for the message's first chunk by setting
	/// `force_uncompressed` to `true`; continuation chunks are always type 3.  This is
	/// required in certain circumstances, as some encoders or video players require the initial
	/// RTMP messages (after the handshake) to always be type 0 chunks (uncompressed).  The reason
	/// for this is unclear, but in these circumstances the clients or servers will not work
	/// properly without it.
	///
	/// If the message to be serialized is a video or audio data message, and it's not a a/v header,
	/// then it can be safe to set `can_be_dropped` to `true`.  This will mark the packet so that
	/// the network transport mechanisms can make a decision if the packet should be dropped (if
	/// there's not enough bandwidth to keep the stream in real time) or if it should be enqueued
	/// even if backlogged.   Setting this to `true` makes sure that if the packet is dropped that
	/// the receiver will not have deserialization problems on any subsequent RTMP chunks.
	pub fn serialize(
		&mut self,
		message: &MessagePayload,
		force_uncompressed: bool,
		can_be_dropped: bool,
	) -> Result<Packet, ChunkSerializationError> {
		if message.data.len() > MAX_MESSAGE_LENGTH {
			return Err(ChunkSerializationError::MessageTooLong {
				size: message.data.len(),
			});
		}

		let max_chunk_size = self.max_chunk_size as usize;
		let continuations = message.data.len().saturating_sub(1) / max_chunk_size;
		let capacity = message.data.len() + MAX_HEADER_LENGTH + continuations * MAX_CONTINUATION_HEADER_LENGTH;
		let mut bytes = Vec::with_capacity(capacity);

		let csid = get_csid_for_message_type(message.type_id);
		let mut chunks = message.data.chunks(max_chunk_size);
		// Even a message with an empty body needs its first header.
		let first = chunks.next().unwrap_or_default();
		let header = self.write_first_header(&mut bytes, csid, force_uncompressed, message, can_be_dropped);
		bytes.extend_from_slice(first);
		for chunk in chunks {
			//  https://github.com/melpon/rfc/blob/master/rtmp.md#53124-type-3
			//  Continued chunks use type 3 and repeat any extended timestamp.
			bytes.push(((ChunkHeaderFormat::Empty as u8) << 6) | csid);
			if header.timestamp_field >= MAX_INITIAL_TIMESTAMP {
				bytes.extend_from_slice(&header.timestamp_field.to_be_bytes());
			}
			bytes.extend_from_slice(chunk);
		}
		debug_assert_eq!(bytes.capacity(), capacity, "the preallocation fit every header");
		self.previous_headers[usize::from(csid - FIRST_CSID)] = Some(header);

		Ok(Packet { bytes, can_be_dropped })
	}

	/// Writes the header of a message's first chunk, compressed against the previous message
	/// on its chunk stream, and returns it for the continuations and the next message.
	fn write_first_header(
		&self,
		bytes: &mut Vec<u8>,
		csid: u8,
		force_uncompressed: bool,
		message: &MessagePayload,
		can_be_dropped: bool,
	) -> ChunkHeader {
		let mut header = ChunkHeader {
			chunk_stream_id: u32::from(csid),
			timestamp: message.timestamp,
			timestamp_field: message.timestamp.value,
			message_type_id: message.type_id,
			message_stream_id: message.message_stream_id,
			message_length: message.data.len() as u32,
			can_be_dropped,
		};

		let previous = &self.previous_headers[usize::from(csid - FIRST_CSID)];
		let header_format = match previous {
			Some(previous) if !force_uncompressed && !previous.can_be_dropped => {
				// A droppable previous packet may never reach the peer, so only compress
				// against one that will.
				let delta = (header.timestamp - previous.timestamp).value;
				let format = get_header_format(&header, delta, previous);
				if format != ChunkHeaderFormat::Full {
					header.timestamp_field = delta;
				}
				format
			}
			_ => ChunkHeaderFormat::Full,
		};

		// Our outbound CSIDs (2 through 6) fit in a one-byte basic header.
		bytes.push(((header_format as u8) << 6) | csid);
		if header_format != ChunkHeaderFormat::Empty {
			let timestamp = header.timestamp_field.min(MAX_INITIAL_TIMESTAMP);
			bytes.extend_from_slice(&timestamp.to_be_bytes()[1..]);
		}
		if matches!(
			header_format,
			ChunkHeaderFormat::Full | ChunkHeaderFormat::TimeDeltaWithoutMessageStreamId
		) {
			bytes.extend_from_slice(&header.message_length.to_be_bytes()[1..]);
			bytes.push(header.message_type_id);
		}
		if header_format == ChunkHeaderFormat::Full {
			bytes.extend_from_slice(&header.message_stream_id.to_le_bytes());
		}
		if header.timestamp_field >= MAX_INITIAL_TIMESTAMP {
			bytes.extend_from_slice(&header.timestamp_field.to_be_bytes());
		}
		header
	}
}

fn get_csid_for_message_type(message_type_id: u8) -> u8 {
	// Naive resolution, purpose (afaik) is to allow repeated messages
	// to utilize header compression by spreading them across chunk streams
	match message_type_id {
		1..=6 => 2,
		18 | 19 => 3,
		9 => 4,
		8 => 5,
		_ => 6,
	}
}

fn get_header_format(current_header: &ChunkHeader, delta: u32, previous_header: &ChunkHeader) -> ChunkHeaderFormat {
	if current_header.message_stream_id != previous_header.message_stream_id {
		return ChunkHeaderFormat::Full;
	}

	if current_header.message_type_id != previous_header.message_type_id
		|| current_header.message_length != previous_header.message_length
	{
		return ChunkHeaderFormat::TimeDeltaWithoutMessageStreamId;
	}

	if delta != previous_header.timestamp_field {
		return ChunkHeaderFormat::TimeDeltaOnly;
	}

	ChunkHeaderFormat::Empty
}

#[cfg(test)]
mod test;
