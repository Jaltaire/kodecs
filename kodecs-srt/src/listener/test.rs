use assert_matches::assert_matches;
use std::{
	net::{IpAddr, Ipv4Addr},
	time::Duration,
};

use crate::options::{KeySize, PacketCount, PacketSize, SrtVersion};
use crate::settings::{CipherSettings, KeySettings, MediaDirection};

use super::*;

fn conn_addr() -> SocketAddr {
	SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 8765)
}

fn start() -> Instant {
	Instant::ZERO
}

fn listener() -> MultiplexListener {
	MultiplexListener::new(
		start(),
		"127.0.0.1:2000".parse().unwrap(),
		ConnInitSettings::default(),
		&mut <rand::rngs::StdRng as rand::SeedableRng>::seed_from_u64(3),
	)
}

fn test_induction() -> HandshakeControlInfo {
	HandshakeControlInfo {
		init_seq_num: SeqNumber(12),
		max_segment_size: PacketSize(1316),
		max_flow_size: PacketCount(256_000),
		shake_type: ShakeType::Induction,
		socket_id: SocketId(15),
		syn_cookie: 0,
		peer_addr: IpAddr::from([127, 0, 0, 1]),
		info: HandshakeVsInfo::V4(SocketType::Datagram),
	}
}

fn test_conclusion(syn_cookie: i32) -> HandshakeControlInfo {
	HandshakeControlInfo {
		init_seq_num: SeqNumber(12),
		max_segment_size: PacketSize(1316),
		max_flow_size: PacketCount(256_000),
		shake_type: ShakeType::Conclusion,
		socket_id: SocketId(15),
		syn_cookie,
		peer_addr: IpAddr::from([127, 0, 0, 1]),
		info: HandshakeVsInfo::V5(HsV5Info {
			key_size: KeySize::Unspecified,
			ext_km: None,
			ext_hs: Some(SrtControlPacket::HandshakeRequest(SrtHandshake {
				version: SrtVersion::CURRENT,
				flags: SrtShakeFlags::SUPPORTED,
				send_latency: Duration::from_secs(1),
				recv_latency: Duration::from_secs(2),
			})),
			sid: None,
			unsupported: None,
		}),
	}
}

/// How many sessions the listener holds.
fn live(listener: &MultiplexListener) -> usize {
	let slots = listener.callers.values().flatten();
	slots.filter(|slot| matches!(slot, Slot::Live(_))).count()
}

/// When each caller the listener retired stops being remembered.
fn retired(listener: &MultiplexListener) -> Vec<Instant> {
	let slots = listener.callers.values().flatten();
	slots
		.filter_map(|slot| match slot {
			Slot::Retired(_, until) => Some(*until),
			Slot::Live(_) => None,
		})
		.collect()
}

fn session_id() -> SessionId {
	SessionId(conn_addr(), 0)
}

fn build_hs_pack(i: HandshakeControlInfo) -> Packet {
	Packet::Control(ControlPacket {
		timestamp: TimeStamp::from_micros(0),
		dest_sockid: SocketId(0),
		control_type: ControlTypes::Handshake(i),
	})
}

fn packet(listener: &mut MultiplexListener, now: Instant, packet: Packet) -> Action<'_> {
	listener.handle_input(now, Input::Packet(Ok((packet, conn_addr()))))
}

/// Send an induction at `now` and return the cookie the listener answers with.
fn induce(listener: &mut MultiplexListener, now: Instant) -> i32 {
	let hs = test_induction();
	induce_as(listener, now, (hs.socket_id, hs.init_seq_num))
}

/// Send an induction from caller `caller` and return the cookie it is answered with.
fn induce_as(listener: &mut MultiplexListener, now: Instant, caller: Caller) -> i32 {
	let induction = HandshakeControlInfo {
		socket_id: caller.0,
		init_seq_num: caller.1,
		..test_induction()
	};
	let action = packet(listener, now, build_hs_pack(induction));
	let Action::SendPacket((
		Packet::Control(ControlPacket {
			control_type: ControlTypes::Handshake(shake),
			..
		}),
		_,
	)) = action
	else {
		panic!("an induction is answered, got {action:?}");
	};
	shake.syn_cookie
}

#[test]
fn connect() {
	let mut listener = listener();

	let cookie = induce(&mut listener, start());
	assert!(listener.callers.is_empty(), "an induction keeps no state");

	let action = packet(&mut listener, start(), build_hs_pack(test_conclusion(cookie)));
	assert_matches!(action, Action::RequestAccess(_, _));

	let action = listener.handle_input(
		start(),
		Input::AccessResponse(Some((session_id(), AccessControlResponse::Accepted(None)))),
	);
	assert_matches!(action, Action::OpenConnection(_, _));

	use crate::listener::ResultOf::*;

	let action = listener.handle_input(start(), Input::Success(OpenConnection(session_id())));
	assert_matches!(action, Action::WaitForInput);

	let action = packet(&mut listener, start(), build_hs_pack(test_conclusion(cookie)));
	assert_matches!(action, Action::DelegatePacket(_, _));
}

#[test]
fn failed_listener_actions_allow_a_new_handshake() {
	let now = start();
	let mut listener = listener();
	let cookie = induce(&mut listener, now);
	let conclusion = build_hs_pack(test_conclusion(cookie));
	let request = packet(&mut listener, now, conclusion.clone());
	let failed = NextInputContext::for_action(&request).input_from(Err::<(), _>(()));
	assert_eq!(listener.handle_input(now, failed), Action::WaitForInput);
	assert_matches!(
		packet(&mut listener, now, conclusion.clone()),
		Action::RequestAccess(_, _)
	);
	let open = listener.handle_input(
		now,
		Input::AccessResponse(Some((SessionId(conn_addr(), 1), AccessControlResponse::Accepted(None)))),
	);
	let failed = NextInputContext::for_action(&open).input_from(Err::<(), _>(()));
	let drop = listener.handle_input(now, failed);
	assert_matches!(drop, Action::DropConnection(_));
	let done = NextInputContext::for_action(&drop).input_from(Ok::<(), ()>(()));
	assert_eq!(listener.handle_input(now, done), Action::WaitForInput);
	assert_matches!(packet(&mut listener, now, conclusion), Action::RequestAccess(_, _));
}

#[test]
fn reject() {
	let mut listener = listener();

	let cookie = induce(&mut listener, start());
	let action = packet(&mut listener, start(), build_hs_pack(test_conclusion(cookie)));
	assert_matches!(action, Action::RequestAccess(_, _));

	let action = listener.handle_input(
		start(),
		Input::AccessResponse(Some((
			session_id(),
			AccessControlResponse::Rejected(RejectReason::User(100)),
		))),
	);
	assert_matches!(
		action,
		Action::RejectConnection(_, RejectReason::User(100), (Packet::Control(_), _))
	);

	let action = packet(&mut listener, start(), build_hs_pack(test_conclusion(cookie)));
	assert_matches!(
		action,
		Action::RejectConnection(_, RejectReason::User(100), (Packet::Control(_), _))
	);

	let action = listener.handle_input(start(), Input::Success(ResultOf::RejectConnection(session_id())));
	assert_eq!(action, Action::WaitForInput);
}

/// A caller sending keys to a listener without a passphrase is refused as `UNSECURE`, and its
/// retried conclusion gets the same reason.
#[test]
fn keys_without_a_passphrase_are_rejected_as_unsecure() {
	let mut listener = listener();
	let cookie = induce(&mut listener, start());
	let key_material = CipherSettings::new_random(
		&KeySettings {
			direction: MediaDirection::Send,
			key_size: KeySize::AES128,
			passphrase: "passphrase1".to_string().try_into().unwrap(),
		},
		&Default::default(),
		&mut crate::rng::test_rng(),
	)
	.wrap_keying_material()
	.unwrap();
	let mut conclusion = test_conclusion(cookie);
	let HandshakeVsInfo::V5(info) = &mut conclusion.info else {
		unreachable!("test_conclusion is HSv5")
	};
	info.ext_km = Some(SrtControlPacket::KeyRefreshRequest(Box::new(key_material)));

	let action = packet(&mut listener, start(), build_hs_pack(conclusion.clone()));
	assert_matches!(action, Action::RequestAccess(_, _));
	let unsecure = RejectReason::Core(CoreRejectReason::Unsecure);
	let accepted = Input::AccessResponse(Some((session_id(), AccessControlResponse::Accepted(None))));
	assert_matches!(listener.handle_input(start(), accepted), Action::RejectConnection(_, r, _) if r == unsecure);
	assert_matches!(packet(&mut listener, start(), build_hs_pack(conclusion)), Action::RejectConnection(_, r, _) if r == unsecure);
}

/// A conclusion opens a session only by echoing a cookie the listener minted for its
/// address, in its bucket or the one before.
#[test]
fn a_conclusion_needs_a_fresh_cookie() {
	let mut listener = listener();
	let cookie = induce(&mut listener, start());

	let action = packet(
		&mut listener,
		start(),
		build_hs_pack(test_conclusion(cookie.wrapping_add(1))),
	);
	assert_eq!(action, Action::WaitForInput);
	assert!(listener.callers.is_empty());

	// Two buckets on, the cookie is stale.
	let stale = start().saturating_add(2 * COOKIE_BUCKET);
	let action = packet(&mut listener, stale, build_hs_pack(test_conclusion(cookie)));
	assert_eq!(action, Action::WaitForInput);
	assert!(listener.callers.is_empty());

	// One bucket on, it still counts.
	let late = start().saturating_add(COOKIE_BUCKET);
	let action = packet(&mut listener, late, build_hs_pack(test_conclusion(cookie)));
	assert_matches!(action, Action::RequestAccess(_, _));
}

/// Packets from an address without a session that can't start one leave no state behind.
#[test]
fn unsolicited_packets_keep_no_state() {
	let mut listener = listener();

	let keepalive = Packet::Control(ControlPacket {
		timestamp: TimeStamp::from_micros(0),
		dest_sockid: SocketId(6),
		control_type: ControlTypes::KeepAlive,
	});
	assert_eq!(packet(&mut listener, start(), keepalive), Action::WaitForInput);
	assert!(listener.callers.is_empty());
	let response = induction_response(
		&listener.settings,
		listener.socket_id,
		TimeStamp::MIN,
		test_induction(),
		1,
	);
	assert_eq!(packet(&mut listener, start(), response), Action::WaitForInput);
	assert_eq!(listener.stats.rx_unsolicited, 2);
}

/// A verdict that arrives once its address's session is open is ignored.
#[test]
fn a_late_verdict_for_an_open_session_is_ignored() {
	let mut listener = listener();
	let cookie = induce(&mut listener, start());
	packet(&mut listener, start(), build_hs_pack(test_conclusion(cookie)));
	let accepted = Input::AccessResponse(Some((session_id(), AccessControlResponse::Accepted(None))));
	let action = listener.handle_input(start(), accepted);
	assert_matches!(action, Action::OpenConnection(_, _));
	listener.handle_input(start(), Input::Success(ResultOf::OpenConnection(session_id())));

	for late in [
		AccessControlResponse::Accepted(None),
		AccessControlResponse::Rejected(RejectReason::User(100)),
		AccessControlResponse::Dropped,
	] {
		let action = listener.handle_input(start(), Input::AccessResponse(Some((session_id(), late))));
		assert_eq!(action, Action::WaitForInput);
	}
	let action = packet(&mut listener, start(), build_hs_pack(test_conclusion(cookie)));
	assert_matches!(action, Action::DelegatePacket(_, _));
}

/// A conclusion from a restarted caller, on a fresh cookie, opens a session for it.
fn restart(listener: &mut MultiplexListener, now: Instant) -> Action<'_> {
	let cookie = induce_as(listener, now, (SocketId(16), SeqNumber(40)));
	let restart = HandshakeControlInfo {
		socket_id: SocketId(16),
		init_seq_num: SeqNumber(40),
		..test_conclusion(cookie)
	};
	packet(listener, now, build_hs_pack(restart))
}

/// Accept `id`'s access request and report its connection installed.
fn open(listener: &mut MultiplexListener, now: Instant, id: SessionId) {
	let action = listener.handle_input(
		now,
		Input::AccessResponse(Some((id, AccessControlResponse::Accepted(None)))),
	);
	assert_matches!(action, Action::OpenConnection(opened, _) if opened == id);
	listener.handle_input(now, Input::Success(ResultOf::OpenConnection(id)));
}

#[test]
fn a_restarted_caller_can_connect_before_the_previous_route_expires() {
	let now = start();
	let mut listener = listener();
	let cookie = induce(&mut listener, now);
	let first = build_hs_pack(test_conclusion(cookie));
	let Action::RequestAccess(old, _) = packet(&mut listener, now, first.clone()) else {
		panic!("first connection")
	};
	open(&mut listener, now, old);
	let Action::RequestAccess(new, request) = restart(&mut listener, now) else {
		panic!("new connection")
	};
	assert_ne!(new, old);
	assert_ne!(request.local_socket_id, listener.socket_id);
	// A late copy of the first caller's conclusion reaches its own session, not the restart's.
	assert_matches!(packet(&mut listener, now, first.clone()), Action::DelegatePacket(id, _) if id == old);
	open(&mut listener, now, new);
	// Each caller's packets reach its own connection until the first one idles out.
	let keepalive = |dest_sockid| {
		Packet::Control(ControlPacket {
			timestamp: TimeStamp::from_micros(0),
			dest_sockid,
			control_type: ControlTypes::KeepAlive,
		})
	};
	let sockets: Vec<_> = listener.callers[&conn_addr()]
		.iter()
		.map(|slot| match slot {
			Slot::Live(session) => (session.id, session.local_sockid),
			Slot::Retired(..) => panic!("both sessions are open"),
		})
		.collect();
	assert_eq!(sockets.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [old, new]);
	for (id, sockid) in sockets {
		assert_matches!(packet(&mut listener, now, keepalive(sockid)), Action::DelegatePacket(i, _) if i == id);
	}

	// A third caller waits until the first one's session ends and its cookies expire, so the
	// address never holds more than two callers, and the first caller's late conclusion can't
	// open a session once its own ended.
	let third = |listener: &mut MultiplexListener, now| {
		let cookie = induce_as(listener, now, (SocketId(17), SeqNumber(80)));
		build_hs_pack(HandshakeControlInfo {
			socket_id: SocketId(17),
			init_seq_num: SeqNumber(80),
			..test_conclusion(cookie)
		})
	};
	let refused = third(&mut listener, now);
	assert_eq!(packet(&mut listener, now, refused), Action::WaitForInput);
	let idle = now.saturating_add(listener.settings.peer_idle_timeout);
	listener.handle_input(idle, Input::Timer);
	assert_eq!(retired(&listener).len(), 2);
	let refused = third(&mut listener, idle);
	assert_eq!(packet(&mut listener, idle, refused), Action::WaitForInput);
	assert_eq!(packet(&mut listener, idle, first.clone()), Action::WaitForInput);
	listener.assert_bounded(idle);
	let later = now.saturating_add(2 * COOKIE_BUCKET);
	let admitted = third(&mut listener, later);
	assert_matches!(packet(&mut listener, later, admitted), Action::RequestAccess(..));
	assert_eq!(packet(&mut listener, later, first), Action::WaitForInput);
	listener.assert_bounded(later);
}

/// Callers that conclude and are refused, each under a new identity from one address, cost that
/// address no more memory than [`CALLERS_PER_ADDRESS`], however many there are.
#[test]
fn refused_callers_from_one_address_stay_bounded() {
	let now = start();
	let mut listener = listener();
	let mut admitted = 0;
	for n in 0..100 {
		let caller = (SocketId(100 + n), SeqNumber(n));
		let cookie = induce_as(&mut listener, now, caller);
		let conclusion = HandshakeControlInfo {
			socket_id: caller.0,
			init_seq_num: caller.1,
			..test_conclusion(cookie)
		};
		if let Action::RequestAccess(id, _) = packet(&mut listener, now, build_hs_pack(conclusion)) {
			admitted += 1;
			let action = listener.handle_input(
				now,
				Input::AccessResponse(Some((
					id,
					AccessControlResponse::Rejected(crate::access::ServerRejectReason::Forbidden.into()),
				))),
			);
			assert_matches!(action, Action::RejectConnection(..));
		}
		listener.assert_bounded(now);
	}
	assert_eq!(admitted, CALLERS_PER_ADDRESS);
	assert_eq!(live(&listener), CALLERS_PER_ADDRESS);
}

/// A restart's cookie doesn't depend on the session it replaces, so it still opens a session
/// when that session expires between the restart's induction and its conclusion.
#[test]
fn a_restart_survives_the_previous_route_expiring() {
	let now = start();
	let mut listener = listener();
	let cookie = induce(&mut listener, now);
	let Action::RequestAccess(old, _) = packet(&mut listener, now, build_hs_pack(test_conclusion(cookie))) else {
		panic!("first connection")
	};
	open(&mut listener, now, old);
	let expiry = now.saturating_add(listener.settings.peer_idle_timeout);
	let cookie = induce_as(
		&mut listener,
		expiry.saturating_sub(Duration::from_millis(1)),
		(SocketId(16), SeqNumber(40)),
	);
	let restart = HandshakeControlInfo {
		socket_id: SocketId(16),
		init_seq_num: SeqNumber(40),
		..test_conclusion(cookie)
	};
	assert_matches!(packet(&mut listener, expiry, build_hs_pack(restart)), Action::RequestAccess(new, _) if new != old);
}

/// A caller that retransmits its induction after its session opened gets the same cookie, so
/// its conclusion reaches that session instead of replacing it.
#[test]
fn a_duplicate_induction_does_not_replace_the_session() {
	let now = start();
	let mut listener = listener();
	let cookie = induce(&mut listener, now);
	let Action::RequestAccess(id, _) = packet(&mut listener, now, build_hs_pack(test_conclusion(cookie))) else {
		panic!("connection")
	};
	open(&mut listener, now, id);
	assert_eq!(induce(&mut listener, now), cookie);
	assert_matches!(
		packet(&mut listener, now, build_hs_pack(test_conclusion(cookie))),
		Action::DelegatePacket(i, _) if i == id
	);
}

/// An opened session's conclusion, replayed after the session expires but while its cookie
/// is still accepted, opens nothing.
#[test]
fn an_expired_session_is_not_reopened_by_its_conclusion() {
	let now = start();
	let mut listener = listener();
	let cookie = induce(&mut listener, now);
	let conclusion = build_hs_pack(test_conclusion(cookie));
	let Action::RequestAccess(id, _) = packet(&mut listener, now, conclusion.clone()) else {
		panic!("connection")
	};
	open(&mut listener, now, id);
	let expiry = now.saturating_add(listener.settings.peer_idle_timeout);
	listener.handle_input(expiry, Input::Timer);
	assert_eq!(live(&listener), 0);
	assert_eq!(packet(&mut listener, expiry, conclusion), Action::WaitForInput);
	let past = now.saturating_add(COOKIE_BUCKET.saturating_mul(2));
	listener.handle_input(past, Input::Timer);
	assert!(
		listener.callers.is_empty(),
		"forgotten once the cookie is refused anyway"
	);
}

/// Each session answers to its own socket id, so the listener's id, which any induction
/// reveals, reaches no open connection.
#[test]
fn a_session_answers_only_to_its_own_socket_id() {
	let now = start();
	let mut listener = listener();
	let cookie = induce(&mut listener, now);
	packet(&mut listener, now, build_hs_pack(test_conclusion(cookie)));
	let Action::OpenConnection(id, opened) = listener.handle_input(
		now,
		Input::AccessResponse(Some((session_id(), AccessControlResponse::Accepted(None)))),
	) else {
		panic!("open");
	};
	let local = opened.1.settings.local_sockid;
	assert_ne!(local, listener.socket_id);
	listener.handle_input(now, Input::Success(ResultOf::OpenConnection(id)));
	let shutdown = |dest_sockid| {
		Packet::Control(ControlPacket {
			timestamp: TimeStamp::from_micros(0),
			dest_sockid,
			control_type: ControlTypes::Shutdown,
		})
	};
	let spoofed = shutdown(listener.socket_id);
	assert_eq!(packet(&mut listener, now, spoofed), Action::WaitForInput);
	assert_matches!(packet(&mut listener, now, shutdown(local)), Action::DelegatePacket(i, _) if i == id);
}

/// The handshake response advertises the latency both sides settle on, which is the one the
/// connection runs with.
#[test]
fn the_response_advertises_the_negotiated_latency() {
	let now = start();
	let mut listener = listener();
	assert!(listener.settings.recv_latency < Duration::from_secs(1));
	assert!(listener.settings.send_latency < Duration::from_secs(2));
	let cookie = induce(&mut listener, now);
	packet(&mut listener, now, build_hs_pack(test_conclusion(cookie)));
	let Action::OpenConnection(_, opened) = listener.handle_input(
		now,
		Input::AccessResponse(Some((session_id(), AccessControlResponse::Accepted(None)))),
	) else {
		panic!("open");
	};
	let (Some((Packet::Control(response), _)), connection) = *opened else {
		panic!("a response");
	};
	let ControlTypes::Handshake(HandshakeControlInfo {
		info: HandshakeVsInfo::V5(HsV5Info {
			ext_hs: Some(SrtControlPacket::HandshakeResponse(hs)),
			..
		}),
		..
	}) = response.control_type
	else {
		panic!("an HSRSP");
	};
	// The caller asked to send with 1 s and receive with 2 s.
	assert_eq!(hs.recv_latency, Duration::from_secs(1));
	assert_eq!(hs.send_latency, Duration::from_secs(2));
	assert_eq!(connection.settings.rtt, Duration::from_millis(100));
	assert_eq!(connection.settings.recv_tsbpd_latency, hs.recv_latency);
	assert_eq!(connection.settings.send_tsbpd_latency, hs.send_latency);
}

#[test]
fn successive_sessions_at_one_address_have_independent_handles() {
	let mut listener = listener();
	let cookie = induce(&mut listener, start());
	let conclusion = build_hs_pack(test_conclusion(cookie));
	let Action::RequestAccess(old, _) = packet(&mut listener, start(), conclusion.clone()) else {
		panic!("first session");
	};
	let deadline = start().saturating_add(listener.settings.peer_idle_timeout);
	let Action::RequestAccess(current, _) = packet(&mut listener, deadline, conclusion) else {
		panic!("new session");
	};
	assert_ne!(old, current);
	for input in [
		Input::AccessResponse(Some((old, AccessControlResponse::Accepted(None)))),
		Input::Success(ResultOf::OpenConnection(old)),
		Input::Failure(ResultOf::RequestAccess(old)),
		Input::Success(ResultOf::DropConnection(old)),
	] {
		assert_eq!(listener.handle_input(deadline, input), Action::WaitForInput);
	}
	assert_matches!(listener.handle_input(deadline, Input::AccessResponse(Some((current, AccessControlResponse::Accepted(None))))), Action::OpenConnection(id, _) if id == current);
}

/// A session whose peer goes silent for the idle timeout is dropped, in any state.
#[test]
fn silent_sessions_expire() {
	let mut listener = listener();
	let cookie = induce(&mut listener, start());
	packet(&mut listener, start(), build_hs_pack(test_conclusion(cookie)));
	assert_eq!(live(&listener), 1);

	let timeout = listener.settings.peer_idle_timeout;
	listener.handle_input(start().saturating_add(timeout / 2), Input::Timer);
	assert_eq!(live(&listener), 1, "still within the timeout");

	listener.handle_input(start().saturating_add(timeout), Input::Timer);
	assert!(listener.callers.is_empty());
}

/// A driver that sleeps until `next_timer` wakes exactly when a session idles out and when its
/// retired caller's cookies expire, and never sooner than something is due.
#[test]
fn next_timer_wakes_for_each_expiry() {
	let mut now = start();
	let mut listener = listener();
	let cookie = induce(&mut listener, now);
	let Action::RequestAccess(id, _) = packet(&mut listener, now, build_hs_pack(test_conclusion(cookie))) else {
		panic!("connection")
	};
	open(&mut listener, now, id);
	let expiry = now.saturating_add(listener.settings.peer_idle_timeout);

	let mut wakes = 0;
	while live(&listener) > 0 {
		let next = listener.next_timer(now);
		assert!(next > now, "woke at {now:?} with nothing due");
		now = next;
		listener.handle_input(now, Input::Timer);
		wakes += 1;
	}
	assert_eq!(now, expiry);
	// One statistics report a second until then.
	assert_eq!(wakes, listener.settings.peer_idle_timeout.as_secs());

	let until = retired(&listener).into_iter().min();
	let until = until.expect("the open session's caller is retired");
	while !listener.callers.is_empty() {
		let next = listener.next_timer(now);
		assert!(next > now, "woke at {now:?} with nothing due");
		now = next;
		listener.handle_input(now, Input::Timer);
	}
	assert_eq!(now, until);
}
