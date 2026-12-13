use super::*;
use crate::chunk_io::ChunkDeserializer;
use crate::time::RtmpTimestamp;
use byteorder::{BigEndian, LittleEndian, ReadBytesExt};
use bytes::Bytes;
use std::io::{Cursor, Read};

#[test]
fn round_trip_preserves_every_message_at_chunk_boundaries() {
	for size in [1, 2, 128] {
		let mut serializer = ChunkSerializer::new();
		let mut receiver = ChunkDeserializer::new();
		let control = serializer.set_max_chunk_size(size, RtmpTimestamp::new(0)).unwrap();
		let control = receiver.get_next_message(&control.bytes).unwrap().unwrap();
		assert_eq!(control.to_rtmp_message().unwrap(), RtmpMessage::SetChunkSize { size });
		receiver.set_max_chunk_size(size as usize).unwrap();
		for (index, len) in [0, 0, size - 1, size, size + 1, 0].into_iter().enumerate() {
			let message = MessagePayload {
				timestamp: RtmpTimestamp::new(index as u32),
				type_id: 18,
				message_stream_id: 1,
				data: Bytes::from(vec![index as u8; len as usize]),
			};
			let packet = serializer.serialize(&message, false, false).unwrap();
			assert_eq!(receiver.get_next_message(&packet.bytes).unwrap(), Some(message));
			assert_eq!(receiver.get_next_message(&[]).unwrap(), None);
		}
	}
}

/// A zero chunk size would never advance through a payload, so it is refused and the
/// serializer keeps its size.
#[test]
fn zero_max_chunk_size_is_refused() {
	let mut serializer = ChunkSerializer::new();
	assert!(serializer.set_max_chunk_size(0, RtmpTimestamp::new(0)).is_err());
	let payload = MessagePayload {
		type_id: 9,
		data: Bytes::from(vec![1; 300]),
		..MessagePayload::new()
	};
	assert!(serializer.serialize(&payload, false, false).unwrap().bytes.len() > 300);
}

/// Each message's header compresses against the previous chunk on its chunk stream, except
/// after a droppable packet the peer may never have seen.
#[test]
fn header_format_follows_the_previous_chunk() {
	#[rustfmt::skip]
	let cases = [
		// First message on its chunk stream: type 0.
		(72, 50, &[1, 2, 3, 4][..], false, false, &[0x06, 0, 0, 72, 0, 0, 4, 50, 12, 0, 0, 0, 1, 2, 3, 4][..]),
		// New length and type: type 1.
		(82, 51, &[1, 2, 3], false, false, &[0x46, 0, 0, 10, 0, 0, 3, 51, 1, 2, 3]),
		// Same delta: type 3.
		(92, 51, &[5, 6, 7], false, false, &[0xc6, 5, 6, 7]),
		// New delta: type 2.
		(100, 51, &[8, 9, 10], false, false, &[0x86, 0, 0, 8, 8, 9, 10]),
		// Another chunk stream starts with type 0.
		(110, 1, &[0, 0, 0, 1], false, false, &[0x02, 0, 0, 110, 0, 0, 4, 1, 12, 0, 0, 0, 0, 0, 0, 1]),
		// Forced uncompressed.
		(120, 51, &[1, 2, 3], true, false, &[0x06, 0, 0, 120, 0, 0, 3, 51, 12, 0, 0, 0, 1, 2, 3]),
		(130, 51, &[1, 2, 3], false, true, &[0x86, 0, 0, 10, 1, 2, 3]),
		// After a droppable packet: type 0.
		(140, 51, &[1, 2, 3], false, false, &[0x06, 0, 0, 140, 0, 0, 3, 51, 12, 0, 0, 0, 1, 2, 3]),
		// Extended deltas and timestamps for types 2, 0, and 1.
		(16777356, 51, &[1, 2, 3], false, false, &[0x86, 0xff, 0xff, 0xff, 1, 0, 0, 0, 1, 2, 3]),
		(16777216, 9, &[1], false, false, &[0x04, 0xff, 0xff, 0xff, 0, 0, 1, 9, 12, 0, 0, 0, 1, 0, 0, 0, 1]),
		(33554432, 9, &[1, 2], false, false, &[0x44, 0xff, 0xff, 0xff, 0, 0, 2, 9, 1, 0, 0, 0, 1, 2]),
	];
	let mut serializer = ChunkSerializer::new();
	for (timestamp, type_id, data, force_uncompressed, can_be_dropped, expected) in cases {
		let message = MessagePayload {
			timestamp: RtmpTimestamp::new(timestamp),
			type_id,
			message_stream_id: 12,
			data: Bytes::copy_from_slice(data),
		};
		let packet = serializer
			.serialize(&message, force_uncompressed, can_be_dropped)
			.unwrap();
		assert_eq!(
			packet,
			Packet {
				bytes: expected.to_vec(),
				can_be_dropped
			},
			"timestamp {timestamp}"
		);
	}
}

#[test]
fn message_split_extended_timestamp() {
	let mut payload = Vec::new();
	payload.extend_from_slice(&[11_u8; 75]);
	payload.extend_from_slice(&[22_u8; 25]);

	let timestamp_value = MAX_INITIAL_TIMESTAMP + 1;
	let message1 = MessagePayload {
		timestamp: RtmpTimestamp::new(timestamp_value),
		type_id: 50,
		message_stream_id: 12,
		data: Bytes::from(payload.clone()),
	};

	let mut serializer = ChunkSerializer::new();
	serializer.set_max_chunk_size(75, RtmpTimestamp::new(0)).unwrap();

	let packet = serializer.serialize(&message1, false, false).unwrap();

	let mut cursor = Cursor::new(packet.bytes);
	assert_eq!(cursor.read_u8().unwrap(), 6, "Unexpected csid value");
	assert_eq!(
		cursor.read_u24::<BigEndian>().unwrap(),
		MAX_INITIAL_TIMESTAMP,
		"Unexpected timestamp value"
	);
	assert_eq!(
		cursor.read_u24::<BigEndian>().unwrap(),
		100,
		"Unexpected message length value"
	);
	assert_eq!(cursor.read_u8().unwrap(), 50, "Unexpected type id");
	assert_eq!(
		cursor.read_u32::<LittleEndian>().unwrap(),
		12,
		"Unexpected message stream id"
	);
	assert_eq!(
		cursor.read_u32::<BigEndian>().unwrap(),
		timestamp_value,
		"Unexpected extended timestamp value"
	);

	let mut payload_bytes = [0_u8; 75];
	let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
	assert_eq!(bytes_read, 75, "Unexpected payload bytes read");
	assert_eq!(
		&payload_bytes[..bytes_read],
		&([11_u8; 75])[..],
		"Unexpected payload contents"
	);

	assert_eq!(cursor.read_u8().unwrap(), 6 | 0b11000000, "Unexpected 2nd csid value");
	assert_eq!(
		cursor.read_u32::<BigEndian>().unwrap(),
		timestamp_value,
		"Unexpected extended timestamp value on second chunk"
	);
	let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
	assert_eq!(bytes_read, 25, "Unexpected 2nd payload bytes read");
	assert_eq!(
		&payload_bytes[..bytes_read],
		&([22_u8; 25])[..],
		"Unexpected 2nd payload contents"
	);
}

/// Continuations are type 3 even when the first chunk is forced uncompressed, so the peer
/// appends them to the message instead of starting another.
#[test]
fn forced_uncompressed_continuations_are_type_3() {
	let mut serializer = ChunkSerializer::new();
	let message = MessagePayload {
		timestamp: RtmpTimestamp::new(5),
		type_id: 9,
		message_stream_id: 1,
		data: Bytes::from(vec![7; 300]),
	};
	let packet = serializer.serialize(&message, true, false).unwrap();
	assert_eq!(packet.bytes.len(), 12 + 300 + 2);
	assert_eq!(packet.bytes[0], 0x04);
	assert_eq!(packet.bytes[12 + 128], 0xc4);
	assert_eq!(packet.bytes[12 + 128 + 1 + 128], 0xc4);
	let mut deserializer = ChunkDeserializer::new();
	assert_eq!(deserializer.get_next_message(&packet.bytes).unwrap(), Some(message));
}

#[test]
fn too_long_messages_report_their_length() {
	let message = MessagePayload {
		data: Bytes::from(vec![0; MAX_MESSAGE_LENGTH + 1]),
		..MessagePayload::new()
	};
	assert!(matches!(
		ChunkSerializer::new().serialize(&message, false, false),
		Err(ChunkSerializationError::MessageTooLong { size }) if size == MAX_MESSAGE_LENGTH + 1
	));
}
