use super::*;
use crate::messages::MessagePayload;
use crate::time::RtmpTimestamp;
use bytes::Bytes;

/// Compressed headers carry wrapping deltas, so decreasing timestamps survive too.
#[test]
fn can_deserialize_messages_serialized_by_chunk_serializer_struct() {
	for timestamps in [[55, 65, 75], [65, 55, 45]] {
		let mut serializer = ChunkSerializer::new();
		let mut deserializer = ChunkDeserializer::new();
		for (timestamp, data) in timestamps
			.into_iter()
			.zip([&[1, 2, 3, 4, 5, 6][..], &[8, 9, 10], &[1, 2, 3]])
		{
			let input = MessagePayload {
				timestamp: RtmpTimestamp::new(timestamp),
				message_stream_id: 1,
				type_id: 15,
				data: Bytes::copy_from_slice(data),
			};
			let packet = serializer.serialize(&input, false, false).unwrap();
			assert_eq!(deserializer.get_next_message(&packet.bytes).unwrap(), Some(input));
		}
	}
}

mod round_trip {
	use super::*;
	use crate::messages::RtmpMessage;
	use proptest::prelude::*;
	use std::collections::{BTreeMap, VecDeque};

	/// One step of an outbound stream.
	#[derive(Debug, Clone)]
	enum Op {
		/// A message of `type_id` whose timestamp moves by `delta`, wrapping.
		Message {
			type_id: u8,
			message_stream_id: u32,
			delta: u32,
			length: usize,
			force_uncompressed: bool,
		},
		/// A Set Chunk Size, which ends the chunks that can interleave with it.
		SetChunkSize(u32),
	}

	fn op() -> impl Strategy<Value = Op> {
		// Deltas cross the 24-bit extended-timestamp marker and wrap the 32-bit clock.
		let delta = prop_oneof![0..100u32, 0xff_fff0..0x100_0010u32, any::<u32>(),];
		prop_oneof![
			8 => (
				// Every outbound chunk stream, but not Set Chunk Size, whose effect the
				// receiver applies.
				prop::sample::select(vec![3u8, 5, 8, 9, 15, 18, 20, 22]),
				0..3u32,
				delta,
				0..400usize,
				any::<bool>(),
			)
				.prop_map(|(type_id, message_stream_id, delta, length, force_uncompressed)| Op::Message {
					type_id,
					message_stream_id,
					delta,
					length,
					force_uncompressed,
				}),
			1 => (1..200u32).prop_map(Op::SetChunkSize),
		]
	}

	/// Splits one serialized message into its chunks.
	fn chunks(packet: &[u8], length: usize, chunk_size: usize) -> Vec<Vec<u8>> {
		let count = length.div_ceil(chunk_size).max(1);
		let message_header = [11, 7, 3, 0][usize::from(packet[0] >> 6)];
		// Every chunk carries the same extended timestamp field, if any.
		let extended = (packet.len() - length - 1 - message_header - (count - 1)) / count;
		let mut rest = packet;
		let mut chunks = Vec::new();
		for index in 0..count {
			let header = 1 + extended + if index == 0 { message_header } else { 0 };
			let data = chunk_size.min(length - index * chunk_size);
			let (chunk, tail) = rest.split_at(header + data);
			chunks.push(chunk.to_vec());
			rest = tail;
		}
		assert!(rest.is_empty());
		chunks
	}

	/// Serializes `ops`, interleaving the chunks of each chunk size's messages across their
	/// chunk streams as `picks` choose, and returns the wire bytes and every message sent.
	fn serialize(ops: &[Op], picks: &[usize]) -> (Vec<u8>, Vec<MessagePayload>) {
		let mut serializer = ChunkSerializer::new();
		let mut chunk_size = 128usize;
		let mut timestamp = RtmpTimestamp::new(0);
		let mut picks = picks.iter().cycle();
		let mut wire = Vec::new();
		let mut sent = Vec::new();
		// Chunks waiting to go out, per chunk stream, in serialization order.
		let mut pending: BTreeMap<u8, VecDeque<Vec<u8>>> = BTreeMap::new();
		let mut flush = |pending: &mut BTreeMap<u8, VecDeque<Vec<u8>>>, wire: &mut Vec<u8>| {
			while !pending.is_empty() {
				let index = picks.next().copied().unwrap_or(0) % pending.len();
				let csid = *pending.keys().nth(index).unwrap();
				let queue = pending.get_mut(&csid).unwrap();
				wire.extend(queue.pop_front().unwrap());
				if queue.is_empty() {
					pending.remove(&csid);
				}
			}
		};
		for (index, op) in ops.iter().enumerate() {
			match *op {
				Op::Message {
					type_id,
					message_stream_id,
					delta,
					length,
					force_uncompressed,
				} => {
					timestamp = timestamp + delta;
					let message = MessagePayload {
						timestamp,
						type_id,
						message_stream_id,
						data: Bytes::from(vec![index as u8; length]),
					};
					let packet = serializer.serialize(&message, force_uncompressed, false).unwrap();
					let csid = packet.bytes[0] & 0x3f;
					pending
						.entry(csid)
						.or_default()
						.extend(chunks(&packet.bytes, length, chunk_size));
					sent.push(message);
				}
				Op::SetChunkSize(size) => {
					// The receiver applies the new size once this message completes, so the
					// chunks before it go out first.
					flush(&mut pending, &mut wire);
					let packet = serializer.set_max_chunk_size(size, timestamp).unwrap();
					wire.extend(packet.bytes);
					chunk_size = size as usize;
				}
			}
		}
		flush(&mut pending, &mut wire);
		(wire, sent)
	}

	/// Feeds `wire` in fragments of the given sizes and returns each data message received.
	fn deserialize(wire: &[u8], splits: &[usize]) -> Vec<MessagePayload> {
		let mut deserializer = ChunkDeserializer::new();
		let mut received = Vec::new();
		let mut rest = wire;
		let mut splits = splits.iter().cycle();
		while !rest.is_empty() {
			let (fragment, tail) = rest.split_at(splits.next().copied().unwrap_or(rest.len()).min(rest.len()));
			rest = tail;
			let mut input = fragment;
			while let Some(message) = deserializer.get_next_message(input).unwrap() {
				input = &[];
				if message.type_id == 1 {
					let RtmpMessage::SetChunkSize { size } = message.to_rtmp_message().unwrap() else {
						unreachable!("type 1 is Set Chunk Size");
					};
					deserializer.set_max_chunk_size(size as usize).unwrap();
				} else {
					received.push(message);
				}
			}
			deserializer.assert_bounded();
		}
		received
	}

	/// The writer remembers a skipped packet that the reader never saw.
	#[test]
	fn dropped_video_does_not_desynchronize_the_reader() {
		let video = |timestamp, data| MessagePayload {
			timestamp: RtmpTimestamp::new(timestamp),
			type_id: 9,
			message_stream_id: 1,
			data: Bytes::from_static(data),
		};
		let before = video(u32::MAX - 2, b"abc");
		let skipped = video(u32::MAX - 1, b"def");
		let resumed = video(u32::MAX, b"ghi");
		let empty = video(0, b"");
		let after = video(1, b"jkl");

		let mut writer = ChunkSerializer::new();
		let mut wire = writer.serialize(&before, false, false).unwrap().bytes;
		let dropped = writer.serialize(&skipped, false, true).unwrap();
		assert!(dropped.can_be_dropped);
		wire.extend(writer.set_max_chunk_size(2, skipped.timestamp).unwrap().bytes);
		for message in [&resumed, &empty, &after] {
			wire.extend(writer.serialize(message, false, false).unwrap().bytes);
		}

		assert_eq!(deserialize(&wire, &[1]), [before, resumed, empty, after]);
	}

	/// Each message type's messages, in order. A type maps to one chunk stream, whose
	/// messages arrive in the order sent.
	fn by_type(messages: Vec<MessagePayload>) -> BTreeMap<u8, Vec<MessagePayload>> {
		let mut types = BTreeMap::<u8, Vec<MessagePayload>>::new();
		for message in messages {
			types.entry(message.type_id).or_default().push(message);
		}
		types
	}

	proptest! {
		/// Whatever the serializer sends arrives intact: across interleaved chunk streams,
		/// chunk size changes, extended and wrapping timestamps, and any TCP segmentation.
		#[test]
		fn serialized_messages_survive_interleaving_and_splits(
			ops in prop::collection::vec(op(), 1..40),
			picks in prop::collection::vec(any::<usize>(), 1..64),
			splits in prop::collection::vec(1..600usize, 1..32),
		) {
			let (wire, sent) = serialize(&ops, &picks);
			let received = deserialize(&wire, &splits);
			prop_assert_eq!(received.len(), sent.len());
			prop_assert_eq!(by_type(received), by_type(sent));
		}
	}
}
