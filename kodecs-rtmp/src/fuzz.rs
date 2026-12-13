//! Test support, enabled by the `fuzz` feature: the fuzz target bodies and their seeds.
//!
//! `amf0` reads an RTMP AMF0 message through the borrowed views a session uses, walking every
//! value a peer supplied, and checks that it allocates nothing: the views keep the encoded bytes
//! instead of a node per value, so heap traffic stays independent of what the peer sends.
//!
//! `session` feeds a peer's bytes, split into reads, through the handshake and then a server or
//! client session, accepting every request it raises. It checks that the decoder's retained state
//! stays within its own limits and that everything the session sends back decodes.
//!
//! The bodies live here rather than in `fuzz/fuzz_targets/` so the tests below replay them on
//! stable, and so they can reach crate-private state.
//!
//! It tracks the crate's internals, so it can change in any release. See `fuzz/README.md` for the workflow.

use crate::amf0::{Amf0Value, Value, allocation::measure, serialize};
use crate::chunk_io::{ChunkDeserializer, Packet};
use crate::handshake::{Handshake, HandshakeInProgress, HandshakeStep, PeerType};
use crate::messages::{MessagePayload, RtmpMessage};
use crate::sessions::{
	ClientSession, ClientSessionAny, ClientSessionConfig, ClientSessionEvent, ClientSessionResult, PublishMode,
	ServerSession, ServerSessionAny, ServerSessionConfig, ServerSessionEvent, ServerSessionResult,
};
use std::collections::VecDeque;
use std::time::Duration;

pub use crate::amf0::allocation::Counting;

/// One fuzz target body: it returns whether the input decoded.
pub type Target = fn(&[u8]) -> bool;

/// Every target, keyed by the name of its `fuzz_targets/<name>.rs` shim.
pub const TARGETS: &[(&str, Target)] = &[("amf0", amf0), ("session", session)];

/// The AMF0 message types, selected by the input's first byte: AMF3 data, AMF3 command (AMF0
/// behind a zero byte), AMF0 data, and AMF0 command.
const TYPES: &[u8] = &[15, 17, 18, 20];

/// An AMF0 message read through the session's views, every value walked, with no allocation.
///
/// The leading byte picks the message type; the rest is its body. Measures only when the binary
/// registers [`Counting`] as its global allocator; this crate's tests and the `fuzz/` target do.
pub fn amf0(data: &[u8]) -> bool {
	let Some((&selector, body)) = data.split_first() else {
		return false;
	};
	let payload = MessagePayload {
		type_id: TYPES[selector as usize % TYPES.len()],
		data: bytes::Bytes::copy_from_slice(body),
		..MessagePayload::new()
	};

	let (decoded, peak) = measure(|| {
		use crate::messages::Amf0Message;

		match payload.amf0() {
			Ok(Some(Amf0Message::Command {
				name,
				object,
				arguments,
				..
			})) => {
				std::hint::black_box(name);
				walk(object);
				arguments.for_each(walk);
				true
			}
			Ok(Some(Amf0Message::Data(values))) => {
				values.for_each(walk);
				true
			}
			Ok(None) | Err(_) => false,
		}
	});
	assert_eq!(peak, 0, "reading {} AMF0 bytes allocated", body.len());
	decoded
}

/// A peer's bytes through the handshake and then a session, every request accepted.
///
/// The first byte picks the session: a server, a client that plays, or a client that publishes.
/// The second sets how the rest splits into reads, with 0 keeping it whole; a server given one read
/// handles `createStream` before the connect is accepted, so only split reads reach publishing or
/// playing. Returns whether the handshake completed and the session accepted every read.
pub fn session(data: &[u8]) -> bool {
	run(data).is_some()
}

/// [`session`]'s body, returning whether the session reached playing or publishing.
fn run(data: &[u8]) -> Option<bool> {
	let [mode, split, input @ ..] = data else {
		return None;
	};
	let mut peer = Peer::new();
	let mut reached = false;
	let mut elapsed = Duration::ZERO;
	let mut shaken = false;

	enum HandshakePhase {
		Initial(Handshake),
		InProgress(HandshakeInProgress),
		Done,
	}

	let mut side = match mode % 3 {
		0 => {
			let (session, results) = ServerSession::new(ServerSessionConfig::new()).expect("the server starts");
			for result in results {
				match result {
					ServerSessionResult::OutboundResponse(packet) => peer.receive(&packet),
					result => panic!("starting returned {result:?}"),
				}
			}
			Side::Server(ServerSessionAny::from(session))
		}
		mode => {
			let mut session = ClientSession::new(ClientSessionConfig::new());
			match session.request_connection("live".into(), elapsed) {
				Ok(ClientSessionResult::OutboundResponse(packet)) => peer.receive(&packet),
				result => panic!("connecting returned {result:?}"),
			}
			Side::Client {
				session: ClientSessionAny::from(session),
				publish: mode == 2,
			}
		}
	};
	// A fixed seed keeps each input's run reproducible.
	let peer_type = match side {
		Side::Server(_) => PeerType::Server,
		Side::Client { .. } => PeerType::Client,
	};
	let mut handshake = HandshakePhase::Initial(Handshake::with_seed(peer_type, 0));

	for read in reads(*split, input) {
		elapsed += Duration::from_millis(10);
		match std::mem::replace(&mut handshake, HandshakePhase::Done) {
			HandshakePhase::Done => {
				side = side.handle(read, elapsed, &mut peer, &mut reached)?;
			}
			HandshakePhase::Initial(h) => match h.process_bytes(read).ok()? {
				HandshakeStep::InProgress { handshake: next, .. } => {
					next.assert_bounded();
					handshake = HandshakePhase::InProgress(next);
				}
				HandshakeStep::Completed { remaining_bytes, .. } => {
					shaken = true;
					side = side.handle(&remaining_bytes, elapsed, &mut peer, &mut reached)?;
				}
			},
			HandshakePhase::InProgress(h) => match h.process_bytes(read).ok()? {
				HandshakeStep::InProgress { handshake: next, .. } => {
					next.assert_bounded();
					handshake = HandshakePhase::InProgress(next);
				}
				HandshakeStep::Completed { remaining_bytes, .. } => {
					shaken = true;
					side = side.handle(&remaining_bytes, elapsed, &mut peer, &mut reached)?;
				}
			},
		}
	}
	shaken.then_some(reached)
}

/// Split `input` into reads whose lengths `split` seeds, or one read when it is zero.
fn reads(split: u8, mut input: &[u8]) -> impl Iterator<Item = &[u8]> {
	let mut state = u32::from(split) | 0x100;
	std::iter::from_fn(move || {
		if input.is_empty() {
			return None;
		}
		let length = match split {
			0 => input.len(),
			split => {
				// xorshift32: a fixed sequence per `split`, so a failing input replays.
				state ^= state << 13;
				state ^= state >> 17;
				state ^= state << 5;
				1 + state as usize % (usize::from(split) * 16)
			}
		};
		let (read, rest) = input.split_at(length.min(input.len()));
		input = rest;
		Some(read)
	})
}

/// The session under test, past the handshake.
enum Side {
	Server(ServerSessionAny),
	Client { session: ClientSessionAny, publish: bool },
}

impl Side {
	/// Hand a read to the session and answer what it raises, returning `None` once it errors.
	fn handle(self, read: &[u8], elapsed: Duration, peer: &mut Peer, reached: &mut bool) -> Option<Self> {
		match self {
			Side::Server(session) => {
				let (mut session, raw_results) = session.handle_input(read, elapsed).ok()?;
				session.deserializer().assert_bounded();
				let mut results: VecDeque<_> = raw_results.into();
				while let Some(result) = results.pop_front() {
					match result {
						ServerSessionResult::OutboundResponse(packet) => peer.receive(&packet),
						ServerSessionResult::RaisedEvent(ServerSessionEvent::ConnectionRequested { .. }) => {
							session = match session {
								ServerSessionAny::ConnectRequested(s) => {
									let (next, emitted) = s.accept_connect(elapsed).ok()?;
									results.extend(emitted);
									ServerSessionAny::from(next)
								}
								other => other,
							};
						}
						ServerSessionResult::RaisedEvent(ServerSessionEvent::PublishStreamRequested { .. }) => {
							*reached = true;
							session = match session {
								ServerSessionAny::PublishRequested(s) => {
									let (next, emitted) = s.accept_publish(elapsed).ok()?;
									results.extend(emitted);
									ServerSessionAny::from(next)
								}
								other => other,
							};
						}
						ServerSessionResult::RaisedEvent(ServerSessionEvent::PlayStreamRequested { .. }) => {
							*reached = true;
							session = match session {
								ServerSessionAny::PlayRequested(s) => {
									let (next, emitted) = s.accept_play(elapsed).ok()?;
									results.extend(emitted);
									ServerSessionAny::from(next)
								}
								other => other,
							};
						}
						_ => {}
					}
				}
				Some(Side::Server(session))
			}
			Side::Client { session, publish } => {
				let (mut session, raw_results) = session.handle_input(read, elapsed).ok()?;
				session.deserializer().assert_bounded();
				let mut results: VecDeque<_> = raw_results.into();
				while let Some(result) = results.pop_front() {
					match result {
						ClientSessionResult::OutboundResponse(packet) => peer.receive(&packet),
						ClientSessionResult::RaisedEvent(ClientSessionEvent::ConnectionRequestAccepted { .. }) => {
							if let ClientSessionAny::Connected(ref mut s) = session {
								let request = match publish {
									true => s.request_publishing("stream".into(), PublishMode::Live, elapsed),
									false => s.request_playback("stream".into(), elapsed),
								};
								results.push_back(request.ok()?);
							}
						}
						ClientSessionResult::RaisedEvent(
							ClientSessionEvent::PlaybackRequestAccepted | ClientSessionEvent::PublishRequestAccepted,
						) => *reached = true,
						_ => {}
					}
				}
				Some(Side::Client { session, publish })
			}
		}
	}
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

/// Visit every value nested in `value`, and look a property up the way a session does.
fn walk(value: Value<'_>) {
	match value {
		Value::Object(properties) => {
			std::hint::black_box(properties.get("width"));
			for (name, value) in properties {
				std::hint::black_box(name);
				walk(value);
			}
		}
		Value::StrictArray(values) => values.for_each(walk),
		value => {
			std::hint::black_box(value);
		}
	}
}

/// One input to start a target from.
pub struct Seed {
	/// The target it feeds, a key of [`TARGETS`].
	pub target: &'static str,
	/// The input, selector byte included.
	pub data: Vec<u8>,
}

/// One side of captured connections, handshake included, each with the [`session`] mode that
/// receives it. `src/fuzz/captures/README.md` says how they were recorded; they sit under `src/`
/// because the published crate leaves out the nested `fuzz/` package.
const CAPTURES: &[(u8, &[u8])] = &[
	(0, include_bytes!("fuzz/captures/ffmpeg-publisher.bin")),
	(0, include_bytes!("fuzz/captures/ffmpeg-player.bin")),
	(1, include_bytes!("fuzz/captures/ffmpeg-server-play.bin")),
	(2, include_bytes!("fuzz/captures/ffmpeg-server-publish.bin")),
];

/// The starting corpus: the commands and metadata a publisher sends, one per message type, and
/// ffmpeg's side of each connection a session sees, whole and split into small reads.
pub fn seeds() -> Vec<Seed> {
	let object = |properties: &[(&str, Amf0Value)]| {
		Amf0Value::Object(
			properties
				.iter()
				.map(|(name, value)| (name.to_string(), value.clone()))
				.collect(),
		)
	};
	let string = |value: &str| Amf0Value::Utf8String(value.into());

	let connect = vec![
		string("connect"),
		Amf0Value::Number(1.0),
		object(&[
			("app", string("live")),
			("tcUrl", string("rtmp://localhost/live")),
			("fpad", Amf0Value::Boolean(false)),
			(
				"fourCcList",
				Amf0Value::StrictArray(vec![string("av01"), string("hvc1")]),
			),
		]),
	];
	let publish = vec![
		string("publish"),
		Amf0Value::Number(5.0),
		Amf0Value::Null,
		string("stream"),
		string("live"),
	];
	let metadata = vec![
		string("@setDataFrame"),
		string("onMetaData"),
		object(&[
			("width", Amf0Value::Number(1280.0)),
			("height", Amf0Value::Number(720.0)),
			("videocodecid", Amf0Value::Number(7.0)),
			("framerate", Amf0Value::Number(30.0)),
			("encoder", string("obs")),
			("nested", object(&[("undefined", Amf0Value::Undefined)])),
		]),
	];

	let mut seeds = Vec::new();
	for (selector, values) in [
		(1u8, &connect),
		(3, &connect),
		(3, &publish),
		(0, &metadata),
		(2, &metadata),
	] {
		let mut data = vec![selector];
		// An AMF3 command wraps its AMF0 behind a zero byte.
		if TYPES[selector as usize] == 17 {
			data.push(0);
		}
		data.extend(serialize(values).expect("the seed serializes"));
		seeds.push(Seed { target: "amf0", data });
	}
	for (mode, capture) in CAPTURES {
		for split in [1, 4] {
			let mut data = vec![*mode, split];
			data.extend_from_slice(capture);
			seeds.push(Seed {
				target: "session",
				data,
			});
		}
	}
	seeds
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Every seed decodes, so the fuzzer starts past the first marker, and every capture reaches
	/// playing or publishing, so it starts past authorization too.
	#[test]
	fn seeds_are_accepted() {
		for (index, seed) in seeds().iter().enumerate() {
			match seed.target {
				"amf0" => assert!(amf0(&seed.data), "seed {index} refused"),
				"session" => assert_eq!(run(&seed.data), Some(true), "seed {index} stopped short"),
				target => panic!("seed {index} names unknown target {target}"),
			}
		}
	}

	/// Replay the inputs committed under `fuzz/regressions/`, so a bug the fuzzer found stays
	/// fixed on the stable toolchain, in the suite CI already runs.
	#[test]
	fn regressions() {
		let root =
			std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
				.join("fuzz/regressions");

		for (name, target) in TARGETS {
			// Nothing has failed yet for this target; `fuzz/README.md` says what to drop in here
			// when something does.
			let dir = root.join(name);
			// Skip only a missing directory, so an unreadable one fails instead of passing empty.
			if !dir.try_exists().expect("could not check the regression directory") {
				continue;
			}
			let entries = std::fs::read_dir(&dir).expect("could not read the regression directory");
			for entry in entries {
				let path = entry.expect("could not read the regression directory").path();
				let data = std::fs::read(&path).expect("could not read a regression input");
				target(&data);
			}
		}
	}
}
