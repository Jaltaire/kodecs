mod config;
mod errors;
mod events;
mod publish_mode;
mod result;
mod state;

#[cfg(test)]
mod tests;

use super::connection::{CommonControl, Connection, metadata_message, receive};
use crate::amf0::{Amf0Value, Value, Values};
#[cfg(any(test, feature = "fuzz"))]
use crate::chunk_io::ChunkDeserializer;
use crate::chunk_io::Packet;
use crate::messages::{Amf0Message, MessagePayload, PeerBandwidthLimitType, RtmpMessage, UserControlEvent};
use crate::sessions::capabilities::{
	FOURCC_CAN_DECODE, exact_u32, merge_fourcc_support, parse_caps_ex, parse_fourcc_info_map, parse_fourcc_list,
};
use crate::sessions::{CodecError, StreamMetadata};
use crate::time::RtmpTimestamp;
use bytes::Bytes;
use std::collections::HashMap;
use std::time::Duration;

pub use self::config::ServerSessionConfig;
pub use self::errors::ServerSessionError;
pub use self::events::{PlayStartValue, ServerSessionEvent};
pub use self::publish_mode::PublishMode;
pub use self::result::ServerSessionResult;
pub use self::state::{
	Completed, ConnectRequested, Connected, PlayRequested, Playing, PublishRequested, Publishing, ServerState, Started,
	StreamCreated,
};

type ServerStepResult = Result<(ServerSessionAny, Vec<ServerSessionResult>), ServerSessionError>;

/// A session that represents the server side of a single RTMP connection in state `S`.
///
/// The `ServerSession` encapsulates the process of parsing RTMP chunks coming in from a client
/// into RTMP messages and performs common server side workflows to handle those messages.
///
/// State transitions are enforced at compile time:
/// - [`Started`] -> [`ConnectRequested`] (on `connect`) -> [`Connected`] (via [`ServerSession::accept_connect`])
///   -> [`StreamCreated`] (on `createStream`) -> [`PublishRequested`] / [`PlayRequested`]
///   -> [`Publishing`] / [`Playing`] -> [`Completed`].
///
/// ```compile_fail,E0599
/// # use kodecs_rtmp::sessions::{ServerSession, server::Started};
/// # use std::time::Duration;
/// fn cannot_accept_before_request(session: ServerSession<Started>) {
///     let _ = session.accept_connect(Duration::ZERO);
/// }
/// ```
///
/// ```compile_fail,E0599
/// # use bytes::Bytes;
/// # use kodecs_rtmp::sessions::{ServerSession, server::Publishing};
/// # use kodecs_rtmp::time::RtmpTimestamp;
/// fn cannot_send_video_while_publishing(mut session: ServerSession<Publishing>) {
///     let _ = session.send_video_data(Bytes::new(), RtmpTimestamp::new(0), false);
/// }
/// ```
pub struct ServerSession<S: ServerState = Started> {
	connection: Connection,
	fms_version: String,
	state: S,
}

/// An RTMP server session in whichever typestate it currently occupies.
///
/// Returned by [`ServerSession::handle_input`] so callers driving a sans-io read loop can
/// match on the new typed session after wire messages advance the protocol state.
pub enum ServerSessionAny {
	/// Waiting for `connect`; see [`Started`].
	Started(ServerSession<Started>),
	/// Waiting for the caller to answer `connect`; see [`ConnectRequested`].
	ConnectRequested(ServerSession<ConnectRequested>),
	/// Waiting for `createStream`; see [`Connected`].
	Connected(ServerSession<Connected>),
	/// Waiting for `publish` or `play`; see [`StreamCreated`].
	StreamCreated(ServerSession<StreamCreated>),
	/// Waiting for the caller to answer `publish`; see [`PublishRequested`].
	PublishRequested(ServerSession<PublishRequested>),
	/// Waiting for the caller to answer `play`; see [`PlayRequested`].
	PlayRequested(ServerSession<PlayRequested>),
	/// Receiving the client's published stream; see [`Publishing`].
	Publishing(ServerSession<Publishing>),
	/// Sending a played stream to the client; see [`Playing`].
	Playing(ServerSession<Playing>),
	/// Finished; see [`Completed`].
	Completed(ServerSession<Completed>),
}

macro_rules! impl_server_any {
	($($variant:ident),* $(,)?) => {
		$(
			impl From<ServerSession<$variant>> for ServerSessionAny {
				fn from(s: ServerSession<$variant>) -> Self {
					Self::$variant(s)
				}
			}
		)*

		impl std::fmt::Debug for ServerSessionAny {
			fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
				match self {
					$(Self::$variant(_) => f.write_str(concat!("ServerSessionAny::", stringify!($variant))),)*
				}
			}
		}
	};
}

impl_server_any!(
	Started,
	ConnectRequested,
	Connected,
	StreamCreated,
	PublishRequested,
	PlayRequested,
	Publishing,
	Playing,
	Completed,
);

impl<S: ServerState> ServerSession<S> {
	fn transition<N: ServerState>(self, state: N) -> ServerSession<N> {
		ServerSession {
			connection: self.connection,
			fms_version: self.fms_version,
			state,
		}
	}

	fn send(
		&mut self,
		message: RtmpMessage,
		timestamp: RtmpTimestamp,
		stream_id: u32,
		force_uncompressed: bool,
		can_be_dropped: bool,
	) -> Result<Packet, ServerSessionError> {
		Ok(self
			.connection
			.send(message, timestamp, stream_id, force_uncompressed, can_be_dropped)?)
	}

	/// The chunk decoder fed by `handle_input`, for the fuzz target's bounds check.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn deserializer(&self) -> &ChunkDeserializer {
		&self.connection.deserializer
	}

	/// The peer's Set Peer Bandwidth limit in effect (RTMP 5.4.5): how many bytes we may have
	/// sent it unacknowledged. The session does not hold sends back; a transport that honors
	/// the limit compares it with the acknowledgement events.
	pub fn peer_bandwidth(&self) -> Option<u32> {
		self.connection.peer_bandwidth()
	}

	/// Sends a ping request to the client.
	///
	/// `elapsed` is monotonic time since session creation (`Duration::ZERO` at creation)
	/// and must never decrease between calls.
	pub fn send_ping_request(&mut self, elapsed: Duration) -> Result<(Packet, RtmpTimestamp), ServerSessionError> {
		Ok(self.connection.ping(elapsed)?)
	}

	/// Takes in bytes encoding RTMP chunks and returns the updated session together with
	/// any responses or events to react to.
	///
	/// `elapsed` is monotonic time since session creation (`Duration::ZERO` at creation)
	/// and must never decrease between calls.
	pub fn handle_input(self, bytes: &[u8], elapsed: Duration) -> ServerStepResult
	where
		ServerSessionAny: From<Self>,
	{
		ServerSessionAny::from(self).handle_input(bytes, elapsed)
	}
}

impl ServerSession<Started> {
	/// Creates a new server session in the [`Started`] state.
	///
	/// Returns the initial outbound RTMP messages with timestamp zero.
	pub fn new(config: ServerSessionConfig) -> Result<(Self, Vec<ServerSessionResult>), ServerSessionError> {
		let mut session = ServerSession {
			connection: Connection::default(),
			fms_version: config.fms_version,
			state: Started::new(),
		};

		let mut results = Vec::with_capacity(5);
		let timestamp = RtmpTimestamp::new(0);

		let chunk_size_packet = session
			.connection
			.serializer
			.set_max_chunk_size(config.chunk_size, timestamp)
			.map_err(CodecError::from)?;
		results.push(ServerSessionResult::OutboundResponse(chunk_size_packet));

		let window_ack_packet = session
			.connection
			.window_acknowledgement(config.window_ack_size, timestamp, true)?;
		results.push(ServerSessionResult::OutboundResponse(window_ack_packet));

		let begin_message = RtmpMessage::UserControl(UserControlEvent::StreamBegin(0));
		let begin_packet = session.send(begin_message, timestamp, 0, true, false)?;
		results.push(ServerSessionResult::OutboundResponse(begin_packet));

		let peer_message = RtmpMessage::SetPeerBandwidth {
			size: config.peer_bandwidth,
			limit_type: PeerBandwidthLimitType::Dynamic,
		};
		let peer_packet = session.send(peer_message, timestamp, 0, true, false)?;
		results.push(ServerSessionResult::OutboundResponse(peer_packet));

		if config.send_on_bw_done_message_on_start {
			let bw_done_message = RtmpMessage::Amf0Command {
				command_name: "onBWDone".to_string(),
				transaction_id: 0.0,
				command_object: Amf0Value::Null,
				additional_arguments: vec![Amf0Value::Number(8192_f64)],
			};

			let bw_done_packet = session.send(bw_done_message, timestamp, 0, true, false)?;
			results.push(ServerSessionResult::OutboundResponse(bw_done_packet));
		}

		Ok((session, results))
	}

	/// Sets extra name-value pairs to include in the command (properties) object of the
	/// `_result` sent when a connection request is accepted, alongside `fmsVer` and
	/// `capabilities`. This lets a server advertise enhanced-RTMP capabilities (e.g.
	/// `videoFourCcInfoMap`, `audioFourCcInfoMap`, `capsEx`) in its connect response.
	///
	/// Keys here override the built-in `fmsVer`/`capabilities` if they collide.
	pub fn set_connect_response_properties(&mut self, properties: HashMap<String, Amf0Value>) {
		self.state.connect_response_properties = properties;
	}
}

impl ServerSession<ConnectRequested> {
	/// The RTMP application name requested by the client.
	pub fn app_name(&self) -> &str {
		&self.state.app_name
	}

	/// Sets extra name-value pairs to include in the connect `_result` command object.
	pub fn set_connect_response_properties(&mut self, properties: HashMap<String, Amf0Value>) {
		self.state.connect_response_properties = properties;
	}

	/// Accepts the pending connection request and advances to [`Connected`].
	pub fn accept_connect(
		mut self,
		elapsed: Duration,
	) -> Result<(ServerSession<Connected>, Vec<ServerSessionResult>), ServerSessionError> {
		let outbound_timestamp = RtmpTimestamp::from_elapsed(elapsed);
		let mut command_object_properties = HashMap::new();
		command_object_properties.insert("fmsVer".to_string(), Amf0Value::Utf8String(self.fms_version.clone()));
		command_object_properties.insert("capabilities".to_string(), Amf0Value::Number(31.0));
		command_object_properties.extend(self.state.connect_response_properties.drain());

		let description = "Successfully connected on app: ".to_string() + &self.state.app_name;
		let mut additional_properties =
			create_status_object("status", "NetConnection.Connect.Success", description.as_ref());
		additional_properties.insert(
			"objectEncoding".to_string(),
			Amf0Value::Number(self.state.object_encoding),
		);

		let message = RtmpMessage::Amf0Command {
			command_name: "_result".to_string(),
			transaction_id: self.state.transaction_id,
			command_object: Amf0Value::Object(command_object_properties),
			additional_arguments: vec![Amf0Value::Object(additional_properties)],
		};

		let packet = self.send(message, outbound_timestamp, 0, false, false)?;
		let app_name = self.state.app_name.clone();
		Ok((
			self.transition(Connected { app_name }),
			vec![ServerSessionResult::OutboundResponse(packet)],
		))
	}

	/// Rejects the pending connection request and transitions to [`Completed`].
	pub fn reject_connect(
		mut self,
		code: &str,
		description: &str,
		elapsed: Duration,
	) -> Result<(ServerSession<Completed>, Vec<ServerSessionResult>), ServerSessionError> {
		let outbound_timestamp = RtmpTimestamp::from_elapsed(elapsed);
		let transaction_id = self.state.transaction_id;
		let packet = create_error_packet(
			&mut self.connection,
			code,
			description,
			transaction_id,
			0,
			outbound_timestamp,
		)?;
		Ok((
			self.transition(Completed),
			vec![ServerSessionResult::OutboundResponse(packet)],
		))
	}
}

impl ServerSession<Connected> {
	/// The accepted RTMP application name.
	pub fn app_name(&self) -> &str {
		&self.state.app_name
	}
}

impl ServerSession<StreamCreated> {
	/// The accepted RTMP application name.
	pub fn app_name(&self) -> &str {
		&self.state.app_name
	}
}

impl ServerSession<PublishRequested> {
	/// The accepted RTMP application name.
	pub fn app_name(&self) -> &str {
		&self.state.app_name
	}

	/// The stream key the client asked to publish on.
	pub fn stream_key(&self) -> &str {
		&self.state.stream_key
	}

	/// Accepts the pending publish request and advances to [`Publishing`].
	pub fn accept_publish(
		mut self,
		elapsed: Duration,
	) -> Result<(ServerSession<Publishing>, Vec<ServerSessionResult>), ServerSessionError> {
		let outbound_timestamp = RtmpTimestamp::from_elapsed(elapsed);
		let stream_id = 1;
		let description = format!(
			"Successfully started publishing on stream key {}",
			self.state.stream_key
		);

		// User control messages travel on message stream 0 (RTMP 6.2).
		let stream_begin_message = RtmpMessage::UserControl(UserControlEvent::StreamBegin(stream_id));
		let stream_begin_packet = self.send(stream_begin_message, outbound_timestamp, 0, false, false)?;

		let status_object = create_status_object("status", "NetStream.Publish.Start", description.as_ref());
		let publish_start_message = RtmpMessage::Amf0Command {
			command_name: "onStatus".to_string(),
			transaction_id: 0.0,
			command_object: Amf0Value::Null,
			additional_arguments: vec![Amf0Value::Object(status_object)],
		};
		let publish_packet = self.send(publish_start_message, outbound_timestamp, stream_id, false, false)?;

		let app_name = self.state.app_name.clone();
		let stream_key = self.state.stream_key.clone();
		Ok((
			self.transition(Publishing { app_name, stream_key }),
			vec![
				ServerSessionResult::OutboundResponse(stream_begin_packet),
				ServerSessionResult::OutboundResponse(publish_packet),
			],
		))
	}

	/// Rejects the pending publish request and transitions to [`Completed`].
	pub fn reject_publish(
		mut self,
		code: &str,
		description: &str,
		elapsed: Duration,
	) -> Result<(ServerSession<Completed>, Vec<ServerSessionResult>), ServerSessionError> {
		let outbound_timestamp = RtmpTimestamp::from_elapsed(elapsed);
		let packet = create_error_packet(&mut self.connection, code, description, 0.0, 1, outbound_timestamp)?;
		Ok((
			self.transition(Completed),
			vec![ServerSessionResult::OutboundResponse(packet)],
		))
	}
}

impl ServerSession<PlayRequested> {
	/// The accepted RTMP application name.
	pub fn app_name(&self) -> &str {
		&self.state.app_name
	}

	/// The stream key the client asked to play.
	pub fn stream_key(&self) -> &str {
		&self.state.stream_key
	}

	/// Accepts the pending playback request and advances to [`Playing`].
	pub fn accept_play(
		mut self,
		elapsed: Duration,
	) -> Result<(ServerSession<Playing>, Vec<ServerSessionResult>), ServerSessionError> {
		let outbound_timestamp = RtmpTimestamp::from_elapsed(elapsed);
		let stream_id = 1;

		let reset_status_object = create_status_object("status", "NetStream.Play.Reset", "Reset stream");
		let reset_message = RtmpMessage::Amf0Command {
			command_name: "onStatus".to_string(),
			transaction_id: 0.0,
			command_object: Amf0Value::Null,
			additional_arguments: vec![Amf0Value::Object(reset_status_object)],
		};

		let stream_begin_message = RtmpMessage::UserControl(UserControlEvent::StreamBegin(stream_id));

		let description = format!("Successfully started playback on stream key {}", self.state.stream_key);
		let start_status_object = create_status_object("status", "NetStream.Play.Start", description.as_ref());
		let start_message = RtmpMessage::Amf0Command {
			command_name: "onStatus".to_string(),
			transaction_id: 0.0,
			command_object: Amf0Value::Null,
			additional_arguments: vec![Amf0Value::Object(start_status_object)],
		};

		let data1_message = RtmpMessage::Amf0Data {
			values: vec![
				Amf0Value::Utf8String("|RtmpSampleAccess".to_string()),
				Amf0Value::Boolean(false),
				Amf0Value::Boolean(false),
			],
		};

		let mut data_start_properties = HashMap::new();
		data_start_properties.insert(
			"code".to_string(),
			Amf0Value::Utf8String("NetStream.Data.Start".to_string()),
		);

		let data2_message = RtmpMessage::Amf0Data {
			values: vec![
				Amf0Value::Utf8String("onStatus".to_string()),
				Amf0Value::Object(data_start_properties),
			],
		};

		// Chunk headers can refer to earlier packets, so serialize in send order. The stream
		// begins before its first status, and user control messages travel on message
		// stream 0 (RTMP 6.2 and 7.2.2.1).
		let stream_begin_packet = self.send(stream_begin_message, outbound_timestamp, 0, false, false)?;
		let reset_packet = self.send(reset_message, outbound_timestamp, stream_id, false, false)?;
		let start_packet = self.send(start_message, outbound_timestamp, stream_id, false, false)?;
		let data1_packet = self.send(data1_message, outbound_timestamp, stream_id, false, false)?;
		let data2_packet = self.send(data2_message, outbound_timestamp, stream_id, false, false)?;

		let app_name = self.state.app_name.clone();
		let stream_key = self.state.stream_key.clone();
		Ok((
			self.transition(Playing { app_name, stream_key }),
			vec![
				ServerSessionResult::OutboundResponse(stream_begin_packet),
				ServerSessionResult::OutboundResponse(reset_packet),
				ServerSessionResult::OutboundResponse(start_packet),
				ServerSessionResult::OutboundResponse(data1_packet),
				ServerSessionResult::OutboundResponse(data2_packet),
			],
		))
	}

	/// Rejects the pending playback request and transitions to [`Completed`].
	pub fn reject_play(
		mut self,
		code: &str,
		description: &str,
		elapsed: Duration,
	) -> Result<(ServerSession<Completed>, Vec<ServerSessionResult>), ServerSessionError> {
		let outbound_timestamp = RtmpTimestamp::from_elapsed(elapsed);
		let packet = create_error_packet(&mut self.connection, code, description, 0.0, 1, outbound_timestamp)?;
		Ok((
			self.transition(Completed),
			vec![ServerSessionResult::OutboundResponse(packet)],
		))
	}
}

impl ServerSession<Publishing> {
	/// The accepted RTMP application name.
	pub fn app_name(&self) -> &str {
		&self.state.app_name
	}

	/// The active publishing stream key.
	pub fn stream_key(&self) -> &str {
		&self.state.stream_key
	}
}

impl ServerSession<Playing> {
	/// The accepted RTMP application name.
	pub fn app_name(&self) -> &str {
		&self.state.app_name
	}

	/// The active playing stream key.
	pub fn stream_key(&self) -> &str {
		&self.state.stream_key
	}

	/// Prepares metadata information to be sent to the client on stream 1.
	pub fn send_metadata(
		&mut self,
		metadata: &StreamMetadata,
		elapsed: Duration,
	) -> Result<Packet, ServerSessionError> {
		let message = metadata_message(metadata, false);
		self.send(message, RtmpTimestamp::from_elapsed(elapsed), 1, false, false)
	}

	/// Prepares video data to be sent to the client on stream 1.
	pub fn send_video_data(
		&mut self,
		data: Bytes,
		timestamp: RtmpTimestamp,
		can_be_dropped: bool,
	) -> Result<Packet, ServerSessionError> {
		self.send(RtmpMessage::VideoData { data }, timestamp, 1, false, can_be_dropped)
	}

	/// Prepares audio data to be sent to the client on stream 1.
	pub fn send_audio_data(
		&mut self,
		data: Bytes,
		timestamp: RtmpTimestamp,
		can_be_dropped: bool,
	) -> Result<Packet, ServerSessionError> {
		self.send(RtmpMessage::AudioData { data }, timestamp, 1, false, can_be_dropped)
	}

	/// Transitions the stream to [`Completed`] and emits `onStatus(code: NetStream.Play.Complete)`.
	pub fn finish_playing(
		mut self,
		elapsed: Duration,
	) -> Result<(ServerSession<Completed>, Packet), ServerSessionError> {
		let description = format!("Stream playback is completed for {}", self.state.stream_key);
		let status_message = RtmpMessage::Amf0Command {
			command_name: "onStatus".to_string(),
			transaction_id: 0.0,
			command_object: Amf0Value::Null,
			additional_arguments: vec![Amf0Value::Object(create_status_object(
				"status",
				"NetStream.Play.Complete",
				description.as_ref(),
			))],
		};

		let packet = self.send(status_message, RtmpTimestamp::from_elapsed(elapsed), 1, false, false)?;
		Ok((self.transition(Completed), packet))
	}
}

impl ServerSessionAny {
	fn connection_mut(&mut self) -> &mut Connection {
		match self {
			Self::Started(s) => &mut s.connection,
			Self::ConnectRequested(s) => &mut s.connection,
			Self::Connected(s) => &mut s.connection,
			Self::StreamCreated(s) => &mut s.connection,
			Self::PublishRequested(s) => &mut s.connection,
			Self::PlayRequested(s) => &mut s.connection,
			Self::Publishing(s) => &mut s.connection,
			Self::Playing(s) => &mut s.connection,
			Self::Completed(s) => &mut s.connection,
		}
	}

	/// The chunk decoder fed by `handle_input`, for the fuzz target's bounds check.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn deserializer(&self) -> &ChunkDeserializer {
		match self {
			Self::Started(s) => s.deserializer(),
			Self::ConnectRequested(s) => s.deserializer(),
			Self::Connected(s) => s.deserializer(),
			Self::StreamCreated(s) => s.deserializer(),
			Self::PublishRequested(s) => s.deserializer(),
			Self::PlayRequested(s) => s.deserializer(),
			Self::Publishing(s) => s.deserializer(),
			Self::Playing(s) => s.deserializer(),
			Self::Completed(s) => s.deserializer(),
		}
	}

	/// The peer's Set Peer Bandwidth limit in effect (RTMP 5.4.5): how many bytes we may have
	/// sent it unacknowledged. The session does not hold sends back; a transport that honors
	/// the limit compares it with the acknowledgement events.
	pub fn peer_bandwidth(&self) -> Option<u32> {
		match self {
			Self::Started(s) => s.peer_bandwidth(),
			Self::ConnectRequested(s) => s.peer_bandwidth(),
			Self::Connected(s) => s.peer_bandwidth(),
			Self::StreamCreated(s) => s.peer_bandwidth(),
			Self::PublishRequested(s) => s.peer_bandwidth(),
			Self::PlayRequested(s) => s.peer_bandwidth(),
			Self::Publishing(s) => s.peer_bandwidth(),
			Self::Playing(s) => s.peer_bandwidth(),
			Self::Completed(s) => s.peer_bandwidth(),
		}
	}

	/// Sends a ping request to the client in any session state.
	pub fn send_ping_request(&mut self, elapsed: Duration) -> Result<(Packet, RtmpTimestamp), ServerSessionError> {
		Ok(self.connection_mut().ping(elapsed)?)
	}

	/// Takes in bytes encoding RTMP chunks and returns the updated session together with
	/// any responses or events to react to.
	pub fn handle_input(self, bytes: &[u8], elapsed: Duration) -> ServerStepResult {
		receive(
			self,
			bytes,
			elapsed,
			Self::handle_message,
			Self::connection_mut,
			ServerSessionResult::OutboundResponse,
		)
	}

	fn handle_message(mut self, payload: MessagePayload, outbound_timestamp: RtmpTimestamp) -> ServerStepResult {
		// Script data is raised undecoded, so a marker this crate cannot parse ends nothing.
		// A type-15 payload is never raised as data: an AMF0 decode cannot tell it from AMF3.
		match payload.type_id {
			18 => {
				let results = self.handle_amf0_data(&payload);
				return Ok((self, results));
			}
			15 => {
				let event = ServerSessionEvent::UnhandleableAmf0Data {};
				return Ok((self, vec![ServerSessionResult::RaisedEvent(event)]));
			}
			_ => {}
		}
		// Data types 15 and 18 returned above, so only commands remain.
		if let Some(Amf0Message::Command {
			name,
			transaction_id,
			object,
			arguments,
		}) = payload.amf0().map_err(CodecError::from)?
		{
			return self.handle_amf0_command(
				payload.message_stream_id,
				name,
				transaction_id,
				object,
				arguments,
				outbound_timestamp,
			);
		}
		let message = payload.to_rtmp_message().map_err(CodecError::from)?;
		match self.connection_mut().handle_common(message, outbound_timestamp)? {
			CommonControl::Handled(Some(packet)) => Ok((self, vec![ServerSessionResult::OutboundResponse(packet)])),
			CommonControl::Handled(None) => Ok((self, Vec::new())),
			CommonControl::Acknowledgement { bytes_received } => Ok((
				self,
				vec![ServerSessionResult::RaisedEvent(
					ServerSessionEvent::AcknowledgementReceived { bytes_received },
				)],
			)),
			CommonControl::PingResponse { timestamp } => Ok((
				self,
				vec![ServerSessionResult::RaisedEvent(
					ServerSessionEvent::PingResponseReceived { timestamp },
				)],
			)),
			CommonControl::Unhandled(RtmpMessage::AudioData { data }) => {
				let results = self.media_event(payload.message_stream_id, |app_name, stream_key| {
					ServerSessionEvent::AudioDataReceived {
						app_name,
						stream_key,
						data,
						timestamp: payload.timestamp,
					}
				});
				Ok((self, results))
			}
			CommonControl::Unhandled(RtmpMessage::VideoData { data }) => {
				let results = self.media_event(payload.message_stream_id, |app_name, stream_key| {
					ServerSessionEvent::VideoDataReceived {
						app_name,
						stream_key,
						data,
						timestamp: payload.timestamp,
					}
				});
				Ok((self, results))
			}
			CommonControl::Unhandled(_) => Ok((self, vec![ServerSessionResult::UnhandleableMessageReceived(payload)])),
		}
	}

	fn handle_amf0_command(
		self,
		stream_id: u32,
		name: &str,
		transaction_id: f64,
		command_object: Value<'_>,
		additional_args: Values<'_>,
		outbound_timestamp: RtmpTimestamp,
	) -> ServerStepResult {
		match name {
			"connect" => self.handle_command_connect(transaction_id, command_object),
			// closeStream is sent on the stream it closes; deleteStream names it as an argument.
			"closeStream" => self.handle_command_close_stream(stream_id, outbound_timestamp),
			"deleteStream" => match additional_args.into_iter().next() {
				Some(Value::Number(number)) => match exact_u32(number) {
					Some(stream_id) => self.handle_command_close_stream(stream_id, outbound_timestamp),
					None => Ok((self, Vec::new())),
				},
				_ => Ok((self, Vec::new())),
			},
			"createStream" => self.handle_command_create_stream(transaction_id, outbound_timestamp),
			"play" | "publish" => {
				self.handle_stream_request(name, stream_id, transaction_id, additional_args, outbound_timestamp)
			}
			_ => Ok((
				self,
				vec![ServerSessionResult::RaisedEvent(
					ServerSessionEvent::UnhandleableAmf0Command {
						command_name: name.to_owned(),
						transaction_id,
					},
				)],
			)),
		}
	}

	fn handle_command_connect(self, transaction_id: f64, command_object: Value<'_>) -> ServerStepResult {
		let Self::Started(s) = self else {
			return Err(ServerSessionError::RepeatedConnect);
		};

		let Value::Object(properties) = command_object else {
			return Err(ServerSessionError::NoAppNameForConnectionRequest);
		};

		let Some(Value::Utf8String(app)) = properties
			.get("app")
			.filter(|app| !matches!(app, Value::Utf8String("")))
		else {
			return Err(ServerSessionError::NoAppNameForConnectionRequest);
		};
		let app_name = app.to_string();

		// The URL the client dialed, which is the only place plaintext RTMP carries
		// the hostname; an embedder that routes by it reads it off the request.
		let tc_url = match properties.get("tcUrl") {
			Some(Value::Utf8String(url)) if !url.is_empty() => Some(url.to_owned()),
			_ => None,
		};

		let object_encoding = match properties.get("objectEncoding") {
			Some(Value::Number(number)) => number,
			_ => 0.0,
		};

		let caps_ex = parse_caps_ex(properties);
		let combined_fourccs = properties.get("fourCcList").map(parse_fourcc_list).unwrap_or_default();
		let mut video_fourccs = combined_fourccs.clone();
		let mut audio_fourccs = combined_fourccs;
		if let Some(value) = properties.get("videoFourCcInfoMap") {
			merge_fourcc_support(&mut video_fourccs, parse_fourcc_info_map(value, FOURCC_CAN_DECODE));
		}
		if let Some(value) = properties.get("audioFourCcInfoMap") {
			merge_fourcc_support(&mut audio_fourccs, parse_fourcc_info_map(value, FOURCC_CAN_DECODE));
		}

		let connect_response_properties = s.state.connect_response_properties;
		let next = ServerSession {
			connection: s.connection,
			fms_version: s.fms_version,
			state: ConnectRequested {
				connect_response_properties,
				app_name: app_name.clone(),
				transaction_id,
				object_encoding,
			},
		};

		let event = ServerSessionEvent::ConnectionRequested {
			app_name,
			tc_url,
			caps_ex,
			video_fourccs,
			audio_fourccs,
		};

		Ok((
			Self::ConnectRequested(next),
			vec![ServerSessionResult::RaisedEvent(event)],
		))
	}

	fn handle_command_close_stream(mut self, stream_id: u32, outbound_timestamp: RtmpTimestamp) -> ServerStepResult {
		if stream_id != 1 {
			return Ok((self, Vec::new()));
		}

		// A connection carries one publisher identity or one playback, never a replacement.
		// Closing a request the application has not answered withdraws it, so it ends as a
		// live stream does and the application can no longer accept it.
		let (session, event) = match self {
			Self::PublishRequested(s) => {
				let event = ServerSessionEvent::PublishStreamFinished {
					app_name: s.state.app_name.clone(),
					stream_key: s.state.stream_key.clone(),
				};
				(s.transition(Completed), event)
			}
			Self::Publishing(s) => {
				let event = ServerSessionEvent::PublishStreamFinished {
					app_name: s.state.app_name.clone(),
					stream_key: s.state.stream_key.clone(),
				};
				(s.transition(Completed), event)
			}
			Self::PlayRequested(s) => {
				let event = ServerSessionEvent::PlayStreamFinished {
					app_name: s.state.app_name.clone(),
					stream_key: s.state.stream_key.clone(),
				};
				(s.transition(Completed), event)
			}
			Self::Playing(s) => {
				let event = ServerSessionEvent::PlayStreamFinished {
					app_name: s.state.app_name.clone(),
					stream_key: s.state.stream_key.clone(),
				};
				(s.transition(Completed), event)
			}
			Self::StreamCreated(_) => {
				let packet = create_error_packet(
					self.connection_mut(),
					"NetStream.Call.Failed",
					"stream has not started",
					0.0,
					stream_id,
					outbound_timestamp,
				)?;
				return Ok((self, vec![ServerSessionResult::OutboundResponse(packet)]));
			}
			Self::Started(_) | Self::ConnectRequested(_) | Self::Connected(_) | Self::Completed(_) => {
				return Ok((self, Vec::new()));
			}
		};
		Ok((Self::Completed(session), vec![ServerSessionResult::RaisedEvent(event)]))
	}

	fn handle_command_create_stream(
		mut self,
		transaction_id: f64,
		outbound_timestamp: RtmpTimestamp,
	) -> ServerStepResult {
		let Self::Connected(mut s) = self else {
			let packet = create_error_packet(
				self.connection_mut(),
				"NetConnection.Call.Failed",
				"one stream is allowed after connect",
				transaction_id,
				0,
				outbound_timestamp,
			)?;
			return Ok((self, vec![ServerSessionResult::OutboundResponse(packet)]));
		};

		let message = RtmpMessage::Amf0Command {
			command_name: "_result".to_string(),
			transaction_id,
			command_object: Amf0Value::Null,
			additional_arguments: vec![Amf0Value::Number(1.0)],
		};
		// Stream create result must always be on stream 0 for flash clients.
		let packet = s.send(message, outbound_timestamp, 0, false, false)?;
		let app_name = s.state.app_name.clone();
		Ok((
			Self::StreamCreated(s.transition(StreamCreated { app_name })),
			vec![ServerSessionResult::OutboundResponse(packet)],
		))
	}

	fn handle_stream_request(
		self,
		name: &str,
		stream_id: u32,
		transaction_id: f64,
		mut arguments: Values<'_>,
		timestamp: RtmpTimestamp,
	) -> ServerStepResult {
		let publish = name == "publish";
		let invalid_args = if publish {
			("NetStream.Publish.BadName", "Invalid publish arguments")
		} else {
			("NetStream.Play.Failed", "Invalid play arguments")
		};
		let error = |mut session: Self, (code, description)| {
			let packet = create_error_packet(
				session.connection_mut(),
				code,
				description,
				transaction_id,
				stream_id,
				timestamp,
			)?;
			Ok((session, vec![ServerSessionResult::OutboundResponse(packet)]))
		};

		let Some(Value::Utf8String(stream_key)) = arguments.next() else {
			return error(self, invalid_args);
		};
		match &self {
			Self::Started(_) | Self::ConnectRequested(_) | Self::Completed(_) => {
				return error(
					self,
					if publish {
						("NetStream.Publish.Failed", "Can't publish before connecting")
					} else {
						("NetStream.Play.Failed", "Can't play before connecting")
					},
				);
			}
			_ => {}
		}

		let Self::StreamCreated(s) = self else {
			return error(
				self,
				(
					if publish {
						"NetStream.Publish.Failed"
					} else {
						"NetStream.Play.Failed"
					},
					"create one stream before requesting publish or play",
				),
			);
		};
		if stream_id != 1 {
			return error(
				Self::StreamCreated(s),
				(
					if publish {
						"NetStream.Publish.Failed"
					} else {
						"NetStream.Play.Failed"
					},
					"create one stream before requesting publish or play",
				),
			);
		}

		let app_name = s.state.app_name.clone();
		if publish {
			let Some(Value::Utf8String(raw_mode)) = arguments.next() else {
				return error(
					Self::StreamCreated(s),
					("NetStream.Publish.Failed", "Invalid publish arguments"),
				);
			};
			let mode = if raw_mode.eq_ignore_ascii_case("live") {
				PublishMode::Live
			} else if raw_mode.eq_ignore_ascii_case("record") {
				PublishMode::Record
			} else if raw_mode.eq_ignore_ascii_case("append") {
				PublishMode::Append
			} else {
				let mut s = s;
				let properties =
					create_status_object("error", "NetStream.Publish.Failed", "Invalid publish mode given");
				let packet = create_error_response(
					&mut s.connection,
					transaction_id,
					Amf0Value::Null,
					vec![Amf0Value::Object(properties)],
					stream_id,
					timestamp,
				)?;
				return Ok((
					Self::StreamCreated(s),
					vec![ServerSessionResult::OutboundResponse(packet)],
				));
			};
			let event = ServerSessionEvent::PublishStreamRequested {
				app_name: app_name.clone(),
				stream_key: stream_key.to_owned(),
				mode,
			};
			Ok((
				Self::PublishRequested(s.transition(PublishRequested {
					app_name,
					stream_key: stream_key.to_owned(),
				})),
				vec![ServerSessionResult::RaisedEvent(event)],
			))
		} else {
			let start_at = match arguments.next() {
				Some(Value::Number(-1.0)) => PlayStartValue::LiveOnly,
				Some(Value::Number(x)) if x >= 0.0 => PlayStartValue::StartTimeInSeconds(x as u32),
				_ => PlayStartValue::LiveOrRecorded,
			};
			let duration = match arguments.next() {
				Some(Value::Number(x)) if x >= 0.0 => Some(x as u32),
				_ => None,
			};
			let reset = matches!(arguments.next(), Some(Value::Boolean(true)));
			let event = ServerSessionEvent::PlayStreamRequested {
				app_name: app_name.clone(),
				stream_key: stream_key.to_owned(),
				start_at,
				duration,
				reset,
				stream_id,
			};
			Ok((
				Self::PlayRequested(s.transition(PlayRequested {
					app_name,
					stream_key: stream_key.to_owned(),
				})),
				vec![ServerSessionResult::RaisedEvent(event)],
			))
		}
	}

	/// Raise a data message on the publishing stream with its payload, so the caller can
	/// carry or count it; anything else is raised without one.
	fn handle_amf0_data(&self, payload: &MessagePayload) -> Vec<ServerSessionResult> {
		let event = match self.publishing(payload.message_stream_id) {
			Some((app_name, stream_key)) => ServerSessionEvent::DataReceived {
				app_name,
				stream_key,
				data: payload.data.clone(),
				timestamp: payload.timestamp,
			},
			None => ServerSessionEvent::UnhandleableAmf0Data {},
		};
		vec![ServerSessionResult::RaisedEvent(event)]
	}

	fn media_event(
		&self,
		stream_id: u32,
		event: impl FnOnce(String, String) -> ServerSessionEvent,
	) -> Vec<ServerSessionResult> {
		match self.publishing(stream_id) {
			Some((app, key)) => vec![ServerSessionResult::RaisedEvent(event(app, key))],
			None => Vec::new(),
		}
	}

	/// The app and stream key `stream_id` is publishing, if it is the publishing stream.
	fn publishing(&self, stream_id: u32) -> Option<(String, String)> {
		if stream_id != 1 {
			return None;
		}
		match self {
			Self::Publishing(s) => Some((s.state.app_name.clone(), s.state.stream_key.clone())),
			_ => None,
		}
	}
}

fn create_error_response(
	connection: &mut Connection,
	transaction_id: f64,
	command_object: Amf0Value,
	additional_arguments: Vec<Amf0Value>,
	stream_id: u32,
	outbound_timestamp: RtmpTimestamp,
) -> Result<Packet, ServerSessionError> {
	let message = RtmpMessage::Amf0Command {
		command_name: "_error".to_string(),
		transaction_id,
		command_object,
		additional_arguments,
	};

	Ok(connection.send(message, outbound_timestamp, stream_id, false, false)?)
}

fn create_error_packet(
	connection: &mut Connection,
	code: &str,
	description: &str,
	transaction_id: f64,
	stream_id: u32,
	outbound_timestamp: RtmpTimestamp,
) -> Result<Packet, ServerSessionError> {
	let status_object = create_status_object("error", code, description);
	create_error_response(
		connection,
		transaction_id,
		Amf0Value::Null,
		vec![Amf0Value::Object(status_object)],
		stream_id,
		outbound_timestamp,
	)
}

fn create_status_object(level: &str, code: &str, description: &str) -> HashMap<String, Amf0Value> {
	let mut properties = HashMap::new();
	properties.insert("level".to_string(), Amf0Value::Utf8String(level.to_string()));
	properties.insert("code".to_string(), Amf0Value::Utf8String(code.to_string()));
	properties.insert(
		"description".to_string(),
		Amf0Value::Utf8String(description.to_string()),
	);
	properties
}

#[cfg(test)]
mod clock_tests {
	use super::*;

	#[test]
	fn ping_timestamps_follow_elapsed_across_wrap() {
		let (mut session, initial) = ServerSession::new(ServerSessionConfig::new()).unwrap();
		let mut decoder = ChunkDeserializer::new();

		for result in initial {
			let ServerSessionResult::OutboundResponse(packet) = result else {
				panic!("expected a setup packet");
			};
			let payload = decoder.get_next_message(&packet.bytes).unwrap().unwrap();
			assert_eq!(payload.timestamp.value, 0);
			if let RtmpMessage::SetChunkSize { size } = payload.decode_for_test().unwrap() {
				decoder.set_max_chunk_size(size as usize).unwrap();
			}
		}

		for (elapsed_ms, expected) in [((1 << 32) - 1, u32::MAX), ((1 << 32) + 1, 1)] {
			let (packet, timestamp) = session.send_ping_request(Duration::from_millis(elapsed_ms)).unwrap();
			let payload = decoder.get_next_message(&packet.bytes).unwrap().unwrap();
			assert_eq!(timestamp.value, expected);
			assert_eq!(payload.timestamp.value, expected);
			assert!(matches!(
				payload.to_rtmp_message().unwrap(),
				RtmpMessage::UserControl(UserControlEvent::PingRequest(ping_timestamp))
					if ping_timestamp.value == expected
			));
		}
	}
}

#[cfg(test)]
mod ack_tests {
	use super::*;
	use crate::sessions::connection::assert_window_ack_in_same_read;

	/// A peer's maximal window is reached past 2^32 bytes received, and the ack carries the
	/// cumulative count modulo 2^32.
	#[test]
	fn maximal_window_acks_the_cumulative_count() {
		let mut session = ServerSession::new(ServerSessionConfig::new()).unwrap().0;
		session.connection.peer_window_ack_size = Some(std::num::NonZeroU32::MAX);
		session.connection.bytes_received = (1 << 32) + 5;
		session.connection.bytes_received_at_last_ack = 8;
		// Two bytes of an incomplete chunk header: no message, only the ack.
		let (ServerSessionAny::Started(session), results) =
			session.handle_input(&[0x03, 0x00], Duration::ZERO).unwrap()
		else {
			panic!("expected session to stay Started");
		};
		let [ServerSessionResult::OutboundResponse(packet)] = results.as_slice() else {
			panic!("expected only an ack, got {results:?}");
		};
		assert_eq!(session.connection.bytes_received_at_last_ack, (1 << 32) + 7);
		// The ack's 4-byte payload ends the packet and carries the cumulative count modulo 2^32:
		// (2^32 + 5 + 2) mod 2^32.
		assert!(packet.bytes.ends_with(&7u32.to_be_bytes()), "{:?}", packet.bytes);
	}

	/// A window that arrives in the same read as the bytes it covers still acknowledges them.
	#[test]
	fn window_in_the_same_read_counts_it() {
		assert_window_ack_in_same_read(|bytes| {
			let session = ServerSession::new(ServerSessionConfig::new()).unwrap().0;
			let (_, results) = session.handle_input(bytes, Duration::ZERO).unwrap();
			match results.into_iter().last() {
				Some(ServerSessionResult::OutboundResponse(packet)) => Some(packet),
				_ => None,
			}
		});
	}
}
