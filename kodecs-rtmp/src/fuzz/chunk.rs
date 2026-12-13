//! The `rtmp_chunk` target: interleaved chunk streams round-tripped through the chunk decoder,
//! and hostile bytes fed to it.
//!
//! The round trip writes chunks with its own encoder rather than `ChunkSerializer`, whose
//! proptest already covers it: this one reaches every basic header form, header compression a
//! peer may choose, chunk size changes between a message's chunks, and aborts.

use super::{CAPTURES, Rng, Seed, reads};
use crate::chunk_io::{ChunkDeserializationError, ChunkDeserializer, MAX_CHUNK_SIZE};
use crate::messages::{MessagePayload, RtmpMessage};
use crate::time::RtmpTimestamp;
use bytes::Bytes;
use std::collections::{BTreeMap, VecDeque};

/// The 24-bit timestamp field's value that defers to a 4-byte extended timestamp.
const EXTENDED: u32 = 0x00ff_ffff;
/// The chunk stream control messages use. No data message shares it, so a control message
/// can go out whole between any two chunks.
const CONTROL: u32 = 2;
/// The chunk streams data messages use, spanning the one-, two-, and three-byte basic header
/// forms and the edges between them.
const STREAMS: [u32; 8] = [3, 4, 63, 64, 65, 319, 320, 65599];
/// Data messages are shorter, so a chunk size of one stays fast.
const MAX_LENGTH: u16 = 512;
/// The bytes each side of a handshake sends, which the captures start with.
const HANDSHAKE_LENGTH: usize = 1 + 2 * 1536;

/// Interleaved chunk streams that must decode to exactly the messages sent, or hostile bytes.
///
/// The first byte's low bit picks the mode: clear round-trips the operations the rest of the
/// input encodes (see `round_trip`), with the byte's remaining bits seeding which chunk stream
/// sends next; set feeds the rest to the decoder as a peer's bytes. The second byte seeds how
/// the wire splits into reads, with 0 keeping it whole. Returns whether the input decoded.
pub fn rtmp_chunk(data: &[u8]) -> bool {
	let [mode, split, input @ ..] = data else {
		return false;
	};
	match mode & 1 {
		0 => {
			round_trip(mode >> 1, *split, input);
			true
		}
		_ => hostile(*split, input),
	}
}

/// Decode `input` as a peer's bytes, checking after every read that the decoder stays within
/// its limits and never hands out more payload than it was given, and that one decode error
/// fails every later call.
fn hostile(split: u8, input: &[u8]) -> bool {
	let mut deserializer = ChunkDeserializer::new();
	let mut delivered = 0;
	for read in reads(split, input) {
		let mut bytes = read;
		loop {
			let message = match deserializer.get_next_message(bytes) {
				Ok(Some(message)) => message,
				Ok(None) => break,
				Err(_) => {
					deserializer.assert_bounded();
					assert!(
						matches!(
							deserializer.get_next_message(&[]),
							Err(ChunkDeserializationError::Poisoned)
						),
						"decoded input after a decode error"
					);
					return false;
				}
			};
			bytes = &[];
			delivered += message.data.len();
			assert!(
				delivered <= input.len(),
				"handed out {delivered} payload bytes from {} input bytes",
				input.len()
			);
			if control(&mut deserializer, &message).is_err() {
				return false;
			}
		}
		deserializer.assert_bounded();
	}
	true
}

/// Apply a Set Chunk Size or Abort the way a session does, failing as a session would on an
/// invalid one.
pub(super) fn control(deserializer: &mut ChunkDeserializer, message: &MessagePayload) -> Result<(), ()> {
	if !matches!(message.type_id, 1 | 2) {
		return Ok(());
	}
	match message.to_rtmp_message().map_err(drop)? {
		RtmpMessage::SetChunkSize { size } => deserializer.set_max_chunk_size(size as usize).map_err(drop),
		RtmpMessage::Abort { stream_id } => {
			deserializer.abort(stream_id);
			Ok(())
		}
		_ => Ok(()),
	}
}

/// Encode the operations in `input`, then decode the wire in reads `split` seeds and check that
/// exactly the messages whose last chunk went out arrive, in that order.
///
/// Each operation starts with a byte: its low two bits pick a data message (0 or 1), a Set Chunk
/// Size (2), or an Abort (3); the next two how far to compress its first header, if the previous
/// header on its chunk stream allows; the next whether a chunk stream ID up to 319 takes the
/// three-byte basic header; and the top three how many chunks to send afterwards. A data
/// message reads its chunk stream, type, message stream, timestamp delta, and length; a Set
/// Chunk Size reads a 32-bit size; an Abort reads the chunk stream whose message it drops.
fn round_trip(interleave: u8, split: u8, input: &[u8]) {
	let mut input = Input(input);
	let mut encoder = Encoder::new(interleave);
	let mut index = 0u8;
	while !input.0.is_empty() {
		let op = input.u8();
		let compression = (op >> 2) & 3;
		let wide = op & 0x10 != 0;
		match op & 3 {
			0 | 1 => {
				let csid = STREAMS[usize::from(input.u8()) % STREAMS.len()];
				// Types 1 and 2 are the control messages this target sends itself.
				let type_id = 3 + input.u8() % 253;
				let message_stream_id = match input.u8() % 4 {
					3 => u32::MAX,
					id => u32::from(id),
				};
				let delta = match input.u8() % 4 {
					0 => Delta::Repeat,
					1 => Delta::By(u32::from(input.u8())),
					2 => Delta::By(input.u32()),
					// Near the extended timestamp marker.
					_ => Delta::By(EXTENDED.wrapping_add(input.u8() as i8 as u32)),
				};
				let length = usize::from(input.u16() % MAX_LENGTH);
				// Distinct bytes per message, so a chunk delivered to the wrong message shows.
				index = index.wrapping_add(1);
				let data = (0..length)
					.map(|offset| (offset as u8).wrapping_mul(31) ^ index)
					.collect();
				encoder.queue(Header {
					csid,
					wide,
					compression,
					message_stream_id,
					type_id,
					delta,
					data,
				});
			}
			2 => {
				let size = input.u32() % MAX_CHUNK_SIZE + 1;
				encoder.control(RtmpMessage::SetChunkSize { size }, compression, wide);
				encoder.chunk_size = size as usize;
			}
			_ => {
				let csid = STREAMS[usize::from(input.u8()) % STREAMS.len()];
				encoder.abort(csid);
				encoder.control(RtmpMessage::Abort { stream_id: csid }, compression, wide);
			}
		}
		for _ in 0..op >> 5 {
			encoder.send_chunk();
		}
	}
	while encoder.send_chunk() {}

	let mut deserializer = ChunkDeserializer::new();
	let mut received = Vec::new();
	for read in reads(split, &encoder.wire) {
		let mut bytes = read;
		while let Some(message) = deserializer
			.get_next_message(bytes)
			.expect("valid chunks failed to decode")
		{
			bytes = &[];
			control(&mut deserializer, &message).expect("a valid control message failed");
			received.push(message);
		}
		deserializer.assert_bounded();
	}

	assert_eq!(
		received.len(),
		encoder.sent.len(),
		"decoded {} of {} messages",
		received.len(),
		encoder.sent.len()
	);
	for (index, (received, sent)) in received.iter().zip(&encoder.sent).enumerate() {
		assert!(
			received == sent,
			"message {index} decoded as {received:?} with {} bytes, but was {sent:?} with {} bytes",
			received.data.len(),
			sent.data.len()
		);
	}
}

/// The rest of the input, read as big-endian fields that are zero once it runs out.
struct Input<'a>(&'a [u8]);

impl Input<'_> {
	fn u8(&mut self) -> u8 {
		let Some((&byte, rest)) = self.0.split_first() else {
			return 0;
		};
		self.0 = rest;
		byte
	}

	fn u16(&mut self) -> u16 {
		u16::from_be_bytes([self.u8(), self.u8()])
	}

	fn u32(&mut self) -> u32 {
		u32::from_be_bytes([self.u8(), self.u8(), self.u8(), self.u8()])
	}
}

/// How a message's timestamp moves from the previous one on its chunk stream.
#[derive(Clone, Copy)]
enum Delta {
	/// By the previous header's timestamp field, which a type 3 header implies.
	Repeat,
	/// By this many milliseconds, wrapping.
	By(u32),
}

/// A data or control message to encode, and how.
struct Header {
	csid: u32,
	/// Write a chunk stream ID up to 319 in the three-byte basic header form.
	wide: bool,
	/// How far to compress the first header (0 to 3), if the previous header allows.
	compression: u8,
	message_stream_id: u32,
	type_id: u8,
	delta: Delta,
	data: Vec<u8>,
}

/// What the previous header on a chunk stream leaves for the next to compress against.
struct Previous {
	message_stream_id: u32,
	type_id: u8,
	length: usize,
	timestamp: RtmpTimestamp,
	/// The full timestamp field: the absolute timestamp after a type 0 header, else the delta.
	field: u32,
}

/// A message encoded but not wholly sent.
struct Outgoing {
	payload: MessagePayload,
	/// The first chunk's headers.
	first: Vec<u8>,
	/// Every later chunk's headers.
	continuation: Vec<u8>,
	/// How many payload bytes have gone out, once the first chunk has.
	sent: Option<usize>,
}

#[derive(Default)]
struct Stream {
	/// Messages in send order; only the front may be part-way out.
	queue: VecDeque<Outgoing>,
	/// The last header encoded on this stream. Headers encode as messages queue, which matches
	/// the order the peer reads them because a stream sends its messages in order and an
	/// abort drops only a message already started.
	previous: Option<Previous>,
}

/// A peer's chunk writer, independent of `ChunkSerializer`.
struct Encoder {
	chunk_size: usize,
	streams: BTreeMap<u32, Stream>,
	rng: Rng,
	wire: Vec<u8>,
	/// Every message whose last chunk went out, in that order.
	sent: Vec<MessagePayload>,
}

impl Encoder {
	fn new(interleave: u8) -> Self {
		Self {
			chunk_size: 128,
			streams: BTreeMap::new(),
			rng: Rng::new(interleave),
			wire: Vec::new(),
			sent: Vec::new(),
		}
	}

	/// Encode a message's headers against its stream's previous header and queue its chunks.
	fn queue(&mut self, header: Header) {
		let stream = self.streams.entry(header.csid).or_default();
		let length = header.data.len();
		let (timestamp, field, format) = match &stream.previous {
			None => {
				let timestamp = RtmpTimestamp::new(match header.delta {
					Delta::Repeat => 0,
					Delta::By(delta) => delta,
				});
				(timestamp, timestamp.value, 0)
			}
			Some(previous) => {
				let delta = match header.delta {
					Delta::Repeat => previous.field,
					Delta::By(delta) => delta,
				};
				let timestamp = previous.timestamp + delta;
				// Each format drops one more field, which must then match the previous header's.
				let allowed = if previous.message_stream_id != header.message_stream_id {
					0
				} else if previous.type_id != header.type_id || previous.length != length {
					1
				} else if previous.field != delta {
					2
				} else {
					3
				};
				match header.compression.min(allowed) {
					0 => (timestamp, timestamp.value, 0),
					format => (timestamp, delta, format),
				}
			}
		};
		stream.previous = Some(Previous {
			message_stream_id: header.message_stream_id,
			type_id: header.type_id,
			length,
			timestamp,
			field,
		});

		let mut first = basic_header(format, header.csid, header.wide);
		if format < 3 {
			first.extend_from_slice(&field.min(EXTENDED).to_be_bytes()[1..]);
		}
		if format < 2 {
			first.extend_from_slice(&(length as u32).to_be_bytes()[1..]);
			first.push(header.type_id);
		}
		if format == 0 {
			first.extend_from_slice(&header.message_stream_id.to_le_bytes());
		}
		let mut continuation = basic_header(3, header.csid, header.wide);
		// Every chunk repeats an extended timestamp, continuations included.
		if field >= EXTENDED {
			first.extend_from_slice(&field.to_be_bytes());
			continuation.extend_from_slice(&field.to_be_bytes());
		}

		stream.queue.push_back(Outgoing {
			payload: MessagePayload {
				timestamp,
				type_id: header.type_id,
				message_stream_id: header.message_stream_id,
				data: Bytes::from(header.data),
			},
			first,
			continuation,
			sent: None,
		});
	}

	/// Encode a control message and send it whole.
	fn control(&mut self, message: RtmpMessage, compression: u8, wide: bool) {
		let payload = message
			.into_message_payload(RtmpTimestamp::new(0), 0)
			.expect("a control message serializes");
		self.queue(Header {
			csid: CONTROL,
			wide,
			compression,
			message_stream_id: 0,
			type_id: payload.type_id,
			delta: Delta::Repeat,
			data: payload.data.to_vec(),
		});
		while self.send_chunk_on(CONTROL) {}
	}

	/// Drop the message part-way out on `csid`, which the peer discards on the Abort.
	fn abort(&mut self, csid: u32) {
		if let Some(stream) = self.streams.get_mut(&csid)
			&& stream.queue.front().is_some_and(|message| message.sent.is_some())
		{
			stream.queue.pop_front();
		}
	}

	/// Send one chunk from a data stream the input picks, returning whether any had one.
	fn send_chunk(&mut self) -> bool {
		let pending: Vec<u32> = self
			.streams
			.iter()
			.filter(|(_, stream)| !stream.queue.is_empty())
			.map(|(&csid, _)| csid)
			.collect();
		if pending.is_empty() {
			return false;
		}
		let csid = pending[self.rng.draw() % pending.len()];
		self.send_chunk_on(csid)
	}

	/// Send the next chunk on `csid`, at the chunk size now in effect, returning whether it had one.
	fn send_chunk_on(&mut self, csid: u32) -> bool {
		let Some(stream) = self.streams.get_mut(&csid) else {
			return false;
		};
		let Some(message) = stream.queue.front_mut() else {
			return false;
		};
		let offset = match message.sent {
			None => {
				self.wire.extend_from_slice(&message.first);
				0
			}
			Some(offset) => {
				self.wire.extend_from_slice(&message.continuation);
				offset
			}
		};
		let end = message.payload.data.len().min(offset + self.chunk_size);
		self.wire.extend_from_slice(&message.payload.data[offset..end]);
		message.sent = Some(end);
		if end == message.payload.data.len() {
			let message = stream.queue.pop_front().expect("the front message is present");
			self.sent.push(message.payload);
		}
		true
	}
}

/// The basic header: the format and the chunk stream ID in the shortest form, or the
/// three-byte one when `wide` and the ID allows.
fn basic_header(format: u8, csid: u32, wide: bool) -> Vec<u8> {
	let format = format << 6;
	match csid {
		2..=63 => vec![format | csid as u8],
		64..=319 if !wide => vec![format, (csid - 64) as u8],
		_ => {
			let [low, high] = ((csid - 64) as u16).to_le_bytes();
			vec![format | 1, low, high]
		}
	}
}

/// Round trips that interleave every stream, compress every header format, cross the extended
/// timestamp marker, and change the chunk size and abort mid-message; and ffmpeg's chunks from
/// each captured connection as hostile bytes.
pub(super) fn seeds() -> Vec<Seed> {
	let mut seeds = Vec::new();

	// Each data message: op, stream index, type, message stream, delta tag and value, length.
	let message = |op: u8, stream: u8, type_id: u8, delta: &[u8], length: u16| {
		let mut bytes = vec![op, stream, type_id - 3, 1];
		bytes.extend_from_slice(delta);
		bytes.extend_from_slice(&length.to_be_bytes());
		bytes
	};
	let mut ops = Vec::new();
	for stream in 0..STREAMS.len() as u8 {
		// Full headers on every stream, the three-byte form where it is optional, and a
		// chunk sent after each.
		ops.extend(message(0x30, stream, 9, &[1, 40], 300));
	}
	for stream in 0..STREAMS.len() as u8 {
		// The same type and length with a repeated delta compress to type 3.
		ops.extend(message(0x2c, stream, 9, &[0], 300));
		// A new length compresses to type 1, past the extended timestamp marker.
		ops.extend(message(0x2c, stream, 8, &[3, 0], 200));
		// The same type and length with a new, extended delta compress to type 2.
		ops.extend(message(0x2c, stream, 8, &[2, 0x01, 0, 0, 0], 200));
	}
	// A chunk size of 7 (one more than the field) between two chunks of the messages in
	// flight, then an abort of one and a larger chunk size.
	ops.extend([0x22, 0, 0, 0, 6]);
	ops.extend(message(0x40, 2, 20, &[1, 3], 100));
	ops.extend([0x03, 2]);
	ops.extend([0x02, 0, 0, 0x10, 0]);
	for (interleave, split) in [(0, 0), (1, 1), (7, 9)] {
		let mut data = vec![interleave << 1, split];
		data.extend_from_slice(&ops);
		seeds.push(Seed {
			target: "rtmp_chunk",
			data,
		});
	}

	for (_, capture) in CAPTURES {
		let mut data = vec![1, 4];
		data.extend_from_slice(&capture[HANDSHAKE_LENGTH..]);
		seeds.push(Seed {
			target: "rtmp_chunk",
			data,
		});
	}
	seeds
}
