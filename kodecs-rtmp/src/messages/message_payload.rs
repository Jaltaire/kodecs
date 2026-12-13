use super::types;
use crate::messages::RtmpMessage;
use crate::messages::{MessageDeserializationError, MessageSerializationError};
use crate::time::RtmpTimestamp;
use byteorder::{BigEndian, ReadBytesExt};
use bytes::Bytes;
use std::fmt;

/// Represents a raw RTMP message
#[derive(PartialEq)]
pub struct MessagePayload {
	/// The message timestamp.
	pub timestamp: RtmpTimestamp,
	/// The RTMP message type ID, such as 8 for audio or 20 for an AMF0 command.
	pub type_id: u8,
	/// The message stream ID: 0 for connection control, or a stream `createStream` returned.
	pub message_stream_id: u32,
	/// The message body.
	pub data: Bytes,
}

impl fmt::Debug for MessagePayload {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(
			f,
			"MessagePayload {{ timestamp: {:?}, type_id: {:?}, message_stream_id: {:?}, data: [..] }}",
			self.timestamp, self.type_id, self.message_stream_id
		)
	}
}

/// AMF0 fields borrowed from the assembled message.
pub enum Amf0Message<'a> {
	/// An AMF0 command (type 20, or type 17 carrying AMF0 behind a zero byte), such as
	/// `connect` or `publish`.
	Command {
		/// The command name.
		name: &'a str,
		/// The transaction ID a response echoes, or 0 for a command expecting none.
		transaction_id: f64,
		/// The command object, often [`Value::Null`](crate::amf0::Value::Null).
		object: crate::amf0::Value<'a>,
		/// The values after the command object.
		arguments: crate::amf0::Values<'a>,
	},
	/// A data message (type 18 or 15), such as `@setDataFrame`, as its values.
	Data(crate::amf0::Values<'a>),
}

impl Default for MessagePayload {
	fn default() -> Self {
		Self::new()
	}
}

impl MessagePayload {
	/// Validate AMF0 without allocating a tree of values.
	pub fn amf0(&self) -> Result<Option<Amf0Message<'_>>, MessageDeserializationError> {
		use crate::amf0::{Value, Values};
		if !matches!(self.type_id, 15 | 17 | 18 | 20) {
			return Ok(None);
		}
		let mut data = self.data.as_ref();
		if self.type_id == 17 && data.first() == Some(&0) {
			data = &data[1..];
		}
		let mut values = Values::decode(data)?;
		if matches!(self.type_id, 15 | 18) {
			return Ok(Some(Amf0Message::Data(values)));
		}
		let Some(Value::Utf8String(name)) = values.next() else {
			return Err(MessageDeserializationError::InvalidMessageFormat);
		};
		let Some(Value::Number(transaction_id)) = values.next() else {
			return Err(MessageDeserializationError::InvalidMessageFormat);
		};
		let object = values.next().ok_or(MessageDeserializationError::InvalidMessageFormat)?;
		Ok(Some(Amf0Message::Command {
			name,
			transaction_id,
			object,
			arguments: values,
		}))
	}

	/// Creates a new message payload with default values.
	///
	/// This is mostly used when all information about a message is not known at creation time
	/// but instead is built up over time (e.g. RTMP chunk deserialization process).
	pub fn new() -> MessagePayload {
		MessagePayload {
			timestamp: RtmpTimestamp::new(0),
			message_stream_id: 0,
			type_id: 0,
			data: Bytes::new(),
		}
	}

	/// Decode control and media messages. AMF0 messages (types 15, 17, 18, and 20) return
	/// `InvalidMessageFormat`: read them through [`MessagePayload::amf0`]'s borrowed views,
	/// which allocate nothing per value a peer sends.
	pub fn to_rtmp_message(&self) -> Result<RtmpMessage, MessageDeserializationError> {
		match self.type_id {
			1 => types::set_chunk_size::deserialize(self.data.clone()),
			2 => Ok(RtmpMessage::Abort {
				stream_id: self.data.as_ref().read_u32::<BigEndian>()?,
			}),
			3 => Ok(RtmpMessage::Acknowledgement {
				sequence_number: self.data.as_ref().read_u32::<BigEndian>()?,
			}),
			4 => types::user_control::deserialize(self.data.clone()),
			5 => Ok(RtmpMessage::WindowAcknowledgement {
				size: self.data.as_ref().read_u32::<BigEndian>()?,
			}),
			6 => types::set_peer_bandwidth::deserialize(self.data.clone()),
			8 => Ok(RtmpMessage::AudioData {
				data: self.data.clone(),
			}),
			9 => Ok(RtmpMessage::VideoData {
				data: self.data.clone(),
			}),
			15 | 17 | 18 | 20 => Err(MessageDeserializationError::InvalidMessageFormat),

			_ => Ok(RtmpMessage::Unknown {
				type_id: self.type_id,
				data: self.data.clone(),
			}),
		}
	}

	/// This creates a `MessagePayload` from an `RtmpMessage`.
	///
	/// Since RTMP messages do not contain timestamp or the conversation stream id these must be
	/// provided at the time of creation.
	pub fn from_rtmp_message(
		message: RtmpMessage,
		timestamp: RtmpTimestamp,
		message_stream_id: u32,
	) -> Result<MessagePayload, MessageSerializationError> {
		let type_id = message.get_message_type_id();

		let bytes = match message {
			RtmpMessage::Unknown { data, .. } | RtmpMessage::AudioData { data } | RtmpMessage::VideoData { data } => {
				data
			}

			RtmpMessage::Abort { stream_id: value }
			| RtmpMessage::Acknowledgement { sequence_number: value }
			| RtmpMessage::WindowAcknowledgement { size: value } => Bytes::copy_from_slice(&value.to_be_bytes()),

			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object,
				mut additional_arguments,
			} => {
				let mut values = vec![
					crate::amf0::Amf0Value::Utf8String(command_name),
					crate::amf0::Amf0Value::Number(transaction_id),
					command_object,
				];
				values.append(&mut additional_arguments);
				Bytes::from(crate::amf0::serialize(&values)?)
			}

			RtmpMessage::Amf0Data { values } => crate::amf0::serialize(&values)?.into(),

			RtmpMessage::SetChunkSize { size } => types::set_chunk_size::serialize(size)?,

			RtmpMessage::SetPeerBandwidth { size, limit_type } => {
				types::set_peer_bandwidth::serialize(limit_type, size)
			}

			RtmpMessage::UserControl(event) => types::user_control::serialize(event),
		};

		Ok(MessagePayload {
			data: bytes,
			type_id,
			message_stream_id,
			timestamp,
		})
	}
}

#[cfg(test)]
impl MessagePayload {
	/// Decode through the session's borrowed view, then own the fields for assertions.
	pub(crate) fn decode_for_test(&self) -> Result<RtmpMessage, MessageDeserializationError> {
		use crate::amf0::Value;
		match self.amf0()? {
			Some(Amf0Message::Command {
				name,
				transaction_id,
				object,
				arguments,
			}) => Ok(RtmpMessage::Amf0Command {
				command_name: name.to_owned(),
				transaction_id,
				command_object: object.into_owned(),
				additional_arguments: arguments.map(Value::into_owned).collect(),
			}),
			Some(Amf0Message::Data(values)) => Ok(RtmpMessage::Amf0Data {
				values: values.map(Value::into_owned).collect(),
			}),
			None => self.to_rtmp_message(),
		}
	}
}
#[cfg(test)]
mod tests {
	use super::{MessagePayload, RtmpMessage};
	use crate::amf0::Amf0Value;
	use crate::messages::PeerBandwidthLimitType;
	use crate::time::RtmpTimestamp;
	use bytes::{BufMut, Bytes, BytesMut};

	#[test]
	fn all_amf_message_types_borrow_the_payload() {
		use crate::amf0::allocation::measure;
		for type_id in [15, 17, 18, 20] {
			let mut data = Vec::new();
			if type_id == 17 {
				data.push(0);
			}
			if matches!(type_id, 17 | 20) {
				data.extend(
					crate::amf0::serialize(&vec![
						Amf0Value::Utf8String("connect".into()),
						Amf0Value::Number(1.0),
						Amf0Value::Null,
					])
					.unwrap(),
				);
			}
			data.extend(std::iter::repeat_n(5, 65536));
			let payload = MessagePayload {
				type_id,
				data: data.into(),
				..MessagePayload::new()
			};
			let (decoded, peak) = measure(|| payload.amf0().unwrap());
			assert!(decoded.is_some());
			assert!(matches!(
				payload.to_rtmp_message(),
				Err(super::MessageDeserializationError::InvalidMessageFormat)
			));
			assert_eq!(peak, 0, "type {type_id} allocated a value tree");
		}
	}

	#[test]
	fn incomplete_command_prefixes_are_rejected() {
		let fields = [Amf0Value::Utf8String("connect".into()), Amf0Value::Number(5.0)];
		for count in 0..=fields.len() {
			let payload = MessagePayload {
				type_id: 20,
				data: crate::amf0::serialize(&fields[..count].to_vec()).unwrap().into(),
				..MessagePayload::new()
			};
			assert!(matches!(
				payload.amf0(),
				Err(super::MessageDeserializationError::InvalidMessageFormat)
			));
		}
	}

	#[test]
	fn control_words_are_big_endian_and_require_four_bytes() {
		let value = 0x12345678;
		for message in [
			RtmpMessage::Abort { stream_id: value },
			RtmpMessage::Acknowledgement { sequence_number: value },
			RtmpMessage::WindowAcknowledgement { size: value },
		] {
			let mut payload = message.clone().into_message_payload(RtmpTimestamp::new(0), 0).unwrap();
			assert_eq!(&payload.data[..], &[0x12, 0x34, 0x56, 0x78]);
			assert_eq!(payload.to_rtmp_message().unwrap(), message);
			payload.data.truncate(3);
			assert!(matches!(
				payload.to_rtmp_message(),
				Err(super::MessageDeserializationError::Io(_))
			));
		}
	}

	#[test]
	fn messages_round_trip_through_their_type_ids() {
		let timestamp = RtmpTimestamp::new(55);
		for (type_id, message) in [
			(1, RtmpMessage::SetChunkSize { size: 33 }),
			(2, RtmpMessage::Abort { stream_id: 23 }),
			(3, RtmpMessage::Acknowledgement { sequence_number: 23 }),
			(5, RtmpMessage::WindowAcknowledgement { size: 23 }),
			(
				6,
				RtmpMessage::SetPeerBandwidth {
					size: 33,
					limit_type: PeerBandwidthLimitType::Hard,
				},
			),
			(
				8,
				RtmpMessage::AudioData {
					data: Bytes::from_static(&[3]),
				},
			),
			(
				9,
				RtmpMessage::VideoData {
					data: Bytes::from_static(&[3]),
				},
			),
			(
				18,
				RtmpMessage::Amf0Data {
					values: vec![Amf0Value::Number(23.3)],
				},
			),
			(
				20,
				RtmpMessage::Amf0Command {
					command_name: "test".to_string(),
					transaction_id: 15.0,
					command_object: Amf0Value::Number(23.0),
					additional_arguments: vec![Amf0Value::Null],
				},
			),
		] {
			let payload = MessagePayload::from_rtmp_message(message.clone(), timestamp, 52).unwrap();
			assert_eq!(
				(payload.type_id, payload.timestamp, payload.message_stream_id),
				(type_id, timestamp, 52)
			);
			assert_eq!(payload.decode_for_test().unwrap(), message);
		}

		let message = RtmpMessage::Unknown {
			type_id: 33,
			data: Bytes::from_static(&[23]),
		};
		let payload = MessagePayload::from_rtmp_message(message, timestamp, 52).unwrap();
		assert_eq!((payload.type_id, &payload.data[..]), (33, &[23][..]));
	}

	#[test]
	fn can_get_rtmp_message_for_amf0_command_flagged_as_amf3() {
		let message = RtmpMessage::Amf0Command {
			command_name: "test".to_string(),
			transaction_id: 15.0,
			command_object: Amf0Value::Number(23.0),
			additional_arguments: vec![Amf0Value::Null],
		};

		let mut payload = MessagePayload::from_rtmp_message(message.clone(), RtmpTimestamp::new(0), 15).unwrap();
		payload.type_id = 17;

		let mut new_data = BytesMut::with_capacity(payload.data.len() + 1);
		new_data.put_u8(0);
		new_data.extend_from_slice(&payload.data);
		payload.data = new_data.freeze();

		let result = payload.decode_for_test().unwrap();

		assert_eq!(result, message);
	}

	#[test]
	fn can_get_rtmp_message_for_amf0_data_payload_flagged_as_amf3() {
		let message = RtmpMessage::Amf0Data {
			values: vec![Amf0Value::Number(23.3)],
		};
		let mut payload = MessagePayload::from_rtmp_message(message.clone(), RtmpTimestamp::new(0), 15).unwrap();
		payload.type_id = 15;

		let result = payload.decode_for_test().unwrap();

		assert_eq!(result, message);
	}
}

#[cfg(test)]
mod test;
