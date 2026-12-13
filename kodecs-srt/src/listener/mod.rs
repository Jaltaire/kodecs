mod input;
mod session;
mod statistics;

use std::{collections::HashMap, fmt::Debug, mem, net::SocketAddr, time::Duration};

use hmac::{Hmac, KeyInit, Mac};
use rand::CryptoRng;
use sha1::Sha1;
use zeroize::Zeroizing;

use crate::Instant;

use crate::{
	packet::*,
	protocol::{
		pending_connection::listen::{Listen, induction_response},
		time::Timer,
	},
	rng::Rng,
	settings::ConnInitSettings,
};

use session::*;

pub use input::*;
pub use statistics::*;

/// How long a SYN cookie stays valid: the bucket it was minted in and the next one.
const COOKIE_BUCKET: Duration = Duration::from_secs(60);

/// The callers one address can hold memory for, each a live session or the retired caller of
/// one that ended: a caller and the restart that follows it. A conclusion that would need more
/// waits for a session to end and its caller's cookies to expire, at most two cookie buckets.
const CALLERS_PER_ADDRESS: usize = 2;

/// Accepts many SRT callers on one socket, demultiplexing them by remote address and caller.
///
/// Inductions are answered statelessly with a keyed SYN cookie, so a session exists only for
/// a caller that proved it receives at its address by echoing the cookie in its conclusion.
/// Every session is dropped once its peer has been silent for the peer idle timeout, so the
/// session table is bounded by the callers that answer, not by the packets anyone sends.
///
/// Each caller at an address gets its own session, as in libsrt: a conclusion reaches the
/// session its caller's socket id and initial sequence number opened, and every other packet
/// the session whose socket id it is addressed to. A caller restarting from the same address
/// gets a session beside the earlier one, so the driver may hold two connections for an
/// address, and the earlier one closes on its own idle timeout once its caller is gone. A late
/// conclusion from a caller that restarted before the listener answered it opens a session
/// of its own the same way, leaving the newer caller's session alone. An address holds at most
/// two callers, live or retired, so a conclusion that would need more is ignored until a
/// session ends and its caller's cookies expire.
#[derive(Debug)]
pub struct MultiplexListener {
	start_time: Instant,
	local_address: SocketAddr,
	settings: ConnInitSettings,
	/// The socket id induction responses carry.
	socket_id: SocketId,
	/// Draws each session's socket id and keys.
	rng: Rng,
	/// The HMAC key SYN cookies are minted with, random per listener.
	cookie_key: Zeroizing<[u8; 20]>,
	/// The callers at each address, at most [`CALLERS_PER_ADDRESS`], none of them twice.
	callers: HashMap<SocketAddr, Vec<Slot>>,
	next_generation: u64,
	stats: ListenerStatistics,
	stats_timer: Timer,
}

/// A caller's handshake identity: its socket id and initial sequence number.
type Caller = (SocketId, SeqNumber);

/// What the listener remembers of one caller at an address.
#[derive(Debug)]
#[expect(
	clippy::large_enum_variant,
	reason = "at most two per address, each retired one for at most two cookie buckets, so boxing buys nothing"
)]
enum Slot {
	/// Its session, until its peer goes silent or its connection drops.
	Live(Session),
	/// An ended session's caller the listener answered, until its cookie expires, so a late
	/// copy of its conclusion can't open the session again.
	Retired(Caller, Instant),
}

impl Slot {
	fn caller(&self) -> Caller {
		match self {
			Self::Live(session) => session.caller,
			Self::Retired(caller, _) => *caller,
		}
	}
}

#[derive(Debug)]
struct Session {
	local_sockid: SocketId,
	caller: Caller,
	cookie: i32,
	/// When the cookie this session was opened with stops being accepted.
	cookie_expiry: Instant,
	id: SessionId,
	state: SessionState,
	/// When the peer last sent a packet.
	last_seen: Instant,
}

impl MultiplexListener {
	/// A listener drawing its socket ids, cookie key, and keys from `rng`.
	pub fn new(
		now: Instant,
		local_address: SocketAddr,
		settings: ConnInitSettings,
		rng: &mut (impl CryptoRng + ?Sized),
	) -> Self {
		let mut rng = Rng::from_source(rng);
		Self {
			start_time: now,
			local_address,
			settings,
			socket_id: rng.random(),
			cookie_key: Zeroizing::new(rng.random()),
			rng,
			callers: Default::default(),
			next_generation: 0,
			stats: Default::default(),
			stats_timer: Timer::new(now, Duration::from_secs(1)),
		}
	}

	/// Consume one event without waiting. For each action except [`Action::WaitForInput`] and
	/// [`Action::Close`], save [`NextInputContext::for_action`] and feed the result back via
	/// [`NextInputContext::input_from`]. Process the returned action in turn.
	///
	/// On [`Action::WaitForInput`], wait for a datagram, an access decision or [`Self::next_timer`],
	/// whichever comes first. Drive each installed connection and its timers independently.
	pub fn handle_input(&mut self, now: Instant, input: Input) -> Action<'_> {
		match input {
			Input::Packet(Ok(packet)) => self.handle_packet(now, packet),
			Input::Packet(Err(error)) => self.handle_packet_receive_error(now, error),
			Input::AccessResponse(Some((session_id, response))) => {
				self.handle_access_control_response(now, session_id, response)
			}
			Input::AccessResponse(None) => Action::Close,
			Input::Timer => self.handle_timer(now),
			Input::Success(result_of) => self.handle_success(now, result_of),
			Input::Failure(result_of) => self.handle_failure(now, result_of),
		}
	}

	fn handle_packet(&mut self, now: Instant, packet: (Packet, SocketAddr)) -> Action<'_> {
		self.stats.rx_packets += 1;
		let from = packet.1;
		self.expire(from, now);
		if let Some(session) = self.route(from, &packet.0) {
			session.last_seen = now;
			return session.state.handle_packet(now, session.id, packet);
		}

		// Outside a session, only a handshake means anything: an induction is answered
		// without keeping state, and a conclusion opens a session if it echoes a cookie.
		let (packet, from) = packet;
		let Packet::Control(ControlPacket {
			timestamp,
			dest_sockid,
			control_type: ControlTypes::Handshake(shake),
		}) = packet
		else {
			self.stats.rx_unsolicited += 1;
			return Action::WaitForInput;
		};

		let caller = (shake.socket_id, shake.init_seq_num);
		match shake.shake_type {
			ShakeType::Induction
				if dest_sockid == SocketId(0) && shake.info == HandshakeVsInfo::V4(SocketType::Datagram) =>
			{
				let cookie = self.cookie(from, self.bucket(now), caller);
				Action::SendPacket((
					induction_response(&self.settings, self.socket_id, timestamp, shake, cookie),
					from,
				))
			}
			ShakeType::Conclusion => {
				let bucket = self.bucket(now);
				let Some(minted) = [bucket, bucket.saturating_sub(1)]
					.into_iter()
					.find(|bucket| self.cookie(from, *bucket, caller) == shake.syn_cookie)
				else {
					self.stats.rx_unsolicited += 1;
					return Action::WaitForInput;
				};
				// A caller this address already holds, concluding again under another cookie or
				// once its session ended, is a copy of a handshake already answered. Admit a new
				// one only if it fits beside them. Forgetting a retired caller early instead would
				// let a late copy of its conclusion open its session again under the same keys, so
				// a caller restarting again from the same port waits for the oldest cookie to expire.
				let slots = self.callers.get(&from).map_or(&[][..], Vec::as_slice);
				if slots.iter().any(|slot| slot.caller() == caller) || slots.len() >= CALLERS_PER_ADDRESS {
					self.stats.rx_unsolicited += 1;
					return Action::WaitForInput;
				}
				let cookie = shake.syn_cookie;
				let cookie_expiry = self.start_time.saturating_add(
					COOKIE_BUCKET.saturating_mul(u32::try_from(minted.saturating_add(2)).unwrap_or(u32::MAX)),
				);

				// The conclusion repeats what the induction carried, so its response can be
				// rebuilt for a caller that retransmits its induction.
				let induction = HandshakeControlInfo {
					shake_type: ShakeType::Induction,
					info: HandshakeVsInfo::V5(HsV5Info::default()),
					..shake.clone()
				};
				let local_sockid = self.rng.random();
				let listen = Listen::concluding(
					self.settings.clone(),
					local_sockid,
					self.rng.fork(),
					from,
					cookie,
					induction_response(&self.settings, local_sockid, timestamp, induction, cookie),
				);
				let packet = Packet::Control(ControlPacket {
					timestamp,
					dest_sockid,
					control_type: ControlTypes::Handshake(shake),
				});
				let session_id = SessionId(from, self.next_generation);
				self.next_generation = self
					.next_generation
					.checked_add(1)
					.expect("session generations exhausted");
				let mut session = Session {
					local_sockid,
					caller,
					cookie,
					cookie_expiry,
					id: session_id,
					state: SessionState::ConclusionWait(listen),
					last_seen: now,
				};
				let action = session.state.handle_packet(now, session_id, (packet, from));
				self.callers.entry(from).or_default().push(Slot::Live(session));
				action
			}
			_ => {
				self.stats.rx_unsolicited += 1;
				Action::WaitForInput
			}
		}
	}

	/// Panics if the listener, just after a timer, keeps a session whose peer has been silent for
	/// its idle timeout, or remembers an ended caller whose cookies have expired, or one past the
	/// expiry of any cookie it could replay, or a caller twice, or more callers at an address
	/// than [`CALLERS_PER_ADDRESS`]. Those bound this memory by the addresses that answer,
	/// however many callers each names.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self, now: Instant) {
		for (from, slots) in &self.callers {
			assert!(
				(1..=CALLERS_PER_ADDRESS).contains(&slots.len()),
				"{from} remembers {} callers",
				slots.len()
			);
			for (i, slot) in slots.iter().enumerate() {
				assert!(
					slots[..i].iter().all(|earlier| earlier.caller() != slot.caller()),
					"{from} remembers {:?} twice",
					slot.caller()
				);
				let until = match slot {
					Slot::Live(session) => {
						assert!(
							session.last_seen <= now && now - session.last_seen < self.settings.peer_idle_timeout,
							"{from}'s session outlived its idle timeout, last seen at {:?}",
							session.last_seen
						);
						session.cookie_expiry
					}
					Slot::Retired(_, until) => {
						assert!(now < *until, "a retired caller outlived its cookies at {until:?}");
						*until
					}
				};
				assert!(
					until <= now.saturating_add(2 * COOKIE_BUCKET),
					"{from}'s caller is kept until {until:?}, past {now:?}'s cookies"
				);
			}
		}
	}

	/// When the listener next needs [`Input::Timer`]: a session's peer goes idle, a retired
	/// caller's cookies expire, or statistics are due.
	pub fn next_timer(&self, now: Instant) -> Instant {
		let idle = self.settings.peer_idle_timeout;
		self.callers
			.values()
			.flatten()
			.map(|slot| match slot {
				Slot::Live(session) => session.last_seen.saturating_add(idle),
				Slot::Retired(_, until) => *until,
			})
			.fold(self.stats_timer.next_instant(), Instant::min)
			.max(now)
	}

	/// The cookie bucket `now` falls in.
	fn bucket(&self, now: Instant) -> u64 {
		now.saturating_duration_since(self.start_time).as_secs() / COOKIE_BUCKET.as_secs()
	}

	/// The SYN cookie for the handshake identity `caller` at `from` in `bucket`, which only this
	/// listener can mint. A duplicate induction gets the same cookie within a bucket.
	fn cookie(&self, from: SocketAddr, bucket: u64, caller: Caller) -> i32 {
		let mut mac = Hmac::<Sha1>::new_from_slice(&*self.cookie_key).expect("HMAC takes any key length");
		let ip = match from.ip() {
			std::net::IpAddr::V4(ip) => ip.to_ipv6_mapped(),
			std::net::IpAddr::V6(ip) => ip,
		};
		mac.update(&ip.octets());
		mac.update(&from.port().to_be_bytes());
		mac.update(&bucket.to_be_bytes());
		mac.update(&caller.0.0.to_be_bytes());
		mac.update(&caller.1.as_raw().to_be_bytes());
		// The handshake's field keeps 32 bits of the MAC.
		let tag = mac.finalize().into_bytes();
		i32::from_be_bytes([tag[0], tag[1], tag[2], tag[3]])
	}

	/// The session at `from` that `packet` belongs to: a conclusion's, the one its caller opened
	/// with that cookie, and any other packet's but an induction's, the one it is addressed to.
	fn route(&mut self, from: SocketAddr, packet: &Packet) -> Option<&mut Session> {
		let handshake = packet.control().and_then(|control| match &control.control_type {
			ControlTypes::Handshake(hs) => Some(hs),
			_ => None,
		});
		if handshake.is_some_and(|hs| hs.shake_type == ShakeType::Induction) {
			return None;
		}
		let conclusion = handshake.filter(|hs| hs.shake_type == ShakeType::Conclusion);
		let belongs = |session: &Session| match conclusion {
			Some(hs) => (hs.socket_id, hs.init_seq_num) == session.caller && hs.syn_cookie == session.cookie,
			None => packet.dest_sockid() == session.local_sockid,
		};
		self.callers.get_mut(&from)?.iter_mut().find_map(|slot| match slot {
			Slot::Live(session) if belongs(session) => Some(session),
			_ => None,
		})
	}

	/// End `from`'s sessions whose peers have been silent for the idle timeout, and forget its
	/// retired callers whose cookies have expired.
	fn expire(&mut self, from: SocketAddr, now: Instant) {
		let timeout = self.settings.peer_idle_timeout;
		self.settle(from, now, |slot| match slot {
			Slot::Live(session) => now.saturating_duration_since(session.last_seen) >= timeout,
			Slot::Retired(_, until) => now >= *until,
		});
	}

	/// End `from`'s session `id`.
	fn remove_session(&mut self, id: SessionId, now: Instant) {
		self.settle(
			id.0,
			now,
			|slot| matches!(slot, Slot::Live(session) if session.id == id),
		);
	}

	/// Retire or forget each of `from`'s callers that `ends`. An ended session's caller is
	/// remembered while its cookie is accepted only if the listener answered it: one that never
	/// opened can start over with the same conclusion, since nothing was sent under its keys.
	fn settle(&mut self, from: SocketAddr, now: Instant, ends: impl Fn(&Slot) -> bool) {
		let Some(slots) = self.callers.get_mut(&from) else {
			return;
		};
		*slots = mem::take(slots)
			.into_iter()
			.filter_map(|slot| match slot {
				slot if !ends(&slot) => Some(slot),
				Slot::Live(session) if session.state.retires() && now < session.cookie_expiry => {
					Some(Slot::Retired(session.caller, session.cookie_expiry))
				}
				_ => None,
			})
			.collect();
		if slots.is_empty() {
			self.callers.remove(&from);
		}
	}

	fn handle_packet_receive_error(&mut self, now: Instant, error: ReceivePacketError) -> Action<'_> {
		use ReceivePacketError::*;
		match error {
			Parse(_) => {
				// At debug, since anyone can send garbage and would otherwise fill the log.
				self.debug(now, "packet", &error);
				self.stats.rx_parse_errors += 1;
			}
			Io(_) => {
				self.warn(now, "packet", &error);
				self.stats.rx_io_errors += 1;
			}
		}

		Action::WaitForInput
	}

	fn session(&mut self, id: SessionId, now: Instant) -> Option<&mut Session> {
		self.expire(id.0, now);
		self.callers.get_mut(&id.0)?.iter_mut().find_map(|slot| match slot {
			Slot::Live(session) if session.id == id => Some(session),
			_ => None,
		})
	}

	fn handle_access_control_response(
		&mut self,
		now: Instant,
		session_id: SessionId,
		response: AccessControlResponse,
	) -> Action<'_> {
		match self.session(session_id, now) {
			Some(session) => {
				let mut action = session.state.handle_access_control_response(now, session_id, response);
				if let Action::OpenConnection(_, opened) = &mut action {
					opened.1.settings.peer_last_seen = session.last_seen;
				}
				action
			}
			None => Action::WaitForInput,
		}
	}

	fn handle_timer(&mut self, now: Instant) -> Action<'_> {
		// A peer silent this long is gone, whatever state its session is in; an open
		// connection closes itself on the same timeout.
		let addresses: Vec<_> = self.callers.keys().copied().collect();
		for from in addresses {
			self.expire(from, now);
		}

		if self.stats_timer.check_expired(now).is_some() {
			Action::UpdateStatistics(&self.stats)
		} else {
			Action::WaitForInput
		}
	}

	fn handle_success(&mut self, now: Instant, result_of: ResultOf) -> Action<'_> {
		use ResultOf::*;
		match result_of {
			SendPacket(_) => {
				self.stats.tx_packets += 1;
			}
			RequestAccess(_) => {
				self.stats.cx_inbound += 1;
			}
			// The session stays, answering a retried conclusion with the same refusal, until
			// its caller goes silent.
			RejectConnection(_) => {
				self.stats.cx_rejected += 1;
			}
			OpenConnection(id) => {
				if let Some(session) = self.session(id, now)
					&& matches!(session.state, SessionState::Opening)
				{
					session.state = SessionState::Open;
					self.stats.cx_opened += 1;
				}
			}
			DelegatePacket(_) => {
				self.stats.delegated_packets += 1;
			}
			DropConnection(session_id) => {
				self.stats.cx_dropped += 1;
				self.remove_session(session_id, now);
			}
			UpdateStatistics => {}
		}
		Action::WaitForInput
	}

	fn handle_failure(&mut self, now: Instant, result_of: ResultOf) -> Action<'_> {
		self.warn(now, "failure", &result_of);

		use ResultOf::*;
		match result_of {
			RequestAccess(id) => {
				if self.session(id, now).is_some_and(|s| s.state.is_pending()) {
					self.remove_session(id, now);
				}
				Action::WaitForInput
			}
			OpenConnection(id) => {
				if let Some(session) = self.session(id, now)
					&& matches!(session.state, SessionState::Opening)
				{
					session.state = SessionState::Dropping;
					return Action::DropConnection(id);
				}
				Action::WaitForInput
			}
			DelegatePacket(id) if self.session(id, now).is_some() => Action::DropConnection(id),
			_ => Action::WaitForInput,
		}
	}

	fn debug(&self, now: Instant, tag: &str, detail: &impl Debug) {
		tracing::debug!(
			elapsed = ?TimeSpan::from_interval(self.start_time, now),
			local = %self.local_address,
			reason = tag,
			"{detail:?}"
		);
	}

	fn warn(&self, now: Instant, tag: &str, detail: &impl Debug) {
		tracing::warn!(
			elapsed = ?TimeSpan::from_interval(self.start_time, now),
			local = %self.local_address,
			reason = tag,
			"{detail:?}"
		);
	}
}

#[cfg(test)]
mod model;
#[cfg(test)]
mod test;
