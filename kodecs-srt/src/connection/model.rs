//! Replays every bounded history of a real caller and listener [`DuplexConnection`] pair,
//! opened by a real encrypted handshake: media sent, datagrams in each direction delivered,
//! lost, duplicated, or reordered, coarse timer ticks, and either side ending its stream.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};

use klaw::{Disabled, History};
use rand::{SeedableRng, rngs::StdRng};

use crate::{
	listener::{self, AccessControlResponse, MultiplexListener, NextInputContext},
	options::{KeySize, PacketCount},
	protocol::pending_connection::connect::{ConclusionStep, Connect, InductionStep},
	settings::{ConnInitSettings, KeyMaterialRefreshSettings, KeySettings},
};

use super::*;

const CALLER: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 8765);
const LISTENER: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 2000);
const LATENCY: Duration = Duration::from_millis(20);
/// Coarser than the latency, so a tick can release what arrived a tick before.
const TICK: Duration = Duration::from_millis(25);
/// Every history this long, about 70,000 of them, takes half a second unoptimized; the
/// longest witness takes six events.
const DEPTH: usize = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
	Caller,
	Listener,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// The caller's application sends the next message.
	Send,
	/// That side's application ends its data stream.
	Close(Side),
	/// The oldest datagram that side sent arrives.
	Deliver(Side),
	/// The oldest datagram that side sent arrives, and a copy stays in flight.
	Duplicate(Side),
	/// The oldest datagram that side sent is lost.
	Lose(Side),
	/// The two oldest datagrams that side sent swap places.
	Swap(Side),
	/// [`TICK`] passes and both sides' timers run.
	Tick,
}

/// What both handshakes produced, from which each replay opens its own pair.
struct Opened {
	caller: (ConnectionSettings, Option<CipherSettings>, Handshake),
	listener: (ConnectionSettings, Option<CipherSettings>, Handshake),
}

/// The settings both sides start from: tiny buffers, and keys refreshed every two packets.
fn settings(direction: MediaDirection) -> ConnInitSettings {
	ConnInitSettings {
		send_latency: LATENCY,
		recv_latency: LATENCY,
		send_buffer_size: PacketCount(2),
		recv_buffer_size: PacketCount(4),
		key_settings: Some(KeySettings {
			direction,
			key_size: KeySize::AES128,
			passphrase: "model passphrase".to_string().try_into().unwrap(),
		}),
		key_refresh: KeyMaterialRefreshSettings::new(2, 1).unwrap(),
		..ConnInitSettings::default()
	}
}

/// Run a real caller's handshake against a real listener over a lossless network.
fn handshake() -> Opened {
	let mut listener = MultiplexListener::new(
		Instant::ZERO,
		LISTENER,
		settings(MediaDirection::Receive),
		&mut StdRng::seed_from_u64(1),
	);
	let connect = Connect::new(
		LISTENER,
		CALLER.ip(),
		settings(MediaDirection::Send),
		None,
		&mut StdRng::seed_from_u64(2),
	);
	let now = Instant::ZERO;
	// Feed the listener a datagram and return its reply and the connection it opened.
	let mut listen = |packet: Packet| {
		let mut input = listener::Input::Packet(Ok((packet, CALLER)));
		let (mut reply, mut opened) = (None, None);
		loop {
			let action = listener.handle_input(now, input);
			let next = NextInputContext::for_action(&action);
			match action {
				listener::Action::SendPacket((packet, _)) => reply = Some(packet),
				listener::Action::RequestAccess(id, _) => {
					input = listener::Input::AccessResponse(Some((id, AccessControlResponse::Accepted(None))));
					continue;
				}
				listener::Action::OpenConnection(_, open) => {
					let (packet, connection) = *open;
					reply = packet.map(|(packet, _)| packet);
					opened = Some(connection);
				}
				listener::Action::WaitForInput => return (reply.expect("the listener answers"), opened),
				action => panic!("unexpected {action:?}"),
			}
			input = next.input_from(Ok::<(), ()>(()));
		}
	};
	let (connect, (induction, _)) = connect.start();
	let (answer, _) = listen(induction);
	let InductionStep::Concluding(connect, (conclusion, _)) = connect.handle_packet(Ok((answer, LISTENER)), now) else {
		panic!("the induction concludes");
	};
	let (answer, listener) = listen(conclusion);
	let ConclusionStep::Connected(caller) = connect.handle_packet(Ok((answer, LISTENER)), now) else {
		panic!("the caller connects");
	};
	let listener = listener.expect("the listener opens");
	let parts = |c: Connection| (c.settings, c.cipher, c.handshake);
	Opened {
		caller: parts(caller),
		listener: parts(listener),
	}
}

/// One side, as a driver runs it.
struct Peer {
	connection: DuplexConnection,
	/// Datagrams it sent, oldest first, not yet arrived or lost.
	flight: VecDeque<Packet>,
	/// Whether its driver got [`Action::Close`].
	closed: bool,
	data_closed: bool,
	/// The messages it released, in order.
	released: Vec<u8>,
}

impl Peer {
	fn new((settings, cipher, handshake): &(ConnectionSettings, Option<CipherSettings>, Handshake)) -> Self {
		Self {
			connection: DuplexConnection::new(Connection {
				settings: settings.clone(),
				cipher: cipher.clone(),
				handshake: handshake.clone(),
			}),
			flight: VecDeque::new(),
			closed: false,
			data_closed: false,
			released: Vec::new(),
		}
	}

	/// Run the connection from `input` until it waits or closes, as a driver whose every
	/// action succeeds. Returns the rule it broke.
	fn drive(&mut self, now: Instant, mut input: Input) -> Result<(), &'static str> {
		if self.closed {
			// A closed connection stays closed, however its driver prods it.
			return match self.connection.handle_input(now, input) {
				Action::Close => Ok(()),
				_ => Err("CloseIsFinal"),
			};
		}
		loop {
			input = match self.connection.handle_input(now, input) {
				Action::SendPacket((packet, _)) => {
					self.flight.push_back(packet);
					Input::PacketSent
				}
				Action::ReleaseData((_, payload)) => {
					// Every send writes eight copies of its ordinal, so anything else was assembled
					// from the wrong bytes.
					let [ordinal, rest @ ..] = &payload[..] else {
						return Err("MessageIntact");
					};
					if rest.len() != 7 || rest.iter().any(|byte| byte != ordinal) {
						return Err("MessageIntact");
					}
					self.released.push(*ordinal);
					Input::DataReleased
				}
				Action::UpdateStatistics(_) => Input::StatisticsUpdated,
				Action::WaitForData(_) => return Ok(()),
				Action::Close => {
					self.closed = true;
					return Ok(());
				}
			};
		}
	}
}

/// A replayed history.
struct Run {
	now: Instant,
	caller: Peer,
	listener: Peer,
	/// The messages the caller's application sent.
	sent: u8,
	/// The media the listener received, by sequence number.
	arrived: Vec<SeqNumber>,
	/// Media lost before any copy of it arrived, by sequence number.
	lost: Vec<SeqNumber>,
	/// Whether the caller retransmitted lost media to the listener.
	repaired: bool,
	/// Whether the listener's answer to a key refresh reached the caller.
	refresh_answered: bool,
	/// The first rule a step broke.
	broken: Option<&'static str>,
}

impl Run {
	fn peer(&mut self, side: Side) -> &mut Peer {
		match side {
			Side::Caller => &mut self.caller,
			Side::Listener => &mut self.listener,
		}
	}

	fn step(&mut self, event: Event) -> Result<Result<(), &'static str>, Disabled> {
		let now = self.now;
		Ok(match event {
			Event::Send if !self.caller.data_closed && !self.caller.closed => {
				let message = Bytes::copy_from_slice(&[self.sent; 8]);
				self.sent += 1;
				self.caller.drive(now, Input::Data(Some((now, message))))
			}
			Event::Close(side) if !self.peer(side).data_closed && !self.peer(side).closed => {
				let peer = self.peer(side);
				peer.data_closed = true;
				peer.drive(now, Input::Data(None))
			}
			Event::Deliver(from) | Event::Duplicate(from) | Event::Lose(from) if !self.peer(from).flight.is_empty() => {
				let flight = &mut self.peer(from).flight;
				let packet = match event {
					Event::Duplicate(_) => flight[0].clone(),
					_ => flight.pop_front().expect("in flight"),
				};
				if let Packet::Data(data) = &packet {
					match event {
						Event::Lose(_) if !self.arrived.contains(&data.seq_number) => self.lost.push(data.seq_number),
						Event::Lose(_) => {}
						_ => {
							self.repaired |= self.lost.contains(&data.seq_number);
							self.arrived.push(data.seq_number);
						}
					}
				}
				if let Event::Lose(_) = event {
					return Ok(Ok(()));
				}
				self.refresh_answered |= matches!(
					packet.control().map(|c| &c.control_type),
					Some(ControlTypes::Srt(SrtControlPacket::KeyRefreshResponse(_)))
				);
				let (to, source) = match from {
					Side::Caller => (Side::Listener, CALLER),
					Side::Listener => (Side::Caller, LISTENER),
				};
				self.peer(to).drive(now, Input::Packet(Ok((packet, source))))
			}
			Event::Swap(side) if self.peer(side).flight.len() >= 2 => {
				self.peer(side).flight.swap(0, 1);
				Ok(())
			}
			Event::Tick => {
				self.now = now.saturating_add(TICK);
				let now = self.now;
				self.caller
					.drive(now, Input::Timer)
					.and(self.listener.drive(now, Input::Timer))
			}
			_ => return Err(Disabled),
		})
	}

	/// Apply `event`, recording a broken rule or a panic.
	fn apply(&mut self, event: Event) -> Result<(), Disabled> {
		let stepped = catch_unwind(AssertUnwindSafe(|| self.step(event)));
		let rule = match stepped {
			Ok(stepped) => stepped?.err(),
			Err(_) => Some("NoPanic"),
		};
		if let Some(rule) = rule {
			self.broken.get_or_insert(rule);
		}
		Ok(())
	}
}

struct Link {
	opened: Opened,
}

impl History for Link {
	type Event = Event;
	type Observation = Run;

	fn events(&self, _: &[Event], out: &mut Vec<Event>) {
		out.push(Event::Send);
		for side in [Side::Caller, Side::Listener] {
			out.extend([
				Event::Close(side),
				Event::Deliver(side),
				Event::Duplicate(side),
				Event::Lose(side),
				Event::Swap(side),
			]);
		}
		out.push(Event::Tick);
	}

	fn replay(&self, history: &[Event]) -> Result<Run, Disabled> {
		let mut run = Run {
			now: Instant::ZERO,
			caller: Peer::new(&self.opened.caller),
			listener: Peer::new(&self.opened.listener),
			sent: 0,
			arrived: Vec::new(),
			lost: Vec::new(),
			repaired: false,
			refresh_answered: false,
			broken: None,
		};
		for event in history {
			// Once a rule breaks, the rest of the history only extends a reported failure.
			if run.broken.is_some() {
				break;
			}
			run.apply(*event)?;
		}
		Ok(run)
	}

	fn invariant(&self, run: &Run) -> Result<(), &'static str> {
		if let Some(rule) = run.broken {
			return Err(rule);
		}
		// klaw checks every accepted prefix, so this sees the buffers after each event.
		let bounded = catch_unwind(AssertUnwindSafe(|| {
			run.caller.connection.assert_bounded();
			run.listener.connection.assert_bounded();
		}));
		if bounded.is_err() {
			return Err("Bounded");
		}
		// What the listener releases is what the caller sent, each message once and in order.
		if !run.listener.released.windows(2).all(|pair| pair[0] < pair[1])
			|| run.listener.released.last().is_some_and(|last| *last >= run.sent)
		{
			return Err("ReleasesInOrder");
		}
		// Media is encrypted in the caller's direction only.
		if !run.caller.released.is_empty() {
			return Err("CallerReleasesNothing");
		}
		Ok(())
	}

	fn quiet(&self, _: &Run) -> Result<(), &'static str> {
		// Time can always pass.
		Err("TickAlwaysEnabled")
	}
}

/// Every bounded history keeps both buffers bounded, panics nowhere, releases the caller's
/// messages once each and in order, and leaves a closed connection closed.
#[test]
fn link() {
	let link = Link { opened: handshake() };
	let initial_keys = Peer::new(&link.opened.caller).connection.stream_keys().cloned();
	let coverage = klaw::history(link, DEPTH)
		.cover("released", |_, run| !run.listener.released.is_empty())
		.cover("repaired", |_, run| run.repaired)
		.cover("refreshed", |_, run| {
			run.caller.connection.stream_keys().cloned() != initial_keys
		})
		.cover("refresh answered", |_, run| run.refresh_answered)
		.cover("closed", |_, run| run.caller.closed && run.listener.closed)
		.check()
		.unwrap();
	assert!(coverage.stats.distinct > 50_000, "{:?}", coverage.stats);
}
