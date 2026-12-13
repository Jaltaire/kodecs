//! Model-checks [`ConnectionStatus`] across every interleaving of the events that close a
//! connection, driven as `Connection::check_timers` and `Connection::next_timer` drive it.

use klaw::{Disabled, Explore, Fair, Machine, Property};

use super::*;

const FLUSH: Duration = Duration::from_secs(2);
const RECEIVE: Duration = Duration::from_secs(3);
/// The last instant an event may happen at; deadlines run past it.
const HORIZON: Instant = Instant::from_elapsed(Duration::from_secs(4));
const SOCKET: SocketId = SocketId(1);

/// A connection's status and what it waits for, with the deadlines it armed.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Shutdown {
	/// Whether the application may stop reading and the peer stop acknowledging forever, so
	/// only deadlines end the drains.
	stalls: bool,
	status: ConnectionStatus,
	now: Instant,
	/// Whether the data stream closed: the application sends no more.
	data_closed: bool,
	/// Whether the socket closed: no more packets arrive.
	socket_closed: bool,
	peer_idle: bool,
	send_flushed: bool,
	receive_drained: bool,
	output_empty: bool,
	/// Whether our SHUTDOWN waits in the output queue.
	shutdown_queued: bool,
	/// Whether the peer has our SHUTDOWN, on which it stops sending.
	shutdown_sent: bool,
	/// The deadline the sender's drain first armed.
	sender_deadline: Option<Instant>,
	/// The deadline the receiver's drain first armed.
	receiver_deadline: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Event {
	/// The application ends its data stream.
	CloseData,
	/// The application sends media.
	Send,
	/// The peer's SHUTDOWN arrives.
	ShutdownPacket,
	/// The socket fails.
	CloseSocket,
	/// The peer idle timer expires.
	PeerIdle,
	/// The peer's media arrives.
	Receive,
	/// The sender gets everything it holds acknowledged, its packets queued for the driver.
	Flush,
	/// The receiver releases or drops everything it holds.
	Drain,
	/// The driver sends every queued packet.
	Transmit,
	/// A second passes before the next event.
	Advance,
	/// The driver wakes at the connection's next timer.
	Wake,
}

impl Shutdown {
	fn new(stalls: bool) -> Self {
		Self {
			stalls,
			status: ConnectionStatus::with_timeouts(FLUSH, RECEIVE),
			now: Instant::ZERO,
			data_closed: false,
			socket_closed: false,
			peer_idle: false,
			send_flushed: true,
			receive_drained: true,
			output_empty: true,
			shutdown_queued: false,
			shutdown_sent: false,
			sender_deadline: None,
			receiver_deadline: None,
		}
	}

	/// Whether the network still feeds the connection, as `Connection::handle_packet_input`
	/// and `handle_data_input` take it.
	fn takes_input(&self) -> bool {
		self.status.is_open() && self.status.local_drain_deadline().is_none()
	}

	/// The status's part of `Connection::next_timer`.
	fn wake(&self) -> Option<Instant> {
		if self.status.is_closed() {
			return None;
		}
		if let Some(deadline) = self.status.local_drain_deadline() {
			return Some(if self.receive_drained { self.now } else { deadline });
		}
		self.status
			.next_check(self.now, self.send_flushed, self.receive_drained, self.output_empty)
	}

	/// The status's part of `Connection::check_timers`.
	fn poll(&mut self) {
		if self.status.is_closed() {
			return;
		}
		if self.status.local_drain_deadline().is_some() {
			self.status
				.check_receive_close_timeout(self.now, self.receive_drained, SOCKET);
			return;
		}
		self.status
			.check_receive_close_timeout(self.now, self.receive_drained, SOCKET);
		if self
			.status
			.check_sender_shutdown(self.now, self.send_flushed, self.receive_drained, self.output_empty)
		{
			self.output_empty = false;
			self.shutdown_queued = true;
		}
	}

	fn record(&mut self) {
		self.sender_deadline = self.sender_deadline.or(self.status.sender_deadline());
		if let ReceiverStatus::Drain(deadline) = self.status.receiver {
			self.receiver_deadline.get_or_insert(deadline);
		}
	}

	/// Whether either direction started closing.
	fn closing(&self) -> bool {
		!matches!(self.status.sender, SenderStatus::Open(_)) || !matches!(self.status.receiver, ReceiverStatus::Open(_))
	}

	fn sender_draining(&self) -> bool {
		matches!(self.status.sender, SenderStatus::Shutdown(_) | SenderStatus::Drain(_))
	}

	fn receiver_draining(&self) -> bool {
		matches!(self.status.receiver, ReceiverStatus::Drain(_))
	}
}

impl Machine for Shutdown {
	type Event = Event;
	type Output = ();

	fn step(&mut self, event: Event, _: &mut Vec<()>) -> Result<(), Disabled> {
		use Event::*;
		let now = self.now;
		match event {
			CloseData if self.takes_input() && !self.data_closed => {
				self.data_closed = true;
				self.status.on_data_stream_closed(now);
			}
			Send if self.takes_input() && !self.data_closed && self.send_flushed => self.send_flushed = false,
			ShutdownPacket if self.takes_input() && !self.socket_closed => {
				self.status.handle_shutdown_packet(now, SOCKET)
			}
			CloseSocket if self.takes_input() && !self.socket_closed => {
				self.socket_closed = true;
				self.status.on_socket_closed(now);
			}
			PeerIdle if self.takes_input() && !self.peer_idle => {
				self.peer_idle = true;
				// `Output::shutdown` replaces the queue with a SHUTDOWN.
				self.output_empty = false;
				self.shutdown_queued = true;
				self.status.peer_idle(now);
			}
			// Each packet may queue an ACK or NAK.
			Receive
				if self.takes_input()
					&& !self.socket_closed
					&& !self.shutdown_sent
					&& (self.receive_drained || self.output_empty) =>
			{
				self.receive_drained = false;
				self.output_empty = false;
			}
			Flush if self.status.is_open() && !self.send_flushed => {
				self.send_flushed = true;
				self.output_empty = false;
			}
			Drain if self.status.is_open() && !self.receive_drained => self.receive_drained = true,
			Transmit if self.status.is_open() && !self.output_empty => {
				self.output_empty = true;
				self.shutdown_sent |= self.shutdown_queued;
			}
			Advance if self.status.is_open() && now < HORIZON => self.now = now.saturating_add(Duration::from_secs(1)),
			// A deadline still due after a poll, such as the sender's drain passing as its
			// shutdown does, wakes the driver at once.
			Wake => match self.wake() {
				Some(wake) if wake >= now => self.now = wake,
				_ => return Err(Disabled),
			},
			_ => return Err(Disabled),
		}
		// An event can arm a deadline that the poll after it passes.
		self.record();
		self.poll();
		self.record();
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.peer_idle && self.status.sender != SenderStatus::Closed {
			return Err("PeerIdleClosesSender");
		}
		// A driver that wakes at once to find nothing to do spins.
		if self.wake().is_some_and(|wake| wake <= self.now) {
			let mut polled = self.clone();
			polled.poll();
			if polled.status == self.status {
				return Err("NoSpin");
			}
		}
		Ok(())
	}
}

impl Explore for Shutdown {
	fn events(&self, out: &mut Vec<Event>) {
		use Event::*;
		out.extend([
			CloseData,
			Send,
			ShutdownPacket,
			CloseSocket,
			PeerIdle,
			Receive,
			Flush,
			Drain,
			Transmit,
			Advance,
			Wake,
		]);
	}

	fn transition(&self, event: &Event, next: &Self, _: &[()]) -> Result<(), &'static str> {
		use Event::*;
		if matches!(event, CloseData | ShutdownPacket | CloseSocket | PeerIdle)
			&& !next.closing()
			&& !next.status.is_closed()
		{
			return Err("CloseInputIgnored");
		}
		if self.status.is_closed() || next.status.is_open() {
			return Ok(());
		}
		match next.receiver_deadline {
			// The receiver drains: what it holds is released, or its deadline passed.
			Some(deadline) => {
				if !next.receive_drained && next.now < deadline {
					return Err("ReceiverDrainKeepsMedia");
				}
			}
			// Only the sender's drain closes the link, once it flushed or its deadline passed,
			// and the receiver released what it holds.
			None => {
				let Some(deadline) = next.sender_deadline else {
					return Err("ClosedWithoutShutdown");
				};
				if !(next.send_flushed && next.output_empty || next.now >= deadline) {
					return Err("SenderDrainKeepsMedia");
				}
				if !next.receive_drained {
					return Err("SenderCloseDropsReceived");
				}
			}
		}
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		match self.status.is_closed() {
			true => Ok(()),
			false => Err("Deadlock"),
		}
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Class {
	Flush,
	Drain,
	Transmit,
	Wake,
}

impl Fair for Shutdown {
	type Class = Class;

	fn fairness(&self, event: &Event) -> Option<Class> {
		match event {
			Event::Flush | Event::Drain if self.stalls => None,
			Event::Flush => Some(Class::Flush),
			Event::Drain => Some(Class::Drain),
			Event::Transmit => Some(Class::Transmit),
			Event::Wake => Some(Class::Wake),
			_ => None,
		}
	}

	fn strong(_: &Class) -> bool {
		false
	}
}

const MAX_STATES: usize = 200_000;

/// With an application that keeps reading, closing either direction closes the link.
#[test]
fn shutdown_closes() {
	let closes = [Property::leads_to(
		"ClosingCloses",
		Shutdown::closing,
		|model: &Shutdown| model.status.is_closed(),
	)];
	let stats = klaw::checker(Shutdown::new(false))
		.max_states(MAX_STATES)
		.live(&closes)
		.unwrap();
	assert!(stats.distinct > 1_000, "{stats:?}");
}

/// Whatever the application and peer do, each drain ends by its deadline.
#[test]
fn shutdown_drains_end_on_stalled_application() {
	let ends = [
		// The receiver's drain may close the link first, leaving the sender's as it was.
		Property::leads_to("SenderDrainEnds", Shutdown::sender_draining, |model: &Shutdown| {
			model.status.sender == SenderStatus::Closed || model.status.is_closed()
		}),
		Property::leads_to(
			"ReceiverDrainCloses",
			Shutdown::receiver_draining,
			|model: &Shutdown| model.status.is_closed(),
		),
	];
	klaw::checker(Shutdown::new(true))
		.max_states(MAX_STATES)
		.live(&ends)
		.unwrap();
}

/// The model reaches each way a connection closes.
#[test]
fn shutdown_reaches_each_close() {
	let witness = |goal: fn(&Shutdown) -> bool| {
		klaw::checker(Shutdown::new(false))
			.max_states(MAX_STATES)
			.find(|model, _| goal(model))
			.unwrap()
			.is_some()
	};
	// The sender drains its media, then closes the link.
	assert!(witness(|m| m.status.is_closed()
		&& m.receiver_deadline.is_none()
		&& m.send_flushed));
	// The sender's drain deadline passes with media still unacknowledged.
	assert!(witness(|m| m.status.is_closed()
		&& m.receiver_deadline.is_none()
		&& !m.send_flushed));
	// The receiver releases what it holds after the peer's SHUTDOWN.
	assert!(witness(|m| m.status.is_closed()
		&& !m.socket_closed
		&& !m.peer_idle
		&& m.receiver_deadline.is_some()));
	// The receiver's drain deadline passes with media still held, after the peer went idle.
	assert!(witness(|m| m.status.is_closed() && m.peer_idle && !m.receive_drained));
}
