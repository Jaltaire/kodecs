mod config;
mod errors;
mod events;
mod result;
mod state;

#[cfg(test)]
mod tests;

pub use self::config::ClientSessionConfig;
pub use self::errors::ClientSessionError;
pub use self::events::ClientSessionEvent;
pub use self::result::ClientSessionResult;
pub use self::state::{ClientState, Connected, Disconnected, PlayRequested, Playing, PublishRequested, Publishing};

use self::state::TransactionPurpose;
use super::PublishMode;
use super::connection::{CommonControl, Connection, metadata_message, receive};
use crate::amf0::{Amf0Value, Properties, Value, Values};
#[cfg(any(test, feature = "fuzz"))]
use crate::chunk_io::ChunkDeserializer;
use crate::chunk_io::Packet;
use crate::messages::{Amf0Message, MessagePayload, RtmpMessage, UserControlEvent};
use crate::sessions::capabilities::{
	FOURCC_CAN_DECODE, FOURCC_CAN_FORWARD, exact_u32, parse_caps_ex, parse_fourcc_info_map, parse_fourcc_list,
};
use crate::sessions::{CodecError, StreamMetadata};
use crate::time::RtmpTimestamp;
use bytes::Bytes;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

type ClientStepResult = Result<(ClientSessionAny, Vec<ClientSessionResult>), ClientSessionError>;

/// A session that represents the client side of a single RTMP connection in state `S`.
///
/// The `ClientSession` encapsulates the details of how a client interacts with a server.  This
/// includes how to connect to an application on the server, requesting publishing or playback,
/// and reacting to events and responses the server may send.
///
/// State transitions are enforced by the type system:
/// - [`Disconnected`]: configure connect properties and send `connect`.
/// - [`Connected`]: request playback or publishing.
/// - [`PlayRequested`] / [`Playing`]: receive media and stop playback.
/// - [`PublishRequested`] / [`Publishing`]: send media (in [`Publishing`]) and stop publishing.
///
/// ```compile_fail,E0599
/// # use kodecs_rtmp::sessions::{ClientSession, client::Connected};
/// # use std::time::Duration;
/// fn cannot_reconnect(mut session: ClientSession<Connected>) {
///     let _ = session.request_connection("live".into(), Duration::ZERO);
/// }
/// ```
///
/// ```compile_fail,E0599
/// # use bytes::Bytes;
/// # use kodecs_rtmp::sessions::{ClientSession, client::Disconnected};
/// # use kodecs_rtmp::time::RtmpTimestamp;
/// fn cannot_publish_disconnected(mut session: ClientSession<Disconnected>) {
///     let _ = session.publish_video_data(Bytes::new(), RtmpTimestamp::new(0), false);
/// }
/// ```
pub struct ClientSession<S: ClientState = Disconnected> {
	connection: Connection,
	config: ClientSessionConfig,
	next_transaction_id: u32,
	/// Streams this client deleted whose id the server has not handed out again. The server's
	/// `onStatus`, script data, and media for one may still be in flight, so they are dropped.
	deleted_streams: HashSet<u32>,
	state: S,
}

/// An RTMP client session in whichever typestate it currently occupies.
///
/// Returned by [`ClientSession::handle_input`] so callers driving a sans-io read loop can
/// match on the new typed session after wire messages advance the protocol state.
pub enum ClientSessionAny {
	/// No connection accepted yet; see [`Disconnected`].
	Disconnected(ClientSession<Disconnected>),
	/// Connected to an application; see [`Connected`].
	Connected(ClientSession<Connected>),
	/// Waiting for the server to start playback; see [`PlayRequested`].
	PlayRequested(ClientSession<PlayRequested>),
	/// Receiving a played stream; see [`Playing`].
	Playing(ClientSession<Playing>),
	/// Waiting for the server to accept publishing; see [`PublishRequested`].
	PublishRequested(ClientSession<PublishRequested>),
	/// Publishing a stream; see [`Publishing`].
	Publishing(ClientSession<Publishing>),
}

macro_rules! impl_client_any {
	($($variant:ident),* $(,)?) => {
		$(
			impl From<ClientSession<$variant>> for ClientSessionAny {
				fn from(s: ClientSession<$variant>) -> Self {
					Self::$variant(s)
				}
			}
		)*

		impl std::fmt::Debug for ClientSessionAny {
			fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
				match self {
					$(Self::$variant(_) => f.write_str(concat!("ClientSessionAny::", stringify!($variant))),)*
				}
			}
		}
	};
}

impl_client_any!(
	Disconnected,
	Connected,
	PlayRequested,
	Playing,
	PublishRequested,
	Publishing
);

impl<S: ClientState> ClientSession<S> {
	fn transition<N: ClientState>(self, state: N) -> ClientSession<N> {
		ClientSession {
			connection: self.connection,
			config: self.config,
			next_transaction_id: self.next_transaction_id,
			deleted_streams: self.deleted_streams,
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
	) -> Result<Packet, ClientSessionError> {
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

	/// Sends a ping request to the server.  An event will be raised when we get a response back.
	///
	/// `elapsed` is monotonic time since session creation (`Duration::ZERO` at creation)
	/// and must never decrease between calls.
	pub fn send_ping_request(&mut self, elapsed: Duration) -> Result<(Packet, RtmpTimestamp), ClientSessionError> {
		Ok(self.connection.ping(elapsed)?)
	}

	/// Takes in any number of bytes from the peer and processes them, returning the updated
	/// session state together with any resulting responses or events.
	///
	/// `elapsed` is monotonic time since session creation (`Duration::ZERO` at creation)
	/// and must never decrease between calls. When the server accepts the
	/// connection request, the Set Chunk Size message uses timestamp zero.
	pub fn handle_input(self, bytes: &[u8], elapsed: Duration) -> ClientStepResult
	where
		ClientSessionAny: From<Self>,
	{
		ClientSessionAny::from(self).handle_input(bytes, elapsed)
	}
}

impl ClientSession<Disconnected> {
	/// Creates a new disconnected client session with the specified configuration.
	///
	/// The client sends its chunk size once the server accepts the connection.
	pub fn new(config: ClientSessionConfig) -> Self {
		Self {
			connection: Connection::default(),
			next_transaction_id: 1,
			deleted_streams: HashSet::new(),
			state: Disconnected::new(),
			config,
		}
	}

	/// Sets extra name-value pairs to include in the `connect` command object,
	/// alongside `app` / `flashVer` / `objectEncoding`. This lets a client
	/// advertise enhanced-RTMP capabilities (e.g. `capsEx`) to the server.
	///
	/// Must be called before `request_connection`. Keys here override the built-in
	/// properties if they collide.
	pub fn set_connect_request_properties(&mut self, properties: HashMap<String, Amf0Value>) {
		self.state.connect_request_properties = properties;
	}

	/// Forms an RTMP message requesting a connection to the specified application on the server.
	/// An event will be raised when the request is accepted or rejected.
	///
	/// `elapsed` is monotonic time since session creation (`Duration::ZERO` at creation)
	/// and must never decrease between calls.
	pub fn request_connection(
		&mut self,
		app_name: String,
		elapsed: Duration,
	) -> Result<ClientSessionResult, ClientSessionError> {
		let transaction_id = self.next_transaction_id;
		self.next_transaction_id += 1;
		self.state.pending_connect_transactions.insert(transaction_id);

		let mut properties = HashMap::new();
		properties.insert("app".to_string(), Amf0Value::Utf8String(app_name));
		properties.insert(
			"flashVer".to_string(),
			Amf0Value::Utf8String(self.config.flash_version.clone()),
		);
		properties.insert("objectEncoding".to_string(), Amf0Value::Number(0.0));

		// Some implementations require a tcUrl to be sent up with the connection request
		if let Some(tc_url) = &self.config.tc_url {
			properties.insert("tcUrl".to_string(), Amf0Value::Utf8String(tc_url.clone()));
		}

		// Caller-supplied properties (e.g. capsEx) override the built-ins on collision.
		for (key, value) in &self.state.connect_request_properties {
			properties.insert(key.clone(), value.clone());
		}

		let message = RtmpMessage::Amf0Command {
			command_name: "connect".to_string(),
			command_object: Amf0Value::Object(properties),
			additional_arguments: vec![],
			transaction_id: transaction_id as f64,
		};

		let packet = self.send(message, RtmpTimestamp::from_elapsed(elapsed), 0, false, false)?;

		Ok(ClientSessionResult::OutboundResponse(packet))
	}
}

impl ClientSession<Connected> {
	/// Starts the process of requesting playback on the server for the specified stream key.  An
	/// event will be raised when the request is accepted or rejected.  Once accepted we will
	/// receive audio, video, and metadata information via `ClientSessionEvent`s.
	///
	/// Fails with [`ClientSessionError::StreamAlreadyRequested`] while an earlier request waits
	/// for its `createStream` answer.
	///
	/// `elapsed` is monotonic time since session creation (`Duration::ZERO` at creation)
	/// and must never decrease between calls.
	pub fn request_playback(
		&mut self,
		stream_key: String,
		elapsed: Duration,
	) -> Result<ClientSessionResult, ClientSessionError> {
		self.request_stream(TransactionPurpose::PlayRequest { stream_key }, elapsed)
	}

	/// Starts the process of requesting to publish to the server on the specified stream key.  An
	/// event will be raised when the request is accepted or rejected.
	///
	/// Fails with [`ClientSessionError::StreamAlreadyRequested`] while an earlier request waits
	/// for its `createStream` answer.
	///
	/// `elapsed` is monotonic time since session creation (`Duration::ZERO` at creation)
	/// and must never decrease between calls.
	pub fn request_publishing(
		&mut self,
		stream_key: String,
		publish_type: PublishMode,
		elapsed: Duration,
	) -> Result<ClientSessionResult, ClientSessionError> {
		self.request_stream(
			TransactionPurpose::PublishRequest {
				stream_key,
				request_type: publish_type,
			},
			elapsed,
		)
	}

	fn request_stream(
		&mut self,
		purpose: TransactionPurpose,
		elapsed: Duration,
	) -> Result<ClientSessionResult, ClientSessionError> {
		// The first answer leaves `Connected`, which would orphan a second request's answer.
		if !self.state.pending_stream_transactions.is_empty() {
			return Err(ClientSessionError::StreamAlreadyRequested);
		}
		let transaction_id = self.next_transaction_id;
		self.next_transaction_id += 1;
		self.state.pending_stream_transactions.insert(transaction_id, purpose);

		let message = RtmpMessage::Amf0Command {
			command_name: "createStream".to_string(),
			transaction_id: transaction_id as f64,
			command_object: Amf0Value::Null,
			additional_arguments: Vec::new(),
		};

		let packet = self.send(message, RtmpTimestamp::from_elapsed(elapsed), 0, false, false)?;
		Ok(ClientSessionResult::OutboundResponse(packet))
	}
}

fn delete_stream<S: ClientState>(
	mut session: ClientSession<S>,
	stream_id: u32,
	timestamp: RtmpTimestamp,
) -> Result<(ClientSession<Connected>, Packet), ClientSessionError> {
	let message = RtmpMessage::Amf0Command {
		command_name: "deleteStream".to_string(),
		transaction_id: 0.0, // always 0 per spec
		command_object: Amf0Value::Null,
		additional_arguments: vec![Amf0Value::Number(stream_id as f64)],
	};

	let packet = session.send(message, timestamp, stream_id, false, false)?;
	// Stream 0 carries the connection's own commands, which must never be dropped.
	if stream_id != 0 {
		session.deleted_streams.insert(stream_id);
	}
	Ok((session.transition(Connected::new()), packet))
}

impl ClientSession<PlayRequested> {
	/// The active RTMP stream id allocated by `createStream`.
	pub fn stream_id(&self) -> u32 {
		self.state.stream_id
	}

	/// Tells the server we no longer want to play video from the stream and returns to [`Connected`].
	pub fn stop_playback(self, elapsed: Duration) -> Result<(ClientSession<Connected>, Packet), ClientSessionError> {
		let stream_id = self.state.stream_id;
		delete_stream(self, stream_id, RtmpTimestamp::from_elapsed(elapsed))
	}
}

impl ClientSession<Playing> {
	/// The active RTMP stream id allocated by `createStream`.
	pub fn stream_id(&self) -> u32 {
		self.state.stream_id
	}

	/// Tells the server we no longer want to play video from the stream and returns to [`Connected`].
	pub fn stop_playback(self, elapsed: Duration) -> Result<(ClientSession<Connected>, Packet), ClientSessionError> {
		let stream_id = self.state.stream_id;
		delete_stream(self, stream_id, RtmpTimestamp::from_elapsed(elapsed))
	}
}

impl ClientSession<PublishRequested> {
	/// The active RTMP stream id allocated by `createStream`.
	pub fn stream_id(&self) -> u32 {
		self.state.stream_id
	}

	/// Tells the server we no longer want to publish to the stream and returns to [`Connected`].
	pub fn stop_publishing(self, elapsed: Duration) -> Result<(ClientSession<Connected>, Packet), ClientSessionError> {
		let stream_id = self.state.stream_id;
		delete_stream(self, stream_id, RtmpTimestamp::from_elapsed(elapsed))
	}
}

impl ClientSession<Publishing> {
	/// The active RTMP stream id allocated by `createStream`.
	pub fn stream_id(&self) -> u32 {
		self.state.stream_id
	}

	/// Tells the server we no longer want to publish to the stream and returns to [`Connected`].
	pub fn stop_publishing(self, elapsed: Duration) -> Result<(ClientSession<Connected>, Packet), ClientSessionError> {
		let stream_id = self.state.stream_id;
		delete_stream(self, stream_id, RtmpTimestamp::from_elapsed(elapsed))
	}

	/// Sends encoder metadata to the server to forward to all players.
	///
	/// `elapsed` is monotonic time since session creation (`Duration::ZERO` at creation)
	/// and must never decrease between calls.
	pub fn publish_metadata(
		&mut self,
		metadata: &StreamMetadata,
		elapsed: Duration,
	) -> Result<ClientSessionResult, ClientSessionError> {
		let message = metadata_message(metadata, true);
		self.publish_message(message, RtmpTimestamp::from_elapsed(elapsed), false)
	}

	/// Sends video data to the server on the publishing stream.
	pub fn publish_video_data(
		&mut self,
		data: Bytes,
		timestamp: RtmpTimestamp,
		can_be_dropped: bool,
	) -> Result<ClientSessionResult, ClientSessionError> {
		self.publish_message(RtmpMessage::VideoData { data }, timestamp, can_be_dropped)
	}

	/// Sends audio data to the server on the publishing stream.
	pub fn publish_audio_data(
		&mut self,
		data: Bytes,
		timestamp: RtmpTimestamp,
		can_be_dropped: bool,
	) -> Result<ClientSessionResult, ClientSessionError> {
		self.publish_message(RtmpMessage::AudioData { data }, timestamp, can_be_dropped)
	}

	/// Sends an AMF0 data message (type 18) whose payload is `data` as given,
	/// such as script data relayed from another session, on the publishing stream.
	pub fn publish_data(
		&mut self,
		data: Bytes,
		timestamp: RtmpTimestamp,
	) -> Result<ClientSessionResult, ClientSessionError> {
		self.publish_message(RtmpMessage::Unknown { type_id: 18, data }, timestamp, false)
	}

	fn publish_message(
		&mut self,
		message: RtmpMessage,
		timestamp: RtmpTimestamp,
		can_be_dropped: bool,
	) -> Result<ClientSessionResult, ClientSessionError> {
		let stream_id = self.state.stream_id;
		let packet = self.send(message, timestamp, stream_id, false, can_be_dropped)?;
		Ok(ClientSessionResult::OutboundResponse(packet))
	}
}

impl ClientSessionAny {
	fn connection_mut(&mut self) -> &mut Connection {
		match self {
			Self::Disconnected(s) => &mut s.connection,
			Self::Connected(s) => &mut s.connection,
			Self::PlayRequested(s) => &mut s.connection,
			Self::Playing(s) => &mut s.connection,
			Self::PublishRequested(s) => &mut s.connection,
			Self::Publishing(s) => &mut s.connection,
		}
	}

	/// Whether `stream_id` is a stream this client deleted and has not been given again.
	fn is_deleted(&self, stream_id: u32) -> bool {
		let deleted = match self {
			Self::Disconnected(s) => &s.deleted_streams,
			Self::Connected(s) => &s.deleted_streams,
			Self::PlayRequested(s) => &s.deleted_streams,
			Self::Playing(s) => &s.deleted_streams,
			Self::PublishRequested(s) => &s.deleted_streams,
			Self::Publishing(s) => &s.deleted_streams,
		};
		deleted.contains(&stream_id)
	}

	fn state_name(&self) -> &'static str {
		match self {
			Self::Disconnected(_) => Disconnected::NAME,
			Self::Connected(_) => Connected::NAME,
			Self::PlayRequested(_) => PlayRequested::NAME,
			Self::Playing(_) => Playing::NAME,
			Self::PublishRequested(_) => PublishRequested::NAME,
			Self::Publishing(_) => Publishing::NAME,
		}
	}

	fn active_stream_id(&self) -> Option<u32> {
		match self {
			Self::Disconnected(_) | Self::Connected(_) => None,
			Self::PlayRequested(s) => Some(s.state.stream_id),
			Self::Playing(s) => Some(s.state.stream_id),
			Self::PublishRequested(s) => Some(s.state.stream_id),
			Self::Publishing(s) => Some(s.state.stream_id),
		}
	}

	/// The chunk decoder fed by `handle_input`, for the fuzz target's bounds check.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn deserializer(&self) -> &ChunkDeserializer {
		match self {
			Self::Disconnected(s) => s.deserializer(),
			Self::Connected(s) => s.deserializer(),
			Self::PlayRequested(s) => s.deserializer(),
			Self::Playing(s) => s.deserializer(),
			Self::PublishRequested(s) => s.deserializer(),
			Self::Publishing(s) => s.deserializer(),
		}
	}

	/// The peer's Set Peer Bandwidth limit in effect (RTMP 5.4.5): how many bytes we may have
	/// sent it unacknowledged. The session does not hold sends back; a transport that honors
	/// the limit compares it with the acknowledgement events.
	pub fn peer_bandwidth(&self) -> Option<u32> {
		match self {
			Self::Disconnected(s) => s.peer_bandwidth(),
			Self::Connected(s) => s.peer_bandwidth(),
			Self::PlayRequested(s) => s.peer_bandwidth(),
			Self::Playing(s) => s.peer_bandwidth(),
			Self::PublishRequested(s) => s.peer_bandwidth(),
			Self::Publishing(s) => s.peer_bandwidth(),
		}
	}

	/// Sends a ping request to the server in any session state.
	pub fn send_ping_request(&mut self, elapsed: Duration) -> Result<(Packet, RtmpTimestamp), ClientSessionError> {
		Ok(self.connection_mut().ping(elapsed)?)
	}

	/// Takes in any number of bytes from the peer and processes them, returning the updated
	/// session together with any resulting responses or events.
	pub fn handle_input(self, bytes: &[u8], elapsed: Duration) -> ClientStepResult {
		receive(
			self,
			bytes,
			elapsed,
			Self::handle_message,
			Self::connection_mut,
			ClientSessionResult::OutboundResponse,
		)
	}

	fn handle_message(mut self, payload: MessagePayload, outbound_timestamp: RtmpTimestamp) -> ClientStepResult {
		let amf0 = match payload.amf0() {
			Ok(amf0) => amf0,
			// Undecodable script data is reported, not fatal; a command must still decode.
			Err(_) if matches!(payload.type_id, 15 | 18) => {
				let results = match self.is_deleted(payload.message_stream_id) {
					true => Vec::new(),
					false => vec![ClientSessionResult::RaisedEvent(
						ClientSessionEvent::UnhandleableAmf0Data {},
					)],
				};
				return Ok((self, results));
			}
			Err(error) => return Err(CodecError::from(error).into()),
		};
		if let Some(amf0) = amf0 {
			return self.handle_amf0_message(amf0, payload.message_stream_id, outbound_timestamp);
		}
		let message = payload.to_rtmp_message().map_err(CodecError::from)?;
		match self.connection_mut().handle_common(message, outbound_timestamp)? {
			CommonControl::Handled(Some(packet)) => Ok((self, vec![ClientSessionResult::OutboundResponse(packet)])),
			CommonControl::Handled(None) => Ok((self, Vec::new())),
			CommonControl::Acknowledgement { bytes_received } => Ok((
				self,
				vec![ClientSessionResult::RaisedEvent(
					ClientSessionEvent::AcknowledgementReceived { bytes_received },
				)],
			)),
			CommonControl::PingResponse { timestamp } => Ok((
				self,
				vec![ClientSessionResult::RaisedEvent(
					ClientSessionEvent::PingResponseReceived { timestamp },
				)],
			)),
			CommonControl::Unhandled(RtmpMessage::AudioData { data }) => {
				let results = self.handle_media(
					payload.message_stream_id,
					ClientSessionEvent::AudioDataReceived {
						data,
						timestamp: payload.timestamp,
					},
				)?;
				Ok((self, results))
			}
			CommonControl::Unhandled(RtmpMessage::VideoData { data }) => {
				let results = self.handle_media(
					payload.message_stream_id,
					ClientSessionEvent::VideoDataReceived {
						data,
						timestamp: payload.timestamp,
					},
				)?;
				Ok((self, results))
			}
			CommonControl::Unhandled(_) => Ok((self, vec![ClientSessionResult::UnhandleableMessageReceived(payload)])),
		}
	}

	fn handle_media(
		&self,
		stream_id: u32,
		event: ClientSessionEvent,
	) -> Result<Vec<ClientSessionResult>, ClientSessionError> {
		if self.is_deleted(stream_id) {
			return Ok(Vec::new());
		}
		// Some servers send media before NetStream.Play.Start.
		let active = match self {
			Self::PlayRequested(s) => s.state.stream_id,
			Self::Playing(s) => s.state.stream_id,
			_ => {
				return Err(ClientSessionError::SessionInInvalidState {
					current_state: self.state_name(),
				});
			}
		};
		if active == stream_id {
			Ok(vec![ClientSessionResult::RaisedEvent(event)])
		} else {
			Ok(Vec::new())
		}
	}

	fn handle_amf0_data(self, data: Values<'_>, stream_id: u32, outbound_timestamp: RtmpTimestamp) -> ClientStepResult {
		match self {
			// FMS, AMS, and Wowza send completion as `onPlayStatus` data rather than `onStatus`.
			Self::Playing(s) if stream_id == s.state.stream_id && is_play_complete_status(data) => end_stream(
				s.state.stream_id,
				s,
				ClientSessionEvent::PlaybackFinished,
				outbound_timestamp,
			),
			session => {
				// Anything else that isn't stream metadata is still raised, so the caller can
				// account for script data it doesn't carry instead of losing it silently.
				let event = match session.stream_metadata(data, stream_id) {
					Some(metadata) => ClientSessionEvent::StreamMetadataReceived { metadata },
					None => ClientSessionEvent::UnhandleableAmf0Data {},
				};
				Ok((session, vec![ClientSessionResult::RaisedEvent(event)]))
			}
		}
	}

	/// Parse `onMetaData({...})` sent on the active stream.
	fn stream_metadata(&self, mut data: Values<'_>, stream_id: u32) -> Option<StreamMetadata> {
		if self.active_stream_id() != Some(stream_id) {
			return None;
		}

		let (Some(Value::Utf8String(name)), Some(Value::Object(properties))) = (data.next(), data.next()) else {
			return None;
		};
		if name != "onMetaData" {
			return None;
		}

		let mut metadata = StreamMetadata::new();
		metadata.apply_metadata_values(properties);
		Some(metadata)
	}

	fn handle_amf0_message(
		self,
		message: Amf0Message<'_>,
		message_stream_id: u32,
		outbound_timestamp: RtmpTimestamp,
	) -> ClientStepResult {
		match message {
			Amf0Message::Data(_) if self.is_deleted(message_stream_id) => Ok((self, Vec::new())),
			Amf0Message::Data(values) => self.handle_amf0_data(values, message_stream_id, outbound_timestamp),
			Amf0Message::Command {
				name,
				transaction_id,
				object,
				arguments,
			} => match name {
				"_result" => {
					self.handle_amf0_command_success_result(transaction_id, object, arguments, outbound_timestamp)
				}
				"_error" => self.handle_amf0_command_failed_result(
					transaction_id,
					arguments,
					message_stream_id,
					outbound_timestamp,
				),
				"onStatus" => self.handle_on_status_command(arguments, message_stream_id, outbound_timestamp),
				_ => Ok((
					self,
					vec![ClientSessionResult::RaisedEvent(
						ClientSessionEvent::UnhandleableAmf0Command {
							command_name: name.to_owned(),
							transaction_id,
						},
					)],
				)),
			},
		}
	}

	fn handle_amf0_command_failed_result(
		self,
		transaction_id: f64,
		additional_args: Values<'_>,
		message_stream_id: u32,
		outbound_timestamp: RtmpTimestamp,
	) -> ClientStepResult {
		let (code, description) = status_code_and_description(additional_args);
		let tx = exact_u32(transaction_id);
		let (session, event) = match self {
			Self::Disconnected(mut s) if tx.is_some_and(|tx| s.state.pending_connect_transactions.contains(&tx)) => {
				if let Some(tx) = tx {
					s.state.pending_connect_transactions.remove(&tx);
				}
				(
					Self::Disconnected(s),
					ClientSessionEvent::ConnectionRequestRejected { code, description },
				)
			}
			// The server refused `createStream`, as one that allows a single stream per
			// connection does for a second, so the request it was for is rejected.
			Self::Connected(mut s) => {
				let event = match tx.and_then(|tx| s.state.pending_stream_transactions.remove(&tx)) {
					Some(TransactionPurpose::PlayRequest { .. }) => {
						ClientSessionEvent::PlaybackRequestRejected { code, description }
					}
					Some(TransactionPurpose::PublishRequest { .. }) => {
						ClientSessionEvent::PublishRequestRejected { code, description }
					}
					None => ClientSessionEvent::UnknownTransactionResultReceived { transaction_id },
				};
				(Self::Connected(s), event)
			}
			// `publish` and `play` carry transaction 0 and have no outstanding transaction,
			// so their `_error` is matched by the stream we're waiting on.
			Self::PublishRequested(s) if tx == Some(0) && message_stream_id == s.state.stream_id => {
				let event = ClientSessionEvent::PublishRequestRejected { code, description };
				return end_stream(s.state.stream_id, s, event, outbound_timestamp);
			}
			Self::PlayRequested(s) if tx == Some(0) && message_stream_id == s.state.stream_id => {
				let event = ClientSessionEvent::PlaybackRequestRejected { code, description };
				return end_stream(s.state.stream_id, s, event, outbound_timestamp);
			}
			other => (
				other,
				ClientSessionEvent::UnknownTransactionResultReceived { transaction_id },
			),
		};
		Ok((session, vec![ClientSessionResult::RaisedEvent(event)]))
	}

	fn handle_amf0_command_success_result(
		self,
		transaction_id: f64,
		object: Value<'_>,
		mut additional_args: Values<'_>,
		outbound_timestamp: RtmpTimestamp,
	) -> ClientStepResult {
		let tx = exact_u32(transaction_id);
		match self {
			Self::Disconnected(mut s) if tx.is_some_and(|tx| s.state.pending_connect_transactions.contains(&tx)) => {
				if let Some(tx) = tx {
					s.state.pending_connect_transactions.remove(&tx);
				}
				let (caps_ex, video_fourccs, audio_fourccs) =
					object.get_object_properties().map_or((0, None, None), |properties| {
						let advertised = |name| {
							properties
								.get(name)
								.filter(|value| !matches!(value, Value::Null | Value::Undefined))
						};
						let accepted = FOURCC_CAN_DECODE | FOURCC_CAN_FORWARD;
						let video = advertised("videoFourCcInfoMap")
							.map(|value| parse_fourcc_info_map(value, accepted))
							.or_else(|| advertised("fourCcList").map(parse_fourcc_list));
						let audio =
							advertised("audioFourCcInfoMap").map(|value| parse_fourcc_info_map(value, accepted));
						(parse_caps_ex(properties), video, audio)
					});

				// A window already announced for the server's bandwidth limit stands.
				let window_packet = match s.connection.announced_window() {
					Some(_) => None,
					None => Some(s.connection.window_acknowledgement(
						s.config.window_ack_size,
						outbound_timestamp,
						false,
					)?),
				};
				let event = ClientSessionEvent::ConnectionRequestAccepted {
					caps_ex,
					video_fourccs,
					audio_fourccs,
				};

				let chunk_size_packet = s
					.connection
					.serializer
					.set_max_chunk_size(s.config.chunk_size, RtmpTimestamp::new(0))
					.map_err(CodecError::from)?;

				let results = window_packet
					.map(ClientSessionResult::OutboundResponse)
					.into_iter()
					.chain([
						ClientSessionResult::RaisedEvent(event),
						ClientSessionResult::OutboundResponse(chunk_size_packet),
					])
					.collect();
				Ok((Self::Connected(s.transition(Connected::new())), results))
			}

			Self::Connected(mut s) => {
				let Some(purpose) = tx.and_then(|tx| s.state.pending_stream_transactions.remove(&tx)) else {
					let event = ClientSessionEvent::UnknownTransactionResultReceived { transaction_id };
					return Ok((Self::Connected(s), vec![ClientSessionResult::RaisedEvent(event)]));
				};
				let Some(stream_id) = additional_args.next().and_then(Value::get_number).and_then(exact_u32) else {
					return Err(ClientSessionError::CreateStreamResponseHadNoStreamNumber);
				};
				// The server answers in order, so whatever it sent on a reused id's old stream
				// has already arrived.
				s.deleted_streams.remove(&stream_id);

				match purpose {
					TransactionPurpose::PlayRequest { stream_key } => {
						let buffer_message = RtmpMessage::UserControl(UserControlEvent::SetBufferLength {
							stream_id,
							buffer_length: s.config.playback_buffer_length_ms,
						});
						let buffer_packet = s.send(buffer_message, outbound_timestamp, 0, false, false)?;

						let play_message = RtmpMessage::Amf0Command {
							command_name: "play".to_string(),
							transaction_id: 0.0,
							command_object: Amf0Value::Null,
							additional_arguments: vec![Amf0Value::Utf8String(stream_key)],
						};
						let play_packet = s.send(play_message, outbound_timestamp, stream_id, false, false)?;

						Ok((
							Self::PlayRequested(s.transition(PlayRequested { stream_id })),
							vec![
								ClientSessionResult::OutboundResponse(buffer_packet),
								ClientSessionResult::OutboundResponse(play_packet),
							],
						))
					}

					TransactionPurpose::PublishRequest {
						stream_key,
						request_type,
					} => {
						let publish_type_string = match request_type {
							PublishMode::Live => "live".to_string(),
							PublishMode::Record => "record".to_string(),
							PublishMode::Append => "append".to_string(),
						};

						let publish_message = RtmpMessage::Amf0Command {
							command_name: "publish".to_string(),
							transaction_id: 0.0,
							command_object: Amf0Value::Null,
							additional_arguments: vec![
								Amf0Value::Utf8String(stream_key),
								Amf0Value::Utf8String(publish_type_string),
							],
						};
						let publish_packet = s.send(publish_message, outbound_timestamp, stream_id, false, false)?;

						Ok((
							Self::PublishRequested(s.transition(PublishRequested { stream_id })),
							vec![ClientSessionResult::OutboundResponse(publish_packet)],
						))
					}
				}
			}

			other => Ok((
				other,
				vec![ClientSessionResult::RaisedEvent(
					ClientSessionEvent::UnknownTransactionResultReceived { transaction_id },
				)],
			)),
		}
	}

	fn handle_on_status_command(
		self,
		mut arguments: Values<'_>,
		message_stream_id: u32,
		outbound_timestamp: RtmpTimestamp,
	) -> ClientStepResult {
		if self.is_deleted(message_stream_id) {
			return Ok((self, Vec::new()));
		}
		let Some(Value::Object(properties)) = arguments.next() else {
			return Err(ClientSessionError::InvalidOnStatusArguments);
		};

		let Some(Value::Utf8String(code)) = properties.get("code") else {
			return Err(ClientSessionError::InvalidOnStatusArguments);
		};

		let error = matches!(properties.get("level"), Some(Value::Utf8String("error")));

		// An error level wins over any code, a start code included.
		match (code, error, self) {
			// Servers may refuse a publish or play with an error status instead of `_error`.
			(code, true, Self::PublishRequested(s)) if message_stream_id == s.state.stream_id => {
				let event = ClientSessionEvent::PublishRequestRejected {
					code: code.to_owned(),
					description: status_field(properties, "description"),
				};
				end_stream(s.state.stream_id, s, event, outbound_timestamp)
			}
			(code, true, Self::PlayRequested(s)) if message_stream_id == s.state.stream_id => {
				let event = ClientSessionEvent::PlaybackRequestRejected {
					code: code.to_owned(),
					description: status_field(properties, "description"),
				};
				end_stream(s.state.stream_id, s, event, outbound_timestamp)
			}
			("NetStream.Play.Start", false, Self::PlayRequested(s)) => {
				let stream_id = s.state.stream_id;
				Ok((
					Self::Playing(s.transition(Playing { stream_id })),
					vec![ClientSessionResult::RaisedEvent(
						ClientSessionEvent::PlaybackRequestAccepted,
					)],
				))
			}
			("NetStream.Publish.Start", false, Self::PublishRequested(s)) => {
				let stream_id = s.state.stream_id;
				Ok((
					Self::Publishing(s.transition(Publishing { stream_id })),
					vec![ClientSessionResult::RaisedEvent(
						ClientSessionEvent::PublishRequestAccepted,
					)],
				))
			}
			// The server has no more to play, so the stream is done with.
			("NetStream.Play.Complete", false, Self::Playing(s)) if message_stream_id == s.state.stream_id => {
				end_stream(
					s.state.stream_id,
					s,
					ClientSessionEvent::PlaybackFinished,
					outbound_timestamp,
				)
			}
			// A repeat changes nothing, so it must not end the publish or playback.
			("NetStream.Publish.Start", false, Self::Publishing(s)) => Ok((Self::Publishing(s), Vec::new())),
			("NetStream.Play.Start", false, Self::Playing(s)) => Ok((Self::Playing(s), Vec::new())),
			("NetStream.Play.Start" | "NetStream.Publish.Start", false, session) => {
				Err(ClientSessionError::SessionInInvalidState {
					current_state: session.state_name(),
				})
			}
			(x, error, session) => Ok((
				session,
				vec![ClientSessionResult::RaisedEvent(
					ClientSessionEvent::UnhandleableOnStatusCode {
						code: x.to_string(),
						error,
					},
				)],
			)),
		}
	}
}

/// The server refused the pending publish or play request on `stream_id`, or finished playing
/// it. Deleting that stream returns the session to [`Connected`] so it can request again.
fn end_stream<S: ClientState>(
	stream_id: u32,
	session: ClientSession<S>,
	event: ClientSessionEvent,
	outbound_timestamp: RtmpTimestamp,
) -> ClientStepResult {
	let (session, packet) = delete_stream(session, stream_id, outbound_timestamp)?;
	Ok((
		ClientSessionAny::Connected(session),
		vec![
			ClientSessionResult::RaisedEvent(event),
			ClientSessionResult::OutboundResponse(packet),
		],
	))
}

/// Whether `data` is `onPlayStatus({code: "NetStream.Play.Complete", ...})`.
fn is_play_complete_status(mut data: Values<'_>) -> bool {
	matches!(
		(data.next(), data.next()),
		(Some(Value::Utf8String("onPlayStatus")), Some(Value::Object(properties)))
			if matches!(properties.get("code"), Some(Value::Utf8String("NetStream.Play.Complete")))
	)
}

/// The `code` and `description` of the status object an `_error` carries, empty when absent.
fn status_code_and_description(mut arguments: Values<'_>) -> (String, String) {
	let Some(Value::Object(properties)) = arguments.next() else {
		return Default::default();
	};
	(
		status_field(properties, "code"),
		status_field(properties, "description"),
	)
}

/// A status object's string field, empty when absent.
fn status_field(properties: Properties<'_>, name: &str) -> String {
	match properties.get(name) {
		Some(Value::Utf8String(value)) => value.to_owned(),
		_ => String::new(),
	}
}

#[cfg(test)]
mod ack_tests {
	use super::*;
	use crate::sessions::connection::assert_window_ack_in_same_read;

	/// A window that arrives in the same read as the bytes it covers still acknowledges them.
	#[test]
	fn window_in_the_same_read_counts_it() {
		assert_window_ack_in_same_read(|bytes| {
			let session = ClientSession::new(ClientSessionConfig::new());
			let (_, results) = session.handle_input(bytes, Duration::ZERO).unwrap();
			match results.into_iter().last() {
				Some(ClientSessionResult::OutboundResponse(packet)) => Some(packet),
				_ => None,
			}
		});
	}
}
