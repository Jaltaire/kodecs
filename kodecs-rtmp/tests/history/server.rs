//! A real server against a scripted client that may send any command in any order.

use klaw::{Disabled, History};
use kodecs_rtmp::amf0::Amf0Value;
use kodecs_rtmp::messages::RtmpMessage;
use kodecs_rtmp::sessions::{
	ServerSession, ServerSessionAny, ServerSessionConfig, ServerSessionError, ServerSessionEvent, ServerSessionResult,
};
use kodecs_rtmp::time::RtmpTimestamp;
use std::collections::HashMap;
use std::time::Duration;

use crate::wire::{Message, Received, Wire, command, media};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
	/// The client sends `connect`.
	Connect,
	/// The client sends `createStream`, each with the next transaction id.
	CreateStream,
	/// The client sends `publish` on stream 1.
	Publish,
	/// The client sends `play` on stream 1.
	Play,
	/// The client sends `publish` on stream 2, which the server never created.
	PublishElsewhere,
	/// The client sends `closeStream` on stream 1.
	CloseStream,
	/// The client sends `deleteStream` naming stream 1.
	DeleteStream,
	/// The client sends video on stream 1.
	Media,
	/// The client announces a zero acknowledgement window.
	ZeroWindow,
	/// The client announces a one-byte acknowledgement window, so every read is due one.
	TinyWindow,
	/// The client shrinks its chunks to one byte, so each later message spans many chunks.
	SmallChunks,
	/// The server application accepts the connect, publish, or play it was asked for.
	Accept,
	/// The server application rejects the connect, publish, or play it was asked for.
	Reject,
	/// The playing server application finishes playback.
	Finish,
}

const EVENTS: [Event; 14] = [
	Event::Connect,
	Event::CreateStream,
	Event::Publish,
	Event::Play,
	Event::PublishElsewhere,
	Event::CloseStream,
	Event::DeleteStream,
	Event::Media,
	Event::ZeroWindow,
	Event::TinyWindow,
	Event::SmallChunks,
	Event::Accept,
	Event::Reject,
	Event::Finish,
];

/// What a replay saw, and the first rule a step broke.
struct Seen {
	session: Option<ServerSessionAny>,
	wire: Wire,
	/// The client's next transaction id.
	transaction: u32,
	/// The acknowledgement window the client announced last.
	window: Option<u32>,
	/// `NetStream.Publish.Start` and `NetStream.Play.Start` statuses sent.
	starts: usize,
	ended: Option<ServerSessionError>,
	broken: Option<&'static str>,
}

impl Seen {
	fn new() -> Self {
		let (session, setup) = ServerSession::new(ServerSessionConfig::new()).expect("the server starts");
		let mut seen = Self {
			session: Some(session.into()),
			wire: Wire::default(),
			transaction: 1,
			window: None,
			starts: 0,
			ended: None,
			broken: None,
		};
		seen.sent(setup);
		seen
	}

	fn step(&mut self, event: &Event, elapsed: Duration) -> Result<(), Disabled> {
		let session = self.session.take().ok_or(Disabled)?;
		if *event == Event::SmallChunks {
			let bytes = self.wire.shrink_chunks();
			self.read(event, f64::from(self.transaction), session, &bytes, elapsed);
			return Ok(());
		}
		let transaction = f64::from(self.transaction);
		let (message, stream_id) = match event {
			Event::Connect => {
				let object = Amf0Value::Object(HashMap::from([("app".into(), Amf0Value::Utf8String("live".into()))]));
				(command("connect", transaction, object, vec![]), 0)
			}
			Event::CreateStream => (command("createStream", transaction, Amf0Value::Null, vec![]), 0),
			Event::Publish => (publish(), 1),
			Event::PublishElsewhere => (publish(), 2),
			Event::Play => (
				command("play", 0.0, Amf0Value::Null, vec![Amf0Value::Utf8String("key".into())]),
				1,
			),
			Event::CloseStream => (command("closeStream", 0.0, Amf0Value::Null, vec![]), 1),
			Event::DeleteStream => (
				command("deleteStream", 0.0, Amf0Value::Null, vec![Amf0Value::Number(1.0)]),
				0,
			),
			Event::Media => (RtmpMessage::VideoData { data: media() }, 1),
			Event::ZeroWindow => (RtmpMessage::WindowAcknowledgement { size: 0 }, 0),
			Event::TinyWindow => (RtmpMessage::WindowAcknowledgement { size: 1 }, 0),
			Event::Accept | Event::Reject | Event::Finish => {
				self.session = Some(self.answer(event, session, elapsed)?);
				return Ok(());
			}
			Event::SmallChunks => unreachable!("handled above"),
		};
		if matches!(event, Event::Connect | Event::CreateStream) {
			self.transaction += 1;
		}
		if let RtmpMessage::WindowAcknowledgement { size } = message {
			self.window = Some(size);
		}
		let bytes = self.wire.encode(message, stream_id);
		self.read(event, transaction, session, &bytes, elapsed);
		Ok(())
	}

	/// Hands the client's `bytes` to the server in one read.
	fn read(&mut self, event: &Event, transaction: f64, session: ServerSessionAny, bytes: &[u8], elapsed: Duration) {
		let before = state(&session);
		match session.handle_input(bytes, elapsed) {
			Ok((session, results)) => {
				let (sent, raised) = self.sent(results);
				self.check_read(event, transaction, before, &session, &sent, &raised);
				self.session = Some(session);
			}
			Err(error) => self.ended = Some(error),
		}
	}

	/// An application answer, which only a pending request or playback allows.
	fn answer(
		&mut self,
		event: &Event,
		session: ServerSessionAny,
		elapsed: Duration,
	) -> Result<ServerSessionAny, Disabled> {
		let (session, results) = match (event, session) {
			(Event::Accept, ServerSessionAny::ConnectRequested(s)) => {
				s.accept_connect(elapsed).map(|(s, r)| (s.into(), r))
			}
			(Event::Accept, ServerSessionAny::PublishRequested(s)) => {
				s.accept_publish(elapsed).map(|(s, r)| (s.into(), r))
			}
			(Event::Accept, ServerSessionAny::PlayRequested(s)) => s.accept_play(elapsed).map(|(s, r)| (s.into(), r)),
			(Event::Reject, ServerSessionAny::ConnectRequested(s)) => s
				.reject_connect("NetConnection.Connect.Rejected", "", elapsed)
				.map(|(s, r)| (s.into(), r)),
			(Event::Reject, ServerSessionAny::PublishRequested(s)) => s
				.reject_publish("NetStream.Publish.BadName", "", elapsed)
				.map(|(s, r)| (s.into(), r)),
			(Event::Reject, ServerSessionAny::PlayRequested(s)) => s
				.reject_play("NetStream.Play.StreamNotFound", "", elapsed)
				.map(|(s, r)| (s.into(), r)),
			(Event::Finish, ServerSessionAny::Playing(mut s)) => s
				.send_video_data(media(), RtmpTimestamp::new(0), false)
				.and_then(|video| {
					let (s, done) = s.finish_playing(elapsed)?;
					Ok((
						s.into(),
						vec![
							ServerSessionResult::OutboundResponse(video),
							ServerSessionResult::OutboundResponse(done),
						],
					))
				}),
			_ => return Err(Disabled),
		}
		.expect("an answer encodes");
		self.sent(results);
		Ok(session)
	}

	/// Decodes what the server sent, returning it with the events it raised.
	fn sent(&mut self, results: Vec<ServerSessionResult>) -> (Vec<Received>, Vec<ServerSessionEvent>) {
		let mut sent = Vec::new();
		let mut raised = Vec::new();
		for result in results {
			match result {
				ServerSessionResult::OutboundResponse(packet) => match self.wire.decode(&packet.bytes) {
					Ok(received) => sent.extend(received),
					Err(rule) => {
						self.broken.get_or_insert(rule);
					}
				},
				ServerSessionResult::RaisedEvent(event) => raised.push(event),
				ServerSessionResult::UnhandleableMessageReceived(_) => {}
			}
		}
		for received in &sent {
			if matches!(
				received.message.status(),
				Some("NetStream.Publish.Start" | "NetStream.Play.Start")
			) {
				self.starts += 1;
				if received.stream_id != 1 {
					self.broken.get_or_insert("StartOnTheCreatedStream");
				}
			}
		}
		(sent, raised)
	}

	/// Checks what one read of the client's bytes made the server say and raise.
	fn check_read(
		&mut self,
		event: &Event,
		transaction: f64,
		before: State,
		after: &ServerSessionAny,
		sent: &[Received],
		raised: &[ServerSessionEvent],
	) {
		let after = state(after);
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
		if before == State::Completed && after != State::Completed {
			self.broken.get_or_insert("CompletedIsTerminal");
		}
		for event in raised {
			if matches!(event, ServerSessionEvent::VideoDataReceived { .. }) && after != State::Publishing {
				self.broken.get_or_insert("MediaOnlyWhilePublishing");
			}
		}
		let answered = |name: &str, transaction: f64| {
			sent.iter().any(|received| {
				matches!(&received.message, Message::Command { name: n, transaction_id, .. }
					if n == name && *transaction_id == transaction)
			})
		};
		match event {
			// Every createStream gets one reply with its transaction id.
			Event::CreateStream if !(answered("_result", transaction) ^ answered("_error", transaction)) => {
				self.broken.get_or_insert("CreateStreamAnswered");
			}
			// A publish or play the server cannot take is refused, never dropped.
			Event::Publish | Event::Play | Event::PublishElsewhere if raised.is_empty() && !answered("_error", 0.0) => {
				self.broken.get_or_insert("StreamRequestAnswered");
			}
			_ => {}
		}
	}
}

fn publish() -> RtmpMessage {
	command(
		"publish",
		0.0,
		Amf0Value::Null,
		vec![
			Amf0Value::Utf8String("key".into()),
			Amf0Value::Utf8String("live".into()),
		],
	)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
	Started,
	ConnectRequested,
	Connected,
	StreamCreated,
	PublishRequested,
	PlayRequested,
	Publishing,
	Playing,
	Completed,
}

fn state(session: &ServerSessionAny) -> State {
	match session {
		ServerSessionAny::Started(_) => State::Started,
		ServerSessionAny::ConnectRequested(_) => State::ConnectRequested,
		ServerSessionAny::Connected(_) => State::Connected,
		ServerSessionAny::StreamCreated(_) => State::StreamCreated,
		ServerSessionAny::PublishRequested(_) => State::PublishRequested,
		ServerSessionAny::PlayRequested(_) => State::PlayRequested,
		ServerSessionAny::Publishing(_) => State::Publishing,
		ServerSessionAny::Playing(_) => State::Playing,
		ServerSessionAny::Completed(_) => State::Completed,
	}
}

/// Every history of `start` followed by events from a scripted client and the server
/// application.
struct Server {
	start: &'static [Event],
}

impl History for Server {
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
		// One connection carries one publish or one playback.
		if seen.starts > 1 {
			return Err("OneStreamStarts");
		}
		match seen.ended {
			// A misbehaving client may end the connection only by connecting twice.
			None | Some(ServerSessionError::RepeatedConnect) => Ok(()),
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

const CONNECTED: &[Event] = &[Event::Connect, Event::Accept];
const STREAM_CREATED: &[Event] = &[Event::Connect, Event::Accept, Event::CreateStream];
const PUBLISHING: &[Event] = &[
	Event::Connect,
	Event::Accept,
	Event::CreateStream,
	Event::Publish,
	Event::Accept,
];
const PLAYING: &[Event] = &[
	Event::Connect,
	Event::Accept,
	Event::CreateStream,
	Event::Play,
	Event::Accept,
];

/// Every four events after each start, and witnesses of each request's outcomes.
#[test]
fn server_survives_any_client() {
	// STREAM_CREATED and the fresh start are checked below, with their witnesses.
	for start in [CONNECTED, PUBLISHING, PLAYING] {
		klaw::history(Server { start }, 4)
			.check()
			.unwrap_or_else(|error| panic!("after {start:?}: {error:?}"));
	}
	let is = |want: State| move |_: &Server, seen: &Seen| seen.session.as_ref().map(state) == Some(want);
	klaw::history(Server { start: STREAM_CREATED }, 4)
		.cover("Publishing", is(State::Publishing))
		.cover("Playing", is(State::Playing))
		.cover("Completed", is(State::Completed))
		.check()
		.unwrap();
	klaw::history(Server { start: &[] }, 4)
		.cover("ConnectRejected", is(State::Completed))
		.cover("RepeatedConnect", |_, seen| seen.ended.is_some())
		.check()
		.unwrap();
}
