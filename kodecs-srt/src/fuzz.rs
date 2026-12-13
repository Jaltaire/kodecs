//! Test support, enabled by the `fuzz` feature: the fuzz target bodies and their seeds.
//!
//! Each target takes a peer's datagrams, which `records` frames with the gap before each and
//! the address it came from, and fails on a panic, on a buffer that escapes its own capacity or
//! ordering, or on anything sent back that does not parse.
//!
//! - `srt_packet`: [`Packet::parse`], and a parsed packet reparses unchanged once serialized.
//! - `srt_connection`: an open [`DuplexConnection`] that sends or receives media.
//! - `srt_listener`: a [`MultiplexListener`] that accepts every stream, with the connections it
//!   opens.
//! - `srt_caller`: a caller's [`Connect`] dialing a listener, with the connection it opens.
//!
//! The bodies live here rather than in `fuzz/fuzz_targets/` so the tests below replay them on
//! stable, and so they can reach crate-private state.
//!
//! It tracks the crate's internals, so it can change in any release. See `fuzz/README.md` for
//! the workflow.

use std::{collections::HashMap, io::ErrorKind, mem, net::SocketAddr, ops::RangeInclusive, time::Duration};

use bytes::Bytes;

use crate::{
	Instant,
	caller::{ConclusionStep, ConclusionWait, Connect, InductionStep, InductionWait},
	connection::{Connection, ConnectionSettings, DuplexConnection},
	listener::{AccessControlResponse, Action, Input, MultiplexListener, NextInputContext},
	options::{MAX_LATENCY, PacketCount, PacketSize},
	packet::{
		Acknowledgement, CompressedLossList, ControlPacket, ControlTypes, DataEncryption, DataPacket, MsgNumber,
		Packet, PacketLocation, ReceivePacketError, SeqNumber, ShakeType, SocketId, TimeStamp,
	},
	protocol::handshake::Handshake,
	rng::Rng,
	settings::{
		CipherSettings, ConnInitSettings, KeyMaterialRefreshSettings, KeySettings, KeySize, MediaDirection, Passphrase,
	},
};

/// One fuzz target body: it returns whether the input got past its framing, or for the
/// listener, whether it opened a connection.
pub type Target = fn(&[u8]) -> bool;

/// Every target, keyed by the name of its `fuzz_targets/<name>.rs` shim.
pub const TARGETS: &[(&str, Target)] = &[
	("srt_packet", packet),
	("srt_connection", connection),
	("srt_listener", listener),
	("srt_caller", caller),
];

/// Bit 0 of a target's flags byte: encrypt the connection, or give the listener or caller a
/// passphrase.
pub const ENCRYPTED: u8 = 1;
/// Bit 1 of a target's flags byte: rewrite the identifiers a real peer would have learned (the
/// destination socket id, and a conclusion's SYN cookie) to the ones this side handed out, so a
/// captured session reaches the state machine instead of being dropped as unsolicited.
pub const ADAPT: u8 = 2;
/// Bit 2 of a connection's or caller's flags byte: with [`ENCRYPTED`], it receives the media
/// while its peer sends it and rotates the keys, where otherwise it does both itself.
pub const RECEIVE: u8 = 4;
/// The top bit of a caller's record port: its driver's retransmit timer fires before the
/// datagram arrives.
pub const RETRANSMIT: u8 = 0x80;

/// The addresses a listener's peers send from, picked by a record's port byte.
pub const PEERS: u16 = 4;
/// What a connection submits to send: small, since its content never matters here.
const PAYLOAD: Bytes = Bytes::from_static(&[0x47; 188]);
/// What the peer of a generated session submits each tick: smaller, so its seeds stay short.
const PEER_PAYLOAD: Bytes = Bytes::from_static(&[0x47; 16]);
/// The time between a generated session's exchanges.
const TICK: Duration = Duration::from_millis(10);
/// The IPv4, UDP, and SRT header bytes a handshake's MSS includes.
const HEADERS: u64 = 20 + 8 + 16;
/// The smallest payload a handshake can negotiate: libsrt's smallest MSS, 76 bytes, less
/// [`HEADERS`].
const MIN_PAYLOAD: PacketSize = PacketSize(76 - HEADERS);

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

/// The media direction `flags` key a connection for, if [`ENCRYPTED`].
fn encryption(flags: u8) -> Option<MediaDirection> {
	(flags & ENCRYPTED != 0).then_some(match flags & RECEIVE {
		0 => MediaDirection::Send,
		_ => MediaDirection::Receive,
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

/// A peer's datagrams to an open connection.
///
/// A flags byte ([`ENCRYPTED`], [`RECEIVE`], [`ADAPT`]), the initial sequence number (u32,
/// big-endian), and how many payloads to submit before each record, then `records`; a port
/// byte other than 0 sends from a stranger's address. A connection that sends media submits 20
/// payloads before the first record. Encrypted, the side sending media rotates keys every 16
/// packets.
pub fn connection(data: &[u8]) -> bool {
	let Some((mut run, input)) = ConnectionRun::open(data) else {
		return false;
	};
	for record in records(input) {
		run.step(&record);
	}
	true
}

/// An open connection a target hands records to.
struct ConnectionRun {
	connection: DuplexConnection,
	/// The direction it carries media in, if encrypted.
	encrypted: Option<MediaDirection>,
	adapt: bool,
	/// How many payloads it submits before each record.
	burst: u8,
	now: Instant,
}

impl ConnectionRun {
	/// The connection a `srt_connection` input's header opens, and the records after it.
	fn open(data: &[u8]) -> Option<(Self, &[u8])> {
		let [flags, s0, s1, s2, s3, burst, input @ ..] = data else {
			return None;
		};
		let encrypted = encryption(*flags);
		let mut connection = DuplexConnection::new(open_connection(
			encrypted,
			SeqNumber::new_truncate(u32::from_be_bytes([*s0, *s1, *s2, *s3])),
		));
		let now = start();
		// One that receives encrypted media aborts on media to send.
		if encrypted != Some(MediaDirection::Receive) {
			for _ in 0..20 {
				connection.handle_data_input(now, Some((now, PAYLOAD)));
			}
		}
		let run = Self {
			connection,
			encrypted,
			adapt: flags & ADAPT != 0,
			// One that receives encrypted media aborts on media to send, so it sends none.
			burst: if encrypted == Some(MediaDirection::Receive) {
				0
			} else {
				*burst
			},
			now,
		};
		Some((run, input))
	}

	/// Hand the connection one record, from its peer at port 0 or else a stranger, and return
	/// what it sent.
	fn step(&mut self, record: &Record) -> Vec<Packet> {
		self.now = self.now.saturating_add(record.gap);
		let now = self.now;
		for _ in 0..self.burst {
			self.connection.handle_data_input(now, Some((now, PAYLOAD)));
		}
		let mut datagram = record.bytes.to_vec();
		if self.adapt {
			adapt(&mut datagram, Some(self.connection.settings().local_sockid), None);
		}
		if let Ok(packet) = Packet::parse(&mut &datagram[..], false) {
			let from = match record.port {
				0 => self.connection.settings().remote,
				port => stranger(port),
			};
			self.connection.handle_packet_input(now, Ok((packet, from)));
		}
		drive(&mut self.connection, now, self.encrypted)
	}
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
	let encrypted = settings.key_settings.as_ref().map(|keys| keys.direction);
	let mut now = start();
	let mut listener = MultiplexListener::new(now, server(), settings, &mut seeded());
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
			handle(
				&mut listener,
				&mut peers,
				now,
				Input::Packet(Ok((packet, from))),
				&mut Vec::new(),
			);
		}
		handle(&mut listener, &mut peers, now, Input::Timer, &mut Vec::new());
		for peer in peers.values_mut() {
			if let Some(connection) = &mut peer.connection {
				opened = true;
				drive(connection, now, encrypted);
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

/// Hand `input` to the listener and carry out every action it asks for, as a driver would,
/// adding every packet it sends to `sent`.
fn handle(
	listener: &mut MultiplexListener,
	peers: &mut HashMap<SocketAddr, Peer>,
	now: Instant,
	input: Input,
	sent: &mut Vec<Packet>,
) {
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
				sent.push(packet);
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
				sent.push(packet);
				Ok(())
			}
			Action::OpenConnection(session, opening) => {
				let (packet, connection) = *opening;
				let peer = peers.entry(session.0).or_default();
				if let Some((packet, _)) = packet {
					wire(&packet);
					sent.push(packet);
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

/// A listener's datagrams to a caller dialing it, then to the connection it opens.
///
/// A flags byte ([`ENCRYPTED`] gives the caller a passphrase, [`RECEIVE`], and [`ADAPT`], which
/// also points a handshake at the caller's initial sequence number, as a listener's response
/// must), then `records`. A port byte is the listener at 0 or else a stranger, plus
/// [`RETRANSMIT`]. Returns whether the caller got as far as its conclusion.
pub fn caller(data: &[u8]) -> bool {
	let Some((&flags, input)) = data.split_first() else {
		return false;
	};
	let (mut run, _) = CallerRun::new(flags);
	for record in records(input) {
		run.step(&record);
	}
	!matches!(run.dial, Dial::Induction(_))
}

/// Where a caller's handshake stands.
#[expect(
	clippy::large_enum_variant,
	reason = "one per input, moved only as the handshake advances"
)]
enum Dial {
	Induction(Connect<InductionWait>),
	Conclusion(Connect<ConclusionWait>),
	Connected(ConnectionRun),
	/// Refused or failed, so its driver gave up.
	Ended,
}

/// A caller a target hands records to.
struct CallerRun {
	dial: Dial,
	flags: u8,
	settings: ConnInitSettings,
	local_sockid: SocketId,
	init_seq_num: SeqNumber,
	/// The handshake it last sent, which it retransmits until answered (a conclusion re-stamped).
	handshake: Packet,
	/// When it first sent `handshake`.
	handshake_at: Instant,
	/// When it sent its induction.
	started: Instant,
	now: Instant,
}

impl CallerRun {
	/// A caller `flags` configure dialing [`server`], and the induction it sends first.
	fn new(flags: u8) -> (Self, Packet) {
		let settings = init_settings(encryption(flags));
		let connect = Connect::new(
			server(),
			peer().ip(),
			settings.clone(),
			Some("live".parse().expect("a short stream id")),
			&mut seeded(),
		);
		let (local_sockid, init_seq_num) = (connect.local_sockid, connect.starting_send_seqnum);
		let (connect, (induction, to)) = connect.start();
		assert_eq!(to, server());
		wire(&induction);
		let run = Self {
			dial: Dial::Induction(connect),
			flags,
			settings,
			local_sockid,
			init_seq_num,
			handshake: induction.clone(),
			handshake_at: start(),
			started: start(),
			now: start(),
		};
		(run, induction)
	}

	/// Hand the caller one record and return what it sent.
	///
	/// Panics if a stranger's datagram moves the handshake on, if one that changes nothing
	/// changes what it retransmits, if its conclusion does not echo the listener's cookie, or if
	/// it connects other than as configured.
	fn step(&mut self, record: &Record) -> Vec<Packet> {
		self.now = self.now.saturating_add(record.gap);
		let now = self.now;
		if let Dial::Connected(run) = &mut self.dial {
			return run.step(record);
		}
		let from = match record.port & !RETRANSMIT {
			0 => server(),
			port => stranger(port),
		};
		let mut datagram = record.bytes.to_vec();
		if self.flags & ADAPT != 0 {
			adapt_to_caller(&mut datagram, self.local_sockid, self.init_seq_num);
		}
		let packet = Packet::parse(&mut &datagram[..], false)
			.map(|packet| (packet, from))
			.map_err(ReceivePacketError::Parse);
		let cookie = match &packet {
			Ok((
				Packet::Control(ControlPacket {
					control_type: ControlTypes::Handshake(shake),
					..
				}),
				_,
			)) => Some(shake.syn_cookie),
			_ => None,
		};
		let retransmit = record.port & RETRANSMIT != 0;
		let mut sent = Vec::new();
		self.dial = match mem::replace(&mut self.dial, Dial::Ended) {
			Dial::Induction(connect) => {
				if retransmit {
					sent.push(self.retransmits(connect.retransmit(), Duration::ZERO));
				}
				match connect.handle_packet(packet, now) {
					InductionStep::Concluding(connect, (conclusion, to)) => {
						assert_eq!((from, to), (server(), server()), "concluded with a stranger");
						let Packet::Control(ControlPacket {
							dest_sockid: SocketId(0),
							control_type: ControlTypes::Handshake(shake),
							..
						}) = &conclusion
						else {
							panic!("concluded with {conclusion:?}");
						};
						assert_eq!(
							(
								shake.shake_type,
								shake.socket_id,
								shake.init_seq_num,
								Some(shake.syn_cookie)
							),
							(ShakeType::Conclusion, self.local_sockid, self.init_seq_num, cookie),
							"its conclusion does not echo the induction response"
						);
						wire(&conclusion);
						self.handshake = conclusion.clone();
						self.handshake_at = now;
						sent.push(conclusion);
						Dial::Conclusion(connect)
					}
					InductionStep::Pending(connect) | InductionStep::NotHandled(connect, _) => {
						self.retransmits(connect.retransmit(), Duration::ZERO);
						Dial::Induction(connect)
					}
					InductionStep::Failure(error) => panic!("a datagram failed it as I/O: {error}"),
				}
			}
			Dial::Conclusion(connect) => {
				if retransmit {
					sent.push(self.retransmits(connect.retransmit(now), now - self.handshake_at));
				}
				match connect.handle_packet(packet, now) {
					ConclusionStep::Connected(connection) => {
						assert_eq!(from, server(), "connected to a stranger");
						self.check(&connection);
						let encrypted = encryption(self.flags);
						Dial::Connected(ConnectionRun {
							connection: DuplexConnection::new(connection),
							encrypted,
							adapt: self.flags & ADAPT != 0,
							// One that receives encrypted media aborts on media to send.
							burst: u8::from(encrypted != Some(MediaDirection::Receive)),
							now,
						})
					}
					ConclusionStep::Rejected(_) => {
						assert_eq!(from, server(), "a stranger refused it");
						Dial::Ended
					}
					ConclusionStep::Failure(error) => {
						assert_eq!(from, server(), "a stranger failed it: {error}");
						assert_eq!(error.kind(), ErrorKind::ConnectionRefused, "{error}");
						Dial::Ended
					}
					ConclusionStep::Pending(connect) | ConclusionStep::NotHandled(connect, _) => {
						self.retransmits(connect.retransmit(now), now - self.handshake_at);
						Dial::Conclusion(connect)
					}
				}
			}
			dial => dial,
		};
		sent
	}

	/// Panics unless `retransmit` repeats the last handshake to the listener, stamped `elapsed`
	/// later; returns it.
	fn retransmits(&self, (packet, to): (Packet, SocketAddr), elapsed: Duration) -> Packet {
		let mut expected = self.handshake.clone();
		if let Packet::Control(control) = &mut expected {
			control.timestamp = control.timestamp + elapsed;
		}
		assert!(
			packet == expected && to == server(),
			"retransmits {packet:?} to {to}, not {expected:?}"
		);
		packet
	}

	/// Panics unless `connection` is what this caller asked for, whatever the listener answered:
	/// keyed in its direction, and with sizes and latencies within its own settings and the
	/// wire's range.
	fn check(&self, connection: &Connection) {
		let (settings, ours) = (&connection.settings, &self.settings);
		assert_eq!(
			connection.cipher.as_ref().map(|cipher| cipher.direction),
			encryption(self.flags),
			"connected without the keys asked for"
		);
		assert_eq!((settings.remote, settings.local_sockid), (server(), self.local_sockid));
		assert!(
			PacketCount(1) <= settings.max_flow_size && settings.max_flow_size <= ours.max_flow_size,
			"a flight window of {:?}",
			settings.max_flow_size
		);
		assert!(
			MIN_PAYLOAD <= settings.max_payload_size
				&& settings.max_payload_size <= ours.max_payload_size
				&& settings.max_payload_size <= settings.max_recv_payload_size
				&& settings.max_recv_payload_size.0 + HEADERS <= ours.max_segment_size.0,
			"payloads of {:?} sent and {:?} received",
			settings.max_payload_size,
			settings.max_recv_payload_size
		);
		for (latency, own) in [
			(settings.send_tsbpd_latency, ours.send_latency),
			(settings.recv_tsbpd_latency, ours.recv_latency),
		] {
			assert!((own..=MAX_LATENCY).contains(&latency), "a latency of {latency:?}");
		}
		assert!(
			self.started <= settings.socket_start_time && settings.socket_start_time <= self.now,
			"started at {:?}",
			settings.socket_start_time
		);
		assert_eq!(settings.peer_last_seen, self.now);
	}
}

/// Run a connection's timers, send everything it has, release what it holds, and check its
/// buffers, and that it sends media only as `encrypted` allows. Returns what it sent.
fn drive(connection: &mut DuplexConnection, now: Instant, encrypted: Option<MediaDirection>) -> Vec<Packet> {
	connection.check_timers(now);
	let mut sent = Vec::new();
	while let Some((packet, _)) = connection.next_packet(now) {
		wire(&packet);
		if let Packet::Data(data) = &packet {
			match encrypted {
				Some(MediaDirection::Receive) => panic!("a receiving connection sent media: {packet:?}"),
				Some(MediaDirection::Send) => assert_ne!(data.encryption, DataEncryption::None, "sent plaintext media"),
				None => assert_eq!(data.encryption, DataEncryption::None, "encrypted without keys"),
			}
		}
		sent.push(packet);
	}
	while connection.next_data(now).is_some() {}
	connection.assert_bounded();
	sent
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

/// Point a listener's `datagram` at a caller: its socket id, and for a handshake, the initial
/// sequence number a response repeats.
fn adapt_to_caller(datagram: &mut [u8], socket: SocketId, init_seq_num: SeqNumber) {
	if datagram.len() >= 16 {
		datagram[12..16].copy_from_slice(&socket.0.to_be_bytes());
	}
	if datagram.len() >= 28 && datagram[..2] == [0x80, 0] {
		datagram[24..28].copy_from_slice(&init_seq_num.as_raw().to_be_bytes());
	}
}

fn socket_id(bytes: &[u8]) -> SocketId {
	SocketId(u32::from_be_bytes(bytes.try_into().unwrap()))
}

/// The address a fuzzed connection's peer and a fuzzed caller send from.
fn peer() -> SocketAddr {
	([127, 0, 0, 1], 9000).into()
}

/// The address a fuzzed listener listens at, and a fuzzed caller dials.
fn server() -> SocketAddr {
	([127, 0, 0, 1], 9001).into()
}

/// The address a record's nonzero `port` picks for a stranger.
fn stranger(port: u8) -> SocketAddr {
	([127, 0, 0, 2], u16::from(port)).into()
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

/// A key refresh every 16 packets, announced 4 ahead, so a short input reaches several where
/// libsrt's default waits 2^24 packets.
fn key_refresh() -> KeyMaterialRefreshSettings {
	KeyMaterialRefreshSettings::new(16, 4).expect("a valid refresh schedule")
}

/// A fuzzed caller's or generated listener's settings: libsrt's defaults, with [`key_settings`]
/// for `encrypted` media, refreshed on [`key_refresh`].
fn init_settings(encrypted: Option<MediaDirection>) -> ConnInitSettings {
	ConnInitSettings {
		key_settings: encrypted.map(|direction| KeySettings {
			direction,
			..key_settings()
		}),
		key_refresh: key_refresh(),
		..ConnInitSettings::default()
	}
}

/// The keys of a fuzzed connection carrying media in `direction`: a sender's drawn from
/// [`seeded`], or a receiver's copy of them, refreshed on [`key_refresh`].
fn cipher(direction: MediaDirection) -> CipherSettings {
	let sender = CipherSettings::new_random(&key_settings(), &key_refresh(), &mut Rng::from_source(&mut seeded()));
	match direction {
		MediaDirection::Send => sender,
		MediaDirection::Receive => {
			let keys = sender.wrap_keying_material().expect("fresh keys wrap");
			let settings = KeySettings {
				direction,
				..key_settings()
			};
			CipherSettings::new(&settings, &key_refresh(), &keys, &mut Rng::from_source(&mut seeded()))
				.expect("a sender's own keys unwrap")
		}
	}
}

/// A connection with libsrt's defaults, as a listener at [`peer`] would open it, keyed for
/// `encrypted` media.
pub(crate) fn open_connection(encrypted: Option<MediaDirection>, init_seq_num: SeqNumber) -> Connection {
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
		cipher: encrypted.map(cipher),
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

/// The generated `srt_connection` sessions, by flags and burst: encrypted media each way, so
/// one side rotates keys and the other takes its rotations.
const CONNECTION_SESSIONS: [(u8, u8); 2] = [(ENCRYPTED | ADAPT, 1), (ENCRYPTED | RECEIVE | ADAPT, 0)];

/// The generated `srt_caller` sessions, by the caller's flags and the listener's encryption:
/// plain, encrypted media each way, and refused for lacking the listener's passphrase.
const CALLER_SESSIONS: [(u8, Option<MediaDirection>); 4] = [
	(ADAPT, None),
	(ENCRYPTED | ADAPT, Some(MediaDirection::Receive)),
	(ENCRYPTED | RECEIVE | ADAPT, Some(MediaDirection::Send)),
	(ADAPT, Some(MediaDirection::Send)),
];

/// The starting corpus: every captured datagram; each capture's caller side through a listener,
/// and into a connection as a receiver; its listener side into a connection as the sender, and
/// into a caller; sessions with this crate's own peers, encrypted connections rotating keys and
/// callers dialing listeners; and acknowledgements, losses, and drops across the sequence number
/// wrap.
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

		for (port, target) in [(0, "srt_listener"), (1, "srt_caller")] {
			seeds.push(Seed {
				target,
				data: capture_side(flags | ADAPT, capture, port),
			});
		}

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

	for (flags, burst) in CONNECTION_SESSIONS {
		seeds.push(Seed {
			target: "srt_connection",
			data: connection_session(flags, burst),
		});
	}
	for (flags, listener) in CALLER_SESSIONS {
		seeds.push(Seed {
			target: "srt_caller",
			data: caller_session(flags, listener),
		});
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

/// A `srt_connection` input recorded from this crate's own peer over 150 ticks: it sends media
/// with [`RECEIVE`] and otherwise acknowledges the connection's, so encrypted, one side rotates
/// keys and the other takes its rotations.
fn connection_session(flags: u8, burst: u8) -> Vec<u8> {
	let isn = SeqNumber::new_truncate(u32::MAX - 99);
	let mut data = vec![flags];
	data.extend_from_slice(&isn.as_raw().to_be_bytes());
	data.push(burst);
	let (mut run, _) = ConnectionRun::open(&data).expect("a whole header");
	let encrypted = run.encrypted.map(|direction| match direction {
		MediaDirection::Send => MediaDirection::Receive,
		MediaDirection::Receive => MediaDirection::Send,
	});
	let opened = open_connection(encrypted, isn);
	let mut peer = DuplexConnection::new(Connection {
		settings: ConnectionSettings {
			remote: server(),
			remote_sockid: SocketId(2),
			local_sockid: SocketId(1),
			..opened.settings
		},
		..opened
	});
	let mut to_peer = Vec::new();
	for _ in 0..150 {
		let now = run.now.saturating_add(TICK);
		if encrypted == Some(MediaDirection::Send) {
			peer.handle_data_input(now, Some((now, PEER_PAYLOAD)));
		}
		for packet in mem::take(&mut to_peer) {
			peer.handle_packet_input(now, Ok((packet, server())));
		}
		let sent = drive(&mut peer, now, encrypted);
		to_peer = exchange(&mut data, &sent, |record| run.step(record));
	}
	data
}

/// A `srt_caller` input recorded from this crate's listener, keyed for `encrypted` media, over
/// 100 ticks: the handshake, then the connection it opens, which sends media if keyed to.
fn caller_session(flags: u8, encrypted: Option<MediaDirection>) -> Vec<u8> {
	let mut data = vec![flags];
	let (mut run, induction) = CallerRun::new(flags);
	let mut listener = MultiplexListener::new(run.now, server(), init_settings(encrypted), &mut seeded());
	let mut peers = HashMap::new();
	let mut to_listener = vec![induction];
	for _ in 0..100 {
		let now = run.now.saturating_add(TICK);
		let mut sent = Vec::new();
		for packet in mem::take(&mut to_listener) {
			handle(
				&mut listener,
				&mut peers,
				now,
				Input::Packet(Ok((packet, peer()))),
				&mut sent,
			);
		}
		handle(&mut listener, &mut peers, now, Input::Timer, &mut sent);
		if let Some(Peer {
			connection: Some(connection),
			..
		}) = peers.get_mut(&peer())
		{
			if encrypted == Some(MediaDirection::Send) {
				connection.handle_data_input(now, Some((now, PEER_PAYLOAD)));
			}
			sent.extend(drive(connection, now, encrypted));
		}
		to_listener = exchange(&mut data, &sent, |record| run.step(record));
	}
	data
}

/// `flags`, then one side of a capture, the datagrams from `port`, as records from port 0.
fn capture_side(flags: u8, capture: &[u8], port: u8) -> Vec<u8> {
	let mut data = vec![flags];
	for record in records(capture).filter(|record| record.port == port) {
		encode(&mut data, 0, record.gap, record.bytes);
	}
	data
}

/// Append what a generated session's peer `sent` in one tick to `data` as records from port 0,
/// the first a [`TICK`] after the last, or an empty one that only moves time on, and return
/// what `step` sends back, taking each as its target would.
fn exchange(data: &mut Vec<u8>, sent: &[Packet], mut step: impl FnMut(&Record) -> Vec<Packet>) -> Vec<Packet> {
	let datagrams = match sent {
		[] => vec![Vec::new()],
		sent => sent.iter().map(serialize).collect(),
	};
	let mut replies = Vec::new();
	let mut gap = TICK;
	for bytes in &datagrams {
		encode(data, 0, gap, bytes);
		replies.extend(step(&Record { port: 0, gap, bytes }));
		gap = Duration::ZERO;
	}
	replies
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
mod test;
