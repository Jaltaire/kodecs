//! The work every media frame and connection costs: chunking a message, the handshake's HMACs,
//! and a video frame through a publishing client and the server receiving it.
//!
//! Run with `cargo bench -p kodecs-rtmp --bench throughput`.

use std::collections::VecDeque;
use std::fmt;
use std::time::Duration;

use bytes::Bytes;
use kodecs_rtmp::chunk_io::{ChunkSerializer, Packet};
use kodecs_rtmp::handshake::{Handshake, HandshakeStep, PeerType};
use kodecs_rtmp::messages::{MessagePayload, RtmpMessage};
use kodecs_rtmp::sessions::{
	ClientSession, ClientSessionAny, ClientSessionConfig, ClientSessionEvent, ClientSessionResult, PublishMode,
	ServerSession, ServerSessionAny, ServerSessionConfig, ServerSessionEvent, ServerSessionResult,
};
use kodecs_rtmp::time::RtmpTimestamp;
use swole::bench;

/// Video frame sizes: a small delta frame, a typical keyframe, and a large one.
const FRAMES: [usize; 3] = [1024, 16384, 262144];

/// Chunk size and message length, named `chunk_<n>/<length>`.
#[derive(Clone, Copy)]
struct Chunking {
	chunk: u32,
	length: usize,
}

impl fmt::Display for Chunking {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "chunk_{}/{}", self.chunk, self.length)
	}
}

fn chunkings() -> Vec<Chunking> {
	let mut cases = Vec::new();
	for chunk in [128, 4096, 65536] {
		for length in FRAMES {
			cases.push(Chunking { chunk, length });
		}
	}
	cases
}

fn video(length: usize, timestamp: u32) -> MessagePayload {
	RtmpMessage::VideoData {
		data: Bytes::from(vec![0x17; length]),
	}
	.into_message_payload(RtmpTimestamp::new(timestamp), 1)
	.unwrap()
}

/// A serializer that already sent one frame on the video CSID, so the measured one takes the
/// compressed header every frame after the first does.
struct Serializing {
	serializer: ChunkSerializer,
	frame: MessagePayload,
}

fn serializing(case: Chunking) -> Serializing {
	let mut serializer = ChunkSerializer::new();
	serializer
		.set_max_chunk_size(case.chunk, RtmpTimestamp::new(0))
		.unwrap();
	serializer.serialize(&video(case.length, 0), false, false).unwrap();
	Serializing {
		serializer,
		frame: video(case.length, 33),
	}
}

#[bench(args = chunkings(), setup = serializing, bytes = |case: Chunking| case.length)]
fn rtmp_serialize(input: &mut Serializing) -> Packet {
	input.serializer.serialize(&input.frame, false, false).unwrap()
}

/// A full client and server handshake, both sides' digests computed and checked.
#[bench(items = 1)]
fn rtmp_handshake() -> (Vec<u8>, Vec<u8>) {
	let (client, c0c1) = Handshake::with_seed(PeerType::Client, 1).generate_outbound_p0_and_p1();
	let HandshakeStep::InProgress {
		handshake: server,
		response_bytes: s0s1s2,
	} = Handshake::with_seed(PeerType::Server, 2).process_bytes(&c0c1).unwrap()
	else {
		panic!("the server completed before C2");
	};
	let HandshakeStep::Completed { response_bytes: c2, .. } = client.process_bytes(&s0s1s2).unwrap() else {
		panic!("the client did not complete on S0S1S2");
	};
	let HandshakeStep::Completed { remaining_bytes, .. } = server.process_bytes(&c2).unwrap() else {
		panic!("the server did not complete on C2");
	};
	(c2, remaining_bytes)
}

/// A client and server session that reached publishing against each other.
fn publishing() -> (ClientSessionAny, ServerSessionAny) {
	let elapsed = Duration::ZERO;
	let (server, initial) = ServerSession::new(ServerSessionConfig::new()).unwrap();
	let mut server = ServerSessionAny::from(server);
	let mut to_client: Vec<u8> = initial
		.into_iter()
		.flat_map(|result| match result {
			ServerSessionResult::OutboundResponse(packet) => packet.bytes,
			result => panic!("starting returned {result:?}"),
		})
		.collect();
	let mut client = ClientSession::new(ClientSessionConfig::new());
	let ClientSessionResult::OutboundResponse(connect) = client.request_connection("live".into(), elapsed).unwrap()
	else {
		panic!("connecting returned no packet");
	};
	let mut to_server = connect.bytes;
	let mut client = ClientSessionAny::from(client);

	for _ in 0..8 {
		if matches!(
			(&client, &server),
			(ClientSessionAny::Publishing(_), ServerSessionAny::Publishing(_))
		) {
			return (client, server);
		}

		let (mut next, results) = server.handle_input(&std::mem::take(&mut to_server), elapsed).unwrap();
		let mut results = VecDeque::from(results);
		while let Some(result) = results.pop_front() {
			match result {
				ServerSessionResult::OutboundResponse(packet) => to_client.extend(packet.bytes),
				ServerSessionResult::RaisedEvent(ServerSessionEvent::ConnectionRequested { .. }) => {
					let ServerSessionAny::ConnectRequested(session) = next else {
						panic!("connect requested in {next:?}");
					};
					let (session, emitted) = session.accept_connect(elapsed).unwrap();
					results.extend(emitted);
					next = session.into();
				}
				ServerSessionResult::RaisedEvent(ServerSessionEvent::PublishStreamRequested { .. }) => {
					let ServerSessionAny::PublishRequested(session) = next else {
						panic!("publish requested in {next:?}");
					};
					let (session, emitted) = session.accept_publish(elapsed).unwrap();
					results.extend(emitted);
					next = session.into();
				}
				_ => {}
			}
		}
		server = next;

		let (mut next, results) = client.handle_input(&std::mem::take(&mut to_client), elapsed).unwrap();
		for result in results {
			match result {
				ClientSessionResult::OutboundResponse(packet) => to_server.extend(packet.bytes),
				ClientSessionResult::RaisedEvent(ClientSessionEvent::ConnectionRequestAccepted { .. }) => {
					let ClientSessionAny::Connected(session) = &mut next else {
						panic!("connection accepted in {next:?}");
					};
					let ClientSessionResult::OutboundResponse(packet) = session
						.request_publishing("stream".into(), PublishMode::Live, elapsed)
						.unwrap()
					else {
						panic!("publishing returned no packet");
					};
					to_server.extend(packet.bytes);
				}
				_ => {}
			}
		}
		client = next;
	}
	panic!("the sessions never both reached publishing");
}

/// A publishing client and the frame it sends.
struct Publisher {
	client: ClientSessionAny,
	frame: Bytes,
}

fn publisher(length: usize) -> Publisher {
	Publisher {
		client: publishing().0,
		frame: Bytes::from(vec![0x17; length]),
	}
}

#[bench(args = FRAMES, setup = publisher, bytes = |length| length)]
fn rtmp_session_publish(input: &mut Publisher) -> Packet {
	let ClientSessionAny::Publishing(client) = &mut input.client else {
		unreachable!("the setup reached publishing");
	};
	let ClientSessionResult::OutboundResponse(packet) = client
		.publish_video_data(input.frame.clone(), RtmpTimestamp::new(33), false)
		.unwrap()
	else {
		panic!("publishing a frame returned no packet");
	};
	packet
}

/// A publishing server and one frame its client sent with a full (type 0) chunk header, which
/// decodes the same way however often it arrives.
struct Receiver {
	server: Option<ServerSessionAny>,
	bytes: Vec<u8>,
}

fn receiver(length: usize) -> Receiver {
	let (client, server) = publishing();
	let ClientSessionAny::Publishing(mut client) = client else {
		unreachable!("the setup reached publishing");
	};
	let ClientSessionResult::OutboundResponse(packet) = client
		.publish_video_data(Bytes::from(vec![0x17; length]), RtmpTimestamp::new(33), false)
		.unwrap()
	else {
		panic!("publishing a frame returned no packet");
	};
	Receiver {
		server: Some(server),
		bytes: packet.bytes,
	}
}

#[bench(args = FRAMES, setup = receiver, bytes = |length| length)]
fn rtmp_session_receive(input: &mut Receiver) -> Vec<ServerSessionResult> {
	let server = input.server.take().unwrap();
	let (server, results) = server.handle_input(&input.bytes, Duration::from_millis(33)).unwrap();
	// Every window's worth of frames also returns an acknowledgement.
	assert!(results.iter().any(|result| matches!(
		result,
		ServerSessionResult::RaisedEvent(ServerSessionEvent::VideoDataReceived { .. })
	)));
	input.server = Some(server);
	results
}

fn main() {
	swole::main();
}
