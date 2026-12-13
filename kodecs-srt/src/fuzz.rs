//! Test support, enabled by the `fuzz` feature: the fuzz target bodies and their seeds.
//!
//! Each target takes a peer's datagrams, which `records` frames with the gap before each and
//! the address it came from, and fails on a panic, on a buffer that escapes its own capacity or
//! ordering, or on anything sent back that does not parse.
//!
//! - `srt_packet`: [`Packet::parse`], and a parsed packet reparses unchanged once serialized.
//! - `srt_connection`: an open [`DuplexConnection`] that keeps sending data.
//! - `srt_listener`: a [`MultiplexListener`] that accepts every stream, with the connections it
//!   opens.
//!
//! The bodies live here rather than in `fuzz/fuzz_targets/` so the tests below replay them on
//! stable, and so they can reach crate-private state.
//!
//! It tracks the crate's internals, so it can change in any release. See `fuzz/README.md` for
//! the workflow.

use std::{collections::HashMap, net::SocketAddr, ops::RangeInclusive, time::Duration};

use bytes::Bytes;

use crate::{
	Instant,
	connection::{Connection, ConnectionSettings, DuplexConnection},
	listener::{AccessControlResponse, Action, Input, MultiplexListener, NextInputContext},
	options::{PacketCount, PacketSize},
	packet::{
		Acknowledgement, CompressedLossList, ControlPacket, ControlTypes, DataEncryption, DataPacket, MsgNumber,
		Packet, PacketLocation, SeqNumber, ShakeType, SocketId, TimeStamp,
	},
	protocol::handshake::Handshake,
	rng::Rng,
	settings::{CipherSettings, ConnInitSettings, KeySettings, KeySize, MediaDirection, Passphrase},
};

/// One fuzz target body: it returns whether the input got past its framing, or for the
/// listener, whether it opened a connection.
pub type Target = fn(&[u8]) -> bool;

/// Every target, keyed by the name of its `fuzz_targets/<name>.rs` shim.
pub const TARGETS: &[(&str, Target)] = &[
	("srt_packet", packet),
	("srt_connection", connection),
	("srt_listener", listener),
];

/// Bit 0 of a target's flags byte: encrypt the connection, or give the listener a passphrase.
pub const ENCRYPTED: u8 = 1;
/// Bit 1 of a target's flags byte: rewrite the identifiers a real peer would have learned (the
/// destination socket id, and a conclusion's SYN cookie) to the ones this side handed out, so a
/// captured session reaches the state machine instead of being dropped as unsolicited.
pub const ADAPT: u8 = 2;

/// The addresses a listener's peers send from, picked by a record's port byte.
pub const PEERS: u16 = 4;
/// What a connection submits to send: small, since its content never matters here.
const PAYLOAD: Bytes = Bytes::from_static(&[0x47; 188]);

/// One datagram from a peer.
#[derive(Debug)]
struct Record<'a> {
	/// Which peer address sent it.
	port: u8,
	/// The time since the previous record.
	gap: Duration,
	bytes: &'a [u8],
}

/// Split `input` into records: a port byte, the gap in units of 100µs (u16, big-endian), the
/// length (u16, big-endian), and that many bytes, of which the last record may have fewer.
fn records(mut input: &[u8]) -> impl Iterator<Item = Record<'_>> {
	std::iter::from_fn(move || {
		let [port, gap0, gap1, len0, len1, rest @ ..] = input else {
			return None;
		};
		let length = usize::from(u16::from_be_bytes([*len0, *len1])).min(rest.len());
		let (bytes, rest) = rest.split_at(length);
		input = rest;
		Some(Record {
			port: *port,
			gap: Duration::from_micros(100 * u64::from(u16::from_be_bytes([*gap0, *gap1]))),
			bytes,
		})
	})
}

/// A datagram parsed, as IPv4 or as IPv6 by the first byte, then serialized and parsed again.
/// Returns whether it parsed.
pub fn packet(data: &[u8]) -> bool {
	let Some((&flags, mut datagram)) = data.split_first() else {
		return false;
	};
	let ipv6 = flags & 1 == 1;
	let Ok(packet) = Packet::parse(&mut datagram, ipv6) else {
		return false;
	};
	// A peer's packet can carry what this side only parses to refuse, such as an unsupported
	// handshake extension, so serializing it is lossy once and exact after that.
	let bytes = serialize(&packet);
	let reparsed = Packet::parse(&mut &bytes[..], ipv6).expect("a parsed packet reparses once serialized");
	assert_eq!(serialize(&reparsed), bytes, "{packet:?} reserialized as {reparsed:?}");
	true
}

/// A peer's datagrams to an open connection that keeps sending data.
///
/// A flags byte ([`ENCRYPTED`], [`ADAPT`]), the initial sequence number (u32, big-endian), and
/// how many payloads to submit before each record, then `records`; a port byte other than 0
/// sends from a stranger's address. The connection submits 20 payloads before the first record.
pub fn connection(data: &[u8]) -> bool {
	let [flags, s0, s1, s2, s3, burst, input @ ..] = data else {
		return false;
	};
	let start = start();
	let mut connection = DuplexConnection::new(open_connection(
		flags & ENCRYPTED != 0,
		SeqNumber::new_truncate(u32::from_be_bytes([*s0, *s1, *s2, *s3])),
	));
	let local = connection.settings().local_sockid;
	let mut now = start;
	for _ in 0..20 {
		connection.handle_data_input(now, Some((now, PAYLOAD)));
	}
	for record in records(input) {
		now = now.saturating_add(record.gap);
		for _ in 0..*burst {
			connection.handle_data_input(now, Some((now, PAYLOAD)));
		}
		let mut datagram = record.bytes.to_vec();
		if flags & ADAPT != 0 {
			adapt(&mut datagram, Some(local), None);
		}
		if let Ok(packet) = Packet::parse(&mut &datagram[..], false) {
			let from = match record.port {
				0 => peer(),
				port => ([127, 0, 0, 2], u16::from(port)).into(),
			};
			connection.handle_packet_input(now, Ok((packet, from)));
		}
		drive(&mut connection, now);
	}
	true
}

/// A peer's datagrams to a listener, from one of [`PEERS`] addresses, accepting every stream and
/// handing what it delegates to the connections it opens.
///
/// A flags byte ([`ENCRYPTED`] gives the listener a passphrase, [`ADAPT`]), then `records`.
/// Returns whether it opened a connection.
pub fn listener(data: &[u8]) -> bool {
	let Some((&flags, input)) = data.split_first() else {
		return false;
	};
	let settings = ConnInitSettings {
		key_settings: (flags & ENCRYPTED != 0).then(key_settings),
		..ConnInitSettings::default()
	};
	let mut now = start();
	let mut listener = MultiplexListener::new(now, ([127, 0, 0, 1], 9001).into(), settings, &mut seeded());
	let mut peers: HashMap<SocketAddr, Peer> = HashMap::new();
	let mut opened = false;
	for record in records(input) {
		now = now.saturating_add(record.gap);
		let from = SocketAddr::from(([127, 0, 0, 1], 9000 + u16::from(record.port) % PEERS));
		let mut datagram = record.bytes.to_vec();
		if flags & ADAPT != 0
			&& let Some(peer) = peers.get(&from)
		{
			adapt(&mut datagram, peer.socket, peer.cookie);
		}
		if let Ok(packet) = Packet::parse(&mut &datagram[..], false) {
			handle(&mut listener, &mut peers, now, Input::Packet(Ok((packet, from))));
		}
		handle(&mut listener, &mut peers, now, Input::Timer);
		for peer in peers.values_mut() {
			if let Some(connection) = &mut peer.connection {
				opened = true;
				drive(connection, now);
			}
		}
		listener.assert_bounded(now);
	}
	opened
}

/// What a listener told one peer address, and the connection it opened there.
#[derive(Default)]
struct Peer {
	cookie: Option<[u8; 4]>,
	socket: Option<SocketId>,
	connection: Option<DuplexConnection>,
}

/// Hand `input` to the listener and carry out every action it asks for, as a driver would.
fn handle(listener: &mut MultiplexListener, peers: &mut HashMap<SocketAddr, Peer>, now: Instant, input: Input) {
	let mut input = input;
	loop {
		let action = listener.handle_input(now, input);
		let next = NextInputContext::for_action(&action);
		let result = match action {
			Action::SendPacket((packet, to)) => {
				let peer = peers.entry(to).or_default();
				let bytes = wire(&packet);
				// What a caller learns from the listener's handshake responses.
				if bytes.len() >= 48 && bytes[..2] == [0x80, 0] {
					match bytes[36..40] {
						[0, 0, 0, 1] => peer.cookie = Some(bytes[44..48].try_into().unwrap()),
						[0xff, 0xff, 0xff, 0xff] => peer.socket = Some(socket_id(&bytes[40..44])),
						_ => {}
					}
				}
				Ok(())
			}
			Action::RequestAccess(session, _) => {
				input = Input::AccessResponse(Some((session, AccessControlResponse::Accepted(None))));
				continue;
			}
			Action::RejectConnection(_, reason, (packet, _)) => {
				wire(&packet);
				// The reason a driver reads is the one the caller is told.
				let Packet::Control(ControlPacket {
					control_type: ControlTypes::Handshake(shake),
					..
				}) = &packet
				else {
					panic!("refused with {packet:?}, not a handshake");
				};
				assert_eq!(shake.shake_type, ShakeType::Rejection(reason));
				Ok(())
			}
			Action::OpenConnection(session, opening) => {
				let (packet, connection) = *opening;
				let peer = peers.entry(session.0).or_default();
				if let Some((packet, _)) = packet {
					wire(&packet);
				}
				peer.socket = Some(connection.settings.local_sockid);
				peer.connection = Some(DuplexConnection::new(connection));
				Ok(())
			}
			Action::DelegatePacket(session, packet) => match peers.get_mut(&session.0) {
				Some(Peer {
					connection: Some(connection),
					..
				}) => {
					connection.handle_packet_input(now, Ok(packet));
					Ok(())
				}
				_ => Err(()),
			},
			Action::DropConnection(session) => {
				if let Some(peer) = peers.get_mut(&session.0) {
					peer.connection = None;
				}
				Ok(())
			}
			Action::UpdateStatistics(_) => Ok(()),
			Action::WaitForInput | Action::Close => return,
		};
		input = next.input_from(result);
	}
}

/// Run a connection's timers, send everything it has, release what it holds, and check its
/// buffers.
fn drive(connection: &mut DuplexConnection, now: Instant) {
	connection.check_timers(now);
	while let Some((packet, _)) = connection.next_packet(now) {
		wire(&packet);
	}
	while connection.next_data(now).is_some() {}
	connection.assert_bounded();
}

/// `packet` serialized, checking that it parses back unchanged, as a peer would read it.
fn wire(packet: &Packet) -> Vec<u8> {
	let mut bytes = Vec::new();
	packet.serialize(&mut bytes);
	let parsed = Packet::parse(&mut &bytes[..], false).expect("sent a packet that does not parse");
	assert!(parsed == *packet, "sent {packet:?}, which parses as {parsed:?}");
	bytes
}

/// Point `datagram` at the `socket` and `cookie` a peer would have learned: every datagram but
/// a handshake goes to the socket, and a conclusion echoes the cookie.
fn adapt(datagram: &mut [u8], socket: Option<SocketId>, cookie: Option<[u8; 4]>) {
	if datagram.len() < 16 {
		return;
	}
	if datagram[..2] != [0x80, 0] {
		if let Some(socket) = socket {
			datagram[12..16].copy_from_slice(&socket.0.to_be_bytes());
		}
	} else if datagram.len() >= 48
		&& datagram[36..40] == [0xff; 4]
		&& let Some(cookie) = cookie
	{
		datagram[44..48].copy_from_slice(&cookie);
	}
}

fn socket_id(bytes: &[u8]) -> SocketId {
	SocketId(u32::from_be_bytes(bytes.try_into().unwrap()))
}

fn peer() -> SocketAddr {
	([127, 0, 0, 1], 9000).into()
}

/// The fixed source every fuzzed listener and connection draws from, so an input replays.
pub(crate) fn seeded() -> rand::rngs::StdRng {
	rand::SeedableRng::seed_from_u64(0)
}

pub(crate) fn start() -> Instant {
	Instant::from_elapsed(Duration::from_secs(60))
}

/// The passphrase a fuzzed listener or encrypted connection uses, and the seeds were captured with.
pub(crate) fn key_settings() -> KeySettings {
	KeySettings {
		direction: MediaDirection::Send,
		key_size: KeySize::AES128,
		passphrase: Passphrase::try_from("a passphrase".to_string()).unwrap(),
	}
}

/// A connection with libsrt's defaults, as a listener at [`peer`] would open it.
pub(crate) fn open_connection(encrypted: bool, init_seq_num: SeqNumber) -> Connection {
	Connection {
		settings: ConnectionSettings {
			remote: peer(),
			remote_sockid: SocketId(1),
			local_sockid: SocketId(2),
			peer_last_seen: start(),
			peer_too_late_packet_drop: true,
			socket_start_time: start(),
			rtt: Duration::from_millis(100),
			init_seq_num,
			max_payload_size: PacketSize(1316),
			max_recv_payload_size: PacketSize(1456),
			max_flow_size: PacketCount(8192),
			send_tsbpd_latency: Duration::from_millis(120),
			recv_tsbpd_latency: Duration::from_millis(120),
			stream_id: None,
			bandwidth: Default::default(),
			recv_buffer_size: PacketCount(8192),
			send_buffer_size: PacketCount(8192),
			statistics_interval: Duration::from_secs(1),
			peer_idle_timeout: Duration::from_secs(5),
			too_late_packet_drop: true,
		},
		cipher: encrypted.then(|| {
			CipherSettings::new_random(
				&key_settings(),
				&Default::default(),
				&mut Rng::from_source(&mut seeded()),
			)
		}),
		handshake: Handshake::Connector,
	}
}

/// One input to start a target from.
pub struct Seed {
	/// The target it feeds, a key of [`TARGETS`].
	pub target: &'static str,
	/// The input, flags included.
	pub data: Vec<u8>,
}

/// A libsrt session as `records`, port 0 from the caller and 1 from the listener.
/// `src/fuzz/captures/README.md` says how they were recorded; they sit under `src/` because the
/// published crate leaves out the nested `fuzz/` package.
const CAPTURES: &[(u8, &[u8])] = &[
	(0, include_bytes!("fuzz/captures/plain.bin")),
	(ENCRYPTED, include_bytes!("fuzz/captures/encrypted.bin")),
];

/// The starting corpus: every captured datagram; each capture's caller side through a listener,
/// and into a connection as a receiver; its listener side into a connection as the sender; and
/// acknowledgements, losses, and drops across the sequence number wrap.
pub fn seeds() -> Vec<Seed> {
	let mut seeds = Vec::new();
	for (flags, capture) in CAPTURES {
		let records: Vec<_> = records(capture).collect();
		// The caller's initial sequence number, from its handshake.
		let isn = records
			.iter()
			.find(|record| record.port == 0 && record.bytes.len() >= 28 && record.bytes[..2] == [0x80, 0])
			.map(|record| &record.bytes[24..28])
			.expect("the capture has a caller handshake");
		let from = |port: u8, handshake: bool| {
			records
				.iter()
				.filter(move |record| record.port == port && (record.bytes[..2] == [0x80, 0]) == handshake)
		};

		for record in &records {
			let mut data = vec![0];
			data.extend_from_slice(record.bytes);
			seeds.push(Seed {
				target: "srt_packet",
				data,
			});
		}

		let mut data = vec![flags | ADAPT];
		for record in records.iter().filter(|record| record.port == 0) {
			encode(&mut data, 0, record.gap, record.bytes);
		}
		seeds.push(Seed {
			target: "srt_listener",
			data,
		});

		// A connection keys its own cipher, so only the plain capture decrypts.
		if *flags == 0 {
			for (port, burst) in [(0, 0), (1, 2)] {
				let mut data = vec![ADAPT];
				data.extend_from_slice(isn);
				data.push(burst);
				for record in from(port, false) {
					encode(&mut data, 0, record.gap, record.bytes);
				}
				seeds.push(Seed {
					target: "srt_connection",
					data,
				});
			}
		}
	}

	// Sequence numbers that wrap ten packets into the connection's data.
	let isn = SeqNumber::new_truncate(u32::MAX - 9);
	let tick = Duration::from_millis(10);
	let control = |control_type| {
		Packet::Control(ControlPacket {
			timestamp: TimeStamp::from_micros(0),
			dest_sockid: SocketId(2),
			control_type,
		})
	};
	let lost = |range: std::ops::Range<u32>| CompressedLossList::from(isn + range.start..isn + range.end);
	let drop = |range: RangeInclusive<u32>| ControlTypes::DropRequest {
		msg_to_drop: MsgNumber::new_truncate(0),
		range: isn + *range.start()..=isn + *range.end(),
	};

	// The sender: a loss straddling the wrap, an acknowledgement inside it, and one past what
	// was sent.
	let mut sender = vec![ADAPT];
	sender.extend_from_slice(&isn.as_raw().to_be_bytes());
	sender.push(1);
	for control_type in [
		ControlTypes::Nak(lost(5..15)),
		ControlTypes::Ack(Acknowledgement::Lite(isn + 12)),
		ControlTypes::Nak(lost(14..30)),
		drop(8..=12),
		ControlTypes::Ack(Acknowledgement::Lite(isn + 40)),
	] {
		encode(&mut sender, 0, tick, &serialize(&control(control_type)));
	}
	seeds.push(Seed {
		target: "srt_connection",
		data: sender,
	});

	// The receiver: data across the wrap with a gap, then a drop request for the gap.
	let mut receiver = vec![ADAPT];
	receiver.extend_from_slice(&isn.as_raw().to_be_bytes());
	receiver.push(0);
	for offset in (0..8).chain(12..20) {
		let data = Packet::Data(DataPacket {
			seq_number: isn + offset,
			message_loc: PacketLocation::ONLY,
			in_order_delivery: false,
			encryption: DataEncryption::None,
			retransmitted: false,
			message_number: MsgNumber::new_truncate(offset),
			timestamp: TimeStamp::from_micros(offset * 1000),
			dest_sockid: SocketId(2),
			payload: PAYLOAD,
		});
		encode(&mut receiver, 0, tick, &serialize(&data));
	}
	encode(&mut receiver, 0, tick, &serialize(&control(drop(8..=11))));
	seeds.push(Seed {
		target: "srt_connection",
		data: receiver,
	});
	seeds
}

/// Append one record in `records`' framing.
fn encode(data: &mut Vec<u8>, port: u8, gap: Duration, bytes: &[u8]) {
	data.push(port);
	data.extend_from_slice(&u16::try_from(gap.as_micros() / 100).unwrap_or(u16::MAX).to_be_bytes());
	data.extend_from_slice(&u16::try_from(bytes.len()).unwrap().to_be_bytes());
	data.extend_from_slice(bytes);
}

fn serialize(packet: &Packet) -> Vec<u8> {
	let mut bytes = Vec::new();
	packet.serialize(&mut bytes);
	bytes
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Every seed gets past its framing, and each captured caller opens a connection on the
	/// listener, plain or encrypted, so the fuzzer starts past the handshake.
	#[test]
	fn seeds_are_accepted() {
		for (index, seed) in seeds().iter().enumerate() {
			let (_, target) = TARGETS
				.iter()
				.find(|(name, _)| *name == seed.target)
				.unwrap_or_else(|| panic!("seed {index} names unknown target {}", seed.target));
			assert!(target(&seed.data), "seed {index} refused");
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
