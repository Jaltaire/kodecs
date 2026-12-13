//! A driver written against the public API alone: a caller dials a listener, which accepts its
//! stream id, and a payload crosses the connection they open. Every packet goes through
//! [`Packet::serialize`] and [`Packet::parse`], as it would across a socket.

use std::{net::SocketAddr, time::Duration};

use bytes::Bytes;
use kodecs_srt::{
	Instant,
	caller::{ConclusionStep, Connect, InductionStep},
	connection::{Connection, DuplexConnection},
	listener::{AccessControlResponse, Action, Input, MultiplexListener, NextInputContext},
	options::SocketOptions,
	packet::Packet,
	settings::ConnInitSettings,
};
use rand::{SeedableRng, rngs::StdRng};

const CALLER: ([u8; 4], u16) = ([127, 0, 0, 1], 5000);
const LISTENER: ([u8; 4], u16) = ([127, 0, 0, 1], 6000);
const STEP: Duration = Duration::from_millis(10);

/// The packet a peer parses from the bytes this one sends.
fn wire(packet: &Packet) -> Packet {
	let mut bytes = Vec::new();
	packet.serialize(&mut bytes);
	Packet::parse(&mut &bytes[..], false).expect("a packet parses as it was serialized")
}

/// Feed the listener `packets` from the caller, accepting any handshake that asks for `live`,
/// and return what it sends back, with the connection it opens.
fn listen(
	listener: &mut MultiplexListener,
	now: Instant,
	packets: impl IntoIterator<Item = Packet>,
) -> (Vec<Packet>, Option<Connection>) {
	let (mut sent, mut opened) = (Vec::new(), None);
	for packet in packets {
		let mut input = Input::Packet(Ok((packet, CALLER.into())));
		let mut answer = None;
		loop {
			let action = listener.handle_input(now, input);
			let next = NextInputContext::for_action(&action);
			match action {
				Action::SendPacket((packet, to)) => {
					assert_eq!(to, CALLER.into());
					sent.push(wire(&packet));
				}
				Action::RequestAccess(session, request) => {
					assert_eq!(request.stream_id.as_deref().map(String::as_str), Some("live"));
					answer = Some((session, AccessControlResponse::Accepted(None)));
				}
				Action::OpenConnection(_, opening) => {
					let (packet, connection) = *opening;
					sent.extend(packet.map(|(packet, _)| wire(&packet)));
					opened = Some(connection);
				}
				Action::WaitForInput => match answer.take() {
					Some(answer) => {
						input = Input::AccessResponse(Some(answer));
						continue;
					}
					None => break,
				},
				action => panic!("unexpected {action:?}"),
			}
			input = next.input_from(Ok::<_, ()>(()));
		}
	}
	(sent, opened)
}

/// Deliver everything `from` has to send to `to`.
fn pump(now: Instant, from: &mut DuplexConnection, from_addr: SocketAddr, to: &mut DuplexConnection) {
	while let Some((packet, _)) = from.next_packet(now) {
		to.handle_packet_input(now, Ok((wire(&packet), from_addr)));
	}
}

#[test]
fn a_caller_sends_a_listener_a_payload() {
	let mut now = Instant::ZERO;
	let settings = || ConnInitSettings::try_from(SocketOptions::default()).unwrap();
	let mut rng = StdRng::seed_from_u64(0);
	let mut listener = MultiplexListener::new(now, LISTENER.into(), settings(), &mut rng);
	let local = SocketAddr::from(CALLER).ip();
	let (mut caller_ind, induction) = Connect::new(
		LISTENER.into(),
		local,
		settings(),
		Some("live".parse().unwrap()),
		&mut rng,
	)
	.start();

	// Induction phase: send induction until the listener answers with HSv5.
	let (replies, opened) = listen(&mut listener, now, [wire(&induction.0)]);
	assert!(opened.is_none());
	let mut conclusion = None;
	for reply in replies {
		match caller_ind.handle_packet(Ok((reply, LISTENER.into())), now) {
			InductionStep::Concluding(next, (packet, _)) => {
				conclusion = Some((next, packet));
				break;
			}
			InductionStep::Pending(next) => caller_ind = next,
			step => panic!("unexpected {step:?}"),
		}
	}
	let (mut caller_conc, packet) = conclusion.expect("the caller advanced to conclusion");

	// Conclusion phase: send conclusion until both sides open.
	let (replies, accepted) = listen(&mut listener, now, [wire(&packet)]);
	let mut called = None;
	for reply in replies {
		match caller_conc.handle_packet(Ok((reply, LISTENER.into())), now) {
			ConclusionStep::Connected(connection) => {
				called = Some(connection);
				break;
			}
			ConclusionStep::Pending(next) => caller_conc = next,
			step => panic!("unexpected {step:?}"),
		}
	}
	let called = called.expect("the caller connected");
	let accepted = accepted.expect("the listener accepted");
	assert_eq!(accepted.settings.stream_id.as_deref(), Some("live"));
	let latency = called.settings.send_tsbpd_latency;
	assert_eq!(latency, accepted.settings.recv_tsbpd_latency);

	let (mut caller, mut receiver) = (DuplexConnection::new(called), DuplexConnection::new(accepted));
	let sent = now;
	caller.handle_data_input(now, Some((sent, Bytes::from_static(b"hello"))));
	let released = loop {
		assert!(now < sent.saturating_add(10 * latency), "the payload never arrived");
		caller.check_timers(now);
		receiver.check_timers(now);
		pump(now, &mut caller, CALLER.into(), &mut receiver);
		pump(now, &mut receiver, LISTENER.into(), &mut caller);
		if let Some(released) = receiver.next_data(now) {
			break released;
		}
		now = now.saturating_add(STEP);
	};
	assert_eq!(released.1, Bytes::from_static(b"hello"));
	// TSBPD holds it for the latency the handshake settled on.
	assert!(now >= sent.saturating_add(latency));
}
