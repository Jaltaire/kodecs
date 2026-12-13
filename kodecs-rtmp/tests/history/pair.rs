//! A real client connected to a real server, each driven by its application, with the bytes
//! between them in flight until a delivery hands them over in one read.

use klaw::{Disabled, History};
use kodecs_rtmp::sessions::{
	ClientSession, ClientSessionAny, ClientSessionConfig, ClientSessionError, ClientSessionEvent, ClientSessionResult,
	PublishMode, ServerSession, ServerSessionAny, ServerSessionConfig, ServerSessionEvent, ServerSessionResult,
};
use kodecs_rtmp::time::RtmpTimestamp;
use std::time::Duration;

use crate::wire::media;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
	/// The client requests a connection, once.
	Connect,
	/// The connected client requests publishing.
	Publish,
	/// The connected client requests playback.
	Play,
	/// The client stops the stream it requested.
	Stop,
	/// The publishing client sends a video message.
	ClientMedia,
	/// The server accepts the connect, publish, or play it was asked for.
	Accept,
	/// The server rejects the connect, publish, or play it was asked for.
	Reject,
	/// The playing server finishes playback.
	Finish,
	/// The playing server sends a video message.
	ServerMedia,
	/// Everything the client sent reaches the server in one read.
	ToServer,
	/// Everything the server sent reaches the client in one read.
	ToClient,
}

const EVENTS: [Event; 11] = [
	Event::Connect,
	Event::Publish,
	Event::Play,
	Event::Stop,
	Event::ClientMedia,
	Event::Accept,
	Event::Reject,
	Event::Finish,
	Event::ServerMedia,
	Event::ToServer,
	Event::ToClient,
];

/// Both sessions after a replay, and what crossed between them.
struct Seen {
	client: Option<ClientSessionAny>,
	server: Option<ServerSessionAny>,
	to_server: Vec<u8>,
	to_client: Vec<u8>,
	/// A session failed, which an honest pair never does.
	failed: bool,
	connect_sent: bool,
	/// The server ended a request its application had not answered, as the client withdrew it.
	withdrawn: bool,
	/// The client saw the server finish its playback.
	playback_finished: usize,
	plays: usize,
	publishes: usize,
	play_accepted: usize,
	publish_accepted: usize,
	connect_rejected: bool,
	play_rejected: usize,
	publish_rejected: usize,
	media_up_sent: usize,
	media_up_received: usize,
	media_down_sent: usize,
	media_down_received: usize,
}

impl Seen {
	fn new() -> Self {
		let (server, setup) = ServerSession::new(ServerSessionConfig::new()).expect("the server starts");
		let mut seen = Seen {
			client: Some(ClientSession::new(ClientSessionConfig::new()).into()),
			server: Some(server.into()),
			to_server: Vec::new(),
			to_client: Vec::new(),
			failed: false,
			connect_sent: false,
			withdrawn: false,
			playback_finished: 0,
			plays: 0,
			publishes: 0,
			play_accepted: 0,
			publish_accepted: 0,
			connect_rejected: false,
			play_rejected: 0,
			publish_rejected: 0,
			media_up_sent: 0,
			media_up_received: 0,
			media_down_sent: 0,
			media_down_received: 0,
		};
		seen.server_results(setup);
		seen
	}

	fn client_results(&mut self, results: impl IntoIterator<Item = ClientSessionResult>) {
		for result in results {
			match result {
				ClientSessionResult::OutboundResponse(packet) => self.to_server.extend(packet.bytes),
				ClientSessionResult::RaisedEvent(event) => match event {
					ClientSessionEvent::PlaybackRequestAccepted => self.play_accepted += 1,
					ClientSessionEvent::PlaybackFinished => self.playback_finished += 1,
					ClientSessionEvent::PublishRequestAccepted => self.publish_accepted += 1,
					ClientSessionEvent::ConnectionRequestRejected { .. } => self.connect_rejected = true,
					ClientSessionEvent::PlaybackRequestRejected { .. } => self.play_rejected += 1,
					ClientSessionEvent::PublishRequestRejected { .. } => self.publish_rejected += 1,
					ClientSessionEvent::VideoDataReceived { .. } => self.media_down_received += 1,
					_ => {}
				},
				ClientSessionResult::UnhandleableMessageReceived(_) => {}
			}
		}
	}

	fn server_results(&mut self, results: impl IntoIterator<Item = ServerSessionResult>) {
		for result in results {
			match result {
				ServerSessionResult::OutboundResponse(packet) => self.to_client.extend(packet.bytes),
				ServerSessionResult::RaisedEvent(ServerSessionEvent::VideoDataReceived { .. }) => {
					self.media_up_received += 1
				}
				_ => {}
			}
		}
	}

	/// Applies `event` at `elapsed`, or refuses it where it cannot happen.
	fn step(&mut self, event: &Event, elapsed: Duration) -> Result<(), Disabled> {
		if self.failed {
			return Err(Disabled);
		}
		let (Some(client), Some(server)) = (self.client.take(), self.server.take()) else {
			unreachable!("both sessions live until the connection ends");
		};
		let (client, server) = self.apply(event, client, server, elapsed)?;
		self.client = client;
		self.server = server;
		Ok(())
	}

	/// Applies `event` to the two sessions, returning them, `None` where one failed.
	fn apply(
		&mut self,
		event: &Event,
		client: ClientSessionAny,
		server: ServerSessionAny,
		elapsed: Duration,
	) -> Result<(Option<ClientSessionAny>, Option<ServerSessionAny>), Disabled> {
		let client = match (event, client) {
			(Event::Connect, ClientSessionAny::Disconnected(mut s)) if !self.connect_sent => {
				self.connect_sent = true;
				let result = s.request_connection("live".into(), elapsed).expect("connect encodes");
				self.client_results([result]);
				Some(s.into())
			}
			(Event::Publish, ClientSessionAny::Connected(mut s)) => {
				let result = s
					.request_publishing("key".into(), PublishMode::Live, elapsed)
					.map_err(requested)?;
				self.publishes += 1;
				self.client_results([result]);
				Some(s.into())
			}
			(Event::Play, ClientSessionAny::Connected(mut s)) => {
				let result = s.request_playback("key".into(), elapsed).map_err(requested)?;
				self.plays += 1;
				self.client_results([result]);
				Some(s.into())
			}
			(Event::Stop, client) => {
				let stopped = match client {
					ClientSessionAny::PlayRequested(s) => s.stop_playback(elapsed),
					ClientSessionAny::Playing(s) => s.stop_playback(elapsed),
					ClientSessionAny::PublishRequested(s) => s.stop_publishing(elapsed),
					ClientSessionAny::Publishing(s) => s.stop_publishing(elapsed),
					_ => return Err(Disabled),
				};
				let (s, packet) = stopped.expect("deleteStream encodes");
				self.to_server.extend(packet.bytes);
				Some(s.into())
			}
			(Event::ClientMedia, ClientSessionAny::Publishing(mut s)) => {
				self.media_up_sent += 1;
				let result = s
					.publish_video_data(media(), RtmpTimestamp::new(0), false)
					.expect("video encodes");
				self.client_results([result]);
				Some(s.into())
			}
			(Event::ToClient, client) if !self.to_client.is_empty() => {
				let bytes = std::mem::take(&mut self.to_client);
				match client.handle_input(&bytes, elapsed) {
					Ok((client, results)) => {
						self.client_results(results);
						Some(client)
					}
					Err(_) => {
						self.failed = true;
						None
					}
				}
			}
			(Event::Accept | Event::Reject | Event::Finish | Event::ServerMedia | Event::ToServer, client) => {
				Some(client)
			}
			_ => return Err(Disabled),
		};
		let server = match (event, server) {
			(Event::Accept, server) => {
				let accepted = match server {
					ServerSessionAny::ConnectRequested(s) => s.accept_connect(elapsed).map(|(s, r)| (s.into(), r)),
					ServerSessionAny::PublishRequested(s) => s.accept_publish(elapsed).map(|(s, r)| (s.into(), r)),
					ServerSessionAny::PlayRequested(s) => s.accept_play(elapsed).map(|(s, r)| (s.into(), r)),
					_ => return Err(Disabled),
				};
				self.server_step(accepted)
			}
			(Event::Reject, server) => {
				let rejected = match server {
					ServerSessionAny::ConnectRequested(s) => {
						s.reject_connect("NetConnection.Connect.Rejected", "", elapsed)
					}
					ServerSessionAny::PublishRequested(s) => s.reject_publish("NetStream.Publish.BadName", "", elapsed),
					ServerSessionAny::PlayRequested(s) => s.reject_play("NetStream.Play.StreamNotFound", "", elapsed),
					_ => return Err(Disabled),
				};
				self.server_step(rejected.map(|(s, r)| (s.into(), r)))
			}
			(Event::Finish, ServerSessionAny::Playing(s)) => self.server_step(
				s.finish_playing(elapsed)
					.map(|(s, packet)| (s.into(), vec![ServerSessionResult::OutboundResponse(packet)])),
			),
			(Event::ServerMedia, ServerSessionAny::Playing(mut s)) => {
				self.media_down_sent += 1;
				let packet = s
					.send_video_data(media(), RtmpTimestamp::new(0), false)
					.expect("video encodes");
				self.to_client.extend(packet.bytes);
				Some(s.into())
			}
			(Event::ToServer, server) if !self.to_server.is_empty() => {
				let bytes = std::mem::take(&mut self.to_server);
				let requested = matches!(
					server,
					ServerSessionAny::PublishRequested(_) | ServerSessionAny::PlayRequested(_)
				);
				let server = self.server_step(server.handle_input(&bytes, elapsed));
				self.withdrawn |= requested && matches!(server, Some(ServerSessionAny::Completed(_)));
				server
			}
			(
				Event::Connect | Event::Publish | Event::Play | Event::Stop | Event::ClientMedia | Event::ToClient,
				server,
			) => Some(server),
			_ => return Err(Disabled),
		};
		Ok((client, server))
	}

	fn server_step<E>(
		&mut self,
		step: Result<(ServerSessionAny, Vec<ServerSessionResult>), E>,
	) -> Option<ServerSessionAny> {
		match step {
			Ok((server, results)) => {
				self.server_results(results);
				Some(server)
			}
			Err(_) => {
				self.failed = true;
				None
			}
		}
	}

	/// Nothing is in flight, so each side has seen everything the other sent.
	fn quiescent(&self) -> bool {
		self.to_server.is_empty() && self.to_client.is_empty()
	}
}

/// A real client and server, each history replayed on a fresh pair.
struct Pair;

impl History for Pair {
	type Event = Event;
	type Observation = Seen;

	fn events(&self, _: &[Event], out: &mut Vec<Event>) {
		out.extend(EVENTS);
	}

	fn replay(&self, history: &[Event]) -> Result<Seen, Disabled> {
		let mut seen = Seen::new();
		for (index, event) in history.iter().enumerate() {
			seen.step(event, Duration::from_millis(index as u64 + 1))?;
		}
		Ok(seen)
	}

	fn invariant(&self, seen: &Seen) -> Result<(), &'static str> {
		use ClientSessionAny as C;
		use ServerSessionAny as S;
		if seen.media_up_received > seen.media_up_sent || seen.media_down_received > seen.media_down_sent {
			return Err("MediaNeverInvented");
		}
		if seen.play_accepted + seen.play_rejected > seen.plays
			|| seen.publish_accepted + seen.publish_rejected > seen.publishes
		{
			return Err("OneAnswerPerRequest");
		}
		if seen.failed {
			return Err("HonestPairNeverErrors");
		}
		if !seen.quiescent() {
			return Ok(());
		}
		let (Some(client), Some(server)) = (&seen.client, &seen.server) else {
			unreachable!("both sessions live until the connection ends");
		};
		let agreed = match (client, server) {
			(C::Disconnected(_), S::Started(_) | S::ConnectRequested(_) | S::Completed(_)) => true,
			(C::Connected(_), S::Connected(_) | S::Completed(_)) => true,
			(C::PublishRequested(_), S::PublishRequested(_)) | (C::PlayRequested(_), S::PlayRequested(_)) => true,
			(C::Publishing(_), S::Publishing(_)) => seen.media_up_received == seen.media_up_sent,
			(C::Playing(_), S::Playing(_)) => seen.media_down_received == seen.media_down_sent,
			_ => false,
		};
		if agreed { Ok(()) } else { Err("LifecyclesAgree") }
	}

	fn quiet(&self, seen: &Seen) -> Result<(), &'static str> {
		match (seen.failed, &seen.client, &seen.server) {
			(true, _, _) => Ok(()),
			(false, Some(ClientSessionAny::Disconnected(_)), Some(ServerSessionAny::Completed(_))) => Ok(()),
			_ => Err("Wedged"),
		}
	}
}

/// The client is back in `Connected` and the server has ended its stream.
fn ended(seen: &Seen) -> bool {
	matches!(
		(&seen.client, &seen.server),
		(
			Some(ClientSessionAny::Connected(_)),
			Some(ServerSessionAny::Completed(_))
		)
	)
}

/// Every history of up to 12 calls and deliveries, enough to reach publishing or playing media.
#[test]
fn client_and_server_agree() {
	use ClientSessionAny as C;
	klaw::history(Pair, 12)
		.cover("Publishing", |_, seen| {
			matches!(seen.client, Some(C::Publishing(_))) && seen.media_up_received > 0
		})
		.cover("Playing", |_, seen| {
			matches!(seen.client, Some(C::Playing(_))) && seen.media_down_received > 0
		})
		.cover("ConnectRejected", |_, seen| seen.connect_rejected)
		.cover("PublishRejected", |_, seen| {
			seen.publish_rejected > 0 && matches!(seen.client, Some(C::Connected(_)))
		})
		.cover("PlayRejected", |_, seen| {
			seen.play_rejected > 0 && matches!(seen.client, Some(C::Connected(_)))
		})
		.cover("Stopped", |_, seen| {
			seen.publish_accepted > 0 && seen.quiescent() && matches!(seen.server, Some(ServerSessionAny::Completed(_)))
		})
		.cover("Withdrawn", |_, seen| seen.withdrawn && seen.quiescent() && ended(seen))
		.cover("PlaybackFinished", |_, seen| {
			seen.playback_finished > 0 && seen.quiescent() && ended(seen)
		})
		// The first request ended unrefused, so the one refusal answered the second `createStream`.
		.cover("SecondStreamRejected", |_, seen| {
			let requests = seen.publishes + seen.plays;
			let rejected = seen.publish_rejected + seen.play_rejected;
			requests == 2 && rejected == 1 && seen.quiescent() && ended(seen)
		})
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
