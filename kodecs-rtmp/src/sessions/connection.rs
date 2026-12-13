use crate::amf0::Amf0Value;
use crate::chunk_io::{ChunkDeserializationError, ChunkDeserializer, ChunkSerializationError, ChunkSerializer, Packet};
use crate::messages::{
	MessageDeserializationError, MessagePayload, MessageSerializationError, PeerBandwidthLimitType, RtmpMessage,
	UserControlEvent,
};
use crate::sessions::StreamMetadata;
use crate::time::RtmpTimestamp;
use std::num::NonZeroU32;
use std::time::Duration;
use thiserror::Error;

/// A chunk or message codec failure in an RTMP session.
#[derive(Debug, Error)]
pub enum CodecError {
	/// Decoding an incoming chunk failed.
	#[error("An error occurred deserializing incoming data: {0}")]
	ChunkDecode(#[from] ChunkDeserializationError),

	/// Encoding an outgoing chunk failed.
	#[error("An error occurred serializing outbound messages: {0}")]
	ChunkEncode(#[from] ChunkSerializationError),

	/// Decoding a message payload failed.
	#[error("An error occurred while attempting to turn a message payload into an RTMP message: {0}")]
	MessageDecode(#[from] MessageDeserializationError),

	/// Encoding a message payload failed.
	#[error("An error occurred while attempting to turn an RTMP message into a message payload: {0}")]
	MessageEncode(#[from] MessageSerializationError),
}

#[derive(Default)]
pub(super) struct Connection {
	pub(super) serializer: ChunkSerializer,
	pub(super) deserializer: ChunkDeserializer,
	/// How many bytes the peer may send between our acknowledgements. A zero window would
	/// acknowledge every read, so it disables acknowledgements like no window at all.
	pub(super) peer_window_ack_size: Option<NonZeroU32>,
	pub(super) bytes_received: u64,
	pub(super) bytes_received_at_last_ack: u64,
	/// The peer's bandwidth limit in effect, which a Soft or Dynamic limit refines.
	peer_bandwidth: Option<(u32, PeerBandwidthLimitType)>,
	/// The window we last announced, so a bandwidth limit announces only a change.
	window_ack_size_sent: Option<u32>,
}

/// Result of handling protocol control messages shared by client and server sessions.
pub(super) enum CommonControl {
	Handled(Option<Packet>),
	Acknowledgement { bytes_received: u32 },
	PingResponse { timestamp: RtmpTimestamp },
	Unhandled(RtmpMessage),
}

impl Connection {
	pub(super) fn send(
		&mut self,
		message: RtmpMessage,
		timestamp: RtmpTimestamp,
		stream_id: u32,
		force_uncompressed: bool,
		can_be_dropped: bool,
	) -> Result<Packet, CodecError> {
		let payload = message.into_message_payload(timestamp, stream_id)?;
		Ok(self
			.serializer
			.serialize(&payload, force_uncompressed, can_be_dropped)?)
	}

	pub(super) fn acknowledge(&mut self, timestamp: RtmpTimestamp) -> Result<Option<Packet>, CodecError> {
		let received = self.bytes_received;
		if self
			.peer_window_ack_size
			.is_some_and(|window| received - self.bytes_received_at_last_ack >= u64::from(window.get()))
		{
			// RTMP carries the cumulative count modulo 2^32.
			let message = RtmpMessage::Acknowledgement {
				sequence_number: received as u32,
			};
			let packet = self.send(message, timestamp, 0, false, false)?;
			self.bytes_received_at_last_ack = received;
			Ok(Some(packet))
		} else {
			Ok(None)
		}
	}

	/// Announces how many bytes we may send before the peer must acknowledge them.
	pub(super) fn window_acknowledgement(
		&mut self,
		size: u32,
		timestamp: RtmpTimestamp,
		force_uncompressed: bool,
	) -> Result<Packet, CodecError> {
		let packet = self.send(
			RtmpMessage::WindowAcknowledgement { size },
			timestamp,
			0,
			force_uncompressed,
			false,
		)?;
		self.window_ack_size_sent = Some(size);
		Ok(packet)
	}

	/// Applies the peer's bandwidth limit (RTMP 5.4.5), answering with the window it implies
	/// when that differs from the one last announced.
	fn set_peer_bandwidth(
		&mut self,
		size: u32,
		limit_type: PeerBandwidthLimitType,
		timestamp: RtmpTimestamp,
	) -> Result<Option<Packet>, CodecError> {
		use PeerBandwidthLimitType::{Dynamic, Hard, Soft};
		let limit = match (limit_type, &self.peer_bandwidth) {
			(Hard, _) | (Dynamic, Some((_, Hard))) => (size, Hard),
			(Soft, Some((current, _))) => (size.min(*current), Soft),
			(Soft, None) => (size, Soft),
			// A dynamic limit applies only over a hard one.
			(Dynamic, _) => return Ok(None),
		};
		let window = limit.0;
		self.peer_bandwidth = Some(limit);
		if self.window_ack_size_sent == Some(window) {
			return Ok(None);
		}
		self.window_acknowledgement(window, timestamp, false).map(Some)
	}

	/// The window we last announced to the peer, if any.
	pub(super) fn announced_window(&self) -> Option<u32> {
		self.window_ack_size_sent
	}

	/// The peer's bandwidth limit in effect: how many bytes we may send it unacknowledged.
	pub(super) fn peer_bandwidth(&self) -> Option<u32> {
		self.peer_bandwidth.as_ref().map(|(size, _)| *size)
	}

	pub(super) fn ping(&mut self, elapsed: Duration) -> Result<(Packet, RtmpTimestamp), CodecError> {
		let timestamp = RtmpTimestamp::from_elapsed(elapsed);
		let message = RtmpMessage::UserControl(UserControlEvent::PingRequest(timestamp));
		Ok((self.send(message, timestamp, 0, false, false)?, timestamp))
	}

	pub(super) fn pong(&mut self, echo: RtmpTimestamp, timestamp: RtmpTimestamp) -> Result<Packet, CodecError> {
		self.send(
			RtmpMessage::UserControl(UserControlEvent::PingResponse(echo)),
			timestamp,
			0,
			false,
			false,
		)
	}

	/// Handles control messages whose behavior is identical across client and server sessions.
	pub(super) fn handle_common(
		&mut self,
		message: RtmpMessage,
		outbound_timestamp: RtmpTimestamp,
	) -> Result<CommonControl, CodecError> {
		Ok(match message {
			RtmpMessage::Abort { stream_id } => {
				self.deserializer.abort(stream_id);
				CommonControl::Handled(None)
			}
			RtmpMessage::SetChunkSize { size } => {
				self.deserializer.set_max_chunk_size(size as usize)?;
				CommonControl::Handled(None)
			}
			RtmpMessage::WindowAcknowledgement { size } => {
				self.peer_window_ack_size = NonZeroU32::new(size);
				CommonControl::Handled(None)
			}
			RtmpMessage::SetPeerBandwidth { size, limit_type } => {
				CommonControl::Handled(self.set_peer_bandwidth(size, limit_type, outbound_timestamp)?)
			}
			RtmpMessage::Acknowledgement { sequence_number } => CommonControl::Acknowledgement {
				bytes_received: sequence_number,
			},
			RtmpMessage::UserControl(UserControlEvent::PingRequest(timestamp)) => {
				CommonControl::Handled(Some(self.pong(timestamp, outbound_timestamp)?))
			}
			RtmpMessage::UserControl(UserControlEvent::PingResponse(timestamp)) => {
				CommonControl::PingResponse { timestamp }
			}
			RtmpMessage::UserControl(_) => CommonControl::Handled(None),
			other => CommonControl::Unhandled(other),
		})
	}
}

/// Feeds `bytes` through `session`'s chunk deserializer, advancing `session` across any
/// state transitions triggered by the decoded messages, then emits a window ack if due.
pub(super) fn receive<S, R, E>(
	mut session: S,
	mut bytes: &[u8],
	elapsed: Duration,
	mut on_message: impl FnMut(S, MessagePayload, RtmpTimestamp) -> Result<(S, Vec<R>), E>,
	connection: impl Fn(&mut S) -> &mut Connection,
	outbound: impl Fn(Packet) -> R,
) -> Result<(S, Vec<R>), E>
where
	E: From<CodecError>,
{
	let timestamp = RtmpTimestamp::from_elapsed(elapsed);
	let mut results = Vec::new();
	connection(&mut session).bytes_received += bytes.len() as u64;
	while let Some(payload) = connection(&mut session)
		.deserializer
		.get_next_message(bytes)
		.map_err(CodecError::from)?
	{
		let (next, emitted) = on_message(session, payload, timestamp)?;
		session = next;
		results.extend(emitted);
		bytes = &[];
	}
	// A window received in this read already applies to its bytes.
	if let Some(packet) = connection(&mut session).acknowledge(timestamp)? {
		results.push(outbound(packet));
	}
	Ok((session, results))
}

/// Builds an `onMetaData` AMF0 data message, optionally prefixed with `@setDataFrame` for publishers.
pub(super) fn metadata_message(metadata: &StreamMetadata, with_set_data_frame: bool) -> RtmpMessage {
	let mut values = Vec::with_capacity(if with_set_data_frame { 3 } else { 2 });
	if with_set_data_frame {
		values.push(Amf0Value::Utf8String("@setDataFrame".to_string()));
	}
	values.push(Amf0Value::Utf8String("onMetaData".to_string()));
	values.push(Amf0Value::Object(metadata.to_properties()));
	RtmpMessage::Amf0Data { values }
}

#[cfg(test)]
pub(super) fn assert_window_ack_in_same_read(mut handle: impl FnMut(&[u8]) -> Option<Packet>) {
	let payload = RtmpMessage::WindowAcknowledgement { size: 1 }
		.into_message_payload(RtmpTimestamp::new(0), 0)
		.unwrap();
	let packet = ChunkSerializer::new().serialize(&payload, false, false).unwrap();
	let ack = handle(&packet.bytes).expect("expected an outbound ack packet");
	let received = u32::try_from(packet.bytes.len()).unwrap();
	assert!(ack.bytes.ends_with(&received.to_be_bytes()), "{:?}", ack.bytes);
}
