//! Replays every bounded history of a real [`MultiplexListener`] and the [`Connect`] callers
//! dialing it from one address: inductions, conclusions delivered late, again, or never, a
//! caller restarting with a new identity, SYN-cookie bucket ticks, and the driver's access
//! verdicts in any order.

use std::panic::{AssertUnwindSafe, catch_unwind};

use klaw::{Disabled, History};
use rand::{SeedableRng, rngs::StdRng};

use crate::protocol::pending_connection::connect::{
	ConclusionStep, ConclusionWait, Connect, InductionStep, InductionWait,
};

use super::*;

const LISTENER: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 2000);
const CALLER: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 8765);
/// Half a cookie bucket, so two ticks rotate the bucket and every tick outlasts the idle timeout.
const TICK: Duration = Duration::from_secs(30);
/// The callers that dial from [`CALLER`], each a restart of the one before.
const CALLERS: usize = 2;
/// The access requests the driver may answer: each caller's, and one readmitted after a drop.
const REQUESTS: usize = 3;
/// Every history this long, about 40,000 of them, takes under a second unoptimized; the
/// longest witness takes six events.
const DEPTH: usize = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
	Accept,
	Reject,
	Drop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// Caller `c`'s induction reaches the listener, and the answer reaches the live caller. The
	/// first induction of a later caller restarts the process at the same address; later ones
	/// are copies arriving again, whatever phase the caller is in or whether it restarted.
	Induce(usize),
	/// The `k`th conclusion sent reaches the listener, however long ago it was sent and however
	/// often it arrived before, and the answer reaches the live caller.
	Conclude(usize),
	/// The driver answers the `k`th access request.
	Verdict(usize, Verdict),
	/// Half a cookie bucket passes and the listener's timer fires.
	Tick,
}

/// Where a caller's handshake stands.
#[expect(clippy::large_enum_variant, reason = "a test")]
enum Dial {
	Induction(Connect<InductionWait>),
	Conclusion(Connect<ConclusionWait>),
	Open,
	Rejected,
	Failed,
}

/// One caller process and its handshake identity.
struct Caller {
	identity: super::Caller,
	/// The induction it sent, which may arrive again at any time.
	induction: Packet,
	dial: Dial,
}

/// A replayed history: the listener, its callers, and what the driver saw.
struct Run {
	listener: MultiplexListener,
	now: Instant,
	callers: Vec<Caller>,
	/// Each conclusion a caller sent, which caller sent it, and when its cookie was minted.
	conclusions: Vec<(usize, Packet, Instant)>,
	/// Each access request, which caller it asks about, and whether the driver answered it.
	requests: Vec<(SessionId, usize, bool)>,
	/// Which callers the driver accepted.
	accepted: [bool; CALLERS],
	/// Which callers the driver rejected or dropped.
	denied: [bool; CALLERS],
	/// Which callers the listener installed a connection for.
	opened: [bool; CALLERS],
	/// Which callers the listener refused.
	refused: [bool; CALLERS],
	/// For each caller the listener answered, a packet it may still send, which must reach the
	/// caller's session: a refused caller's conclusion, or a keepalive to an opened one's socket.
	probes: Vec<(usize, Packet)>,
	/// Whether the listener admitted a conclusion whose cookie was minted in the bucket before.
	previous_bucket_admitted: bool,
	/// Whether the listener ignored a conclusion whose cookie had expired.
	expired_cookie_ignored: bool,
	/// Whether the listener admitted a conclusion from a caller after answering a later one.
	late_admitted: bool,
	/// The first rule a step broke.
	broken: Option<&'static str>,
}

impl Run {
	fn new() -> Self {
		Self {
			listener: MultiplexListener::new(
				Instant::ZERO,
				LISTENER,
				ConnInitSettings::default(),
				&mut StdRng::seed_from_u64(1),
			),
			now: Instant::ZERO,
			callers: Vec::new(),
			conclusions: Vec::new(),
			requests: Vec::new(),
			accepted: [false; CALLERS],
			denied: [false; CALLERS],
			previous_bucket_admitted: false,
			expired_cookie_ignored: false,
			opened: [false; CALLERS],
			refused: [false; CALLERS],
			probes: Vec::new(),
			late_admitted: false,
			broken: None,
		}
	}

	fn break_rule(&mut self, rule: &'static str) {
		self.broken.get_or_insert(rule);
	}

	/// Whether the listener answered this caller, after which it never asks about it again.
	fn answered(&self, caller: usize) -> bool {
		self.opened[caller] || self.refused[caller]
	}

	/// The caller with this identity.
	fn caller(&self, identity: super::Caller) -> usize {
		self.callers
			.iter()
			.position(|caller| caller.identity == identity)
			.expect("only the model's callers conclude")
	}

	/// The listener's sessions at [`CALLER`].
	fn sessions(&self) -> impl Iterator<Item = &Session> {
		self.listener
			.callers
			.get(&CALLER)
			.into_iter()
			.flatten()
			.filter_map(|slot| match slot {
				Slot::Live(session) => Some(session),
				Slot::Retired(..) => None,
			})
	}

	/// The caller of the listener's session at [`CALLER`] with this id, if it is still there.
	fn owner(&self, id: SessionId) -> Option<usize> {
		let session = self.sessions().find(|s| s.id == id)?;
		Some(self.caller(session.caller))
	}

	/// The session each answered caller other than `sender` reaches, by the probe that does.
	fn held(&mut self, sender: usize) -> Vec<(SessionId, Packet)> {
		let probes: Vec<_> = self.probes.iter().filter(|(c, _)| *c != sender).cloned().collect();
		probes
			.into_iter()
			.filter_map(|(_, probe)| Some((self.listener.route(CALLER, &probe)?.id, probe)))
			.collect()
	}

	fn step(&mut self, event: Event) -> Result<(), Disabled> {
		match event {
			Event::Induce(c) if c == self.callers.len() => {
				let connect = Connect::new(
					LISTENER,
					CALLER.ip(),
					ConnInitSettings::default(),
					None,
					&mut StdRng::seed_from_u64(10 + c as u64),
				);
				let identity = (connect.local_sockid, connect.starting_send_seqnum);
				let (connect, (induction, _)) = connect.start();
				self.callers.push(Caller {
					identity,
					induction: induction.clone(),
					dial: Dial::Induction(connect),
				});
				self.deliver(induction);
			}
			Event::Induce(c) if c < self.callers.len() => self.deliver(self.callers[c].induction.clone()),
			Event::Conclude(k) if k < self.conclusions.len() => {
				let (sender, conclusion, minted) = self.conclusions[k].clone();
				let held = self.held(sender);
				let late = (sender + 1..self.callers.len()).any(|newer| self.answered(newer));
				let requests = self.requests.len();
				// With nothing remembered at the address, only the cookie can refuse it.
				let unknown = !self.listener.callers.contains_key(&CALLER);
				self.deliver(conclusion);
				let admitted = self.requests.len() > requests;
				let age = self.listener.bucket(self.now) - self.listener.bucket(minted);
				self.previous_bucket_admitted |= admitted && age == 1;
				self.expired_cookie_ignored |= unknown && !admitted && age >= 2;
				self.late_admitted |= late && admitted;
				// Each caller has its own session, so a conclusion, however late and from whichever
				// caller, leaves every other caller the listener answered reaching its own.
				for (id, probe) in held {
					if self.listener.route(CALLER, &probe).map(|s| s.id) != Some(id) {
						self.break_rule("ConclusionDisplacesAnsweredCaller");
					}
				}
			}
			Event::Verdict(k, verdict) if self.requests.get(k).is_some_and(|(.., answered)| !answered) => {
				let (id, caller, _) = self.requests[k];
				self.requests[k].2 = true;
				let response = match verdict {
					Verdict::Accept => {
						self.accepted[caller] = true;
						AccessControlResponse::Accepted(None)
					}
					Verdict::Reject => {
						self.denied[caller] = true;
						AccessControlResponse::Rejected(RejectReason::User(100))
					}
					Verdict::Drop => {
						self.denied[caller] = true;
						AccessControlResponse::Dropped
					}
				};
				self.drive(Input::AccessResponse(Some((id, response))));
			}
			Event::Tick => {
				self.now = self.now.saturating_add(TICK);
				self.drive(Input::Timer);
				let (listener, now) = (&self.listener, self.now);
				if catch_unwind(AssertUnwindSafe(|| listener.assert_bounded(now))).is_err() {
					self.break_rule("Bounded");
				}
			}
			_ => return Err(Disabled),
		}
		Ok(())
	}

	/// Hand the listener a datagram from [`CALLER`].
	fn deliver(&mut self, packet: Packet) {
		self.drive(Input::Packet(Ok((packet, CALLER))));
	}

	/// Run the listener from `input` until it waits, as a driver whose every action succeeds.
	fn drive(&mut self, mut input: Input) {
		loop {
			let action = self.listener.handle_input(self.now, input);
			let next = NextInputContext::for_action(&action);
			match action {
				Action::SendPacket((packet, to)) => {
					assert_eq!(to, CALLER);
					self.answer(packet);
				}
				Action::RequestAccess(id, request) => {
					let caller = self
						.callers
						.iter()
						.position(|caller| caller.identity.0 == request.remote_socket_id)
						.expect("only the model's callers conclude");
					if self.answered(caller) {
						self.break_rule("AnsweredCallerAskedAgain");
					}
					self.requests.push((id, caller, false));
				}
				Action::RejectConnection(id, _, (packet, _)) => {
					let caller = self.owner(id).expect("a refusal comes from a live session");
					if !self.refused[caller] {
						self.refused[caller] = true;
						let (_, conclusion, _) = self
							.conclusions
							.iter()
							.find(|(sender, ..)| *sender == caller)
							.expect("a refused caller concluded");
						self.probes.push((caller, conclusion.clone()));
					}
					self.answer(packet);
				}
				Action::OpenConnection(id, opened) => {
					let caller = self.owner(id).expect("an opening comes from a live session");
					self.opened[caller] = true;
					let (response, connection) = *opened;
					self.probes.push((
						caller,
						Packet::Control(ControlPacket {
							timestamp: TimeStamp::MIN,
							dest_sockid: connection.settings.local_sockid,
							control_type: ControlTypes::KeepAlive,
						}),
					));
					if let Some((packet, _)) = response {
						self.answer(packet);
					}
				}
				Action::DelegatePacket(..) | Action::DropConnection(_) | Action::UpdateStatistics(_) => {}
				Action::WaitForInput | Action::Close => return,
			}
			input = next.input_from(Ok::<(), ()>(()));
		}
	}

	/// Hand the live caller the listener's datagram.
	fn answer(&mut self, packet: Packet) {
		let c = self.callers.len() - 1;
		let now = self.now;
		let caller = &mut self.callers[c];
		caller.dial = match std::mem::replace(&mut caller.dial, Dial::Failed) {
			Dial::Induction(connect) => match connect.handle_packet(Ok((packet, LISTENER)), now) {
				InductionStep::Concluding(connect, (conclusion, _)) => {
					self.conclusions.push((c, conclusion, now));
					Dial::Conclusion(connect)
				}
				InductionStep::Pending(connect) | InductionStep::NotHandled(connect, _) => Dial::Induction(connect),
				InductionStep::Failure(_) => Dial::Failed,
			},
			Dial::Conclusion(connect) => match connect.handle_packet(Ok((packet, LISTENER)), now) {
				ConclusionStep::Connected(_) => Dial::Open,
				ConclusionStep::Rejected(_) => Dial::Rejected,
				ConclusionStep::Pending(connect) | ConclusionStep::NotHandled(connect, _) => Dial::Conclusion(connect),
				ConclusionStep::Failure(_) => Dial::Failed,
			},
			done => done,
		};
	}
}

struct Handshakes;

impl History for Handshakes {
	type Event = Event;
	type Observation = Run;

	fn events(&self, _: &[Event], out: &mut Vec<Event>) {
		out.extend((0..CALLERS).map(Event::Induce));
		out.extend((0..CALLERS).map(Event::Conclude));
		for k in 0..REQUESTS {
			out.extend([Verdict::Accept, Verdict::Reject, Verdict::Drop].map(|v| Event::Verdict(k, v)));
		}
		out.push(Event::Tick);
	}

	fn replay(&self, history: &[Event]) -> Result<Run, Disabled> {
		let mut run = Run::new();
		for event in history {
			// Once a rule breaks, the rest of the history only extends a reported failure.
			if run.broken.is_some() {
				break;
			}
			match catch_unwind(AssertUnwindSafe(|| run.step(*event))) {
				Ok(stepped) => stepped?,
				Err(_) => run.break_rule("NoPanic"),
			}
		}
		Ok(run)
	}

	fn invariant(&self, run: &Run) -> Result<(), &'static str> {
		if let Some(rule) = run.broken {
			return Err(rule);
		}
		for c in 0..CALLERS {
			if run.opened[c] && !run.accepted[c] || run.refused[c] && !run.denied[c] {
				return Err("AnswersFollowVerdicts");
			}
		}
		for (c, caller) in run.callers.iter().enumerate() {
			match caller.dial {
				Dial::Open if !run.accepted[c] || !run.opened[c] => return Err("OpenOnlyOnceAccepted"),
				Dial::Rejected if !run.denied[c] || !run.refused[c] => return Err("RejectedOnlyOnceDenied"),
				Dial::Failed => return Err("HandshakeFails"),
				_ => {}
			}
		}
		Ok(())
	}

	fn quiet(&self, _: &Run) -> Result<(), &'static str> {
		// Time can always pass.
		Err("TickAlwaysEnabled")
	}
}

/// Every bounded history keeps the listener's memory bounded, never asks about or reopens an
/// answered caller, never lets a conclusion cut another answered caller off from its session,
/// and only connects callers it accepted.
#[test]
fn handshakes() {
	let coverage = klaw::history(Handshakes, DEPTH)
		.cover("open", |_, run| {
			matches!(run.callers[..], [Caller { dial: Dial::Open, .. }])
		})
		.cover("rejected", |_, run| {
			run.callers.iter().any(|caller| matches!(caller.dial, Dial::Rejected))
		})
		.cover("restarted", |_, run| {
			run.opened[0] && run.callers.len() == CALLERS && run.sessions().any(|s| s.caller == run.callers[1].identity)
		})
		// Caller 0 concludes, restarts as caller 1, which the listener answers, then caller 0's
		// conclusion arrives.
		.cover("late conclusion", |_, run| run.late_admitted)
		.cover("previous bucket's cookie", |_, run| run.previous_bucket_admitted)
		.cover("expired cookie", |_, run| run.expired_cookie_ignored)
		.check()
		.unwrap();
	assert!(coverage.stats.distinct > 30_000, "{:?}", coverage.stats);
}
