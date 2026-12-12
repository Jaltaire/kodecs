use std::{cmp::min, net::SocketAddr, time::Duration};

use crate::Instant;

use rand::{SeedableRng, rngs::StdRng};
use rand_distr::{Bernoulli, Normal};
use tracing::debug;

use crate::{
	connection::{DuplexConnection, Input},
	listener::{self, AccessControlResponse, MultiplexListener},
	packet::*,
	protocol::pending_connection::connect::{
		ConclusionStep, ConclusionWait, Configured, Connect, InductionStep, InductionWait,
	},
	settings::*,
};

use super::simulator::*;

const CONN_TICK_TIME: Duration = Duration::from_millis(100);

#[expect(clippy::large_enum_variant, reason = "a test")]
enum CallerPhase {
	Configured(Connect<Configured>),
	Induction(Connect<InductionWait>),
	Conclusion(Connect<ConclusionWait>),
}

#[expect(clippy::large_enum_variant, reason = "a test")]
enum ConnectEntity {
	/// A listener, and the passphrase it accepts each caller with.
	PendingL(MultiplexListener, Option<KeySettings>),
	PendingC(CallerPhase, Instant),
	Done(Option<DuplexConnection>),
}

struct Conn {
	a: ConnectEntity,
	b: ConnectEntity,
	conn: NetworkSimulator,
	sim: RandomLossSimulation,
}

impl ConnectEntity {
	fn handle_packet(
		&mut self,
		packet: Packet,
		now: Instant,
		remote_sa: SocketAddr,
		conn: &mut NetworkSimulator,
		sim: &mut RandomLossSimulation,
	) {
		match std::mem::replace(self, ConnectEntity::Done(None)) {
			ConnectEntity::PendingL(mut l, key_settings) => {
				// Accept whatever asks, and hand the connection over once it opens.
				let mut input = listener::Input::Packet(Ok((packet, remote_sa)));
				let opened = loop {
					input = match l.handle_input(now, input) {
						listener::Action::SendPacket(pack) => {
							conn.send_lossy(sim, now, pack);
							break None;
						}
						listener::Action::RequestAccess(id, _) => listener::Input::AccessResponse(Some((
							id,
							AccessControlResponse::Accepted(key_settings.clone()),
						))),
						listener::Action::OpenConnection(_, opened) => break Some(*opened),
						_ => break None,
					};
				};
				if let Some((pack, c)) = opened {
					if let Some(pack) = pack {
						conn.send_lossy(sim, now, pack);
					}
					*self = ConnectEntity::Done(Some(DuplexConnection::new(c)));
				} else {
					*self = ConnectEntity::PendingL(l, key_settings);
				}
			}
			ConnectEntity::PendingC(phase, nct) => match phase {
				CallerPhase::Configured(c) => {
					*self = ConnectEntity::PendingC(CallerPhase::Configured(c), nct);
				}
				CallerPhase::Induction(c) => match c.handle_packet(Ok((packet, remote_sa)), now) {
					InductionStep::Concluding(next, pack) => {
						conn.send_lossy(sim, now, pack);
						*self = ConnectEntity::PendingC(CallerPhase::Conclusion(next), nct);
					}
					InductionStep::Pending(c) | InductionStep::NotHandled(c, _) => {
						*self = ConnectEntity::PendingC(CallerPhase::Induction(c), nct);
					}
					InductionStep::Failure(err) => panic!("unexpected caller failure: {err}"),
				},
				CallerPhase::Conclusion(c) => match c.handle_packet(Ok((packet, remote_sa)), now) {
					ConclusionStep::Connected(c) => {
						*self = ConnectEntity::Done(Some(DuplexConnection::new(c)));
					}
					ConclusionStep::Rejected(r) => panic!("Reject? {r:?}"),
					ConclusionStep::Pending(c) | ConclusionStep::NotHandled(c, _) => {
						*self = ConnectEntity::PendingC(CallerPhase::Conclusion(c), nct);
					}
					ConclusionStep::Failure(err) => panic!("unexpected caller failure: {err}"),
				},
			},
			ConnectEntity::Done(Some(mut c)) => {
				c.handle_packet_input(now, Ok((packet, remote_sa)));
				if let Some(pack) = c.next_packet(now) {
					conn.send_lossy(sim, now, pack);
				}
				*self = ConnectEntity::Done(Some(c));
			}
			ConnectEntity::Done(None) => unreachable!("ConnectEntity is drained"),
		}
	}

	fn handle_tick(&mut self, now: Instant, sim: &mut RandomLossSimulation, conn: &mut NetworkSimulator) {
		let ConnectEntity::PendingC(_, nct) = self else {
			return;
		};
		if now < *nct {
			return;
		}
		let next_tick = nct.saturating_add(CONN_TICK_TIME);
		let ConnectEntity::PendingC(phase, _) = std::mem::replace(self, ConnectEntity::Done(None)) else {
			unreachable!();
		};
		let (next_phase, pack) = match phase {
			CallerPhase::Configured(c) => {
				let (next, pack) = c.start();
				(CallerPhase::Induction(next), pack)
			}
			CallerPhase::Induction(c) => {
				let pack = c.retransmit();
				(CallerPhase::Induction(c), pack)
			}
			CallerPhase::Conclusion(c) => {
				let pack = c.retransmit();
				(CallerPhase::Conclusion(c), pack)
			}
		};
		conn.send_lossy(sim, now, pack);
		*self = ConnectEntity::PendingC(next_phase, next_tick);
	}

	fn next_tick_time(&self) -> Option<Instant> {
		match self {
			ConnectEntity::Done(_) | ConnectEntity::PendingL(..) => None,
			ConnectEntity::PendingC(_, ntt) => Some(*ntt),
		}
	}
}

#[test]
fn precise_ts0() {
	let r_sa = ([127, 0, 0, 1], 2222).into();
	let s_sa: SocketAddr = ([127, 0, 0, 1], 2224).into();

	let s_sid = SocketId(1234);
	let r_sid = SocketId(5678);

	let rtt2 = Duration::from_millis(500);

	let start = Instant::ZERO;

	let send = ConnectEntity::PendingC(
		connect(
			r_sa,
			s_sa.ip(),
			ConnInitSettings {
				local_sockid: s_sid,
				send_latency: Duration::from_millis(2000),
				..ConnInitSettings::default()
			},
		),
		start,
	);

	let recv = ConnectEntity::PendingL(
		MultiplexListener::new(
			start,
			r_sa,
			ConnInitSettings {
				local_sockid: r_sid,
				..ConnInitSettings::default()
			},
		),
		None,
	);

	let conn = NetworkSimulator::new(s_sa, r_sa);

	let sim = RandomLossSimulation {
		rng: StdRng::seed_from_u64(0),
		delay_dist: Normal::new(rtt2.as_secs_f64(), 0.0).unwrap(),
		drop_dist: Bernoulli::new(0.).unwrap(),
	};

	let (a, b) = complete(
		Conn {
			a: send,
			b: recv,
			conn,
			sim,
		},
		start,
	);

	// The caller times its induction round trip.
	assert_eq!(a.settings().rtt, rtt2 * 2);
	assert_eq!(a.settings().socket_start_time, start.saturating_add(rtt2 * 2));
	// The listener answered the induction without keeping state, so it starts from libsrt's
	// initial 100ms RTT, half of it before the conclusion arrived; each receiver re-anchors
	// its clock on the first packet it gets.
	let handshake_rtt = Duration::from_millis(100);
	assert_eq!(b.settings().rtt, handshake_rtt);
	assert_eq!(
		b.settings().socket_start_time,
		start.saturating_add(rtt2 * 3).saturating_sub(handshake_rtt / 2)
	);
}

#[test]
fn lossy_connect() {
	for seed in 0..100 {
		do_lossy_connect(seed);
	}
}

fn do_lossy_connect(seed: u64) {
	let c_sa: SocketAddr = ([127, 0, 0, 1], 2222).into();
	let l_sa: SocketAddr = ([127, 0, 0, 1], 2224).into();

	let r_sid = SocketId(1234);
	let s_sid = SocketId(2234);

	let start = Instant::ZERO;

	let conn = NetworkSimulator::new(c_sa, l_sa);

	let sim = RandomLossSimulation {
		rng: StdRng::seed_from_u64(seed),
		delay_dist: Normal::new(0.02, 0.02).unwrap(),
		drop_dist: Bernoulli::new(0.7).unwrap(),
	};

	let c = ConnectEntity::PendingC(
		connect(
			l_sa,
			c_sa.ip(),
			ConnInitSettings {
				local_sockid: s_sid,
				..ConnInitSettings::default()
			},
		),
		start,
	);

	let l = ConnectEntity::PendingL(
		MultiplexListener::new(
			start,
			l_sa,
			ConnInitSettings {
				local_sockid: r_sid,
				..ConnInitSettings::default()
			},
		),
		None,
	);

	complete(Conn { a: c, b: l, conn, sim }, start);
}

fn key_settings(key_size: KeySize) -> KeySettings {
	KeySettings {
		direction: MediaDirection::Send,
		key_size,
		passphrase: Passphrase::try_from("a passphrase".to_string()).unwrap(),
	}
}

/// A caller with a passphrase connects to a listener that accepts it with the same one, at
/// the caller's key size, and data crosses encrypted and arrives decrypted.
#[test]
fn encrypted_connect() {
	let c_sa: SocketAddr = ([127, 0, 0, 1], 2222).into();
	let l_sa: SocketAddr = ([127, 0, 0, 1], 2224).into();
	let start = Instant::ZERO;

	let c = ConnectEntity::PendingC(
		connect(
			l_sa,
			c_sa.ip(),
			ConnInitSettings {
				local_sockid: SocketId(2234),
				key_settings: Some(key_settings(KeySize::AES192)),
				..ConnInitSettings::default()
			},
		),
		start,
	);
	let l = ConnectEntity::PendingL(
		MultiplexListener::new(
			start,
			l_sa,
			ConnInitSettings {
				local_sockid: SocketId(1234),
				..ConnInitSettings::default()
			},
		),
		Some(KeySettings {
			direction: MediaDirection::Receive,
			..key_settings(KeySize::AES256)
		}),
	);
	let sim = RandomLossSimulation {
		rng: StdRng::seed_from_u64(0),
		delay_dist: Normal::new(0.02, 0.0).unwrap(),
		drop_dist: Bernoulli::new(0.).unwrap(),
	};
	let (mut caller, mut listener) = complete(
		Conn {
			a: c,
			b: l,
			conn: NetworkSimulator::new(c_sa, l_sa),
			sim,
		},
		start,
	);

	let caller_keys = caller.settings().cipher.clone().expect("the caller encrypts");
	let listener_keys = listener.settings().cipher.clone().expect("the listener encrypts");
	assert_eq!(caller_keys.stream_keys, listener_keys.stream_keys);
	assert_eq!(listener_keys.stream_keys.key_size(), KeySize::AES192);

	let mut now = start.saturating_add(Duration::from_secs(1));
	let payload = bytes::Bytes::from_static(b"encrypted payload");
	caller.handle_data_input(now, Some((now, payload.clone())));

	let mut sent = Vec::new();
	for _ in 0..10 {
		caller.check_timers(now);
		while let Some((packet, _)) = caller.next_packet(now) {
			sent.push(packet);
		}
		now = now.saturating_add(Duration::from_millis(10));
	}
	let data = sent
		.iter()
		.find_map(|packet| match packet {
			Packet::Data(data) => Some(data.clone()),
			Packet::Control(_) => None,
		})
		.expect("a data packet");
	assert_ne!(data.encryption, DataEncryption::None);
	assert_ne!(data.payload, payload);

	for packet in sent {
		listener.handle_packet_input(now, Ok((packet, c_sa)));
	}
	let mut received = None;
	for _ in 0..50 {
		now = now.saturating_add(Duration::from_millis(100));
		listener.check_timers(now);
		if let Some((_, data)) = listener.next_data(now) {
			received = Some(data);
			break;
		}
	}
	assert_eq!(received, Some(payload));
}

fn complete(mut conn: Conn, start: Instant) -> (DuplexConnection, DuplexConnection) {
	const TIME_LIMIT: Duration = Duration::from_secs(20);

	let mut current_time = start;

	loop {
		assert!(current_time - start < TIME_LIMIT);

		let sender_time = loop {
			match conn.conn.sender.select_next_input(
				current_time,
				conn.a
					.next_tick_time()
					.unwrap_or(current_time.saturating_add(Duration::from_secs(1))),
			) {
				(time, Input::Packet(Ok((packet, sa)))) => {
					debug!("b->a {:?}", packet);
					conn.a.handle_packet(packet, time, sa, &mut conn.conn, &mut conn.sim)
				}
				(time, Input::Timer) => break time,
				_ => unreachable!(),
			}
		};
		let recvr_time = loop {
			match conn.conn.receiver.select_next_input(
				current_time,
				conn.b
					.next_tick_time()
					.unwrap_or(current_time.saturating_add(Duration::from_secs(1))),
			) {
				(time, Input::Packet(Ok((packet, sa)))) => {
					debug!("a->b {:?}", packet);
					conn.b.handle_packet(packet, time, sa, &mut conn.conn, &mut conn.sim)
				}
				(time, Input::Timer) => break time,
				_ => unreachable!(),
			}
		};

		conn.a.handle_tick(current_time, &mut conn.sim, &mut conn.conn);
		conn.b.handle_tick(current_time, &mut conn.sim, &mut conn.conn);

		if let (ConnectEntity::Done(a), ConnectEntity::Done(b)) = (&mut conn.a, &mut conn.b) {
			return (a.take().unwrap(), b.take().unwrap());
		}

		let next_time = min(sender_time, recvr_time);

		current_time = next_time;
	}
}

/// A caller starting at sequence number 0, so the test can predict what it sends.
fn connect(remote: SocketAddr, local: std::net::IpAddr, settings: ConnInitSettings) -> CallerPhase {
	let mut connect = Connect::new(remote, local, settings, None);
	connect.starting_send_seqnum = SeqNumber::new_truncate(0);
	CallerPhase::Configured(connect)
}
