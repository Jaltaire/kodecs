//! A scripted peer's side of the wire: it encodes the messages a model sends and decodes what
//! the session under test answers.

use bytes::Bytes;
use kodecs_rtmp::amf0::{Amf0Value, Value};
use kodecs_rtmp::chunk_io::{ChunkDeserializer, ChunkSerializer};
use kodecs_rtmp::messages::{Amf0Message, RtmpMessage};
use kodecs_rtmp::time::RtmpTimestamp;
use std::collections::HashMap;

/// One peer's chunk codec.
#[derive(Default)]
pub struct Wire {
	serializer: ChunkSerializer,
	deserializer: ChunkDeserializer,
}

/// A message the session under test sent, on the message stream it arrived on.
#[derive(Debug)]
pub struct Received {
	pub stream_id: u32,
	pub message: Message,
}

/// A decoded message, with an AMF0 command summarized.
#[derive(Debug)]
pub enum Message {
	/// An AMF0 command, with the `code` of the status object it carries, if any.
	Command {
		name: String,
		transaction_id: f64,
		code: Option<String>,
	},
	/// AMF0 data.
	Data,
	/// Any other message.
	Other(RtmpMessage),
}

impl Message {
	/// Whether this is the command `name`.
	pub fn is_command(&self, name: &str) -> bool {
		matches!(self, Message::Command { name: n, .. } if n == name)
	}

	/// The status code this `onStatus` carries.
	pub fn status(&self) -> Option<&str> {
		match self {
			Message::Command { name, code, .. } if name == "onStatus" => code.as_deref(),
			_ => None,
		}
	}
}

impl Wire {
	/// Shrinks the chunks this peer sends to one byte, returning the `SetChunkSize` announcing it.
	pub fn shrink_chunks(&mut self) -> Vec<u8> {
		self.serializer
			.set_max_chunk_size(1, RtmpTimestamp::new(0))
			.expect("one byte is a valid chunk size")
			.bytes
	}

	/// Encodes `message` on message stream `stream_id`.
	pub fn encode(&mut self, message: RtmpMessage, stream_id: u32) -> Vec<u8> {
		let payload = message
			.into_message_payload(RtmpTimestamp::new(0), stream_id)
			.expect("a scripted message encodes");
		self.serializer
			.serialize(&payload, false, false)
			.expect("a scripted message serializes")
			.bytes
	}

	/// Decodes every message in `bytes`, failing the model where the session's output does not
	/// decode: its chunk stream is then out of step with the peer's.
	pub fn decode(&mut self, bytes: &[u8]) -> Result<Vec<Received>, &'static str> {
		let mut received = Vec::new();
		let mut input = bytes;
		while let Some(payload) = self.deserializer.get_next_message(input).map_err(|_| "OutputDecodes")? {
			input = &[];
			let message = match payload.amf0().map_err(|_| "OutputDecodes")? {
				Some(Amf0Message::Command {
					name,
					transaction_id,
					mut arguments,
					..
				}) => Message::Command {
					name: name.to_owned(),
					transaction_id,
					code: match arguments.next() {
						Some(Value::Object(properties)) => match properties.get("code") {
							Some(Value::Utf8String(code)) => Some(code.to_owned()),
							_ => None,
						},
						_ => None,
					},
				},
				Some(Amf0Message::Data(_)) => Message::Data,
				None => {
					let message = payload.to_rtmp_message().map_err(|_| "OutputDecodes")?;
					if let RtmpMessage::SetChunkSize { size } = message {
						self.deserializer
							.set_max_chunk_size(size as usize)
							.map_err(|_| "OutputDecodes")?;
					}
					Message::Other(message)
				}
			};
			received.push(Received {
				stream_id: payload.message_stream_id,
				message,
			});
		}
		Ok(received)
	}
}

/// An AMF0 command.
pub fn command(name: &str, transaction_id: f64, object: Amf0Value, arguments: Vec<Amf0Value>) -> RtmpMessage {
	RtmpMessage::Amf0Command {
		command_name: name.into(),
		transaction_id,
		command_object: object,
		additional_arguments: arguments,
	}
}

/// A status object as `onStatus` and `_error` carry it.
pub fn status(level: &str, code: &str) -> Amf0Value {
	Amf0Value::Object(HashMap::from([
		("level".into(), Amf0Value::Utf8String(level.into())),
		("code".into(), Amf0Value::Utf8String(code.into())),
		("description".into(), Amf0Value::Utf8String(String::new())),
	]))
}

/// A one-byte media payload.
pub fn media() -> Bytes {
	Bytes::from_static(&[0x17])
}
