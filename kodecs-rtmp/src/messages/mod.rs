/*!
This module contains all the RTMP message types as well as functionality for serializing
and deserializing these messages into payloads.

`MessagePayload`s have auxiliary data about an RTMP message, such as what message stream it is
meant for, the timestamp for the message and what type of message it is.
*/

mod deserialization_errors;
mod message_payload;
mod serialization_errors;
mod types;

pub use self::deserialization_errors::MessageDeserializationError;
pub use self::message_payload::MessagePayload;
pub use self::serialization_errors::MessageSerializationError;
use crate::amf0::Amf0Value;
use crate::time::RtmpTimestamp;
use bytes::Bytes;

/// The type of bandwidth limiting that is being requested
#[derive(Eq, PartialEq, Debug, Clone)]
pub enum PeerBandwidthLimitType {
	/// Peer should limit its output bandwidth to the indicated window size
	Hard,

	/// The peer should limit it's output bandwidth to the window indicated or the limit
	/// already in effect, whichever is smaller.
	Soft,

	/// If we previously had a hard limit, this limit should be treated as hard.  Otherwise ignore.
	Dynamic,
}

/// An RTMP user-control event and its required payload.
#[derive(Eq, PartialEq, Debug, Clone)]
pub enum UserControlEvent {
	/// The identified stream has become functional.
	StreamBegin(u32),

	/// Playback of the identified stream has ended.
	StreamEof(u32),

	/// The identified stream has no more data.
	StreamDry(u32),

	/// The client reports its buffer length for a stream.
	SetBufferLength {
		/// The stream ID.
		stream_id: u32,
		/// The buffer length in milliseconds.
		buffer_length: u32,
	},

	/// The identified stream is recorded.
	StreamIsRecorded(u32),

	/// Probes whether the peer is reachable and carries the sender's timestamp.
	PingRequest(RtmpTimestamp),

	/// Responds to a ping request by echoing its timestamp.
	PingResponse(RtmpTimestamp),

	/// The server has sent a complete buffer for the identified stream and is waiting for its playback.
	BufferEmpty(u32),

	/// The server is starting a new buffer for the identified stream after a buffer-empty event.
	BufferReady(u32),
}

/// An enumeration of all types of RTMP messages that are supported
#[derive(PartialEq, Debug, Clone)]
pub enum RtmpMessage {
	/// This type of message is used when an RTMP message is encountered with a type id that
	/// we do not know about
	Unknown {
		/// The message type ID.
		type_id: u8,
		/// The message body.
		data: Bytes,
	},

	/// Notifies the peer that if it is waiting for chunks to complete a message that it should
	/// discard the chunks it has already received.
	Abort {
		/// The chunk stream ID whose partial message to discard.
		stream_id: u32,
	},

	/// Confirms the bytes received so far on the connection, modulo 2^32.
	Acknowledgement {
		/// The total bytes received, modulo 2^32.
		sequence_number: u32,
	},

	/// A command being sent, encoded with amf0 values
	Amf0Command {
		/// The command name, such as `connect` or `_result`.
		command_name: String,
		/// The transaction ID a response echoes, or 0 for a command expecting none.
		transaction_id: f64,
		/// The command object, often [`Amf0Value::Null`].
		command_object: Amf0Value,
		/// The values after the command object.
		additional_arguments: Vec<Amf0Value>,
	},

	/// A message containing an array of data encoded as amf0 values
	Amf0Data {
		/// The encoded values, in order.
		values: Vec<Amf0Value>,
	},

	/// A message containing audio data
	AudioData {
		/// The FLV audio tag body.
		data: Bytes,
	},

	/// Tells the peer that the maximum chunk size for RTMP chunks it will be sending is changing
	/// to the specified size.
	SetChunkSize {
		/// The new maximum chunk size in bytes.
		size: u32,
	},

	/// Indicates that the peer should limit its output bandwidth
	SetPeerBandwidth {
		/// The acknowledgement window size in bytes.
		size: u32,
		/// How the peer applies the limit.
		limit_type: PeerBandwidthLimitType,
	},

	/// Notifies the peer of an event, such as a stream being
	/// created or telling the peer how much of a buffer it should have.
	UserControl(UserControlEvent),

	/// A message containing video data
	VideoData {
		/// The FLV video tag body.
		data: Bytes,
	},

	/// Notifies the peer how many bytes should be received before sending an `Acknowledgement`
	/// message
	WindowAcknowledgement {
		/// The window size in bytes.
		size: u32,
	},
}

impl RtmpMessage {
	/// Serialize this message into a payload on `message_stream_id` at `timestamp`.
	pub fn into_message_payload(
		self,
		timestamp: RtmpTimestamp,
		message_stream_id: u32,
	) -> Result<MessagePayload, MessageSerializationError> {
		MessagePayload::from_rtmp_message(self, timestamp, message_stream_id)
	}

	/// The RTMP message type ID this message serializes as.
	pub fn get_message_type_id(&self) -> u8 {
		match *self {
			RtmpMessage::Unknown { type_id, data: _ } => type_id,
			RtmpMessage::Abort { stream_id: _ } => 2_u8,
			RtmpMessage::Acknowledgement { sequence_number: _ } => 3_u8,
			RtmpMessage::Amf0Command {
				command_name: _,
				transaction_id: _,
				command_object: _,
				additional_arguments: _,
			} => 20_u8,
			RtmpMessage::Amf0Data { values: _ } => 18_u8,
			RtmpMessage::AudioData { data: _ } => 8_u8,
			RtmpMessage::SetChunkSize { size: _ } => 1_u8,
			RtmpMessage::SetPeerBandwidth { size: _, limit_type: _ } => 6_u8,
			RtmpMessage::UserControl(_) => 4_u8,
			RtmpMessage::VideoData { data: _ } => 9_u8,
			RtmpMessage::WindowAcknowledgement { size: _ } => 5_u8,
		}
	}
}

pub use message_payload::Amf0Message;
