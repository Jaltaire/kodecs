use assert_matches::assert_matches;

use Action::*;
use ControlTypes::*;
use Packet::*;

use crate::protocol::time::Rtt;

use super::*;

const MILLIS: Duration = Duration::from_millis(1);
const SND: Duration = MILLIS;
const TSBPD: Duration = Duration::from_secs(1);

fn remote_addr() -> SocketAddr {
	([127, 0, 0, 1], 2223).into()
}

fn remote_sockid() -> SocketId {
	SocketId(2)
}

fn local_sockid() -> SocketId {
	SocketId(2)
}

fn new_connection(now: Instant) -> Connection {
	Connection {
		settings: ConnectionSettings {
			remote: remote_addr(),
			remote_sockid: remote_sockid(),
			local_sockid: local_sockid(),
			peer_last_seen: now,
			peer_too_late_packet_drop: true,
			socket_start_time: now,
			rtt: Duration::default(),
			init_seq_num: SeqNumber::new_truncate(0),
			max_payload_size: PacketSize(1316),
			max_recv_payload_size: PacketSize(1456),
			max_flow_size: PacketCount(8192),
			send_tsbpd_latency: TSBPD,
			recv_tsbpd_latency: TSBPD,
			recv_buffer_size: PacketCount(1024),
			send_buffer_size: PacketCount(1024),
			stream_id: None,
			bandwidth: LiveBandwidthMode::Unlimited,
			statistics_interval: Duration::from_secs(10),
			peer_idle_timeout: Duration::from_secs(5),
			too_late_packet_drop: true,
		},
		cipher: None,
		handshake: crate::protocol::handshake::Handshake::Connector,
	}
}

fn media(seq: SeqNumber, payload: &'static [u8]) -> (Packet, SocketAddr) {
	(
		Data(DataPacket {
			dest_sockid: local_sockid(),
			seq_number: seq,
			message_number: MsgNumber::new_truncate(seq.0),
			message_loc: PacketLocation::ONLY,
			in_order_delivery: false,
			retransmitted: false,
			encryption: DataEncryption::None,
			timestamp: TimeStamp::MIN,
			payload: Bytes::from_static(payload),
		}),
		remote_addr(),
	)
}

// libsrt v1.5.6, CUDT::handleSocketPacketReception: bufidx >= capacity
// rejects an arrival and breaks an empty TSBPD/TLPKTDROP connection. That receiver resumes at the
// arrival instead, counting the gap as dropped, since a sender drops too-late packets unannounced.
#[test]
fn receive_window_edges() {
	let now = Instant::ZERO;
	let base = SeqNumber(SeqNumber::MAX - 2);
	for occupied in [false, true] {
		for late_drop in [false, true] {
			for offset in [3, 4, 5] {
				let mut config = new_connection(now);
				config.settings.init_seq_num = base;
				config.settings.recv_buffer_size = PacketCount(4);
				config.settings.too_late_packet_drop = late_drop;
				let mut c = DuplexConnection::new(config);
				if occupied {
					c.handle_packet_input(now, Ok(media(base, b"first")));
				}
				let action = c.handle_input(now, Input::Packet(Ok(media(base + offset, b"last"))));
				if offset == 3 {
					assert_matches!(
						action,
						SendPacket((
							Control(ControlPacket {
								control_type: Nak(_),
								..
							}),
							_
						))
					);
					assert_eq!(c.statistics().rx_unique_data, 1 + u64::from(occupied));
				} else if !occupied && late_drop {
					assert_matches!(action, WaitForData(_));
					assert_eq!(
						c.next_data(now.saturating_add(TSBPD)).map(|m| m.1),
						Some(Bytes::from_static(b"last"))
					);
					assert_eq!(c.statistics().rx_rejected_data, 0);
					assert_eq!(c.statistics().rx_dropped_data, u64::from(offset));
					continue;
				} else {
					assert_matches!(action, WaitForData(_));
					assert_eq!(
						c.next_data(now.saturating_add(TSBPD)).map(|m| m.1),
						occupied.then(|| Bytes::from_static(b"first"))
					);
				}
				assert_eq!(c.statistics().rx_rejected_data, u64::from(offset >= 4));
				assert_eq!(c.statistics().rx_dropped_data, 0);
			}
		}
	}
}

#[test]
fn gap_feedback_repair_and_timer_only_playout() {
	let start = Instant::ZERO;
	let base = SeqNumber(SeqNumber::MAX - 1);
	for repair in [false, true] {
		let mut config = new_connection(start);
		config.settings.init_seq_num = base;
		config.settings.recv_buffer_size = PacketCount(4);
		let mut c = DuplexConnection::new(config);
		c.handle_packet_input(start, Ok(media(base + 2, b"third")));
		for now in [start, start.saturating_add(TSBPD / 2)] {
			c.check_timers(now);
			let Some((
				Control(ControlPacket {
					control_type: Nak(holes),
					..
				}),
				_,
			)) = c.next_packet(now)
			else {
				panic!("expected in-window loss feedback");
			};
			assert_eq!(holes.iter_ranges().collect::<Vec<_>>(), [(base, base + 1)]);
		}
		let now = start.saturating_add(TSBPD / 2);
		if repair {
			c.handle_packet_input(now, Ok(media(base + 1, b"second")));
			c.handle_packet_input(now, Ok(media(base, b"first")));
		} else {
			// The same loss is explicitly abandoned twice, then crossed by playout.
			let request = Control(ControlPacket {
				dest_sockid: local_sockid(),
				timestamp: TimeStamp::MIN + TSBPD / 2,
				control_type: ControlTypes::new_drop_request(MsgNumber(0), base + 1..base + 2),
			});
			for _ in 0..2 {
				c.handle_packet_input(now, Ok((request.clone(), remote_addr())));
			}
			assert_eq!(c.statistics().rx_dropped_data, 1);
		}
		let release = start.saturating_add(TSBPD + Duration::from_millis(5));
		c.check_timers(release);
		if repair {
			assert_eq!(c.next_data(release).unwrap().1, &b"first"[..]);
			assert_eq!(c.next_data(release).unwrap().1, &b"second"[..]);
		}
		assert_eq!(c.next_data(release).unwrap().1, &b"third"[..]);
		c.handle_packet_input(release, Ok(media(base, b"late copy")));
		assert_eq!(c.statistics().rx_belated_data, 1);
		assert_eq!(c.statistics().rx_dropped_data, if repair { 0 } else { 2 });
	}
}

/// A peer's junk is counted and ignored rather than logged above debug.
#[test]
fn junk_is_counted() {
	let now = Instant::ZERO;
	let mut c = DuplexConnection::new(new_connection(now));
	let (packet, _) = media(SeqNumber::new_truncate(0), b"elsewhere");
	c.handle_packet_input(now, Ok((packet, ([127, 0, 0, 1], 9999).into())));
	let (mut packet, from) = media(SeqNumber::new_truncate(0), b"another socket");
	if let Data(data) = &mut packet {
		data.dest_sockid = SocketId(7);
	}
	c.handle_packet_input(now, Ok((packet, from)));
	c.handle_packet_input(now, Err(PacketParseError::NotEnoughData.into()));

	assert_eq!(c.statistics().rx_unsolicited, 2);
	assert_eq!(c.statistics().rx_parse_errors, 1);
	assert_eq!(c.statistics().rx_all_packets, 0);
	assert!(c.is_open());
}

/// A data packet larger than the negotiated MSS allows is refused before it takes a slot.
#[test]
fn an_oversized_payload_is_refused() {
	let now = Instant::ZERO;
	let mut c = DuplexConnection::new(new_connection(now));
	static OVERSIZED: [u8; 1457] = [0; 1457];
	c.handle_packet_input(now, Ok(media(SeqNumber(0), &OVERSIZED)));
	assert_eq!(c.statistics().rx_rejected_data, 1);
	assert_eq!(c.statistics().rx_unique_data, 0);
	c.handle_packet_input(now, Ok(media(SeqNumber(0), &OVERSIZED[..1456])));
	assert_eq!(c.statistics().rx_unique_data, 1);
}

#[test]
fn idle_ends_network_input_while_local_playout_drains() {
	let now = Instant::ZERO;
	for shutdown in [false, true] {
		let mut config = new_connection(now);
		let latency = Duration::from_secs(8);
		config.settings.recv_tsbpd_latency = latency;
		let idle = now.saturating_add(config.settings.peer_idle_timeout);
		let mut c = DuplexConnection::new(config);
		c.handle_packet_input(now, Ok(media(SeqNumber(0), b"final")));
		if shutdown {
			c.handle_packet_input(
				now,
				Ok((
					Control(ControlPacket {
						timestamp: TimeStamp::MIN,
						dest_sockid: local_sockid(),
						control_type: Shutdown,
					}),
					remote_addr(),
				)),
			);
		}
		c.check_timers(idle);
		c.handle_packet_input(idle, Ok(media(SeqNumber(1), b"expired")));
		assert_eq!(c.statistics().rx_unique_data, 1);
		let release = now.saturating_add(latency);
		assert_eq!(c.next_timer(idle, true), release);
		assert!(c.next_data(idle).is_none());
		assert_eq!(c.next_data(release).unwrap().1, &b"final"[..]);
		assert!(c.should_close(release));
	}
}

#[test]
fn input_data_close() {
	let start = Instant::ZERO;
	let mut config = new_connection(start);
	config.settings.init_seq_num = SeqNumber(2);
	let mut connection = DuplexConnection::new(config);

	let mut now = start;
	assert_matches!(connection.handle_input(now, Input::Timer), WaitForData(_));
	assert_eq!(
		connection.handle_input(now, Input::Data(Some((start, Bytes::new())))),
		WaitForData(SND)
	);
	assert_eq!(
		connection.handle_input(now, Input::Data(Some((start, Bytes::new())))),
		WaitForData(SND)
	);

	assert_eq!(
		connection.handle_input(now, Input::Data(None)),
		WaitForData(SND),
		"input data 'close' should drain the send buffers"
	);

	now = now.saturating_add(SND);
	assert_matches!(connection.handle_input(now, Input::Timer), SendPacket((Data(_), _)));
	assert_matches!(connection.handle_input(now, Input::Timer), WaitForData(_));
	now = now.saturating_add(SND);
	assert_matches!(connection.handle_input(now, Input::Timer), SendPacket((Data(_), _)));

	// acknowledge first packet
	let packet = Control(ControlPacket {
		timestamp: TimeStamp::MIN,
		dest_sockid: SocketId(2),
		control_type: Ack(Acknowledgement::Full(
			SeqNumber(3),
			AckStatistics {
				rtt: Rtt::new(TimeSpan::ZERO, TimeSpan::ZERO).unwrap(),
				buffer_available: 10000,
				packet_receive_rate: None,
				estimated_link_capacity: None,
				data_receive_rate: None,
			},
			FullAckSeqNumber::INITIAL,
		)),
	});
	assert_eq!(
		connection.handle_input(now, Input::Packet(Ok((packet, remote_addr())))),
		SendPacket((
			Control(ControlPacket {
				timestamp: TimeStamp::from_micros(2_000),
				dest_sockid: SocketId(2),
				control_type: Ack2(FullAckSeqNumber::INITIAL),
			}),
			remote_addr()
		))
	);

	// if the last packet was not acknowledged wait for drain timeout to actually close
	//  which can include sending keep alive messages too
	now = now.saturating_add(Duration::from_secs(4));
	assert_matches!(
		connection.handle_input(now, Input::Timer),
		SendPacket((
			Control(ControlPacket {
				control_type: Shutdown,
				..
			}),
			_
		))
	);
	assert_eq!(connection.handle_input(now, Input::Timer), Close);
}

/// A driver with no room for released data isn't woken by a message waiting for that room.
#[test]
fn a_full_driver_sleeps_through_a_waiting_message() {
	let start = Instant::ZERO;
	let mut sender = DuplexConnection::new(new_connection(start));
	let mut receiver = DuplexConnection::new(new_connection(start));

	sender.handle_input(start, Input::Data(Some((start, Bytes::from_static(b"payload")))));
	let now = start.saturating_add(SND);
	let SendPacket(packet) = sender.handle_input(now, Input::Timer) else {
		panic!("the payload goes out once the send period passes");
	};
	receiver.handle_packet_input(now, Ok(packet));

	let now = now.saturating_add(TSBPD * 2);
	receiver.check_timers(now);
	assert_eq!(receiver.next_timer(now, true), now, "the message is due");
	assert!(receiver.next_timer(now, false) > now);
	assert!(receiver.next_data(now).is_some());
}

#[test]
fn too_late_packet_drop() {
	let start = Instant::ZERO;
	let mut connection = DuplexConnection::new(new_connection(start));

	let mut now = start;
	assert_matches!(connection.handle_input(now, Input::Timer), WaitForData(_));
	assert_eq!(
		connection.handle_input(now, Input::Data(Some((start, Bytes::new())))),
		WaitForData(SND)
	);
	// the last packet sent is kept around for retransmit on flush
	// keeping this original behavior intact otherwise integration tests fail
	assert_eq!(
		connection.handle_input(now, Input::Data(Some((start, Bytes::new())))),
		WaitForData(SND)
	);

	now = now.saturating_add(SND);
	assert_matches!(
		connection.handle_input(now, Input::Timer),
		SendPacket((Data(DataPacket { seq_number, retransmitted: false, .. }), _)) if seq_number.0 == 0
	);
	assert_matches!(
		connection.handle_input(now, Input::Timer),
		SendPacket((Data(DataPacket {seq_number, retransmitted: false, ..}), _)) if seq_number.0 == 1
	);

	// Both unacknowledged probe packets are retransmitted, paced a period apart: an idle
	// sender banks no burst.
	now = now.saturating_add(TSBPD);

	assert_matches!(
		connection.handle_input(now, Input::Timer),
		SendPacket((Data(DataPacket {seq_number, retransmitted: true, ..}), _)) if seq_number.0 == 0
	);
	assert_eq!(connection.handle_input(now, Input::Timer), WaitForData(SND));
	now = now.saturating_add(SND);
	assert_matches!(
		connection.handle_input(now, Input::Timer),
		SendPacket((Data(DataPacket {seq_number, retransmitted: true, ..}), _)) if seq_number.0 == 1
	);

	assert_matches!(connection.handle_input(now, Input::Timer), WaitForData(_));

	now = now.saturating_add(TSBPD / 4); // TSBPD * 1.25
	assert_matches!(connection.handle_input(now, Input::Timer), WaitForData(_));

	// https://datatracker.ietf.org/doc/html/draft-sharabayko-srt-00#section-3.2.9
	//
	// 3.2.9.  Message Drop Request
	//
	//    A Message Drop Request control packet is sent by the sender to the
	//    receiver when it requests the retransmission of an unacknowledged
	//    packet (all or part of a message) which is not present in the
	//    sender's buffer.  This may happen, for example, when a TTL parameter
	//    (passed in the sending function) triggers a timeout for
	//    retransmitting lost packets which constitute parts of a message,
	//    causing these packets to be removed from the sender's buffer.
	//
	//    The sender notifies the receiver that it must not wait for
	//    retransmission of this message.  Note that a Message Drop Request
	//    control packet is not sent if the Too Late Packet Drop mechanism
	//    (Section 4.6) causes the sender to drop a message, as in this case
	//    the receiver is expected to drop it anyway.
	assert_eq!(
		connection.handle_input(
			now,
			Input::Packet(Ok((
				Control(ControlPacket {
					timestamp: TimeStamp::MIN + 2 * SND + TSBPD + TSBPD / 4,
					dest_sockid: remote_sockid(),
					control_type: Nak((SeqNumber(0)..SeqNumber(2)).into()),
				}),
				remote_addr()
			)))
		),
		SendPacket((
			Control(ControlPacket {
				timestamp: TimeStamp::MIN + 2 * SND + TSBPD + TSBPD / 4,
				dest_sockid: remote_sockid(),
				control_type: DropRequest {
					msg_to_drop: MsgNumber(0),
					range: SeqNumber(0)..=SeqNumber(1)
				}
			}),
			remote_addr()
		))
	);
}

/// Send one payload at the first send period and return when it went out.
fn send_one(c: &mut DuplexConnection, start: Instant) -> Instant {
	c.handle_input(start, Input::Data(Some((start, Bytes::from_static(b"payload")))));
	let now = start.saturating_add(SND);
	assert_matches!(
		c.handle_input(now, Input::Timer),
		SendPacket((
			Data(DataPacket {
				retransmitted: false,
				..
			}),
			_
		))
	);
	now
}

/// With no loss to report, nothing but the retransmission timeout wakes a sender holding an
/// unacknowledged packet, and polling at that exact instant resends it.
#[test]
fn a_retransmission_timeout_wakes_the_driver() {
	let start = Instant::ZERO;
	let mut c = DuplexConnection::new(new_connection(start));
	let sent = send_one(&mut c, start);
	// With no RTT measured, the timeout is mean + 4 * variance + 2 * SYN.
	assert_eq!(c.handle_input(sent, Input::Timer), WaitForData(2 * Timers::SYN));
	let rto = sent.saturating_add(2 * Timers::SYN);
	assert_matches!(
		c.handle_input(rto, Input::Timer),
		SendPacket((
			Data(DataPacket {
				retransmitted: true,
				..
			}),
			_
		))
	);
}

/// A closing sender whose last packet is never acknowledged shuts down at its drain deadline,
/// and polling at that exact instant does it, waking for nothing in between but its own timers.
#[test]
fn shutdown_fires_at_its_deadline() {
	let start = Instant::ZERO;
	let mut config = new_connection(start);
	// Otherwise the late packet is dropped, which flushes the sender early.
	config.settings.peer_too_late_packet_drop = false;
	let mut c = DuplexConnection::new(config);
	let mut now = send_one(&mut c, start);
	assert_matches!(c.handle_input(now, Input::Data(None)), WaitForData(_));
	let deadline = now.saturating_add(2 * TSBPD);

	let mut wakes = 0;
	loop {
		match c.handle_input(now, Input::Timer) {
			WaitForData(wait) => {
				assert!(!wait.is_zero(), "spun at {now:?}");
				now = now.saturating_add(wait);
				wakes += 1;
			}
			SendPacket((
				Control(ControlPacket {
					control_type: Shutdown, ..
				}),
				_,
			)) => break,
			SendPacket(_) => {}
			action => panic!("{action:?} before shutdown"),
		}
	}
	assert_eq!(now, deadline);
	// Retransmission timeouts back off and a keepalive goes out each second.
	assert!(wakes < 20, "woke {wakes} times");
	assert_eq!(c.handle_input(now, Input::Timer), Close);
}

/// A driver that only calls `check_timers` sleeps between deadlines on a quiet link, and
/// still finds the statistics report the timer found due when it asks.
#[test]
fn a_timer_only_driver_neither_spins_nor_loses_statistics() {
	let start = Instant::ZERO;
	let mut config = new_connection(start);
	config.settings.peer_idle_timeout = Duration::from_secs(60);
	config.settings.statistics_interval = Duration::from_secs(1);
	let mut c = DuplexConnection::new(config);

	let mut now = start;
	let mut wakes = 0;
	while now < start.saturating_add(Duration::from_secs(30)) {
		let next = c.check_timers(now);
		while c.next_packet(now).is_some() {}
		assert!(next > now, "spun at {now:?}");
		now = next;
		wakes += 1;
	}
	// A keepalive and a statistics report each second, at the same instants.
	assert!(wakes <= 31, "woke {wakes} times");
	assert!(c.should_update_statistics(now));
	assert!(!c.should_update_statistics(now), "one report per interval");
}

/// A NAK reports no more losses than fit a segment's payload, so a burst of scattered losses
/// takes several NAKs rather than one the network can't carry.
#[test]
fn a_nak_fits_the_negotiated_segment() {
	let start = Instant::ZERO;
	let mut c = DuplexConnection::new(new_connection(start));
	// Every other packet lost: one loss list entry each.
	for n in 0..1000 {
		c.handle_packet_input(start, Ok(media(SeqNumber(2 * n), b"")));
	}
	while c.next_packet(start).is_some() {}

	let largest = media(SeqNumber(0), &[0; 1456]).0.wire_size();
	let now = start.saturating_add(Duration::from_millis(100));
	let mut reported = 0;
	loop {
		c.check_timers(now);
		let Some((packet, _)) = c.next_packet(now) else {
			break;
		};
		if let Control(ControlPacket {
			control_type: Nak(ref losses),
			..
		}) = packet
		{
			assert!(packet.wire_size() <= largest, "{} bytes", packet.wire_size());
			reported += losses.iter_compressed().count();
		}
	}
	assert_eq!(reported, 1456 / 4, "one full NAK this period");
}

/// A connection that received media and then ends its own stream closes once the application
/// takes that media: the peer stops on our SHUTDOWN, so no ACK2 for it ever comes.
#[test]
fn closing_after_receiving_awaits_no_ack2() {
	let start = Instant::ZERO;
	let mut c = DuplexConnection::new(new_connection(start));
	c.handle_packet_input(start, Ok(media(SeqNumber(0), b"last")));

	let mut now = start;
	let mut input = Input::Data(None);
	let mut released = false;
	loop {
		match c.handle_input(now, input) {
			Close => break,
			ReleaseData(_) => {
				released = true;
				input = Input::DataReleased;
			}
			SendPacket(_) => input = Input::PacketSent,
			WaitForData(wait) => {
				now = now.saturating_add(wait);
				input = Input::Timer;
			}
			action => panic!("{action:?}"),
		}
	}
	assert!(released);
	assert_eq!(now, start.saturating_add(TSBPD), "closed as the media is released");
}

/// A driver that drains `next_packet` without reporting `PacketSent` still paces: the pacer
/// idles once it has sent all it had, so a frame queued later doesn't find credit for the idle
/// periods in between.
#[test]
fn a_split_driver_keeps_pacing_after_idling() {
	let start = Instant::ZERO;
	let mut c = DuplexConnection::new(new_connection(start));
	let sent = |c: &mut DuplexConnection, now: Instant| {
		c.check_timers(now);
		std::iter::from_fn(|| c.next_packet(now))
			.filter(|(p, _)| matches!(p, Data(_)))
			.count()
	};
	c.handle_data_input(start, Some((start, Bytes::from_static(b"first"))));
	assert_eq!(sent(&mut c, start.saturating_add(SND)), 1);

	let frame = start.saturating_add(11 * SND);
	for _ in 0..10 {
		c.handle_data_input(frame, Some((frame, Bytes::from_static(b"frame"))));
	}
	assert_eq!(sent(&mut c, frame), 1, "one period's worth");
	assert_eq!(sent(&mut c, frame.saturating_add(SND)), 1);
}
