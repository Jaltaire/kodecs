//! Seeded simulations of a sender and a receiver over an impaired link, checking the
//! connections' invariants after every step rather than only how the stream came out: both
//! stay within their buffers' bounds, every packet fits the MSS and crosses the wire unchanged
//! (see [`wire`]), the counters account for every packet, and each message is released at most
//! once, in order, intact, or else counted as dropped.

use std::{
	cmp::{Ordering, Reverse},
	collections::BinaryHeap,
	net::SocketAddr,
	ops::RangeInclusive,
	time::Duration,
};

use bytes::Bytes;
use rand::{RngExt, SeedableRng, rngs::StdRng};
use rand_distr::Normal;

use super::simulator::{Link, wire};
use crate::{
	Instant,
	connection::{Connection, ConnectionSettings, DuplexConnection},
	options::{KeySize, PacketCount, PacketSize},
	packet::{ControlPacket, ControlTypes, KeyingMaterialMessage, Packet, SeqNumber, SocketId, SrtControlPacket},
	protocol::handshake::Handshake,
	settings::{CipherSettings, KeyMaterialRefreshSettings, KeySettings, MediaDirection},
	statistics::SocketStatistics,
};

const SENDER: ([u8; 4], u16) = ([127, 0, 0, 1], 2000);
const RECEIVER: ([u8; 4], u16) = ([127, 0, 0, 1], 2001);
/// The payload a packet carries at most, as libsrt's live mode defaults to.
const PAYLOAD: usize = 1316;

struct Scenario {
	seed: u64,
	messages: u32,
	/// Time between messages.
	pace: Duration,
	/// Each message's length in bytes, drawn from this range; past [`PAYLOAD`], a message
	/// takes several packets.
	lengths: RangeInclusive<usize>,
	link: Link,
	latency: Duration,
	/// The RTT both sides estimate from the handshake, before any sample.
	rtt: Duration,
	recv_buffer: PacketCount,
	/// The key refresh period and its pre-announcement, in packets, for an encrypted stream.
	refresh: Option<(usize, usize)>,
	/// Delivers each key material request again once the sender announces the next, as an
	/// attacker replaying a stale one would.
	replay_old_keys: bool,
	init_seq: SeqNumber,
	/// Connection time before the first message, to put the timestamps near their wrap.
	idle: Duration,
	/// How much faster the receiver's clock runs than the sender's, in parts per million.
	drift_ppm: i32,
	/// A window, from the first message, in which the receiving application takes nothing.
	stall: Option<(Duration, Duration)>,
}

impl Scenario {
	fn new(seed: u64) -> Self {
		Self {
			seed,
			messages: 5_000,
			pace: Duration::from_millis(2),
			lengths: 1..=PAYLOAD,
			link: Link::clean(Duration::from_millis(10)),
			latency: Duration::from_millis(500),
			rtt: Duration::ZERO,
			recv_buffer: PacketCount(8192),
			refresh: None,
			replay_old_keys: false,
			init_seq: SeqNumber::new_truncate(0),
			idle: Duration::ZERO,
			drift_ppm: 0,
			stall: None,
		}
	}

	/// A link losing about 5% of packets, mostly in bursts, reordering within a few
	/// milliseconds, and duplicating 1%.
	fn bursty(mut self) -> Self {
		self.link = Link {
			delay: Normal::new(0.020, 0.004).unwrap(),
			loss: (0.01, 0.5),
			burst: (0.01, 0.15),
			duplicate: 0.01,
			bad: false,
		};
		self
	}
}

#[derive(Debug)]
struct Outcome {
	released: u32,
	/// Messages never released, each counted by a drop on one side or the other.
	lost: u32,
	/// Distinct key material the sender announced after the handshake's, one per rotation.
	rotations: u32,
	replays: u32,
	/// The least room the receive buffer had after any step, in packets. It never ACKs with
	/// none, so its ACKs alone can't show it filled.
	min_buffer_available: usize,
	receiver: SocketStatistics,
}

/// A datagram in flight, ordered by arrival and then by when it was sent.
struct Flight {
	at: Instant,
	order: u64,
	to_receiver: bool,
	packet: Packet,
}

impl PartialEq for Flight {
	fn eq(&self, other: &Self) -> bool {
		(self.at, self.order) == (other.at, other.order)
	}
}

impl Eq for Flight {}

impl PartialOrd for Flight {
	fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
		Some(self.cmp(other))
	}
}

impl Ord for Flight {
	fn cmp(&self, other: &Self) -> Ordering {
		(self.at, self.order).cmp(&(other.at, other.order))
	}
}

/// Message `index` at `length` bytes: its index, then its index's low byte repeated.
fn payload(index: u32, length: usize) -> Bytes {
	let mut bytes = index.to_be_bytes().to_vec();
	bytes.resize(length.max(4), index as u8);
	bytes.into()
}

fn settings(
	scenario: &Scenario,
	start: Instant,
	remote: SocketAddr,
	local: SocketId,
	peer: SocketId,
) -> ConnectionSettings {
	ConnectionSettings {
		remote,
		remote_sockid: peer,
		local_sockid: local,
		peer_last_seen: start,
		peer_too_late_packet_drop: true,
		socket_start_time: start,
		rtt: scenario.rtt,
		init_seq_num: scenario.init_seq,
		max_payload_size: PacketSize(PAYLOAD as u64),
		max_recv_payload_size: PacketSize(1456),
		max_flow_size: PacketCount(8192),
		send_tsbpd_latency: scenario.latency,
		recv_tsbpd_latency: scenario.latency,
		stream_id: None,
		bandwidth: Default::default(),
		recv_buffer_size: scenario.recv_buffer,
		send_buffer_size: PacketCount(8192),
		statistics_interval: Duration::from_secs(1),
		peer_idle_timeout: Duration::from_secs(5),
		too_late_packet_drop: true,
	}
}

fn run(mut scenario: Scenario) -> Outcome {
	let mut rng = StdRng::seed_from_u64(scenario.seed);
	let start = Instant::ZERO;
	let (sender_id, receiver_id) = (SocketId(1), SocketId(2));

	let (send_cipher, receive_cipher) = match scenario.refresh {
		Some((period, pre_announcement)) => {
			let keys = KeySettings {
				direction: MediaDirection::Send,
				key_size: KeySize::AES256,
				passphrase: "a stateful passphrase".to_string().try_into().unwrap(),
			};
			let refresh = KeyMaterialRefreshSettings::new(period, pre_announcement).unwrap();
			let cipher = CipherSettings::new_random(&keys, &refresh, &mut crate::rng::test_rng());
			let peer = cipher.peer(&keys);
			(Some(cipher), Some(peer))
		}
		None => (None, None),
	};
	let mut sender = DuplexConnection::new(Connection {
		settings: settings(&scenario, start, RECEIVER.into(), sender_id, receiver_id),
		cipher: send_cipher,
		handshake: Handshake::Connector,
	});
	let mut receiver = DuplexConnection::new(Connection {
		settings: settings(&scenario, start, SENDER.into(), receiver_id, sender_id),
		cipher: receive_cipher,
		handshake: Handshake::Connector,
	});

	// The receiver's clock, from the shared true time, and back for the wakes it asks for.
	let rate = 1.0 + f64::from(scenario.drift_ppm) * 1e-6;
	let local = |t: Instant| start.saturating_add((t - start).mul_f64(rate));
	let true_time = |l: Instant| start.saturating_add(l.saturating_duration_since(start).div_f64(rate));

	let first = start.saturating_add(scenario.idle);
	let message_at = |index: u32| first.saturating_add(scenario.pace * index);
	let close_at = message_at(scenario.messages)
		.max(first.saturating_add(scenario.stall.map_or(Duration::ZERO, |(_, to)| to)))
		.saturating_add(scenario.latency + Duration::from_secs(2));
	let stalled = |t: Instant| {
		scenario
			.stall
			.is_some_and(|(from, to)| t >= first.saturating_add(from) && t < first.saturating_add(to))
	};

	let mut flights = BinaryHeap::<Reverse<Flight>>::new();
	let mut order = 0u64;
	let mut delivered_to_receiver = 0u64;
	// Packets of each message, by index, so the drops can be checked against them.
	let mut packets_of = Vec::with_capacity(scenario.messages as usize);
	let mut queued = 0u32;
	let mut closed_data = false;
	let mut next_release = 0u32;
	let mut released = 0u32;
	let mut lost_packets = 0u64;
	let mut lost = 0u32;
	let mut announced: Vec<Box<KeyingMaterialMessage>> = Vec::new();
	let mut replays = 0u32;
	let mut min_buffer_available = usize::MAX;

	let mut t = start;
	let mut steps = 0u64;
	loop {
		steps += 1;
		assert!(steps < 5_000_000, "no end by {t:?}");

		while flights.peek().is_some_and(|Reverse(flight)| flight.at <= t) {
			let Reverse(flight) = flights.pop().unwrap();
			if flight.to_receiver {
				// A closed receiver takes nothing, such as an ACK2 to an ACK that crossed the Shutdown.
				delivered_to_receiver += u64::from(receiver.is_open());
				receiver.handle_packet_input(local(t), Ok((flight.packet, SENDER.into())));
			} else {
				sender.handle_packet_input(t, Ok((flight.packet, RECEIVER.into())));
			}
		}

		while queued < scenario.messages && message_at(queued) <= t {
			let length = rng.random_range(scenario.lengths.clone());
			packets_of.push(length.max(4).div_ceil(PAYLOAD) as u64);
			sender.handle_data_input(t, Some((message_at(queued), payload(queued, length))));
			queued += 1;
		}
		// Closing drops whatever has not left by the linger deadline, uncounted, so the stream
		// ends only once everything was released or had ample time to be.
		if queued == scenario.messages && !closed_data && (next_release == scenario.messages || t >= close_at) {
			sender.handle_data_input(t, None);
			closed_data = true;
		}

		let stall = stalled(t);
		if !stall {
			while let Some((_, data)) = receiver.next_data(local(t)) {
				let index = u32::from_be_bytes(data[..4].try_into().unwrap());
				assert!(index >= next_release, "message {index} released after {next_release}");
				assert_eq!(data, payload(index, data.len()), "message {index} changed");
				for skipped in next_release..index {
					lost += 1;
					lost_packets += packets_of[skipped as usize];
				}
				next_release = index + 1;
				released += 1;
			}
		}

		let sender_wake = sender.check_timers(t);
		let mut receiver_wake = receiver.check_timers(local(t));
		if stall {
			receiver_wake = receiver.next_timer(local(t), false);
		}

		for (from_sender, connection) in [(true, &mut sender), (false, &mut receiver)] {
			let now = if from_sender { t } else { local(t) };
			while let Some((packet, _)) = connection.next_packet(now) {
				let packet = wire(&packet);
				let mut copies = vec![packet.clone()];
				if let Packet::Control(
					control @ ControlPacket {
						control_type: ControlTypes::Srt(SrtControlPacket::KeyRefreshRequest(km)),
						..
					},
				) = &packet && announced.last() != Some(km)
				{
					if scenario.replay_old_keys
						&& let Some(stale) = announced.last()
					{
						replays += 1;
						copies.push(Packet::Control(ControlPacket {
							control_type: ControlTypes::Srt(SrtControlPacket::KeyRefreshRequest(stale.clone())),
							..control.clone()
						}));
					}
					announced.push(km.clone());
				}
				for copy in copies {
					for at in scenario.link.transmit(&mut rng, t) {
						order += 1;
						flights.push(Reverse(Flight {
							at,
							order,
							to_receiver: from_sender,
							packet: copy.clone(),
						}));
					}
				}
			}
			connection.assert_bounded();
		}

		min_buffer_available = min_buffer_available.min(receiver.receive_buffer_available());
		let (s, r) = (sender.statistics(), receiver.statistics());
		assert_eq!(
			r.rx_all_packets, delivered_to_receiver,
			"the receiver miscounted arrivals"
		);
		assert_eq!(
			s.tx_data,
			s.tx_unique_data + s.tx_retransmit_data,
			"every data packet sent is new or a retransmission"
		);
		assert!(
			r.rx_unique_data <= s.tx_unique_data,
			"the receiver took more than was sent"
		);
		assert_eq!(r.rx_decrypt_errors, 0, "a packet failed to decrypt");

		if !sender.is_open() && !receiver.is_open() {
			break;
		}
		let mut wakes = vec![sender_wake, true_time(receiver_wake)];
		if !sender.is_open() {
			wakes[0] = Instant::from_elapsed(Duration::MAX);
		}
		if !receiver.is_open() {
			wakes[1] = Instant::from_elapsed(Duration::MAX);
		}
		wakes.extend(flights.peek().map(|Reverse(flight)| flight.at));
		if queued < scenario.messages {
			wakes.push(message_at(queued));
		} else if !closed_data {
			wakes.push(close_at);
		}
		if let Some((_, to)) = scenario.stall
			&& stall
		{
			wakes.push(first.saturating_add(to));
		}
		// A wake the receiver's slower clock rounds back to now waits for the next microsecond.
		t = wakes
			.into_iter()
			.min()
			.unwrap()
			.max(t.saturating_add(Duration::from_micros(1)));
	}

	// Whatever the receiver never released went unaccounted only if no drop counted it.
	for skipped in next_release..scenario.messages {
		lost += 1;
		lost_packets += packets_of[skipped as usize];
	}
	let r = receiver.statistics().clone();
	// The receiver counts every gap it skips, whichever side gave up on it.
	assert!(
		lost_packets <= r.rx_dropped_data,
		"{lost} messages ({lost_packets} packets) lost, but the receiver counted {} dropped",
		r.rx_dropped_data
	);
	Outcome {
		released,
		lost,
		rotations: announced.len() as u32,
		replays,
		min_buffer_available,
		receiver: r,
	}
}

#[test]
fn bursty_loss_reordering_and_duplication() {
	for seed in [1, 2, 3] {
		let outcome = run(Scenario::new(seed).bursty());
		assert_eq!(outcome.lost, 0, "{outcome:?}");
		assert!(outcome.receiver.rx_retransmit_data > 0, "nothing was retransmitted");
	}
}

/// A latency too short to retransmit through every burst loses messages, and the drop
/// counters account for each of their packets.
#[test]
fn drops_under_tight_latency_are_counted() {
	for seed in [9, 10] {
		let mut scenario = Scenario::new(seed).bursty();
		scenario.latency = Duration::from_millis(50);
		scenario.lengths = 1..=3 * PAYLOAD;
		let outcome = run(scenario);
		assert!(outcome.lost > 0, "{outcome:?}");
		assert!(outcome.released > 4_000, "{outcome:?}");
	}
}

/// Messages past one packet's payload split into several, which the receiver reassembles.
#[test]
fn multi_packet_messages() {
	for seed in [4, 5] {
		let mut scenario = Scenario::new(seed).bursty();
		scenario.lengths = 1..=4 * PAYLOAD;
		scenario.pace = Duration::from_millis(4);
		let outcome = run(scenario);
		assert_eq!(outcome.lost, 0, "{outcome:?}");
	}
}

/// Several key rotations over a lossy link, each announced key replayed to the receiver once
/// the next is announced, with no packet failing to decrypt.
#[test]
fn key_rotations_with_old_key_replay() {
	for replay_old_keys in [false, true] {
		let mut scenario = Scenario::new(6).bursty();
		scenario.messages = 12_000;
		scenario.pace = Duration::from_millis(1);
		scenario.refresh = Some((2_000, 500));
		scenario.replay_old_keys = replay_old_keys;
		let outcome = run(scenario);
		assert!(outcome.rotations >= 4, "{outcome:?}");
		assert_eq!(outcome.replays > 0, replay_old_keys, "{outcome:?}");
		assert_eq!(outcome.lost, 0, "{outcome:?}");
	}
}

/// The 31-bit sequence number and the 32-bit microsecond timestamp both wrap mid-stream,
/// with the receiver's clock running fast.
#[test]
fn sequence_and_timestamp_rollover_with_clock_drift() {
	let mut scenario = Scenario::new(7);
	scenario.link = Link {
		delay: Normal::new(0.010, 0.001).unwrap(),
		loss: (0.01, 0.01),
		burst: (0.0, 1.0),
		duplicate: 0.01,
		bad: false,
	};
	scenario.messages = 4_000;
	// The timestamps wrap at 2^32 µs, about 71.6 minutes, which falls two seconds in.
	scenario.idle = Duration::from_micros(u64::from(u32::MAX)) - Duration::from_secs(2);
	// And the sequence numbers 1000 packets in, at about the same time.
	scenario.init_seq = SeqNumber::new_truncate(SeqNumber::MAX - 1_000);
	scenario.drift_ppm = 100;
	let outcome = run(scenario);
	assert_eq!(outcome.lost, 0, "{outcome:?}");
	assert_eq!(outcome.released, 4_000);
}

/// A receiving application that stops reading fills the receive buffer until it has no room,
/// which holds the sender back; once the application reads again the stream recovers without
/// losing a message. The buffer holds the latency's worth of packets with room to spare, but
/// not the stall's on top, and the latency outlasts how long the stall holds the sender back,
/// so nothing arrives too late.
#[test]
fn a_full_receive_buffer_recovers() {
	let mut scenario = Scenario::new(8);
	// 500 packets a second: 750 in flight to the application, and 500 more while it stalls.
	scenario.messages = 3_000;
	scenario.pace = Duration::from_millis(2);
	scenario.latency = Duration::from_millis(1_500);
	scenario.recv_buffer = PacketCount(1_000);
	scenario.stall = Some((Duration::from_millis(2_000), Duration::from_millis(3_000)));
	let outcome = run(scenario);
	assert_eq!(
		outcome.min_buffer_available, 0,
		"the stall never filled the buffer: {outcome:?}"
	);
	assert_eq!(outcome.lost, 0, "{outcome:?}");
	assert_eq!(outcome.released, 3_000);
}

/// A loopback-fast link losing 5% each way, both sides starting from the 100 ms RTT a listener
/// guesses, as the live interop with libsrt runs: the first RTT sample replaces the guess, and
/// each retransmission's deadline follows the RTT learned since it was sent, so a loss whose NAK
/// or retransmission is lost too still recovers within the 200 ms latency.
#[test]
fn a_fast_link_recovers_despite_a_slow_rtt_guess() {
	for seed in [11, 12, 13] {
		let mut scenario = Scenario::new(seed);
		scenario.link = Link {
			delay: Normal::new(0.000_05, 0.000_01).unwrap(),
			loss: (0.05, 0.05),
			burst: (0.0, 1.0),
			duplicate: 0.0,
			bad: false,
		};
		scenario.messages = 3_000;
		scenario.pace = Duration::from_millis(1);
		scenario.latency = Duration::from_millis(200);
		scenario.rtt = Duration::from_millis(100);
		let outcome = run(scenario);
		assert_eq!(outcome.lost, 0, "{outcome:?}");
		assert!(outcome.receiver.rx_retransmit_data > 0, "nothing was retransmitted");
	}
}

/// A receiving application that stalls long enough that the sender drops more than a receive
/// buffer's worth of packets as too late, announcing nothing: the receiver resumes at the
/// sender's next packet instead of aborting, and counts every skipped message as dropped.
#[test]
fn a_stall_past_the_receive_buffer_resynchronizes() {
	let mut scenario = Scenario::new(14);
	// 500 packets a second fill the 256-packet buffer half a second in, and the sender gives up
	// on the packets it holds back a second after their send time, long before the 3 s stall ends.
	scenario.messages = 4_000;
	scenario.pace = Duration::from_millis(2);
	scenario.latency = Duration::from_millis(120);
	scenario.recv_buffer = PacketCount(256);
	scenario.stall = Some((Duration::from_millis(1_000), Duration::from_millis(4_000)));
	let outcome = run(scenario);
	assert!(outcome.lost > 256, "the sender dropped too little to skip: {outcome:?}");
	// Everything after the stall's backlog plays out: a closed receiver would release none of it.
	assert!(outcome.released > 2_000, "{outcome:?}");
	assert_eq!(outcome.released + outcome.lost, 4_000, "{outcome:?}");
}
