use byteorder::{BigEndian, ReadBytesExt};
use bytes::{BufMut, Bytes, BytesMut};
use std::io::Cursor;

use crate::messages::{MessageDeserializationError, RtmpMessage, UserControlEvent};
use crate::time::RtmpTimestamp;

pub(crate) fn serialize(event: UserControlEvent) -> Bytes {
	let mut data = BytesMut::with_capacity(10);
	match event {
		UserControlEvent::StreamBegin(stream_id) => write_event(&mut data, 0, stream_id),
		UserControlEvent::StreamEof(stream_id) => write_event(&mut data, 1, stream_id),
		UserControlEvent::StreamDry(stream_id) => write_event(&mut data, 2, stream_id),
		UserControlEvent::SetBufferLength {
			stream_id,
			buffer_length,
		} => {
			write_event(&mut data, 3, stream_id);
			data.put_u32(buffer_length);
		}
		UserControlEvent::StreamIsRecorded(stream_id) => write_event(&mut data, 4, stream_id),
		UserControlEvent::PingRequest(timestamp) => write_event(&mut data, 6, timestamp.value),
		UserControlEvent::PingResponse(timestamp) => write_event(&mut data, 7, timestamp.value),
		UserControlEvent::BufferEmpty(stream_id) => write_event(&mut data, 31, stream_id),
		UserControlEvent::BufferReady(stream_id) => write_event(&mut data, 32, stream_id),
	}
	data.freeze()
}

fn write_event(data: &mut BytesMut, event_id: u16, value: u32) {
	data.put_u16(event_id);
	data.put_u32(value);
}

pub(crate) fn deserialize(data: Bytes) -> Result<RtmpMessage, MessageDeserializationError> {
	let mut cursor = Cursor::new(data);
	let event = match cursor.read_u16::<BigEndian>()? {
		0 => UserControlEvent::StreamBegin(cursor.read_u32::<BigEndian>()?),
		1 => UserControlEvent::StreamEof(cursor.read_u32::<BigEndian>()?),
		2 => UserControlEvent::StreamDry(cursor.read_u32::<BigEndian>()?),
		3 => UserControlEvent::SetBufferLength {
			stream_id: cursor.read_u32::<BigEndian>()?,
			buffer_length: cursor.read_u32::<BigEndian>()?,
		},
		4 => UserControlEvent::StreamIsRecorded(cursor.read_u32::<BigEndian>()?),
		6 => UserControlEvent::PingRequest(RtmpTimestamp::new(cursor.read_u32::<BigEndian>()?)),
		7 => UserControlEvent::PingResponse(RtmpTimestamp::new(cursor.read_u32::<BigEndian>()?)),
		31 => UserControlEvent::BufferEmpty(cursor.read_u32::<BigEndian>()?),
		32 => UserControlEvent::BufferReady(cursor.read_u32::<BigEndian>()?),
		_ => return Err(MessageDeserializationError::InvalidMessageFormat),
	};
	Ok(RtmpMessage::UserControl(event))
}

#[cfg(test)]
mod tests {
	use bytes::Bytes;
	use std::io::ErrorKind;

	use crate::messages::{MessageDeserializationError, MessagePayload, RtmpMessage, UserControlEvent};
	use crate::time::RtmpTimestamp;

	#[test]
	fn user_control_events_round_trip_with_known_wire_bytes() {
		let header_timestamp = RtmpTimestamp::new(55);
		let message_stream_id = 52;
		for (value, buffer_length) in [(0_u32, 0_u32), (0x8123_4567, 0xfedc_ba98)] {
			let value_bytes = value.to_be_bytes();
			let buffer_bytes = [value_bytes, buffer_length.to_be_bytes()].concat();
			let timestamp = RtmpTimestamp::new(value);
			let cases: [(u16, UserControlEvent, &[u8]); 9] = [
				(0, UserControlEvent::StreamBegin(value), &value_bytes),
				(1, UserControlEvent::StreamEof(value), &value_bytes),
				(2, UserControlEvent::StreamDry(value), &value_bytes),
				(
					3,
					UserControlEvent::SetBufferLength {
						stream_id: value,
						buffer_length,
					},
					&buffer_bytes,
				),
				(4, UserControlEvent::StreamIsRecorded(value), &value_bytes),
				(6, UserControlEvent::PingRequest(timestamp), &value_bytes),
				(7, UserControlEvent::PingResponse(timestamp), &value_bytes),
				(31, UserControlEvent::BufferEmpty(value), &value_bytes),
				(32, UserControlEvent::BufferReady(value), &value_bytes),
			];

			for (event_id, event, fields) in cases {
				let message = RtmpMessage::UserControl(event);
				let expected = Bytes::from([event_id.to_be_bytes().as_slice(), fields].concat());
				let payload = message
					.clone()
					.into_message_payload(header_timestamp, message_stream_id)
					.unwrap();
				assert_eq!(payload.type_id, 4);
				assert_eq!(payload.timestamp, header_timestamp);
				assert_eq!(payload.message_stream_id, message_stream_id);
				assert_eq!(payload.data, expected, "{message:?}");
				assert_eq!(payload.to_rtmp_message().unwrap(), message);

				for len in 0..expected.len() {
					let truncated = MessagePayload {
						data: expected.slice(..len),
						..payload
					};
					assert!(
						matches!(
							truncated.to_rtmp_message(),
							Err(MessageDeserializationError::Io(error)) if error.kind() == ErrorKind::UnexpectedEof
						),
						"accepted truncated {message:?} with {len} bytes"
					);
				}
			}
		}
	}

	#[test]
	fn rejects_unknown_event_id() {
		let payload = MessagePayload {
			type_id: 4,
			data: Bytes::from_static(&[0, 5, 0, 0, 0, 0]),
			..MessagePayload::new()
		};
		assert!(matches!(
			payload.to_rtmp_message(),
			Err(MessageDeserializationError::InvalidMessageFormat)
		));
	}
}
