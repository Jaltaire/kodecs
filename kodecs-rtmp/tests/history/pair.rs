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

/// How a replay ended its connection, if it did.
enum Ended {
	/// The server refused a second `createStream`: it allows one stream per connection.
	SecondStreamRefused,
	/// Any other error, which an honest pair never raises.
	Unexpected,
}

/// Both sessions after a replay, and what crossed between them.
struct Seen {
	client: Option<ClientSessionAny>,
	server: Option<ServerSessionAny>,
	to_server: Vec<u8>,
	to_client: Vec<u8>,
	ended: Option<Ended>,
	connect_sent: bool,
	/// The client stopped its latest stream before the server answered its request.
	withdrew: bool,
	/// The server finished playback.
	finished: bool,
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
			ended: None,
			connect_sent: false,
			withdrew: false,
			finished: false,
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

	fn client_failed(&mut self, error: ClientSessionError) {
		self.ended = Some(match error {
			ClientSessionError::CreateStreamFailed if self.publishes + self.plays > 1 => Ended::SecondStreamRefused,
			_ => Ended::Unexpected,
		});
	}

	/// Applies `event` at `elapsed`, or refuses it where it cannot happen.
	fn step(&mut self, event: &Event, elapsed: Duration) -> Result<(), Disabled> {
		if self.ended.is_some() {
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
				self.publishes += 1;
				self.withdrew = false;
				let result = s
					.request_publishing("key".into(), PublishMode::Live, elapsed)
					.expect("createStream encodes");
				self.client_results([result]);
				Some(s.into())
			}
			(Event::Play, ClientSessionAny::Connected(mut s)) => {
				self.plays += 1;
				self.withdrew = false;
				let result = s.request_playback("key".into(), elapsed).expect("createStream encodes");
				self.client_results([result]);
				Some(s.into())
			}
			(Event::Stop, client) => {
				let stopped = match client {
					ClientSessionAny::PlayRequested(s) => {
						self.withdrew = true;
						s.stop_playback(elapsed)
					}
					ClientSessionAny::Playing(s) => s.stop_playback(elapsed),
					ClientSessionAny::PublishRequested(s) => {
						self.withdrew = true;
						s.stop_publishing(elapsed)
					}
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
					Err(error) => {
						self.client_failed(error);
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
			(Event::Finish, ServerSessionAny::Playing(s)) => {
				self.finished = true;
				self.server_step(
					s.finish_playing(elapsed)
						.map(|(s, packet)| (s.into(), vec![ServerSessionResult::OutboundResponse(packet)])),
				)
			}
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
				self.server_step(server.handle_input(&bytes, elapsed))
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
				self.ended = Some(Ended::Unexpected);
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
		match seen.ended {
			Some(Ended::Unexpected) => return Err("HonestPairNeverErrors"),
			Some(Ended::SecondStreamRefused) => return Ok(()),
			None => {}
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
			// A server answers a withdrawn request with `_error` and keeps waiting for its
			// application, which may still accept it: /quest/m2/kodecs-rtmp-lifecycle-gaps.md.
			(C::Connected(_), S::PublishRequested(_) | S::PlayRequested(_) | S::Publishing(_) | S::Playing(_)) => {
				seen.withdrew
			}
			// A client reports `NetStream.Play.Complete` as an unhandled status and keeps
			// playing: /quest/m2/kodecs-rtmp-lifecycle-gaps.md.
			(C::Playing(_), S::Completed(_)) => seen.finished,
			(C::PublishRequested(_), S::PublishRequested(_)) | (C::PlayRequested(_), S::PlayRequested(_)) => true,
			(C::Publishing(_), S::Publishing(_)) => seen.media_up_received == seen.media_up_sent,
			(C::Playing(_), S::Playing(_)) => seen.media_down_received == seen.media_down_sent,
			_ => false,
		};
		if agreed { Ok(()) } else { Err("LifecyclesAgree") }
	}

	fn quiet(&self, seen: &Seen) -> Result<(), &'static str> {
		match (&seen.ended, &seen.client, &seen.server) {
			(Some(_), _, _) => Ok(()),
			(None, Some(ClientSessionAny::Disconnected(_)), Some(ServerSessionAny::Completed(_))) => Ok(()),
			_ => Err("Wedged"),
		}
	}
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
		.cover("SecondStreamRefused", |_, seen| {
			matches!(seen.ended, Some(Ended::SecondStreamRefused))
		})
		.check()
		.unwrap();
}
