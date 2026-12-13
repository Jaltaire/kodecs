use std::{cmp::max, collections::BinaryHeap, convert::TryFrom, net::SocketAddr, time::Duration};

use crate::Instant;
use rand::{
	RngExt,
	distr::{Bernoulli, Distribution},
	rngs::StdRng,
};
use rand_distr::Normal;
use tracing::{error, warn};

use crate::{
	connection::{Connection, ConnectionSettings, DuplexConnection, Input},
	options::*,
	packet::*,
	protocol::handshake::Handshake,
};

struct ScheduledInput(Instant, Input);

impl PartialEq for ScheduledInput {
	fn eq(&self, other: &Self) -> bool {
		self.0 == other.0
	}
}

impl Eq for ScheduledInput {}

impl PartialOrd for ScheduledInput {
	fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
		Some(self.cmp(other))
	}
}

impl Ord for ScheduledInput {
	fn cmp(&self, other: &Self) -> std::cmp::Ordering {
		self.0.cmp(&other.0).reverse() // reverse to make it a min-heap
	}
}

pub(super) fn input_data_simulation(start: Instant, count: usize, pace: Duration, peer: &mut PeerSimulator) {
	let count = u32::try_from(count).unwrap();
	for i in 1..=count {
		let t = start.saturating_add(pace * i);
		peer.schedule_input(t, Input::Data(Some((t, i.to_string().into()))));
	}
	peer.schedule_input(start.saturating_add(pace * (count + 1)), Input::Data(None));
}

pub(super) struct PeerSimulator {
	addr: SocketAddr,
	input: BinaryHeap<ScheduledInput>,
	/// Timer wakes in a row at the current instant, which a connection that makes no progress
	/// repeats forever.
	idle_wakes: (Instant, u32),
}

impl PeerSimulator {
	pub(super) fn new(addr: SocketAddr) -> PeerSimulator {
		PeerSimulator {
			addr,
			input: BinaryHeap::new(),
			idle_wakes: (Instant::ZERO, 0),
		}
	}

	pub(super) fn addr(&self) -> SocketAddr {
		self.addr
	}

	pub(super) fn schedule_input(&mut self, release_at: Instant, input: Input) {
		self.input.push(ScheduledInput(release_at, input));
	}

	pub(super) fn select_next_input(&mut self, now: Instant, next_timer: Instant) -> (Instant, Input) {
		if self.has_scheduled_input(next_timer) {
			self.idle_wakes = (now, 0);
			self.input.pop().map(|i| (max(now, i.0), i.1)).unwrap()
		} else {
			// Only a wake at the current instant can repeat without time moving on.
			let (at, wakes) = self.idle_wakes;
			let wakes = if next_timer <= now && at == now { wakes + 1 } else { 0 };
			assert!(wakes < 1000, "{} asks to wake at {now:?} without progress", self.addr);
			self.idle_wakes = (now, wakes);
			(next_timer, Input::Timer)
		}
	}

	fn has_scheduled_input(&self, now: Instant) -> bool {
		self.input.peek().map(|i| i.0).filter(|t| *t <= now).is_some()
	}
}

pub(super) struct NetworkSimulator {
	pub(super) sender: PeerSimulator,
	pub(super) receiver: PeerSimulator,
}

impl NetworkSimulator {
	pub(super) fn new(sender_addr: SocketAddr, receiver_addr: SocketAddr) -> NetworkSimulator {
		NetworkSimulator {
			sender: PeerSimulator::new(sender_addr),
			receiver: PeerSimulator::new(receiver_addr),
		}
	}

	pub(super) fn send(&mut self, release_at: Instant, (packet, to): (Packet, SocketAddr)) {
		let packet = wire(&packet);
		if to == self.sender.addr() {
			self.sender
				.schedule_input(release_at, Input::Packet(Ok((packet, self.receiver.addr()))));
		} else if to == self.receiver.addr() {
			self.receiver
				.schedule_input(release_at, Input::Packet(Ok((packet, self.sender.addr()))));
		} else {
			error!("Dropping {:?}", packet)
		}
	}

	pub(super) fn send_lossy(&mut self, sim: &mut RandomLossSimulation, now: Instant, packet: (Packet, SocketAddr)) {
		self.send(
			match sim.next_packet_schedule(now) {
				Some(time) => time,
				None => {
					warn!("Dropping {:?} to {}", packet.0, packet.1);
					return;
				}
			},
			packet,
		)
	}
}

/// The largest datagram, IP and UDP headers included, any packet may take: libsrt's default
/// and largest MSS.
pub(super) const MSS: usize = 1500;

/// The packet a peer parses from the datagram `packet` serializes to, which must fit the MSS
/// (a NAK's loss list included) and parse back as the same packet.
pub(super) fn wire(packet: &Packet) -> Packet {
	assert!(
		packet.wire_size() <= MSS,
		"{} bytes overflow the MSS: {packet:?}",
		packet.wire_size()
	);
	let mut bytes = Vec::new();
	packet.serialize(&mut bytes);
	let parsed = Packet::parse(&mut &bytes[..], false).expect("a serialized packet parses");
	assert_eq!(&parsed, packet, "the packet changed crossing the wire");
	parsed
}

/// A link that loses packets in bursts, as a two-state Gilbert-Elliott channel does, delays
/// each by its own draw so a later one can overtake an earlier one, and duplicates some.
pub(super) struct Link {
	/// One-way delay in seconds; its spread reorders packets.
	pub(super) delay: Normal<f64>,
	/// Loss probability in the good state and in the bad (burst) state.
	pub(super) loss: (f64, f64),
	/// Probability per packet of entering, and of leaving, the bad state.
	pub(super) burst: (f64, f64),
	/// Probability a delivered packet arrives twice.
	pub(super) duplicate: f64,
	pub(super) bad: bool,
}

impl Link {
	/// A link that delivers everything after a fixed `delay`.
	pub(super) fn clean(delay: Duration) -> Self {
		Self {
			delay: Normal::new(delay.as_secs_f64(), 0.0).unwrap(),
			loss: (0.0, 0.0),
			burst: (0.0, 1.0),
			duplicate: 0.0,
			bad: false,
		}
	}

	/// When each copy of a packet sent at `now` arrives: none if lost, two if duplicated.
	pub(super) fn transmit(&mut self, rng: &mut StdRng, now: Instant) -> Vec<Instant> {
		let (enter, leave) = self.burst;
		self.bad = if self.bad {
			!rng.random_bool(leave)
		} else {
			rng.random_bool(enter)
		};
		let loss = if self.bad { self.loss.1 } else { self.loss.0 };
		if rng.random_bool(loss) {
			return Vec::new();
		}
		let copies = if rng.random_bool(self.duplicate) { 2 } else { 1 };
		(0..copies)
			.map(|_| now.saturating_add(Duration::from_secs_f64(self.delay.sample(rng).abs())))
			.collect()
	}
}

pub(super) struct RandomLossSimulation {
	pub(super) rng: StdRng,
	pub(super) delay_dist: Normal<f64>,
	pub(super) drop_dist: Bernoulli,
}

impl RandomLossSimulation {
	pub(super) fn build(
		&mut self,
		start: Instant,
		latency: Duration,
		recv_buffer_size: PacketCount,
	) -> (NetworkSimulator, DuplexConnection, DuplexConnection) {
		let sender = self.new_connection_settings(start, latency);
		let receiver = ConnectionSettings {
			remote: (sender.remote.ip(), sender.remote.port().wrapping_add(1)).into(),
			remote_sockid: sender.local_sockid,
			local_sockid: sender.remote_sockid,
			init_seq_num: sender.init_seq_num,
			recv_buffer_size,
			..sender.clone()
		};

		let network = NetworkSimulator::new(receiver.remote, sender.remote);
		let sender = DuplexConnection::new(Connection {
			settings: sender,
			cipher: None,
			handshake: Handshake::Connector,
		});
		let receiver = DuplexConnection::new(Connection {
			settings: receiver,
			cipher: None,
			handshake: Handshake::Connector,
		});

		(network, sender, receiver)
	}

	pub(super) fn next_packet_schedule(&mut self, now: Instant) -> Option<Instant> {
		if !self.drop_dist.sample(&mut self.rng) {
			Some(now.saturating_add(Duration::from_secs_f64(self.delay_dist.sample(&mut self.rng).abs())))
		} else {
			None
		}
	}

	fn new_connection_settings(&mut self, start: Instant, latency: Duration) -> ConnectionSettings {
		ConnectionSettings {
			remote: ([127, 0, 0, 1], self.rng.random()).into(),
			remote_sockid: self.rng.random(),
			local_sockid: self.rng.random(),
			peer_last_seen: start,
			peer_too_late_packet_drop: true,
			socket_start_time: start,
			rtt: Duration::default(),
			init_seq_num: self.rng.random(),
			max_payload_size: PacketSize(1316),
			max_recv_payload_size: PacketSize(1456),
			max_flow_size: PacketCount(8192),
			send_tsbpd_latency: latency,
			recv_tsbpd_latency: latency,
			stream_id: None,
			bandwidth: Default::default(),
			recv_buffer_size: PacketCount(8192),
			send_buffer_size: PacketCount(8192),
			statistics_interval: Duration::from_secs(1),
			peer_idle_timeout: Duration::from_secs(5),
			too_late_packet_drop: true,
		}
	}
}
