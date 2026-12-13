//! Model-checks ARQ: the sender's [`SendBuffer`] and the receiver's buffer and ACK history,
//! joined as `SenderContext` and `ReceiverContext` join them, over a network that delays,
//! reorders, loses, and duplicates packets, in a window that wraps the sequence numbers.

use std::{
	hash::{DefaultHasher, Hash, Hasher},
	ops::Range,
	panic::{AssertUnwindSafe, catch_unwind},
};

use klaw::{Disabled, Explore, Fair, Machine, Property};

use super::*;
use crate::protocol::{
	receiver::{DataPacketAction, Receiver},
	time::Rtt,
};

const TICK: Duration = Duration::from_millis(20);
const LATENCY: Duration = Duration::from_millis(60);
/// The last instant the application sends by.
const SENDING: Instant = Instant::from_elapsed(Duration::from_millis(40));
/// How long after its last packet the model runs: the latency, then retransmissions' time to
/// be released or dropped. A lost last packet waits out a retransmission timeout, which the
/// first RTT sample sets from a round trip of whole ticks: 40 ms at a tick's delay makes it
/// 40 + 4 × 20 + 2 × 10 = 140 ms, before the retransmission's and its ACK's round trips.
const SETTLING: Duration = Duration::from_millis(300);
/// Messages each direction holds in flight.
const IN_FLIGHT: usize = 3;

/// The first sequence number, so the window wraps.
const INIT_SEQ: u32 = SeqNumber::MAX - 1;

/// What travels from the sender to the receiver.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ToReceiver {
	Data(DataPacket),
	Ack2(FullAckSeqNumber),
	DropRequest(Range<SeqNumber>),
}

/// A message in flight.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct InFlight<T> {
	message: T,
	/// Ticks since it left.
	age: u8,
}

/// What travels from the receiver to the sender.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ToSender {
	Ack(Acknowledgement),
	Nak(CompressedLossList),
}

/// What the network and peer may do.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct Budget {
	/// Packets the application sends, each a message of its own.
	packets: u8,
	/// Ticks a message may stay in flight across: the network delivers within a bounded delay.
	delay: u8,
	losses: u8,
	duplicates: u8,
	/// Forged control packets: out of window ACKs, NAKs, and drop requests.
	forgeries: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Arq {
	budget: Budget,
	now: Instant,
	send: SendBuffer,
	receiver: Receiver,
	/// Packets the application sent, and when it sent the last.
	pushed: u8,
	last_push: Instant,
	forward: Vec<InFlight<ToReceiver>>,
	back: Vec<InFlight<ToSender>>,
	/// Each released message's first payload byte, the order the application sent it in.
	released: Vec<u8>,
	/// Packets the receiver gave up on as too late.
	dropped: u8,
	/// Whether the network lost a data packet's first send.
	lost_original: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Event {
	/// The application sends a packet.
	Push,
	/// Time passes to the driver's next wake, which runs the timers.
	Tick,
	Forward(usize),
	Back(usize),
	LoseForward(usize),
	LoseBack(usize),
	DuplicateForward(usize),
	DuplicateBack(usize),
	/// A forged control packet, by its index in [`Arq::forgeries`].
	Forge(usize),
}

impl Arq {
	fn new(budget: Budget) -> Self {
		let settings = ConnectionSettings {
			remote: ([127, 0, 0, 1], 2223).into(),
			remote_sockid: SocketId(2),
			local_sockid: SocketId(2),
			peer_last_seen: Instant::ZERO,
			peer_too_late_packet_drop: true,
			socket_start_time: Instant::ZERO,
			rtt: TICK,
			init_seq_num: SeqNumber::new_truncate(INIT_SEQ),
			max_payload_size: PacketSize(1316),
			max_recv_payload_size: PacketSize(1456),
			max_flow_size: PacketCount(u64::from(budget.packets)),
			send_tsbpd_latency: LATENCY,
			recv_tsbpd_latency: LATENCY,
			stream_id: None,
			bandwidth: Default::default(),
			recv_buffer_size: PacketCount(u64::from(budget.packets) + 1),
			send_buffer_size: PacketCount(u64::from(budget.packets)),
			statistics_interval: Duration::from_secs(10),
			peer_idle_timeout: Duration::from_secs(5),
			too_late_packet_drop: true,
		};
		Self {
			budget,
			now: Instant::ZERO,
			send: SendBuffer::new(&settings, None),
			receiver: Receiver::new(&settings, None),
			pushed: 0,
			last_push: Instant::ZERO,
			forward: Vec::new(),
			back: Vec::new(),
			released: Vec::new(),
			dropped: 0,
			lost_original: false,
		}
	}

	/// The packet the application sends next.
	fn packet(&self) -> DataPacket {
		let n = u32::from(self.pushed);
		DataPacket {
			seq_number: SeqNumber::new_truncate(INIT_SEQ) + n,
			message_loc: PacketLocation::ONLY,
			in_order_delivery: false,
			encryption: DataEncryption::None,
			retransmitted: false,
			message_number: MsgNumber::new_truncate(n),
			timestamp: TimeBase::new(Instant::ZERO).timestamp_from(self.now),
			dest_sockid: SocketId(2),
			payload: Bytes::copy_from_slice(&[self.pushed]),
		}
	}

	/// How far time runs: until the application sent everything, then until that settles.
	fn horizon(&self) -> Instant {
		match self.pushed < self.budget.packets {
			true => SENDING,
			false => self.last_push.saturating_add(SETTLING),
		}
	}

	/// Whether every packet was released or dropped at both ends.
	fn settled(&self) -> bool {
		self.pushed == self.budget.packets
			&& self.send.is_flushed()
			&& self.receiver.arq.is_drained()
			&& self.released.len() + usize::from(self.dropped) == usize::from(self.pushed)
	}

	/// The forged control packets the peer may send in this state: an ACK past what was sent,
	/// one behind the window, a NAK of half the sequence space, and a drop request of what
	/// the receiver waits for.
	fn forgeries(&self) -> [Result<ToReceiver, ToSender>; 4] {
		let next = SeqNumber::new_truncate(INIT_SEQ) + u32::from(self.pushed);
		let first = SeqNumber::new_truncate(INIT_SEQ);
		let stats = AckStatistics {
			rtt: Rtt::initial(TICK),
			buffer_available: u32::MAX,
			packet_receive_rate: None,
			estimated_link_capacity: None,
			data_receive_rate: None,
		};
		[
			Err(ToSender::Ack(Acknowledgement::Small(next + 1, stats))),
			Err(ToSender::Ack(Acknowledgement::Lite(first - 1))),
			Err(ToSender::Nak(
				CompressedLossList::try_from_range(next..next + SeqNumber::MAX_DIFF).expect("a range"),
			)),
			Ok(ToReceiver::DropRequest(first..next + 1)),
		]
	}

	/// Whether the network has room for what a step sends each way: a step that would send
	/// into a full direction waits.
	fn room(&self) -> (bool, bool) {
		(self.forward.len() < IN_FLIGHT, self.back.len() < IN_FLIGHT)
	}

	fn send_forward(&mut self, message: ToReceiver) {
		self.forward.push(InFlight { message, age: 0 });
	}

	fn send_back(&mut self, message: ToSender) {
		self.back.push(InFlight { message, age: 0 });
	}

	/// Whether a message has been in flight as long as the network keeps one.
	fn overdue(&self) -> bool {
		let delay = self.budget.delay;
		let forward = self.forward.iter().map(|m| m.age);
		forward.chain(self.back.iter().map(|m| m.age)).any(|age| age >= delay)
	}

	/// Puts each direction's messages in one order, a copy of one in flight adding nothing:
	/// any may arrive next, and the duplicate budget covers copies.
	fn canonicalize(&mut self) {
		fn key(message: &impl Hash) -> u64 {
			let mut hasher = DefaultHasher::new();
			message.hash(&mut hasher);
			hasher.finish()
		}
		self.forward.sort_by_cached_key(key);
		self.forward.dedup();
		self.back.sort_by_cached_key(key);
		self.back.dedup();
	}

	/// `Connection::check_timers` at `now`: the receiver's full ACK and NAK timers, then
	/// pacing, then the application takes what TSBPD releases. A timer whose message finds the
	/// network full waits for the next wake.
	fn wake(&mut self) {
		let now = self.now;
		if self.room().1
			&& let Some(ack) = self.receiver.arq.on_full_ack_event(now)
		{
			self.send_back(ToSender::Ack(ack));
		}
		if self.room().1
			&& let Some(nak) = self.receiver.arq.on_nak_event(now)
		{
			self.send_back(ToSender::Nak(nak));
		}
		while self.room().0 {
			let action = self.send.next_snd_actions(now, 1, None).next();
			match action {
				Some(
					SenderAction::Send(data, _) | SenderAction::RetransmitNak(data) | SenderAction::RetransmitRto(data),
				) => self.send_forward(ToReceiver::Data(data)),
				Some(SenderAction::Drop(..)) => {}
				Some(SenderAction::Close) => unreachable!("an unencrypted sender never closes"),
				Some(SenderAction::WaitForInput | SenderAction::WaitForAck) | None => break,
			}
		}
		loop {
			match self.receiver.arq.pop_next_message(now) {
				Ok(Some((_, message))) => self.released.push(message[0]),
				Ok(None) => break,
				Err(late) => {
					let count = late.too_late_packets.end - late.too_late_packets.start;
					self.dropped += u8::try_from(count).expect("at most the packets sent");
				}
			}
		}
	}

	/// `SenderContext::handle_ack_packet` and `handle_nak_packet`.
	fn sender_receives(&mut self, message: ToSender) {
		match message {
			ToSender::Ack(ack) => {
				let full_ack = ack.full_ack_seq_number();
				if self
					.send
					.update_largest_acked_seq_number(ack.ack_number(), full_ack, ack.rtt())
					.is_err()
				{
					return;
				}
				if let Some(stats) = ack.statistics() {
					self.send.apply_credit(ack.ack_number(), stats.buffer_available);
				}
				if let Some(full_ack) = full_ack {
					self.send_forward(ToReceiver::Ack2(full_ack));
				}
			}
			ToSender::Nak(nak) => {
				let dropped: Vec<_> = self
					.send
					.add_to_loss_list(nak)
					.filter(|(loss, _)| *loss == Loss::Dropped)
					.map(|(_, range)| range)
					.collect();
				for range in dropped {
					self.send_forward(ToReceiver::DropRequest(range));
				}
			}
		}
	}

	/// `ReceiverContext::handle_data_packet`, `handle_ack2_packet`, and `handle_drop_request`.
	fn receiver_receives(&mut self, message: ToReceiver) {
		let now = self.now;
		let arq = &mut self.receiver.arq;
		match message {
			ToReceiver::Data(data) => match arq.handle_data_packet(now, data) {
				Ok(DataPacketAction::ReceivedWithLoss(loss)) => self.send_back(ToSender::Nak(loss)),
				Ok(DataPacketAction::ReceivedWithLightAck { light_ack, .. }) => {
					self.send_back(ToSender::Ack(Acknowledgement::Lite(light_ack)))
				}
				Ok(DataPacketAction::Received { .. }) | Err(_) => {}
			},
			ToReceiver::Ack2(ack2) => drop(arq.handle_ack2_packet(now, ack2)),
			ToReceiver::DropRequest(range) => drop(arq.handle_drop_request(now, range)),
		}
	}
}

/// Runs `check`, a check that panics, naming `rule` if it does.
fn holds(rule: &'static str, check: impl FnOnce()) -> Result<(), &'static str> {
	catch_unwind(AssertUnwindSafe(check)).map_err(|_| rule)
}

impl Machine for Arq {
	type Event = Event;
	type Output = ();

	fn step(&mut self, event: Event, _: &mut Vec<()>) -> Result<(), Disabled> {
		use Event::*;
		let now = self.now;
		let (forward_room, back_room) = self.room();
		match event {
			Push if self.pushed < self.budget.packets => {
				let packet = self.packet();
				self.send
					.push_data(packet)
					.expect("the buffer holds every packet the model sends");
				self.pushed += 1;
				self.last_push = now;
			}
			// Once settled, nothing the timers do matters: what is in flight still arrives.
			Tick if now < self.horizon() && !self.settled() && !self.overdue() => {
				self.now = now.saturating_add(TICK);
				for message in &mut self.forward {
					message.age += 1;
				}
				for message in &mut self.back {
					message.age += 1;
				}
				self.wake();
			}
			Forward(i) if i < self.forward.len() && back_room => {
				let message = self.forward.remove(i).message;
				self.receiver_receives(message);
			}
			Back(i) if i < self.back.len() && forward_room => {
				let message = self.back.remove(i).message;
				self.sender_receives(message);
			}
			LoseForward(i) if i < self.forward.len() && self.budget.losses > 0 => {
				self.budget.losses -= 1;
				if let ToReceiver::Data(data) = self.forward.remove(i).message {
					self.lost_original |= !data.retransmitted;
				}
			}
			LoseBack(i) if i < self.back.len() && self.budget.losses > 0 => {
				self.budget.losses -= 1;
				self.back.remove(i);
			}
			DuplicateForward(i) if i < self.forward.len() && back_room && self.budget.duplicates > 0 => {
				self.budget.duplicates -= 1;
				let message = self.forward[i].message.clone();
				self.receiver_receives(message);
			}
			DuplicateBack(i) if i < self.back.len() && forward_room && self.budget.duplicates > 0 => {
				self.budget.duplicates -= 1;
				let message = self.back[i].message.clone();
				self.sender_receives(message);
			}
			Forge(i) if forward_room && back_room && self.budget.forgeries > 0 => {
				self.budget.forgeries -= 1;
				match self.forgeries().into_iter().nth(i).ok_or(Disabled)? {
					Ok(forward) => self.receiver_receives(forward),
					Err(back) => self.sender_receives(back),
				}
			}
			_ => return Err(Disabled),
		}
		self.canonicalize();
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		// Each buffer stays within its size, counts its bytes, and keeps its loss list and
		// timers on packets it holds.
		holds("SendBufferConsistent", || self.send.assert_bounded())?;
		holds("ReceiveBufferConsistent", || self.receiver.arq.assert_bounded())?;
		if !self.released.is_sorted_by(|a, b| a < b) {
			return Err("ReleasedInOrder");
		}
		Ok(())
	}
}

impl Explore for Arq {
	fn events(&self, out: &mut Vec<Event>) {
		use Event::*;
		out.extend([Push, Tick]);
		for i in 0..self.forward.len() {
			out.extend([Forward(i), LoseForward(i), DuplicateForward(i)]);
		}
		for i in 0..self.back.len() {
			out.extend([Back(i), LoseBack(i), DuplicateBack(i)]);
		}
		if self.budget.forgeries > 0 {
			out.extend((0..self.forgeries().len()).map(Forge));
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Class {
	Push,
	Tick,
	Forward,
	Back,
}

impl Fair for Arq {
	type Class = Class;

	fn fairness(&self, event: &Event) -> Option<Class> {
		Some(match event {
			Event::Push => Class::Push,
			Event::Tick => Class::Tick,
			Event::Forward(_) => Class::Forward,
			Event::Back(_) => Class::Back,
			_ => return None,
		})
	}

	fn strong(_: &Class) -> bool {
		false
	}
}

const MAX_STATES: usize = 500_000;

/// Checks every rule, and that every packet is eventually released or dropped at both ends.
fn check(budget: Budget) {
	let settles = [Property::eventually("Settles", Arq::settled)];
	let stats = klaw::checker(Arq::new(budget))
		.max_states(MAX_STATES)
		.live(&settles)
		.unwrap();
	assert!(stats.distinct > 1_000, "{stats:?}");
}

/// Whether some state of a model with `budget` reaches `goal`.
fn reaches(budget: Budget, goal: impl Fn(&Arq) -> bool) -> bool {
	klaw::checker(Arq::new(budget))
		.max_states(MAX_STATES)
		.find(|model, _| goal(model))
		.unwrap()
		.is_some()
}

/// A lost packet is recovered, by NAK or by timeout, or dropped once too late to release.
#[test]
fn arq_recovers_loss() {
	let budget = Budget {
		packets: 3,
		delay: 1,
		losses: 1,
		..Budget::default()
	};
	check(budget.clone());
	let all = |m: &Arq| m.released.len() == usize::from(m.budget.packets);
	assert!(reaches(budget.clone(), |m| m.lost_original && all(m)));
	assert!(reaches(budget, |m| m.dropped > 0));
}

/// A packet arriving twice is released once.
#[test]
fn arq_ignores_duplicates() {
	check(Budget {
		packets: 3,
		delay: 1,
		duplicates: 1,
		..Budget::default()
	});
}

/// Packets overtaking each other across ticks, through a loss.
#[test]
fn arq_reorders() {
	check(Budget {
		packets: 2,
		delay: 2,
		losses: 1,
		..Budget::default()
	});
}

/// A forged ACK, NAK, or drop request breaks no rule and panics nothing, though it may cost
/// the packets it names.
#[test]
fn arq_survives_forgeries() {
	let stats = klaw::checker(Arq::new(Budget {
		packets: 3,
		delay: 1,
		forgeries: 1,
		..Budget::default()
	}))
	.max_states(MAX_STATES)
	.check()
	.unwrap();
	assert!(stats.distinct > 1_000, "{stats:?}");
}
