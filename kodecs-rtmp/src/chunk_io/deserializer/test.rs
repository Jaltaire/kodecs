use super::*;
use crate::time::RtmpTimestamp;
use byteorder::{BigEndian, LittleEndian, WriteBytesExt};
use std::io::{Cursor, Write};
use std::time::Duration;

fn interleaved_messages(b_len: usize, chunk_size: usize) {
	let a = form_type_0_chunk(6, 100, 11, 9, &[0xa1; 300], chunk_size);
	let b = form_type_0_chunk(4, 200, 22, 8, &vec![0xb2; b_len], chunk_size);
	let boundary = 12 + chunk_size;
	let bytes = [&a[..boundary], &b, &a[boundary..]].concat();
	let mut decoder = ChunkDeserializer::new();
	decoder.set_max_chunk_size(chunk_size).unwrap();
	let expected_b = MessagePayload {
		timestamp: RtmpTimestamp::new(200),
		type_id: 8,
		message_stream_id: 22,
		data: bytes::Bytes::from(vec![0xb2; b_len]),
	};
	let expected_a = MessagePayload {
		timestamp: RtmpTimestamp::new(100),
		type_id: 9,
		message_stream_id: 11,
		data: bytes::Bytes::from(vec![0xa1; 300]),
	};
	assert_eq!(decoder.get_next_message(&bytes).unwrap(), Some(expected_b));
	assert_eq!(decoder.get_next_message(&[]).unwrap(), Some(expected_a));
	assert_eq!(decoder.get_next_message(&[]).unwrap(), None);
}

#[test]
fn interleaved_shorter_message_does_not_underflow() {
	interleaved_messages(3, 128);
}

#[test]
fn interleaved_longer_message_does_not_mix_payloads() {
	// A's first chunk is shorter than B, which fits in a chunk after a size change.
	let a = form_type_0_chunk(6, 100, 11, 9, &[0xa1; 200], 128);
	let b = form_type_0_chunk(4, 200, 22, 8, &[0xb2; 160], 256);
	let mut decoder = ChunkDeserializer::new();
	assert_eq!(decoder.get_next_message(&a[..140]).unwrap(), None);
	decoder.set_max_chunk_size(256).unwrap();
	let result = decoder.get_next_message(&b).unwrap().unwrap();
	assert_eq!(
		result,
		MessagePayload {
			timestamp: RtmpTimestamp::new(200),
			type_id: 8,
			message_stream_id: 22,
			data: bytes::Bytes::from(vec![0xb2; 160]),
		}
	);
	let result = decoder.get_next_message(&a[140..]).unwrap().unwrap();
	assert_eq!(
		result,
		MessagePayload {
			timestamp: RtmpTimestamp::new(100),
			type_id: 9,
			message_stream_id: 11,
			data: bytes::Bytes::from(vec![0xa1; 200]),
		}
	);
	assert_eq!(decoder.get_next_message(&[]).unwrap(), None);
}

fn drain(decoder: &mut ChunkDeserializer, bytes: &[u8], messages: &mut Vec<MessagePayload>) {
	let mut next = decoder.get_next_message(bytes).unwrap();
	while let Some(message) = next {
		messages.push(message);
		next = decoder.get_next_message(&[]).unwrap();
	}
}

#[test]
fn interleaved_compressed_headers_and_fragmented_input_match_independent_streams() {
	let mut wire = Vec::new();
	let mut independent = [ChunkDeserializer::new(), ChunkDeserializer::new()];
	let mut expected = Vec::new();
	for decoder in &mut independent {
		decoder.set_max_chunk_size(2).unwrap();
	}
	for format in 0..4 {
		let mut packets = Vec::new();
		for (index, csid) in [6, 4].into_iter().enumerate() {
			let payload = vec![0xa0 + index as u8 + format; if format == 0 { 4 } else { 6 }];
			let (mut packet, header, extended) = match format {
				0 => (
					form_type_0_chunk(csid, 10 + index as u32, 11 + index as u32, 9, &payload, 2),
					12,
					None,
				),
				1 => (form_type_1_chunk(csid, 16777220, 8, &payload), 12, Some(16777220)),
				2 => (form_type_2_chunk(csid, 10, &payload), 4, None),
				_ => (form_type_3_chunk(csid, &payload, 2, None), 1, None),
			};
			if format == 1 || format == 2 {
				packet.truncate(header + 2);
				packet.extend(form_type_3_chunk(csid, &payload[2..], 2, extended));
			}
			let mut result = Vec::new();
			drain(&mut independent[index], &packet, &mut result);
			assert_eq!(result.len(), 1);
			assert_eq!(result[0].data.as_ref(), payload);
			assert_eq!(result[0].message_stream_id, 11 + index as u32);
			assert_eq!(result[0].type_id, if format == 0 { 9 } else { 8 });
			let timestamp = [10, 16777230, 16777240, 16777250][format as usize] + index as u32;
			assert_eq!(result[0].timestamp, RtmpTimestamp::new(timestamp));
			packets.push((packet, header + 2, result.remove(0)));
		}
		wire.extend_from_slice(&packets[0].0[..packets[0].1]);
		wire.extend_from_slice(&packets[1].0);
		wire.extend_from_slice(&packets[0].0[packets[0].1..]);
		expected.push(packets.remove(1).2);
		expected.push(packets.remove(0).2);
	}
	for fragment in [1, 2, 7, wire.len()] {
		let mut decoder = ChunkDeserializer::new();
		decoder.set_max_chunk_size(2).unwrap();
		let mut result = Vec::new();
		for bytes in wire.chunks(fragment) {
			drain(&mut decoder, bytes, &mut result);
		}
		assert_eq!(result, expected);
		assert_eq!(decoder.get_next_message(&[]).unwrap(), None);
		assert!(decoder.assemblies.is_empty());
		assert_eq!(decoder.assembly_bytes, 0);
	}
}

/// Asserts a failed decoder released everything it retained and refuses further input.
fn assert_released(decoder: &mut ChunkDeserializer) {
	assert!(decoder.assemblies.is_empty());
	assert!(decoder.previous_headers.is_empty());
	assert!(decoder.buffer.is_empty());
	assert_eq!(decoder.assembly_bytes, 0);
	// A fresh full header would decode on a reset decoder, but the stream lost sync.
	let valid = form_type_0_chunk(2, 0, 1, 9, &[42], 128);
	for input in [&valid[..], &[]] {
		assert!(matches!(
			decoder.get_next_message(input),
			Err(ChunkDeserializationError::Poisoned)
		));
	}
}

#[test]
fn chunk_stream_limit_includes_incomplete_ids_and_releases_connection() {
	let mut decoder = ChunkDeserializer::new();
	decoder.set_max_chunk_size(1).unwrap();
	for csid in 2..2 + MAX_CHUNK_STREAMS as u32 {
		let packet = form_type_0_chunk(csid, 0, 1, 9, &[42; 2], 1);
		let header = if csid < 64 { 12 } else { 13 };
		assert_eq!(decoder.get_next_message(&packet[..header + 1]).unwrap(), None);
	}
	assert_eq!(decoder.previous_headers.len(), MAX_CHUNK_STREAMS);
	assert_eq!(decoder.assemblies.len(), MAX_CHUNK_STREAMS);
	assert_eq!(decoder.assembly_bytes, MAX_CHUNK_STREAMS * 2);
	let packet = form_type_0_chunk(258, 0, 1, 9, &[42], 1);
	assert!(matches!(
		decoder.get_next_message(&packet),
		Err(ChunkDeserializationError::ChunkStreamLimit)
	));
	assert_released(&mut decoder);
}

#[test]
fn completed_ids_retain_headers_and_reuse_does_not_consume_slots() {
	let mut decoder = ChunkDeserializer::new();
	for csid in 2..2 + MAX_CHUNK_STREAMS as u32 {
		let packet = form_type_0_chunk(csid, 0, 1, 9, &[42], 128);
		assert!(decoder.get_next_message(&packet).unwrap().is_some());
	}
	for _ in 0..100 {
		let packet = form_type_3_chunk(2, &[42], 128, None);
		assert!(decoder.get_next_message(&packet).unwrap().is_some());
		assert_eq!(decoder.assembly_bytes, 0);
		assert!(decoder.assemblies.is_empty());
		assert_eq!(decoder.previous_headers.len(), MAX_CHUNK_STREAMS);
	}
	let packet = form_type_0_chunk(258, 0, 1, 9, &[42], 128);
	assert!(matches!(
		decoder.get_next_message(&packet),
		Err(ChunkDeserializationError::ChunkStreamLimit)
	));
	assert_released(&mut decoder);
}

#[test]
fn aggregate_declared_lengths_are_charged_before_allocation() {
	let mut decoder = ChunkDeserializer::new();
	decoder.set_max_chunk_size(1).unwrap();
	for csid in 2..6 {
		let mut first = form_type_0_chunk(csid, 0, 1, 9, &[42], 1);
		first[4..7].copy_from_slice(&[0xff; 3]);
		assert_eq!(decoder.get_next_message(&first).unwrap(), None);
	}
	assert_eq!(decoder.assembly_bytes, MAX_ASSEMBLY_BYTES - 4);
	// Completion gives back the whole reservation, while the other IDs remain incomplete.
	let small = form_type_0_chunk(6, 0, 1, 9, &[42; 4], 1);
	assert!(decoder.get_next_message(&small).unwrap().is_some());
	assert_eq!(decoder.assembly_bytes, MAX_ASSEMBLY_BYTES - 4);
	assert_eq!(decoder.get_next_message(&small[..13]).unwrap(), None);
	assert_eq!(decoder.assembly_bytes, MAX_ASSEMBLY_BYTES);
	// Each assembly holds only the one byte received, not its declared 16 MiB.
	assert!(decoder.assemblies.values().all(|a| a.data.capacity() == 1));
	// A single-chunk message reserves nothing, but a split one is refused.
	let single = form_type_0_chunk(7, 0, 1, 9, &[42], 1);
	assert!(decoder.get_next_message(&single).unwrap().is_some());
	let next = form_type_0_chunk(8, 0, 1, 9, &[42; 2], 1);
	assert!(matches!(
		decoder.get_next_message(&next),
		Err(ChunkDeserializationError::AssemblyLimit)
	));
	assert_released(&mut decoder);
}

#[test]
fn incomplete_message_reservations_are_reclaimed_on_repeated_reuse() {
	let mut decoder = ChunkDeserializer::new();
	let packet = form_type_0_chunk(6, 0, 1, 9, &[42; 200], 128);
	for _ in 0..100 {
		assert_eq!(decoder.get_next_message(&packet[..140]).unwrap(), None);
		assert_eq!(decoder.assembly_bytes, 200);
		assert!(decoder.get_next_message(&packet[140..]).unwrap().is_some());
		assert_eq!(decoder.assembly_bytes, 0);
		assert!(decoder.assemblies.is_empty());
		assert_eq!(decoder.previous_headers.len(), 1);
	}
}

#[test]
fn changed_incomplete_message_header_is_refused_and_releases_other_ids() {
	for (offset, replacement) in [(6, 1), (7, 8), (8, 2), (3, 1)] {
		let mut decoder = ChunkDeserializer::new();
		let packet = form_type_0_chunk(6, 0, 1, 9, &[42; 200], 128);
		assert_eq!(decoder.get_next_message(&packet[..140]).unwrap(), None);
		let other = form_type_0_chunk(4, 0, 1, 8, &[43; 200], 128);
		assert_eq!(decoder.get_next_message(&other[..140]).unwrap(), None);
		let mut changed = packet[..140].to_vec();
		changed[offset] = replacement;
		assert!(matches!(
			decoder.get_next_message(&changed),
			Err(ChunkDeserializationError::InconsistentMessage { csid: 6 })
		));
		assert_released(&mut decoder);
	}
}

#[test]
fn input_budget_is_checked_before_buffering_and_releases_assemblies() {
	let mut decoder = ChunkDeserializer::new();
	let packet = form_type_0_chunk(6, 0, 1, 9, &[42; 200], 128);
	assert_eq!(decoder.get_next_message(&packet[..140]).unwrap(), None);
	let complete = form_type_0_chunk(4, 0, 1, 99, &[43], 128);
	let mut input = complete;
	input.resize(MAX_INPUT_BYTES, 0);
	assert!(decoder.get_next_message(&input).unwrap().is_some());
	assert_eq!(decoder.assembly_bytes, 200);
	// Appending exactly the consumed bytes fits. The zero-filled suffix starts
	// with a valid empty message on CSID 64, which consumes another 13 bytes.
	assert!(decoder.get_next_message(&[0; 13]).unwrap().is_some());
	assert!(matches!(
		decoder.get_next_message(&[0; 14]),
		Err(ChunkDeserializationError::InputLimit)
	));
	assert_released(&mut decoder);
}

/// Encoders may send an extended delta below the 24-bit marker that announced it.
#[test]
fn extended_timestamp_deltas_below_the_marker_are_accepted() {
	for delta in [0, 1, MAX_INITIAL_TIMESTAMP - 1, MAX_INITIAL_TIMESTAMP, u32::MAX] {
		let mut decoder = ChunkDeserializer::new();
		let first = form_type_0_chunk(6, 100, 1, 9, &[42], 128);
		assert!(decoder.get_next_message(&first).unwrap().is_some());
		let mut next = form_type_1_chunk(6, MAX_INITIAL_TIMESTAMP + 1, 9, &[43]);
		next[8..12].copy_from_slice(&delta.to_be_bytes());
		let message = decoder.get_next_message(&next).unwrap().unwrap();
		assert_eq!(message.timestamp, RtmpTimestamp::new(100) + delta, "delta {delta}");
	}
}

/// A message no larger than the chunk size is handed out from the input buffer uncopied.
#[test]
fn single_chunk_messages_share_the_input_buffer() {
	let mut decoder = ChunkDeserializer::new();
	decoder.set_max_chunk_size(4000).unwrap();
	let packet = form_type_0_chunk(6, 0, 1, 9, &[42; 4000], 4000);
	// The first message allocates the CSID's header slot.
	decoder.get_next_message(&packet).unwrap().unwrap();
	let (message, peak) = crate::amf0::allocation::measure(|| decoder.get_next_message(&packet).unwrap().unwrap());
	assert_eq!(message.data, [42; 4000][..]);
	// Sharing the buffer allocates only its reference count.
	assert!(peak < 64, "copied the payload: {peak} bytes");
	assert!(decoder.assemblies.is_empty());
}

#[test]
fn largest_numeric_csid_and_zero_length_messages_are_supported() {
	let mut decoder = ChunkDeserializer::new();
	let mut packet = vec![1, 255, 255];
	packet.extend_from_slice(&[0, 0, 10, 0, 0, 0, 9, 1, 0, 0, 0]);
	let first = decoder.get_next_message(&packet).unwrap().unwrap();
	assert_eq!(first.message_stream_id, 1);
	assert!(first.data.is_empty());
	assert_eq!(decoder.previous_headers.len(), 1);
	assert!(decoder.previous_headers.contains_key(&65599));
	let next = decoder.get_next_message(&[0xc1, 255, 255]).unwrap().unwrap();
	assert_eq!(next.timestamp, RtmpTimestamp::new(20));
	assert!(next.data.is_empty());
	assert!(decoder.assemblies.is_empty());
	assert_eq!(decoder.assembly_bytes, 0);
	assert_eq!(decoder.get_next_message(&[]).unwrap(), None);
}

#[test]
fn abort_releases_only_the_target_assembly_in_both_session_roles() {
	use crate::sessions::{
		ClientSession, ClientSessionConfig, ClientSessionResult, ServerSession, ServerSessionConfig,
		ServerSessionResult,
	};
	let (server, _) = ServerSession::new(ServerSessionConfig::new()).unwrap();
	let client = ClientSession::new(ClientSessionConfig::new());
	let a = form_type_0_chunk(6, 100, 11, 99, &[0xa1; 200], 128);
	let b = form_type_0_chunk(4, 200, 22, 99, &[0xb2; 200], 128);
	let abort = form_type_0_chunk(2, 0, 0, 2, &6u32.to_be_bytes(), 128);
	let replacement = form_type_2_chunk(6, 10, &[0xc3; 200]);
	let replacement = [&replacement[..132], &form_type_3_chunk(6, &[0xc3; 72], 128, None)].concat();
	let bytes = [&a[..140], &b[..140], &abort, &replacement, &b[140..]].concat();
	let expected = [
		MessagePayload {
			timestamp: RtmpTimestamp::new(110),
			message_stream_id: 11,
			type_id: 99,
			data: bytes::Bytes::from(vec![0xc3; 200]),
		},
		MessagePayload {
			timestamp: RtmpTimestamp::new(200),
			message_stream_id: 22,
			type_id: 99,
			data: bytes::Bytes::from(vec![0xb2; 200]),
		},
	];
	let (server, server_results) = server.handle_input(&bytes, Duration::ZERO).unwrap();
	let (client, client_results) = client.handle_input(&bytes, Duration::ZERO).unwrap();
	let server_payloads: Vec<_> = server_results
		.into_iter()
		.map(|result| match result {
			ServerSessionResult::UnhandleableMessageReceived(payload) => payload,
			other => panic!("unexpected result: {other:?}"),
		})
		.collect();
	let client_payloads: Vec<_> = client_results
		.into_iter()
		.map(|result| match result {
			ClientSessionResult::UnhandleableMessageReceived(payload) => payload,
			other => panic!("unexpected result: {other:?}"),
		})
		.collect();
	assert_eq!(server_payloads, expected);
	assert_eq!(client_payloads, expected);
	assert!(server.handle_input(&[], Duration::ZERO).unwrap().1.is_empty());
	assert!(client.handle_input(&[], Duration::ZERO).unwrap().1.is_empty());
}

#[test]
fn abort_reclaims_reservation_and_keeps_compressed_header_history() {
	let mut decoder = ChunkDeserializer::new();
	for csid in [6, 4] {
		let packet = form_type_0_chunk(csid, 0, 1, 9, &[42; 200], 128);
		assert_eq!(decoder.get_next_message(&packet[..140]).unwrap(), None);
	}
	decoder.abort(6);
	assert_eq!(decoder.assembly_bytes, 200);
	assert_eq!(decoder.assemblies.len(), 1);
	assert!(decoder.assemblies.contains_key(&4));
	assert_eq!(decoder.previous_headers.len(), 2);
	decoder.abort(6);
	decoder.abort(65599);
	assert_eq!(decoder.assembly_bytes, 200);
}

#[test]
fn chunk_size_bounds() {
	let mut decoder = ChunkDeserializer::new();
	for chunk_size in [0, 2147483648] {
		assert!(matches!(
			decoder.set_max_chunk_size(chunk_size),
			Err(ChunkDeserializationError::InvalidMaxChunkSize { chunk_size: size }) if size == chunk_size
		));
		assert_eq!(decoder.get_max_chunk_size(), 128);
	}
	decoder.set_max_chunk_size(1).unwrap();
	assert_eq!(decoder.get_max_chunk_size(), 1);
}

#[test]
fn can_read_type_0_chunk_for_every_csid_and_timestamp_width() {
	for csid in [50, 500, 50000] {
		for timestamp in [25, 16777216] {
			let bytes = form_type_0_chunk(csid, timestamp, 5, 3, &[1, 2, 3], INITIAL_MAX_CHUNK_SIZE);
			let result = ChunkDeserializer::new().get_next_message(&bytes).unwrap().unwrap();
			assert_eq!(
				result,
				MessagePayload {
					timestamp: RtmpTimestamp::new(timestamp),
					type_id: 3,
					message_stream_id: 5,
					data: bytes::Bytes::from_static(&[1, 2, 3]),
				},
				"csid {csid}, timestamp {timestamp}"
			);
		}
	}
}

#[test]
fn compressed_headers_accumulate_deltas() {
	for delta in [11, 16777216] {
		let payload = [1, 2, 3];
		let extended = (delta > 16777215).then_some(delta);
		let mut deserializer = ChunkDeserializer::new();
		let chunks = [
			(form_type_0_chunk(50, 25, 5, 3, &payload, INITIAL_MAX_CHUNK_SIZE), 3, 25),
			(form_type_1_chunk(50, 10, 4, &payload), 4, 35),
			(form_type_2_chunk(50, delta, &payload), 4, 35 + delta),
			(
				form_type_3_chunk(50, &payload, INITIAL_MAX_CHUNK_SIZE, extended),
				4,
				35 + 2 * delta,
			),
		];
		for (bytes, type_id, timestamp) in chunks {
			let result = deserializer.get_next_message(&bytes).unwrap().unwrap();
			assert_eq!(
				(result.type_id, result.timestamp, result.message_stream_id),
				(type_id, RtmpTimestamp::new(timestamp), 5),
				"delta {delta}"
			);
			assert_eq!(&result.data[..], &payload[..]);
		}
	}
}

#[test]
fn type_2_chunk_that_exceeds_max_chunk_size_does_not_keep_applying_delta_to_timestamp() {
	// It was noticed that OBS does not totally conform to the RTMP specification.  It will
	// send a type 1 chunk with a time delta for a video packet, but will send the remaining
	// parts of that chunk with a type 3 header (even though the delta should not be applied).
	// this test verifies we can handle that.

	let chunk1 = [
		0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x09, 0x01, 0x00, 0x00, 0x00, 0x01,
	];
	let chunk2 = [
		0x44, 0x00, 0x00, 0x21, 0x00, 0x00, 0x05, 0x09, 0x01, 0x02, 0x03, 0x04, 0xc4, 0x05,
	];

	let mut deserializer = ChunkDeserializer::new();
	deserializer.set_max_chunk_size(4).unwrap();

	let payload1 = deserializer.get_next_message(&chunk1).unwrap().unwrap();
	assert_eq!(payload1.type_id, 0x09, "Incorrect payload 1 type");
	assert_eq!(
		payload1.timestamp,
		RtmpTimestamp::new(0),
		"Incorrect payload 1 timestamp"
	);
	assert_eq!(&payload1.data[..], &[0x01], "Incorrect payload 1 data");

	let payload2 = deserializer.get_next_message(&chunk2).unwrap().unwrap();
	assert_eq!(payload2.type_id, 0x09, "Incorrect payload 2 type");
	assert_eq!(
		payload2.timestamp,
		RtmpTimestamp::new(33),
		"Incorrect payload 2 timestamp"
	);
	assert_eq!(
		&payload2.data[..],
		&[0x01, 0x02, 0x03, 0x04, 0x05],
		"Incorrect payload 2 data"
	);
}

#[test]
fn can_read_type_3_chunk_that_follows_type_0_has_extended_timestamp() {
	let chunk1 = [
		0x06, 0xff, 0xff, 0xff, 0x00, 0x00, 0x07, 0x09, 0x01, 0x00, 0x00, 0x00, 0x01, 0xff, 0xff, 0xff, 0x01, 0x02,
		0x03, 0x04,
	];
	let chunk2 = [0xc6, 0x01, 0xff, 0xff, 0xff, 0x05, 0x06, 0x07];
	let mut deserializer = ChunkDeserializer::new();
	deserializer.set_max_chunk_size(4).unwrap();
	let _ = deserializer.get_next_message(&chunk1).unwrap();
	let payload = deserializer.get_next_message(&chunk2).unwrap().unwrap();
	assert_eq!(payload.type_id, 0x09, "Incorrect payload type");
	assert_eq!(
		payload.timestamp,
		RtmpTimestamp::new(0x1ffffff),
		"Incorrect payload timestamp"
	);
	assert_eq!(
		&payload.data[..],
		&[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07],
		"Incorrect payload data"
	);
}

fn form_type_0_chunk(
	csid: u32,
	timestamp: u32,
	message_stream_id: u32,
	type_id: u8,
	payload: &[u8],
	max_chunk_length: usize,
) -> Vec<u8> {
	let mut cursor = Cursor::new(Vec::new());
	if csid < 64 {
		cursor.write_u8(csid as u8).unwrap();
	} else if csid < 319 {
		cursor.write_u8(0_u8).unwrap();
		cursor.write_u8((csid - 64) as u8).unwrap();
	} else {
		cursor.write_u8(1_u8).unwrap();
		cursor.write_u16::<BigEndian>((csid - 64) as u16).unwrap();
	}

	let standard_timestamp = if timestamp >= 16777215 { 16777215 } else { timestamp };
	cursor.write_u24::<BigEndian>(standard_timestamp).unwrap();
	cursor.write_u24::<BigEndian>(payload.len() as u32).unwrap();
	cursor.write_u8(type_id).unwrap();
	cursor.write_u32::<LittleEndian>(message_stream_id).unwrap();

	let mut option_extended_timestamp = None;
	if timestamp > 16777215 {
		cursor.write_u32::<BigEndian>(timestamp).unwrap();
		option_extended_timestamp = Some(timestamp);
	}

	// If the payload is over max_chunk_length, assume we want to form a split message
	// and therefore need to only write the max chunk amount of the payload in this request
	// and append a type 3 chunk with the rest
	if payload.len() > max_chunk_length {
		cursor.write_all(&payload[..max_chunk_length]).unwrap();

		let next_chunk = form_type_3_chunk(
			csid,
			&payload[max_chunk_length..],
			max_chunk_length,
			option_extended_timestamp,
		);
		cursor.write_all(&next_chunk).unwrap();
	} else {
		cursor.write_all(payload).unwrap();
	}

	cursor.into_inner()
}

fn form_type_1_chunk(csid: u32, delta: u32, type_id: u8, payload: &[u8]) -> Vec<u8> {
	let mut cursor = Cursor::new(Vec::new());
	if csid < 64 {
		cursor.write_u8((csid as u8) | 0b01000000).unwrap();
	} else if csid < 319 {
		cursor.write_u8(0b01000000).unwrap();
		cursor.write_u8((csid - 64) as u8).unwrap();
	} else {
		cursor.write_u8(1_u8 | 0b01000000).unwrap();
		cursor.write_u16::<BigEndian>((csid - 64) as u16).unwrap();
	}

	let standard_timestamp = if delta >= 16777215 { 16777215 } else { delta };
	cursor.write_u24::<BigEndian>(standard_timestamp).unwrap();
	cursor.write_u24::<BigEndian>(payload.len() as u32).unwrap();
	cursor.write_u8(type_id).unwrap();

	if delta > 16777215 {
		cursor.write_u32::<BigEndian>(delta).unwrap();
	}

	cursor.write_all(payload).unwrap();

	cursor.into_inner()
}

fn form_type_2_chunk(csid: u32, delta: u32, payload: &[u8]) -> Vec<u8> {
	let mut cursor = Cursor::new(Vec::new());
	if csid < 64 {
		cursor.write_u8((csid as u8) | 0b10000000).unwrap();
	} else if csid < 319 {
		cursor.write_u8(0b10000000).unwrap();
		cursor.write_u8((csid - 64) as u8).unwrap();
	} else {
		cursor.write_u8(1_u8 | 0b10000000).unwrap();
		cursor.write_u16::<BigEndian>((csid - 64) as u16).unwrap();
	}

	let standard_timestamp = if delta >= 16777215 { 16777215 } else { delta };
	cursor.write_u24::<BigEndian>(standard_timestamp).unwrap();

	if delta > 16777215 {
		cursor.write_u32::<BigEndian>(delta).unwrap();
	}

	cursor.write_all(payload).unwrap();

	cursor.into_inner()
}

fn form_type_3_chunk(
	csid: u32,
	payload: &[u8],
	max_chunk_length: usize,
	option_extended_timestamp: Option<u32>,
) -> Vec<u8> {
	let mut cursor = Cursor::new(Vec::new());
	if csid < 64 {
		cursor.write_u8((csid as u8) | 0b11000000).unwrap();
	} else if csid < 319 {
		cursor.write_u8(0b11000000).unwrap();
		cursor.write_u8((csid - 64) as u8).unwrap();
	} else {
		cursor.write_u8(1_u8 | 0b11000000).unwrap();
		cursor.write_u16::<BigEndian>((csid - 64) as u16).unwrap();
	}

	if let Some(extended_timestamp) = option_extended_timestamp {
		assert!(
			extended_timestamp >= MAX_INITIAL_TIMESTAMP,
			"timestamp was less than 0xffffff"
		);
		cursor.write_u32::<BigEndian>(extended_timestamp).unwrap();
	}

	// If the payload is over max_chunk_length, assume we want to form a split message
	// and therefore need to only write the max chunk amount of the payload in this request
	// and append a type 3 chunk with the rest
	if payload.len() > max_chunk_length {
		cursor.write_all(&payload[..max_chunk_length]).unwrap();

		let next_chunk = form_type_3_chunk(
			csid,
			&payload[max_chunk_length..],
			max_chunk_length,
			option_extended_timestamp,
		);
		cursor.write_all(&next_chunk).unwrap();
	} else {
		cursor.write_all(payload).unwrap();
	}

	cursor.into_inner()
}
