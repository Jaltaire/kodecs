use super::chunk_header::{ChunkHeader, ChunkHeaderFormat};
use crate::chunk_io::ChunkDeserializationError;
use crate::messages::MessagePayload;
use bytes::{Buf, Bytes, BytesMut};
use std::cmp::{max, min};
use std::collections::HashMap;
use std::mem;

const INITIAL_MAX_CHUNK_SIZE: usize = 128;
const MAX_INITIAL_TIMESTAMP: u32 = 16777215;
// `ChunkSerializer` uses five CSIDs; retain ample room for control and media roles
// without allowing every wire ID to pin header history for the connection.
const MAX_CHUNK_STREAMS: usize = 256;
// Four maximal 24-bit messages fit. Charge declared lengths before allocating, and grow
// each assembly only as its chunks arrive, so a declared length alone allocates nothing.
const MAX_ASSEMBLY_BYTES: usize = 64 * 1024 * 1024;
const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;

/// Allows deserializing bytes representing RTMP chunks into RTMP message payloads.
///
/// Due to the nature of the RTMP chunk protocol it is required that every byte going through the
/// wire is sent to the same `ChunkDeserializer` instance, as future chunks can rely on previous
/// chunks, so any chunks missing from the stream may cause deserialization errors.
pub struct ChunkDeserializer {
	max_chunk_size: usize,
	stage: ParseStage,
	assemblies: HashMap<u32, Assembly>,
	assembly_bytes: usize,
	buffer: BytesMut,
	previous_headers: HashMap<u32, ChunkHeader>,
}

struct Assembly {
	payload: MessagePayload,
	data: Vec<u8>,
	length: usize,
}

struct PendingHeader {
	format: ChunkHeaderFormat,
	header: ChunkHeader,
}

enum ParseStage {
	Csid,
	InitialTimestamp(PendingHeader),
	MessageLength(PendingHeader),
	MessageTypeId(PendingHeader),
	MessageStreamId(PendingHeader),
	ExtendedTimestamp(PendingHeader),
	MessagePayload(ChunkHeader),
	/// A decode error ended the connection; every later call fails.
	Poisoned,
}

enum StageStep {
	Advance(ParseStage),
	Wait(ParseStage),
	Complete(MessagePayload),
}

impl Default for ChunkDeserializer {
	fn default() -> Self {
		Self::new()
	}
}

impl ChunkDeserializer {
	/// Create a new `ChunkDeserializer` with its initial properties.
	///
	/// Per the RTMP specification an initial `ChunkDeserializer` is expecting RTMP chunks with
	/// a max size of 128 bytes.
	pub fn new() -> ChunkDeserializer {
		ChunkDeserializer {
			max_chunk_size: INITIAL_MAX_CHUNK_SIZE,
			stage: ParseStage::Csid,
			buffer: BytesMut::with_capacity(4096),
			previous_headers: HashMap::new(),
			assemblies: HashMap::new(),
			assembly_bytes: 0,
		}
	}

	/// Attempts to read a complete RTMP message from the passed in bytes.
	///
	/// It is normal that one set of bytes will not form a complete RTMP message (or even a
	/// complete RTMP chunk).  Therefore it can be assumed that the deserializer will store all
	/// partial message bytes passed into it and the same bytes should not be passed in repeatedly,
	/// otherwise deserialization errors will most likely occur.
	///
	/// If the bytes that were passed in did not form a complete RTMP message, then the bytes are
	/// added to an internal buffer for storage and `Ok(None)` is returned while it waits for
	/// the next `get_next_message()` call to complete the message.
	///
	/// If the bytes that were passed in formed multiple RTMP messages than only the first message
	/// is deserialized and any subsequent messages are not read until the next `get_next_message()`
	/// call.
	///
	/// This is important because if the peer sends a `SetChunkSize` message (meaning it will
	/// change the maximum size of RTMP chunks it sends) you must process that message and call
	/// the `set_max_chunk_size()` method prior to the next `get_next_message()` call.   Otherwise
	/// if the peer sends a chunk larger than the previous max chunk size the message will not be
	/// deserialized properly (and most likely errors will occur).
	///
	/// It is expected that consumers will call `get_next_message()` in a loop until `None` is
	/// returned.  Since it is important not to keep sending it the same bytes over and over again
	/// an empty slice must be passed in for subsequent calls.
	///
	/// A message that arrived in one chunk shares the deserializer's input buffer rather than
	/// being copied, so holding its payload keeps that whole buffer allocated. Copy a payload
	/// that outlives the next few reads, such as one cached for late joiners.
	///
	/// ## Examples
	///
	/// ```
	/// # use bytes::Bytes;
	/// # use kodecs_rtmp::time::RtmpTimestamp;
	/// # use kodecs_rtmp::chunk_io::{ChunkSerializer, ChunkDeserializer};
	/// # use kodecs_rtmp::messages::MessagePayload;
	/// let input1 = MessagePayload {
	///     timestamp: RtmpTimestamp::new(55),
	///     message_stream_id: 1,
	///     type_id: 15,
	///     data: Bytes::from(vec![1, 2, 3, 4, 5, 6]),
	/// };
	///
	/// let input2 = MessagePayload {
	///     timestamp: RtmpTimestamp::new(65),
	///     message_stream_id: 1,
	///     type_id: 15,
	///     data: Bytes::from(vec![8, 9, 10]),
	/// };
	///
	/// let input3 = MessagePayload {
	///     timestamp: RtmpTimestamp::new(75),
	///     message_stream_id: 1,
	///     type_id: 15,
	///     data: Bytes::from(vec![1, 2, 3]),
	/// };
	///
	/// let mut serializer = ChunkSerializer::new();
	/// let mut packet1 = serializer.serialize(&input1, false, false).unwrap();
	/// let mut packet2 = serializer.serialize(&input2, false, false).unwrap();
	/// let mut packet3 = serializer.serialize(&input3, false, false).unwrap();
	///
	/// let mut all_bytes = Vec::new();
	/// all_bytes.append(&mut packet1.bytes);
	/// all_bytes.append(&mut packet2.bytes);
	/// all_bytes.append(&mut packet3.bytes);
	///
	/// let mut deserializer = ChunkDeserializer::new();
	/// let message1 = deserializer.get_next_message(&all_bytes[..]).unwrap();
	/// let message2 = deserializer.get_next_message(&[]).unwrap();
	/// let message3 = deserializer.get_next_message(&[]).unwrap();
	/// let message4 = deserializer.get_next_message(&[]).unwrap();
	///
	/// assert_eq!(message1, Some(input1));
	/// assert_eq!(message2, Some(input2));
	/// assert_eq!(message3, Some(input3));
	/// assert_eq!(message4, None);
	/// ```
	pub fn get_next_message(&mut self, bytes: &[u8]) -> Result<Option<MessagePayload>, ChunkDeserializationError> {
		if matches!(self.stage, ParseStage::Poisoned) {
			return Err(ChunkDeserializationError::Poisoned);
		}
		let result = self.read_message(bytes);
		if result.is_err() {
			// The byte stream lost sync, so nothing after it can decode. Release every
			// CSID's retained state and refuse further input.
			*self = Self {
				max_chunk_size: self.max_chunk_size,
				stage: ParseStage::Poisoned,
				assemblies: HashMap::new(),
				assembly_bytes: 0,
				buffer: BytesMut::new(),
				previous_headers: HashMap::new(),
			};
		}
		result
	}

	fn read_message(&mut self, bytes: &[u8]) -> Result<Option<MessagePayload>, ChunkDeserializationError> {
		if bytes.len() > MAX_INPUT_BYTES - self.buffer.len() {
			return Err(ChunkDeserializationError::InputLimit);
		}
		self.buffer.extend_from_slice(bytes);

		loop {
			let stage = mem::replace(&mut self.stage, ParseStage::Csid);
			let step = match stage {
				ParseStage::Csid => self.parse_csid()?,
				ParseStage::InitialTimestamp(pending) => self.parse_initial_timestamp(pending),
				ParseStage::MessageLength(pending) => self.parse_message_length(pending),
				ParseStage::MessageTypeId(pending) => self.parse_message_type_id(pending),
				ParseStage::MessageStreamId(pending) => self.parse_message_stream_id(pending),
				ParseStage::ExtendedTimestamp(pending) => self.parse_extended_timestamp(pending),
				ParseStage::MessagePayload(header) => self.parse_message_data(header)?,
				ParseStage::Poisoned => return Err(ChunkDeserializationError::Poisoned),
			};

			match step {
				StageStep::Advance(next) => self.stage = next,
				StageStep::Wait(same) => {
					self.stage = same;
					return Ok(None);
				}
				StageStep::Complete(payload) => return Ok(Some(payload)),
			}
		}
	}

	/// Tells the deserializer that the peer will start sending RTMP chunks with a different
	/// max chunk size.
	///
	/// When an RTMP message is larger than the current max chunk size the serializer
	/// will split the message across multiple RTMP chunks, with each chunk only containing the number
	/// of bytes that fit into the max chunk size value.  Therefore, the sender and the receiver
	/// must be exactly in tune as to what max chunk size they are utilizing.  Any mismatch will
	/// cause errors in the deserialization process, as it will expect split chunks where there
	/// are noone, or encounter a split chunk where it wasn't expecting one.
	///
	/// This method should almost always be called only in reaction to receiving a `SetChunkSize`
	/// message from the other end.
	pub fn set_max_chunk_size(&mut self, new_size: usize) -> Result<(), ChunkDeserializationError> {
		if !(1..=super::MAX_CHUNK_SIZE as usize).contains(&new_size) {
			return Err(ChunkDeserializationError::InvalidMaxChunkSize { chunk_size: new_size });
		}

		self.max_chunk_size = new_size;
		Ok(())
	}

	/// Returns the maximum size of any RTMP chunks that should be received
	pub fn get_max_chunk_size(&self) -> usize {
		self.max_chunk_size
	}

	/// Panics if retained state escapes the limits that bound what a peer can make it hold.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		assert!(
			self.buffer.len() <= MAX_INPUT_BYTES,
			"{} undecoded bytes",
			self.buffer.len()
		);
		assert!(
			self.previous_headers.len() <= MAX_CHUNK_STREAMS,
			"{} chunk streams",
			self.previous_headers.len()
		);
		let mut charged = 0;
		for assembly in self.assemblies.values() {
			assert!(
				assembly.data.len() < assembly.length,
				"a complete message stayed buffered"
			);
			assert!(
				assembly.data.capacity() <= assembly.length,
				"an assembly outgrew its charge"
			);
			charged += assembly.length;
		}
		assert_eq!(charged, self.assembly_bytes, "assemblies disagree with their charge");
		assert!(
			self.assembly_bytes <= MAX_ASSEMBLY_BYTES,
			"{} assembly bytes",
			self.assembly_bytes
		);
	}

	/// Discard an aborted CSID's incomplete payload while retaining its header history.
	///
	/// Call it on an `Abort` message's chunk stream ID before decoding the next message, as
	/// the sessions do, so the next message on that stream starts fresh.
	pub fn abort(&mut self, csid: u32) {
		if let Some(assembly) = self.assemblies.remove(&csid) {
			self.assembly_bytes -= assembly.length;
		}
	}

	fn parse_csid(&mut self) -> Result<StageStep, ChunkDeserializationError> {
		if self.buffer.is_empty() {
			return Ok(StageStep::Wait(ParseStage::Csid));
		}

		let format = get_format(self.buffer[0]);
		let Some((csid, next_index)) = get_csid(&self.buffer) else {
			return Ok(StageStep::Wait(ParseStage::Csid));
		};

		if !self.previous_headers.contains_key(&csid) && self.previous_headers.len() >= MAX_CHUNK_STREAMS {
			return Err(ChunkDeserializationError::ChunkStreamLimit);
		}

		let header = match format {
			ChunkHeaderFormat::Full => {
				let mut new_header = ChunkHeader::new();
				new_header.chunk_stream_id = csid;
				new_header
			}

			_ => match self.previous_headers.remove(&csid) {
				None => return Err(ChunkDeserializationError::NoPreviousChunkOnStream { csid }),
				Some(header) => header,
			},
		};

		let _ = self.buffer.split_to(next_index);
		Ok(StageStep::Advance(ParseStage::InitialTimestamp(PendingHeader {
			format,
			header,
		})))
	}

	fn parse_initial_timestamp(&mut self, mut pending: PendingHeader) -> StageStep {
		if pending.format == ChunkHeaderFormat::Empty {
			// Some encoders send an empty header after a type 1 header due to a message split
			// across multiple chunks.  We need to be careful *NOT* to apply the delta to each
			// type 3 chunk that's trying to serve a single message, otherwise timestamps will
			// get out of control.
			if !self.assemblies.contains_key(&pending.header.chunk_stream_id) {
				// Apply the inherited delta once, when this CSID starts a message.
				pending.header.timestamp = pending.header.timestamp + pending.header.timestamp_field;
			}

			return StageStep::Advance(ParseStage::MessageLength(pending));
		}

		let Ok(timestamp) = self.buffer.try_get_uint(3) else {
			return StageStep::Wait(ParseStage::InitialTimestamp(pending));
		};
		let timestamp = timestamp as u32;

		if pending.format == ChunkHeaderFormat::Full {
			pending.header.timestamp.set(timestamp);
		} else {
			// Non full headers are deltas only
			pending.header.timestamp = pending.header.timestamp + timestamp;
		}

		// apply the timestamp field
		pending.header.timestamp_field = timestamp;

		StageStep::Advance(ParseStage::MessageLength(pending))
	}

	fn parse_message_length(&mut self, mut pending: PendingHeader) -> StageStep {
		if matches!(
			pending.format,
			ChunkHeaderFormat::TimeDeltaOnly | ChunkHeaderFormat::Empty
		) {
			return StageStep::Advance(ParseStage::MessageTypeId(pending));
		}

		let Ok(length) = self.buffer.try_get_uint(3) else {
			return StageStep::Wait(ParseStage::MessageLength(pending));
		};
		pending.header.message_length = length as u32;
		StageStep::Advance(ParseStage::MessageTypeId(pending))
	}

	fn parse_message_type_id(&mut self, mut pending: PendingHeader) -> StageStep {
		if matches!(
			pending.format,
			ChunkHeaderFormat::TimeDeltaOnly | ChunkHeaderFormat::Empty
		) {
			return StageStep::Advance(ParseStage::MessageStreamId(pending));
		}

		let Ok(type_id) = self.buffer.try_get_u8() else {
			return StageStep::Wait(ParseStage::MessageTypeId(pending));
		};
		pending.header.message_type_id = type_id;
		StageStep::Advance(ParseStage::MessageStreamId(pending))
	}

	fn parse_message_stream_id(&mut self, mut pending: PendingHeader) -> StageStep {
		if pending.format != ChunkHeaderFormat::Full {
			return StageStep::Advance(ParseStage::ExtendedTimestamp(pending));
		}

		let Ok(stream_id) = self.buffer.try_get_u32_le() else {
			return StageStep::Wait(ParseStage::MessageStreamId(pending));
		};
		pending.header.message_stream_id = stream_id;
		StageStep::Advance(ParseStage::ExtendedTimestamp(pending))
	}

	fn parse_extended_timestamp(&mut self, mut pending: PendingHeader) -> StageStep {
		if pending.header.timestamp_field < MAX_INITIAL_TIMESTAMP {
			return StageStep::Advance(ParseStage::MessagePayload(pending.header));
		}

		let Ok(timestamp) = self.buffer.try_get_u32() else {
			return StageStep::Wait(ParseStage::ExtendedTimestamp(pending));
		};

		// A continuation's type 3 timestamp does not advance the message timestamp.
		if pending.format == ChunkHeaderFormat::Full {
			pending.header.timestamp.set(timestamp);
		} else if !self.assemblies.contains_key(&pending.header.chunk_stream_id) {
			// The 24-bit marker was already added as the delta; replace it with the full one.
			// Encoders may send a delta below the marker here, so the correction wraps.
			pending.header.timestamp = pending.header.timestamp + timestamp.wrapping_sub(MAX_INITIAL_TIMESTAMP);
		}

		StageStep::Advance(ParseStage::MessagePayload(pending.header))
	}

	fn parse_message_data(&mut self, header: ChunkHeader) -> Result<StageStep, ChunkDeserializationError> {
		let csid = header.chunk_stream_id;
		let length = header.message_length as usize;
		let Some(assembly) = self.assemblies.get_mut(&csid) else {
			if length <= self.max_chunk_size {
				// The whole message is this one chunk: hand out the received bytes uncopied.
				if self.buffer.len() < length {
					return Ok(StageStep::Wait(ParseStage::MessagePayload(header)));
				}
				let payload = MessagePayload {
					timestamp: header.timestamp,
					type_id: header.message_type_id,
					message_stream_id: header.message_stream_id,
					data: self.buffer.split_to(length).freeze(),
				};
				self.previous_headers.insert(csid, header);
				return Ok(StageStep::Complete(payload));
			}
			if length > MAX_ASSEMBLY_BYTES - self.assembly_bytes {
				return Err(ChunkDeserializationError::AssemblyLimit);
			}
			self.assembly_bytes += length;
			self.assemblies.insert(
				csid,
				Assembly {
					payload: MessagePayload {
						timestamp: header.timestamp,
						type_id: header.message_type_id,
						message_stream_id: header.message_stream_id,
						data: Bytes::new(),
					},
					data: Vec::new(),
					length,
				},
			);
			return Ok(StageStep::Advance(ParseStage::MessagePayload(header)));
		};
		if assembly.length != length
			|| assembly.payload.type_id != header.message_type_id
			|| assembly.payload.message_stream_id != header.message_stream_id
			|| assembly.payload.timestamp != header.timestamp
		{
			return Err(ChunkDeserializationError::InconsistentMessage { csid });
		}

		let received = assembly.data.len();
		let chunk_length = min(length - received, self.max_chunk_size);
		if self.buffer.len() < chunk_length {
			return Ok(StageStep::Wait(ParseStage::MessagePayload(header)));
		}

		// Grow geometrically for linear copying, but never past the charged length, so
		// memory tracks the bytes the peer has actually sent.
		let needed = received + chunk_length;
		if needed > assembly.data.capacity() {
			let capacity = min(length, max(needed, 2 * assembly.data.capacity()));
			assembly.data.reserve_exact(capacity - received);
		}
		assembly.data.extend_from_slice(&self.buffer[..chunk_length]);
		self.buffer.advance(chunk_length);
		let complete_message = if assembly.data.len() == length {
			let mut assembly = self.assemblies.remove(&csid).expect("assembly is present");
			self.assembly_bytes -= assembly.length;
			assembly.payload.data = Bytes::from(assembly.data);
			Some(assembly.payload)
		} else {
			None
		};

		// This completes the current chunk, so cycle the header into the map and start a new one
		self.previous_headers.insert(csid, header);
		Ok(match complete_message {
			Some(payload) => StageStep::Complete(payload),
			None => StageStep::Advance(ParseStage::Csid),
		})
	}
}

fn get_format(byte: u8) -> ChunkHeaderFormat {
	match byte >> 6 {
		0 => ChunkHeaderFormat::Full,
		1 => ChunkHeaderFormat::TimeDeltaWithoutMessageStreamId,
		2 => ChunkHeaderFormat::TimeDeltaOnly,
		_ => ChunkHeaderFormat::Empty,
	}
}

fn get_csid(buffer: &[u8]) -> Option<(u32, usize)> {
	match buffer[0] & 0b0011_1111 {
		0 => (buffer.len() >= 2).then(|| (buffer[1] as u32 + 64, 2)),
		1 => (buffer.len() >= 3).then(|| ((buffer[2] as u32 * 256) + buffer[1] as u32 + 64, 3)),
		x => Some((x as u32, 1)),
	}
}

#[cfg(test)]
mod test;
