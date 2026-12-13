//! A real client against a scripted server that may answer anything in any order.

use klaw::{Disabled, History};
use kodecs_rtmp::amf0::Amf0Value;
use kodecs_rtmp::messages::RtmpMessage;
use kodecs_rtmp::sessions::{
	ClientSession, ClientSessionAny, ClientSessionConfig, ClientSessionError, ClientSessionEvent, ClientSessionResult,
	PublishMode,
};
use std::time::Duration;

use crate::wire::{Message, Received, Wire, command, media, status};

/// The stream id the scripted server hands out.
const STREAM: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
	/// The client application requests a connection, once.
	Connect,
	/// The connected client application requests publishing.
	Publish,
	/// The connected client application requests playback.
	Play,
	/// The client application stops the stream it requested.
	Stop,
	/// The server accepts the connect.
	ConnectResult,
	/// The server refuses the connect.
	ConnectRefused,
	/// The server answers the latest `createStream` with stream 1.
	StreamResult,
	/// The server refuses the latest `createStream`.
	StreamError,
	/// The server starts publishing on stream 1.
	PublishStart,
	/// The server starts playback on stream 1.
	PlayStart,
	/// The server refuses stream 1's `publish` or `play` with `_error`.
	StreamRefused,
	/// The server sends an error-level `onStatus` on stream 1.
	ErrorStatus,
	/// The server sends video on stream 1.
	Media,
	/// The server announces a zero acknowledgement window.
	ZeroWindow,
	/// The server announces a one-byte acknowledgement window, so every read is due one.
	TinyWindow,
	/// The server shrinks its chunks to one byte, so each later message spans many chunks.
	SmallChunks,
}

const EVENTS: [Event; 16] = [
	Event::Connect,
	Event::Publish,
	Event::Play,
	Event::Stop,
	Event::ConnectResult,
	Event::ConnectRefused,
	Event::StreamResult,
	Event::StreamError,
	Event::PublishStart,
	Event::PlayStart,
	Event::StreamRefused,
	Event::ErrorStatus,
	Event::Media,
	Event::ZeroWindow,
	Event::TinyWindow,
	Event::SmallChunks,
];

/// What a replay saw, and the first rule a step broke.
struct Seen {
	session: Option<ClientSessionAny>,
	wire: Wire,
	/// The transaction id of the client's latest command.
	transaction: u32,
	/// The acknowledgement window the server announced last.
	window: Option<u32>,
	requests: usize,
	answers: usize,
	media: usize,
	ended: Option<ClientSessionError>,
	broken: Option<&'static str>,
}

impl Seen {
	fn new() -> Self {
		Self {
			session: Some(ClientSession::new(ClientSessionConfig::new()).into()),
			wire: Wire::default(),
			transaction: 0,
			window: None,
			requests: 0,
			answers: 0,
			media: 0,
			ended: None,
			broken: None,
		}
	}

	fn step(&mut self, event: &Event, elapsed: Duration) -> Result<(), Disabled> {
		let session = self.session.take().ok_or(Disabled)?;
		if *event == Event::SmallChunks {
			let bytes = self.wire.shrink_chunks();
			self.read(event, session, &bytes, elapsed);
			return Ok(());
		}
		let message = match event {
			Event::ConnectResult => command(
				"_result",
				1.0,
				Amf0Value::Null,
				vec![status("status", "NetConnection.Connect.Success")],
			),
			Event::ConnectRefused => command(
				"_error",
				1.0,
				Amf0Value::Null,
				vec![status("error", "NetConnection.Connect.Rejected")],
			),
			Event::StreamResult => command(
				"_result",
				f64::from(self.transaction),
				Amf0Value::Null,
				vec![Amf0Value::Number(f64::from(STREAM))],
			),
			Event::StreamError => command(
				"_error",
				f64::from(self.transaction),
				Amf0Value::Null,
				vec![status("error", "NetConnection.Call.Failed")],
			),
			Event::PublishStart => onstatus("status", "NetStream.Publish.Start"),
			Event::PlayStart => onstatus("status", "NetStream.Play.Start"),
			Event::StreamRefused => command(
				"_error",
				0.0,
				Amf0Value::Null,
				vec![status("error", "NetStream.Publish.BadName")],
			),
			Event::ErrorStatus => onstatus("error", "NetStream.Play.StreamNotFound"),
			Event::Media => RtmpMessage::VideoData { data: media() },
			Event::ZeroWindow => RtmpMessage::WindowAcknowledgement { size: 0 },
			Event::TinyWindow => RtmpMessage::WindowAcknowledgement { size: 1 },
			Event::Connect | Event::Publish | Event::Play | Event::Stop => {
				self.session = Some(self.call(event, session, elapsed)?);
				return Ok(());
			}
			Event::SmallChunks => unreachable!("handled above"),
		};
		if let RtmpMessage::WindowAcknowledgement { size } = message {
			self.window = Some(size);
		}
		// Control messages travel on stream 0, stream commands and media on their stream.
		let stream_id = match event {
			Event::PublishStart | Event::PlayStart | Event::StreamRefused | Event::ErrorStatus | Event::Media => STREAM,
			_ => 0,
		};
		let bytes = self.wire.encode(message, stream_id);
		self.read(event, session, &bytes, elapsed);
		Ok(())
	}

	/// Hands the server's `bytes` to the client in one read.
	fn read(&mut self, event: &Event, session: ClientSessionAny, bytes: &[u8], elapsed: Duration) {
		let before = state(&session);
		match session.handle_input(bytes, elapsed) {
			Ok((session, results)) => {
				self.check_read(event, before, &session, results);
				self.session = Some(session);
			}
			Err(error) => self.ended = Some(error),
		}
	}

	/// An application call, which only the matching state allows.
	fn call(
		&mut self,
		event: &Event,
		session: ClientSessionAny,
		elapsed: Duration,
	) -> Result<ClientSessionAny, Disabled> {
		let (session, packet) = match (event, session) {
			(Event::Connect, ClientSessionAny::Disconnected(mut s)) if self.transaction == 0 => {
				let result = s.request_connection("live".into(), elapsed).expect("connect encodes");
				(ClientSessionAny::from(s), result)
			}
			(Event::Publish, ClientSessionAny::Connected(mut s)) => {
				let result = s
					.request_publishing("key".into(), PublishMode::Live, elapsed)
					.map_err(requested)?;
				self.requests += 1;
				(s.into(), result)
			}
			(Event::Play, ClientSessionAny::Connected(mut s)) => {
				let result = s.request_playback("key".into(), elapsed).map_err(requested)?;
				self.requests += 1;
				(s.into(), result)
			}
			(Event::Stop, session) => {
				let (s, packet) = match session {
					ClientSessionAny::PlayRequested(s) => s.stop_playback(elapsed),
					ClientSessionAny::Playing(s) => s.stop_playback(elapsed),
					ClientSessionAny::PublishRequested(s) => s.stop_publishing(elapsed),
					ClientSessionAny::Publishing(s) => s.stop_publishing(elapsed),
					_ => return Err(Disabled),
				}
				.expect("deleteStream encodes");
				(s.into(), ClientSessionResult::OutboundResponse(packet))
			}
			_ => return Err(Disabled),
		};
		if !matches!(event, Event::Stop) {
			self.transaction += 1;
		}
		let ClientSessionResult::OutboundResponse(packet) = packet else {
			unreachable!("a call returns a packet");
		};
		self.decode(&packet.bytes);
		Ok(session)
	}

	fn decode(&mut self, bytes: &[u8]) -> Vec<Received> {
		match self.wire.decode(bytes) {
			Ok(received) => received,
			Err(rule) => {
				self.broken.get_or_insert(rule);
				Vec::new()
			}
		}
	}

	/// Checks what one read of the server's bytes made the client say and raise.
	fn check_read(
		&mut self,
		event: &Event,
		before: State,
		after: &ClientSessionAny,
		results: Vec<ClientSessionResult>,
	) {
		let mut sent = Vec::new();
		let mut raised = Vec::new();
		for result in results {
			match result {
				ClientSessionResult::OutboundResponse(packet) => sent.extend(self.decode(&packet.bytes)),
				ClientSessionResult::RaisedEvent(event) => raised.push(event),
				ClientSessionResult::UnhandleableMessageReceived(_) => {}
			}
		}
		for event in raised {
			match event {
				ClientSessionEvent::PublishRequestAccepted | ClientSessionEvent::PlaybackRequestAccepted => {
					self.answers += 1
				}
				ClientSessionEvent::PublishRequestRejected { .. }
				| ClientSessionEvent::PlaybackRequestRejected { .. } => {
					self.answers += 1;
					// A refused request returns to Connected, deleting its stream if it had one
					// rather than a refused `createStream`.
					let deleted = sent
						.iter()
						.any(|received| received.stream_id == STREAM && received.message.is_command("deleteStream"));
					if state(after) != State::Connected || deleted != (before != State::Connected) {
						self.broken.get_or_insert("RefusalDeletesTheStream");
					}
				}
				ClientSessionEvent::VideoDataReceived { .. } => {
					self.media += 1;
					if !matches!(state(after), State::PlayRequested | State::Playing) {
						self.broken.get_or_insert("MediaOnlyWhilePlaying");
					}
				}
				_ => {}
			}
		}
		let acks = sent
			.iter()
			.filter(|received| matches!(received.message, Message::Other(RtmpMessage::Acknowledgement { .. })))
			.count();
		let allowed = match self.window {
			None | Some(0) => 0,
			Some(_) => 1,
		};
		if acks > allowed {
			self.broken.get_or_insert("AcknowledgeOncePerWindow");
		}
		// `_error` or an error status for the pending request always ends it.
		if matches!(event, Event::StreamRefused | Event::ErrorStatus)
			&& matches!(before, State::PublishRequested | State::PlayRequested)
			&& state(after) != State::Connected
		{
			self.broken.get_or_insert("RefusalReturnsToConnected");
		}
	}
}

fn onstatus(level: &str, code: &str) -> RtmpMessage {
	command("onStatus", 0.0, Amf0Value::Null, vec![status(level, code)])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
	Disconnected,
	Connected,
	PlayRequested,
	Playing,
	PublishRequested,
	Publishing,
}

fn state(session: &ClientSessionAny) -> State {
	match session {
		ClientSessionAny::Disconnected(_) => State::Disconnected,
		ClientSessionAny::Connected(_) => State::Connected,
		ClientSessionAny::PlayRequested(_) => State::PlayRequested,
		ClientSessionAny::Playing(_) => State::Playing,
		ClientSessionAny::PublishRequested(_) => State::PublishRequested,
		ClientSessionAny::Publishing(_) => State::Publishing,
	}
}

/// Every history of `start` followed by events from a scripted server and the client
/// application.
struct Client {
	start: &'static [Event],
}

impl History for Client {
	type Event = Event;
	type Observation = Seen;

	fn events(&self, _: &[Event], out: &mut Vec<Event>) {
		out.extend(EVENTS);
	}

	fn replay(&self, history: &[Event]) -> Result<Seen, Disabled> {
		let mut seen = Seen::new();
		for (index, event) in self.start.iter().chain(history).enumerate() {
			seen.step(event, Duration::from_millis(index as u64 + 1))?;
		}
		Ok(seen)
	}

	fn invariant(&self, seen: &Seen) -> Result<(), &'static str> {
		if let Some(rule) = seen.broken {
			return Err(rule);
		}
		if seen.answers > seen.requests {
			return Err("OneAnswerPerRequest");
		}
		match &seen.ended {
			// A misbehaving server may end the connection only with a protocol error.
			None | Some(ClientSessionError::SessionInInvalidState { .. }) => Ok(()),
			Some(_) => Err("ValidBytesDecode"),
		}
	}

	fn quiet(&self, seen: &Seen) -> Result<(), &'static str> {
		match seen.ended {
			Some(_) => Ok(()),
			None => Err("Wedged"),
		}
	}
}

const CONNECTED: &[Event] = &[Event::Connect, Event::ConnectResult];
const PUBLISH_REQUESTED: &[Event] = &[
	Event::Connect,
	Event::ConnectResult,
	Event::Publish,
	Event::StreamResult,
];
const PLAY_REQUESTED: &[Event] = &[Event::Connect, Event::ConnectResult, Event::Play, Event::StreamResult];

/// Every four events after each start, and witnesses of each request's outcomes.
#[test]
fn client_survives_any_server() {
	// CONNECTED is checked below, with its witnesses.
	for start in [&[][..], PUBLISH_REQUESTED, PLAY_REQUESTED] {
		klaw::history(Client { start }, 4)
			.check()
			.unwrap_or_else(|error| panic!("after {start:?}: {error:?}"));
	}
	let publishing = |_: &Client, seen: &Seen| matches!(seen.session, Some(ClientSessionAny::Publishing(_)));
	let playing =
		|_: &Client, seen: &Seen| matches!(seen.session, Some(ClientSessionAny::Playing(_))) && seen.media > 0;
	let recovered =
		|_: &Client, seen: &Seen| seen.answers > 0 && matches!(seen.session, Some(ClientSessionAny::Connected(_)));
	klaw::history(Client { start: CONNECTED }, 4)
		.cover("Publishing", publishing)
		.cover("Playing", playing)
		.cover("RefusalRecovered", recovered)
		.check()
		.unwrap();
}

/// A request the client refuses while another awaits its `createStream` answer cannot happen.
fn requested(error: ClientSessionError) -> Disabled {
	match error {
		ClientSessionError::StreamAlreadyRequested => Disabled,
		error => panic!("createStream encodes: {error}"),
	}
}
