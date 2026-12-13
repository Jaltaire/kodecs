//! The `session` target: a peer's bytes through the handshake and then a server or client session.

use super::handshake::Stage;
use super::{CAPTURES, Seed, reads};
use crate::amf0::Amf0Value;
use crate::chunk_io::{ChunkDeserializer, ChunkSerializer, Packet};
use crate::handshake::{Handshake, HandshakeStep, PeerType};
use crate::messages::{Amf0Message, PeerBandwidthLimitType, RtmpMessage, UserControlEvent};
use crate::sessions::{
	ClientSession, ClientSessionAny, ClientSessionConfig, ClientSessionError, ClientSessionEvent, ClientSessionResult,
	FourCcSupport, PublishMode, ServerSession, ServerSessionAny, ServerSessionConfig, ServerSessionEvent,
	ServerSessionResult,
};
use crate::time::RtmpTimestamp;
use std::collections::{BTreeSet, VecDeque};
use std::time::Duration;

/// A peer's bytes through the handshake and then a session, each request answered as the input
/// chooses.
///
/// The first byte modulo 3 picks the session: a server, a client that plays, or a client that
/// publishes. The quotient's bit pairs, lowest first, answer each request the session raises in
/// turn (see `Answer`), so 0 through 2 accept everything. The second byte sets how the rest
/// splits into reads, with 0 keeping it whole; a server given one read handles `createStream`
/// before the connect is accepted, so only split reads reach publishing or playing. Returns
/// whether the handshake completed and the session accepted every read.
pub fn session(data: &[u8]) -> bool {
	run(data, &mut BTreeSet::new())
}

/// A session path a run reached. The seeds reach every one between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Milestone {
	/// Publishing or playing.
	Streaming,
	/// The server rejected a connect, publish, or play.
	Rejected,
	/// The client stopped a stream it requested, or the server finished playback.
	Stopped,
	/// A connect request or response advertised Enhanced RTMP capabilities.
	Enhanced,
	/// The peer set a bandwidth limit.
	PeerBandwidth,
	/// The client closed the stream the server was publishing or playing.
	StreamClosed,
}

/// Every [`Milestone`].
#[cfg(test)]
pub(super) const MILESTONES: [Milestone; 6] = [
	Milestone::Streaming,
	Milestone::Rejected,
	Milestone::Stopped,
	Milestone::Enhanced,
	Milestone::PeerBandwidth,
	Milestone::StreamClosed,
];

/// [`session`]'s body, recording each path it reaches in `reached`.
pub(super) fn run(data: &[u8], reached: &mut BTreeSet<Milestone>) -> bool {
	let [mode, split, input @ ..] = data else {
		return false;
	};
	let mut peer = Peer::new();
	let (mut side, peer_type) = match mode % 3 {
		0 => {
			let (session, results) = ServerSession::new(ServerSessionConfig::new()).expect("the server starts");
			for result in results {
				match result {
					ServerSessionResult::OutboundResponse(packet) => peer.receive(&packet),
					result => panic!("starting returned {result:?}"),
				}
			}
			(Side::Server(ServerSessionAny::from(session)), PeerType::Server)
		}
		mode => {
			let mut session = ClientSession::new(ClientSessionConfig::new());
			match session.request_connection("live".into(), Duration::ZERO) {
				Ok(ClientSessionResult::OutboundResponse(packet)) => peer.receive(&packet),
				result => panic!("connecting returned {result:?}"),
			}
			let side = Side::Client(Client {
				session: ClientSessionAny::from(session),
				publish: mode == 2,
				stop: false,
				stopped: None,
				inbound: Some(Box::new(ChunkDeserializer::new())),
			});
			(side, PeerType::Client)
		}
	};
	// A fixed seed keeps each input's run reproducible.
	let mut handshake = Some(Stage::Initial(Handshake::with_seed(peer_type, 0)));
	let mut context = Context {
		peer: &mut peer,
		answers: Answers(mode / 3),
		reached,
		elapsed: Duration::ZERO,
	};

	for read in reads(*split, input) {
		context.elapsed += Duration::from_millis(10);
		let remaining;
		let read = match handshake.take() {
			None => read,
			Some(stage) => match stage.feed(read) {
				Ok(HandshakeStep::InProgress { handshake: next, .. }) => {
					handshake = Some(Stage::InProgress(next));
					continue;
				}
				Ok(HandshakeStep::Completed { remaining_bytes, .. }) => {
					remaining = remaining_bytes;
					&remaining
				}
				Err(_) => return false,
			},
		};
		match side.handle(read, &mut context) {
			Some(next) => side = next,
			None => return false,
		}
	}
	handshake.is_none()
}

/// How the target answers a request the session raises, from two bits of the mode byte's
/// quotient by 3 each: 1 rejects, 2 stops, and 0 or 3 accepts.
///
/// A server rejects a connect, publish, or play, or finishes a playback it accepted. A client
/// declines to request a stream once connected, or stops a stream it requested as soon as the
/// server answers.
enum Answer {
	Accept,
	Reject,
	Stop,
}

/// The answers left in the mode byte, lowest bits first.
struct Answers(u8);

impl Answers {
	fn take(&mut self) -> Answer {
		let bits = self.0 & 3;
		self.0 >>= 2;
		match bits {
			1 => Answer::Reject,
			2 => Answer::Stop,
			_ => Answer::Accept,
		}
	}
}

/// What every read shares.
struct Context<'a> {
	peer: &'a mut Peer,
	answers: Answers,
	reached: &'a mut BTreeSet<Milestone>,
	elapsed: Duration,
}

/// The session under test, past the handshake.
enum Side {
	Server(ServerSessionAny),
	Client(Client),
}

/// A client session under test and what the target knows about its streams.
struct Client {
	session: ClientSessionAny,
	publish: bool,
	/// Stop the stream once the server answers the request for it.
	stop: bool,
	/// The stream the client stopped, whose `onStatus` and media may still arrive.
	stopped: Option<u32>,
	/// Decodes the server's messages alongside the session, so a failure can be traced to the
	/// stream that caused it; `None` once the server's bytes stop decoding.
	inbound: Option<Box<ChunkDeserializer>>,
}

impl Side {
	/// Hand a read to the session and answer what it raises, returning `None` once it errors.
	fn handle(self, read: &[u8], context: &mut Context<'_>) -> Option<Self> {
		match self {
			Side::Server(session) => Self::serve(session, read, context).map(Side::Server),
			Side::Client(client) => client.handle(read, context).map(Side::Client),
		}
	}

	fn serve(session: ServerSessionAny, read: &[u8], context: &mut Context<'_>) -> Option<ServerSessionAny> {
		let elapsed = context.elapsed;
		let (mut session, results) = session.handle_input(read, elapsed).ok()?;
		session.deserializer().assert_bounded();
		if session.peer_bandwidth().is_some() {
			context.reached.insert(Milestone::PeerBandwidth);
		}
		let mut results: VecDeque<_> = results.into();
		while let Some(result) = results.pop_front() {
			let event = match result {
				ServerSessionResult::OutboundResponse(packet) => {
					context.peer.receive(&packet);
					continue;
				}
				ServerSessionResult::RaisedEvent(event) => event,
				_ => continue,
			};
			let (next, emitted) = match (event, session) {
				(
					ServerSessionEvent::ConnectionRequested {
						caps_ex,
						video_fourccs,
						audio_fourccs,
						..
					},
					ServerSessionAny::ConnectRequested(s),
				) => {
					let none = FourCcSupport::default();
					if caps_ex != 0 || video_fourccs != none || audio_fourccs != none {
						context.reached.insert(Milestone::Enhanced);
					}
					match context.answers.take() {
						Answer::Reject => {
							context.reached.insert(Milestone::Rejected);
							let (next, emitted) = s
								.reject_connect("NetConnection.Connect.Rejected", "refused", elapsed)
								.ok()?;
							(next.into(), emitted)
						}
						Answer::Accept | Answer::Stop => {
							let (next, emitted) = s.accept_connect(elapsed).ok()?;
							(next.into(), emitted)
						}
					}
				}
				(ServerSessionEvent::PublishStreamRequested { .. }, ServerSessionAny::PublishRequested(s)) => {
					match context.answers.take() {
						Answer::Reject => {
							context.reached.insert(Milestone::Rejected);
							let (next, emitted) =
								s.reject_publish("NetStream.Publish.BadName", "refused", elapsed).ok()?;
							(next.into(), emitted)
						}
						// A server has no way to end a publish but rejecting it.
						Answer::Accept | Answer::Stop => {
							context.reached.insert(Milestone::Streaming);
							let (next, emitted) = s.accept_publish(elapsed).ok()?;
							(next.into(), emitted)
						}
					}
				}
				(ServerSessionEvent::PlayStreamRequested { .. }, ServerSessionAny::PlayRequested(s)) => {
					match context.answers.take() {
						Answer::Reject => {
							context.reached.insert(Milestone::Rejected);
							let (next, emitted) = s
								.reject_play("NetStream.Play.StreamNotFound", "refused", elapsed)
								.ok()?;
							(next.into(), emitted)
						}
						Answer::Accept => {
							context.reached.insert(Milestone::Streaming);
							let (next, emitted) = s.accept_play(elapsed).ok()?;
							(next.into(), emitted)
						}
						Answer::Stop => {
							context.reached.extend([Milestone::Streaming, Milestone::Stopped]);
							let (playing, mut emitted) = s.accept_play(elapsed).ok()?;
							let (next, packet) = playing.finish_playing(elapsed).ok()?;
							emitted.push(ServerSessionResult::OutboundResponse(packet));
							(next.into(), emitted)
						}
					}
				}
				(
					ServerSessionEvent::PublishStreamFinished { .. } | ServerSessionEvent::PlayStreamFinished { .. },
					session,
				) => {
					context.reached.insert(Milestone::StreamClosed);
					(session, Vec::new())
				}
				(_, session) => (session, Vec::new()),
			};
			session = next;
			results.extend(emitted);
		}
		Some(session)
	}
}

impl Client {
	fn handle(self, read: &[u8], context: &mut Context<'_>) -> Option<Self> {
		let Client {
			session,
			publish,
			mut stop,
			mut stopped,
			mut inbound,
		} = self;
		let elapsed = context.elapsed;
		// Whether the read carries `onStatus` or media on a stream other than the stopped one.
		let foreign = inbound
			.as_mut()
			.map(|decoder| stream_traffic(decoder, read, stopped))
			.unwrap_or(Some(true));
		let (mut session, results) = match session.handle_input(read, elapsed) {
			Ok(next) => next,
			// The server's reply or media for a stream the client stopped must not end the session.
			Err(error @ ClientSessionError::SessionInInvalidState { .. })
				if stopped.is_some() && foreign == Some(false) =>
			{
				panic!("stale traffic on the stopped stream ended the session: {error}")
			}
			Err(_) => return None,
		};
		if foreign.is_none() {
			inbound = None;
		}
		session.deserializer().assert_bounded();
		if session.peer_bandwidth().is_some() {
			context.reached.insert(Milestone::PeerBandwidth);
		}
		let mut results: VecDeque<_> = results.into();
		while let Some(result) = results.pop_front() {
			match result {
				ClientSessionResult::OutboundResponse(packet) => context.peer.receive(&packet),
				ClientSessionResult::RaisedEvent(ClientSessionEvent::ConnectionRequestAccepted {
					caps_ex,
					video_fourccs,
					audio_fourccs,
				}) => {
					if caps_ex != 0 || video_fourccs.is_some() || audio_fourccs.is_some() {
						context.reached.insert(Milestone::Enhanced);
					}
					let answer = context.answers.take();
					if let (ClientSessionAny::Connected(s), Answer::Accept | Answer::Stop) = (&mut session, &answer) {
						let request = match publish {
							true => s.request_publishing("stream".into(), PublishMode::Live, elapsed),
							false => s.request_playback("stream".into(), elapsed),
						};
						results.push_back(request.ok()?);
						stop = matches!(answer, Answer::Stop);
					}
				}
				ClientSessionResult::RaisedEvent(
					ClientSessionEvent::PlaybackRequestAccepted | ClientSessionEvent::PublishRequestAccepted,
				) => {
					context.reached.insert(Milestone::Streaming);
					stop |= matches!(context.answers.take(), Answer::Stop);
				}
				_ => {}
			}
		}
		if stop {
			let (id, result) = match session {
				ClientSessionAny::PlayRequested(s) => (s.stream_id(), s.stop_playback(elapsed)),
				ClientSessionAny::Playing(s) => (s.stream_id(), s.stop_playback(elapsed)),
				ClientSessionAny::PublishRequested(s) => (s.stream_id(), s.stop_publishing(elapsed)),
				ClientSessionAny::Publishing(s) => (s.stream_id(), s.stop_publishing(elapsed)),
				// The server has not answered the request yet.
				session => {
					return Some(Client {
						session,
						publish,
						stop,
						stopped,
						inbound,
					});
				}
			};
			let (connected, packet) = result.ok()?;
			context.reached.insert(Milestone::Stopped);
			context.peer.receive(&packet);
			session = ClientSessionAny::from(connected);
			stop = false;
			// Like the client, never treat stream 0 as stopped: it carries the connection's own commands.
			stopped = (id != 0).then_some(id);
		}
		Some(Client {
			session,
			publish,
			stop,
			stopped,
			inbound,
		})
	}
}

/// Decode `read` from the server on `decoder` and say whether it carries `onStatus` or media,
/// which the client rejects in the wrong state, on any stream but `stopped`; `None` once the
/// bytes stop decoding, as the session would refuse them too.
fn stream_traffic(decoder: &mut ChunkDeserializer, read: &[u8], stopped: Option<u32>) -> Option<bool> {
	let mut foreign = false;
	let mut bytes = read;
	while let Some(payload) = decoder.get_next_message(bytes).ok()? {
		bytes = &[];
		let checked = match payload.type_id {
			8 | 9 => true,
			_ => matches!(payload.amf0(), Ok(Some(Amf0Message::Command { name: "onStatus", .. }))),
		};
		foreign |= checked && Some(payload.message_stream_id) != stopped;
		super::chunk::control(decoder, &payload).ok()?;
	}
	Some(foreign)
}

/// The other end of the connection, decoding everything the session sends.
struct Peer(ChunkDeserializer);

impl Peer {
	fn new() -> Self {
		Self(ChunkDeserializer::new())
	}

	/// Decode `packet`, panicking on anything the session should not have sent.
	fn receive(&mut self, packet: &Packet) {
		let mut bytes = &packet.bytes[..];
		while let Some(payload) = self
			.0
			.get_next_message(bytes)
			.expect("the session sent undecodable chunks")
		{
			bytes = &[];
			// AMF0 messages decode through the views, as a session reads them.
			if payload.amf0().expect("the session sent undecodable AMF0").is_some() {
				continue;
			}
			let message = payload
				.to_rtmp_message()
				.expect("the session sent an undecodable message");
			if let RtmpMessage::SetChunkSize { size } = message {
				self.0
					.set_max_chunk_size(size as usize)
					.expect("the session sent an invalid chunk size");
			}
		}
	}
}

/// ffmpeg's side of each captured connection, split into small reads, and the [`scripted`] peers.
pub(super) fn seeds() -> Vec<Seed> {
	let mut seeds = Vec::new();
	for (mode, capture) in CAPTURES {
		for split in [1, 4] {
			seeds.push(seed(*mode, split, capture));
		}
	}
	seeds.extend(scripted());
	seeds
}

/// Synthesized peers that advertise Enhanced RTMP, limit bandwidth, and close their stream
/// with `closeStream`, each with answers that between them reach every [`Milestone`].
pub(super) fn scripted() -> Vec<Seed> {
	let mut seeds = Vec::new();
	// Answers 1 reject the connect, 4 the stream, and 8 stop it, shifted past the mode.
	let (reject_connect, reject_stream, stop_stream) = (3, 3 * 4, 3 * 8);
	for publish in [true, false] {
		let client = client(publish);
		for answers in [0, reject_connect, reject_stream, stop_stream] {
			seeds.push(seed(answers, 1, &client));
		}
		let server = server(publish);
		let mode = if publish { 2 } else { 1 };
		// The client asks for its stream on answer 0, so 2 stops it before the server answers.
		for answers in [0, 3 * 2, stop_stream] {
			seeds.push(seed(answers + mode, 1, &server));
		}
	}
	seeds
}

fn seed(mode: u8, split: u8, input: &[u8]) -> Seed {
	let mut data = vec![mode, split];
	data.extend_from_slice(input);
	Seed {
		target: "session",
		data,
	}
}

/// A client's side of a connection that advertises Enhanced RTMP, limits bandwidth, publishes
/// or plays, sends a frame, and closes the stream.
fn client(publish: bool) -> Vec<u8> {
	let command = |name: &str, transaction_id: f64, arguments: Vec<Amf0Value>| RtmpMessage::Amf0Command {
		command_name: name.into(),
		transaction_id,
		command_object: Amf0Value::Null,
		additional_arguments: arguments,
	};
	let mut messages = vec![
		(
			RtmpMessage::Amf0Command {
				command_name: "connect".into(),
				transaction_id: 1.0,
				command_object: object(&[
					("app", string("live")),
					("tcUrl", string("rtmp://localhost/live")),
					("capsEx", Amf0Value::Number(1.0)),
					(
						"fourCcList",
						Amf0Value::StrictArray(vec![string("av01"), string("hvc1")]),
					),
					("videoFourCcInfoMap", object(&[("hvc1", Amf0Value::Number(1.0))])),
					("audioFourCcInfoMap", object(&[("Opus", Amf0Value::Number(1.0))])),
				]),
				additional_arguments: Vec::new(),
			},
			0,
		),
		(
			RtmpMessage::SetPeerBandwidth {
				size: 2_500_000,
				limit_type: PeerBandwidthLimitType::Hard,
			},
			0,
		),
		(RtmpMessage::WindowAcknowledgement { size: 2_500_000 }, 0),
		(command("createStream", 2.0, Vec::new()), 0),
	];
	if publish {
		messages.push((command("publish", 0.0, vec![string("stream"), string("live")]), 1));
		// An Enhanced RTMP HEVC sequence start.
		let data = bytes::Bytes::from_static(b"\x90hvc1\x01\x01\x60");
		messages.push((RtmpMessage::VideoData { data }, 1));
	} else {
		messages.push((command("play", 0.0, vec![string("stream"), Amf0Value::Number(-1.0)]), 1));
	}
	messages.push((command("closeStream", 0.0, Vec::new()), 1));
	connection(PeerType::Client, messages)
}

/// A server's side of a connection that limits bandwidth, advertises Enhanced RTMP, and accepts
/// the client's stream.
fn server(publish: bool) -> Vec<u8> {
	let status = |code: &str| {
		object(&[
			("level", string("status")),
			("code", string(code)),
			("description", string("")),
		])
	};
	let code = if publish {
		"NetStream.Publish.Start"
	} else {
		"NetStream.Play.Start"
	};
	let mut messages = vec![
		(RtmpMessage::WindowAcknowledgement { size: 2_500_000 }, 0),
		(
			RtmpMessage::SetPeerBandwidth {
				size: 2_500_000,
				limit_type: PeerBandwidthLimitType::Hard,
			},
			0,
		),
		(
			RtmpMessage::SetPeerBandwidth {
				size: 1_000_000,
				limit_type: PeerBandwidthLimitType::Soft,
			},
			0,
		),
		(RtmpMessage::UserControl(UserControlEvent::StreamBegin(0)), 0),
		(
			RtmpMessage::Amf0Command {
				command_name: "_result".into(),
				transaction_id: 1.0,
				command_object: object(&[
					("fmsVer", string("FMS/3,0,1,123")),
					("capabilities", Amf0Value::Number(31.0)),
					("capsEx", Amf0Value::Number(1.0)),
					("videoFourCcInfoMap", object(&[("hvc1", Amf0Value::Number(5.0))])),
					("audioFourCcInfoMap", object(&[("*", Amf0Value::Number(4.0))])),
				]),
				additional_arguments: vec![status("NetConnection.Connect.Success")],
			},
			0,
		),
		(
			RtmpMessage::Amf0Command {
				command_name: "_result".into(),
				transaction_id: 2.0,
				command_object: Amf0Value::Null,
				additional_arguments: vec![Amf0Value::Number(1.0)],
			},
			0,
		),
		(
			RtmpMessage::Amf0Command {
				command_name: "onStatus".into(),
				transaction_id: 0.0,
				command_object: Amf0Value::Null,
				additional_arguments: vec![status(code)],
			},
			1,
		),
	];
	if !publish {
		let data = bytes::Bytes::from_static(b"\x90hvc1\x01\x01\x60");
		messages.push((RtmpMessage::VideoData { data }, 1));
	}
	connection(PeerType::Server, messages)
}

/// A peer's bytes: its handshake, a larger chunk size, then each message on its message stream.
fn connection(peer_type: PeerType, messages: Vec<(RtmpMessage, u32)>) -> Vec<u8> {
	let (_, mut bytes) = Handshake::with_seed(peer_type, 1).generate_outbound_p0_and_p1();
	// Packet 2 goes unverified, so any packet completes the handshake.
	bytes.extend_from_slice(&[0; 1536]);
	let mut serializer = ChunkSerializer::new();
	let timestamp = RtmpTimestamp::new(0);
	let packet = serializer
		.set_max_chunk_size(4096, timestamp)
		.expect("the chunk size is valid");
	bytes.extend(packet.bytes);
	for (message, stream_id) in messages {
		let payload = message
			.into_message_payload(timestamp, stream_id)
			.expect("the seed message serializes");
		let packet = serializer
			.serialize(&payload, false, false)
			.expect("the seed message fits");
		bytes.extend(packet.bytes);
	}
	bytes
}

fn object(properties: &[(&str, Amf0Value)]) -> Amf0Value {
	Amf0Value::Object(
		properties
			.iter()
			.map(|(name, value)| (name.to_string(), value.clone()))
			.collect(),
	)
}

fn string(value: &str) -> Amf0Value {
	Amf0Value::Utf8String(value.into())
}
