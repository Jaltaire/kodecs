use pretty_assertions::assert_eq;

use super::*;

use DataPacketAction::*;
use DataPacketError::*;

fn basic_pack() -> DataPacket {
	DataPacket {
		seq_number: SeqNumber(1),
		message_loc: PacketLocation::ONLY,
		in_order_delivery: false,
		encryption: DataEncryption::None,
		retransmitted: false,
		message_number: MsgNumber(0),
		timestamp: TimeStamp::from_micros(0),
		dest_sockid: SocketId(4),
		payload: b"basic payload"[..].into(),
	}
}

/// Clearing on close moves past what it held, so a late copy of a packet it already
/// acknowledged is refused rather than delivered again.
#[test]
fn clear_refuses_what_it_held() {
	let start = Instant::ZERO;
	let mut buf = ReceiveBuffer::new(start, Duration::from_secs(2), true, SeqNumber(1), PacketCount(8192));
	let packet = basic_pack();
	assert!(buf.push_packet(start, packet.clone()).is_ok());
	buf.clear();
	assert_eq!(buf.next_ack_dsn(), SeqNumber(2));
	assert!(matches!(buf.push_packet(start, packet), Err(PacketTooLate { .. })));
	buf.assert_bounded();
}

#[test]
fn not_ready_empty() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(3);

	let mut buf = ReceiveBuffer::new(start, tsbpd, true, init_seq_num, PacketCount(8192));

	assert_eq!(buf.next_ack_dsn(), init_seq_num);
	assert_eq!(buf.next_message_release_time(), None);
	assert_eq!(buf.pop_next_message(start), Ok(None));
}

#[test]
fn multi_packet_message_lost_last_packet() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(0);

	let mut buf = ReceiveBuffer::new(start, tsbpd, true, init_seq_num, PacketCount(8192));

	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num,
				message_loc: PacketLocation::FIRST,
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert_eq!(buf.next_ack_dsn(), init_seq_num + 1);
	assert_eq!(
		buf.next_message_release_time(),
		Some(start.saturating_add(tsbpd + buf.tsbpd_tolerance))
	);
	assert_eq!(buf.pop_next_message(start.saturating_add(tsbpd)), Ok(None));

	// 1 lost packet
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 2,
				message_loc: PacketLocation::FIRST,
				..basic_pack()
			}
		),
		Ok(ReceivedWithLoss([init_seq_num + 1].iter().collect()))
	);
	assert_eq!(buf.next_ack_dsn(), init_seq_num + 1);
	assert_eq!(
		buf.next_message_release_time(),
		Some(start.saturating_add(tsbpd + buf.tsbpd_tolerance))
	);
	assert_eq!(
		buf.pop_next_message(start.saturating_add(tsbpd * 2)),
		Err(MessageError {
			too_late_packets: SeqNumber(0)..SeqNumber(3),
			delay: TimeSpan::from_millis(2_000)
		})
	);
}

#[test]
fn multi_packet_message_incomplete_transmission() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(5);

	let mut buf = ReceiveBuffer::new(start, tsbpd, true, init_seq_num, PacketCount(8192));

	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num,
				message_loc: PacketLocation::FIRST,
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert_eq!(buf.next_ack_dsn(), init_seq_num + 1);
	assert_eq!(
		buf.next_message_release_time(),
		Some(start.saturating_add(tsbpd + buf.tsbpd_tolerance))
	);
	assert_eq!(buf.pop_next_message(start.saturating_add(tsbpd)), Ok(None));
	assert_eq!(buf.pop_next_message(start.saturating_add(tsbpd)), Ok(None));

	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 1,
				message_loc: PacketLocation::empty(),
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 2,
			recovered: false
		})
	);
	assert_eq!(buf.next_ack_dsn(), init_seq_num + 2);
	assert_eq!(
		buf.next_message_release_time(),
		Some(start.saturating_add(tsbpd + buf.tsbpd_tolerance))
	);
	assert_eq!(buf.pop_next_message(start.saturating_add(tsbpd)), Ok(None));
}

#[test]
fn single_packet_message_ready() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(5);

	let mut buf = ReceiveBuffer::new(start, tsbpd, true, init_seq_num, PacketCount(8192));

	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num,
				message_loc: PacketLocation::FIRST | PacketLocation::LAST,
				payload: b"hello"[..].into(),
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 1,
				message_loc: PacketLocation::empty(),
				payload: b"no"[..].into(),
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 2,
			recovered: false
		})
	);
	assert_eq!(buf.next_ack_dsn(), init_seq_num + 2);
	assert_eq!(buf.next_message_release_time(), Some(start.saturating_add(tsbpd)));
	assert_eq!(
		buf.pop_next_message(start.saturating_add(tsbpd * 2)),
		Ok(Some((start, b"hello"[..].into())))
	);
}

#[test]
fn push_packet_multi_packet_message_ready() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(5);

	let mut buf = ReceiveBuffer::new(start, tsbpd, true, init_seq_num, PacketCount(8192));
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num,
				message_loc: PacketLocation::FIRST,
				payload: b"hello"[..].into(),
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 1,
				message_loc: PacketLocation::empty(),
				payload: b"yas"[..].into(),
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 2,
			recovered: false
		})
	);
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 2,
				message_loc: PacketLocation::LAST,
				payload: b"nas"[..].into(),
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 3,
			recovered: false
		})
	);
	assert_eq!(buf.next_ack_dsn(), init_seq_num + 3);
	assert_eq!(buf.next_message_release_time(), Some(start.saturating_add(tsbpd)));
	assert_eq!(buf.pop_next_message(start), Ok(None));
	assert_eq!(
		buf.pop_next_message(start.saturating_add(tsbpd * 2)),
		Ok(Some((start, b"helloyasnas"[..].into())))
	);

	assert_eq!(buf.buffer.len(), 0);
}

#[test]
fn prepare_loss_list() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(5);
	let mean_rtt = TimeSpan::from_micros(10_000);

	let mut buf = ReceiveBuffer::new(start, tsbpd, true, init_seq_num, PacketCount(8192));

	assert_eq!(buf.prepare_loss_list(start, mean_rtt, usize::MAX), None);

	let now = start;
	assert_eq!(
		buf.push_packet(
			now,
			DataPacket {
				seq_number: init_seq_num,
				message_loc: PacketLocation::FIRST,
				payload: b"hello"[..].into(),
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert_eq!(
		buf.push_packet(
			now,
			DataPacket {
				seq_number: init_seq_num + 5,
				message_loc: PacketLocation::LAST,
				payload: b"yas"[..].into(),
				..basic_pack()
			},
		),
		Ok(ReceivedWithLoss((init_seq_num + 1..init_seq_num + 5).into()))
	);
	assert_eq!(buf.prepare_loss_list(now, mean_rtt, usize::MAX), None);

	let now = now + mean_rtt;
	assert_eq!(
		buf.push_packet(
			now,
			DataPacket {
				seq_number: init_seq_num + 15,
				message_loc: PacketLocation::LAST,
				payload: b"nas"[..].into(),
				..basic_pack()
			}
		),
		Ok(ReceivedWithLoss((init_seq_num + 6..init_seq_num + 15).into()))
	);
	assert_eq!(buf.prepare_loss_list(now, mean_rtt, usize::MAX), None);

	let now = now + mean_rtt * 3;
	assert_eq!(
		buf.prepare_loss_list(now, mean_rtt, usize::MAX),
		Some((1..5).chain(6..15).map(|a| init_seq_num + a).collect())
	);
	assert_eq!(buf.prepare_loss_list(now, mean_rtt, usize::MAX), None);
}

#[test]
fn drop_too_late_packets() {
	// packets:
	//  (0) missing
	//  (1) late
	//  (0) missing
	//  (2) on time

	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(0);

	let mut buf = ReceiveBuffer::new(start, tsbpd, true, init_seq_num, PacketCount(8192));

	let now = start;
	let _ = buf.push_packet(
		now,
		DataPacket {
			seq_number: init_seq_num + 1,
			message_loc: PacketLocation::FIRST,
			..basic_pack()
		},
	);
	assert_eq!(buf.pop_next_message(now), Ok(None));
	assert_eq!(buf.next_ack_dsn(), init_seq_num);

	let now = now.saturating_add(tsbpd);
	let _ = buf.push_packet(
		now,
		DataPacket {
			timestamp: TimeStamp::MIN + tsbpd,
			seq_number: init_seq_num + 3,
			payload: b"test"[..].into(),
			..basic_pack()
		},
	);
	assert_eq!(buf.pop_next_message(now), Ok(None));
	assert_eq!(buf.next_ack_dsn(), init_seq_num);

	// 5 ms buffer release tolerance, we are ok with releasing them 5ms late
	let now = now.saturating_add(Duration::from_millis(5));
	// it should drop all packets before and including the last late packet
	assert_eq!(
		buf.pop_next_message(now),
		Err(MessageError {
			too_late_packets: SeqNumber(0)..SeqNumber(2),
			delay: TimeSpan::from_millis(5)
		})
	);
	assert_eq!(buf.next_ack_dsn(), SeqNumber(2));

	// it should continue to wait for any remaining missing packets
	assert_eq!(buf.pop_next_message(now), Ok(None));
	assert_eq!(buf.next_ack_dsn(), SeqNumber(2));
}

#[test]
fn not_dropping_too_late_packets() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(5);

	let mut buf = ReceiveBuffer::new(start, tsbpd, false, init_seq_num, PacketCount(8192));

	let now = start;
	let _ = buf.push_packet(
		now,
		DataPacket {
			seq_number: init_seq_num + 1,
			message_loc: PacketLocation::FIRST,
			payload: b"hello"[..].into(),
			..basic_pack()
		},
	);
	let _ = buf.push_packet(
		now,
		DataPacket {
			seq_number: init_seq_num + 2,
			message_loc: PacketLocation::MIDDLE,
			payload: b"hello"[..].into(),
			..basic_pack()
		},
	);
	assert_eq!(buf.pop_next_message(now), Ok(None));
	assert_eq!(buf.next_ack_dsn(), init_seq_num);

	let now = now.saturating_add(tsbpd);
	let _ = buf.push_packet(
		now,
		DataPacket {
			timestamp: TimeStamp::MIN + tsbpd,
			seq_number: init_seq_num + 5,
			message_loc: PacketLocation::ONLY,
			payload: b"yas"[..].into(),
			..basic_pack()
		},
	);
	assert_eq!(buf.pop_next_message(now), Ok(None));
	assert_eq!(buf.next_ack_dsn(), init_seq_num);

	// 2 ms buffer release tolerance, we are ok with releasing them 2ms late
	let now = now.saturating_add(Duration::from_millis(5));
	// it should not drop packets
	assert_eq!(buf.pop_next_message(now), Ok(None));
	assert_eq!(buf.next_ack_dsn(), init_seq_num, "{buf:?}");

	// 2 ms buffer release tolerance, we are ok with releasing them 2ms late
	let now = now.saturating_add(tsbpd).saturating_add(Duration::from_millis(5));
	// it should not drop packets
	assert_eq!(buf.pop_next_message(now), Ok(None));
	assert_eq!(buf.next_ack_dsn(), init_seq_num);

	assert_eq!(buf.pop_next_message(now), Ok(None));
	assert_eq!(buf.next_ack_dsn(), init_seq_num);
}

#[test]
fn drop_message() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(5);
	let mean_rtt = TimeSpan::from_micros(10_000);

	let mut buf = ReceiveBuffer::new(start, tsbpd, true, init_seq_num, PacketCount(8192));

	let now = start;
	assert_eq!(
		buf.push_packet(
			now,
			DataPacket {
				seq_number: init_seq_num + 3,
				message_loc: PacketLocation::LAST,
				payload: b"yas"[..].into(),
				..basic_pack()
			},
		),
		Ok(ReceivedWithLoss((init_seq_num..init_seq_num + 3).into()))
	);

	// fully out of bounds
	assert_eq!(buf.drop_packets(init_seq_num + 9..init_seq_num + 12), 0);

	// only drop packets that are marked Lost, i.e. pending NAK
	assert_eq!(buf.drop_packets(init_seq_num - 1..init_seq_num + 5), 3);

	// no longer schedule the dropped packets for NAK
	let now = now + mean_rtt * 3;
	assert_eq!(buf.prepare_loss_list(now, mean_rtt, usize::MAX), None);
}

#[test]
fn playout_latency_for_media_sent_before_origin() {
	let ms = Duration::from_millis;
	let start = Instant::ZERO;
	for first in [SeqNumber(1), SeqNumber(0)] {
		let mut buf = ReceiveBuffer::new(start, ms(120), true, first, PacketCount(8));
		buf.synchronize_clock(start, TimeStamp::from_micros(20_000));
		buf.push_packet(start, basic_pack()).unwrap();
		let release = start.saturating_add(ms(100));
		let deadline = if first == SeqNumber(1) {
			release
		} else {
			release.saturating_add(ms(5))
		};
		assert_eq!(buf.next_message_release_time(), Some(deadline));
		assert_eq!(buf.pop_next_message(deadline.saturating_sub(ms(1))), Ok(None));
		if first == SeqNumber(0) {
			assert_eq!(
				buf.pop_next_message(deadline).unwrap_err().delay,
				TimeSpan::from_millis(5)
			);
		}
		assert_eq!(buf.pop_next_message(deadline), Ok(Some((start, basic_pack().payload))));
	}
}

#[test]
fn late_drop_preserves_complete_message_after_gap() {
	let start = Instant::ZERO;
	let mut buf = ReceiveBuffer::new(start, Duration::from_secs(1), true, SeqNumber(0), PacketCount(8));
	buf.push_packet(start, basic_pack()).unwrap();
	let deadline = buf.next_message_release_time().unwrap();
	assert!(buf.pop_next_message(deadline).is_err());
	assert_eq!(buf.pop_next_message(deadline), Ok(Some((start, basic_pack().payload))));
}

#[test]
fn explicit_drop_releases_the_next_message_without_late_drop() {
	let start = Instant::ZERO;
	let mut buf = ReceiveBuffer::new(start, Duration::ZERO, false, SeqNumber(10), PacketCount(8));
	buf.push_packet(
		start,
		DataPacket {
			seq_number: SeqNumber(11),
			..basic_pack()
		},
	)
	.unwrap();
	assert_eq!(buf.drop_packets(SeqNumber(10)..SeqNumber(11)), 1);
	assert_eq!(buf.next_ack_dsn(), SeqNumber(12));
	assert_eq!(buf.pop_next_message(start), Ok(Some((start, basic_pack().payload))));
}

#[test]
fn drop_packets_across_the_wrap() {
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(SeqNumber::MAX - 2);
	let mut buf = ReceiveBuffer::new(start, Duration::from_secs(2), true, init_seq_num, PacketCount(8192));

	// Lose the two before the wrap and the two after it.
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 4,
				message_loc: PacketLocation::LAST,
				payload: b"yas"[..].into(),
				..basic_pack()
			},
		),
		Ok(ReceivedWithLoss((init_seq_num..init_seq_num + 4).into()))
	);

	// A peer's backwards range drops nothing.
	assert_eq!(buf.drop_packets(init_seq_num + 3..init_seq_num + 1), 0);
	// One that crosses the wrap drops on both sides of it.
	assert_eq!(buf.drop_packets(init_seq_num + 1..init_seq_num + 3), 2);
	assert_eq!(buf.drop_packets(init_seq_num - 1..init_seq_num + 9), 2);
}

#[test]
fn buffer_sizing() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(5);

	let mut buf = ReceiveBuffer::new(start, tsbpd, true, init_seq_num, PacketCount(10));

	assert_eq!(buf.buffer_available(), 10);

	// in order, no overrun
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num,
				..basic_pack()
			},
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert_eq!(buf.buffer_available(), 9);

	// normal, no overrun
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 8,
				..basic_pack()
			},
		),
		Ok(ReceivedWithLoss((init_seq_num + 1..init_seq_num + 8).into()))
	);
	assert_eq!(buf.buffer_available(), 1);

	// past end, overrun
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 10,
				..basic_pack()
			},
		),
		Err(PacketTooEarly {
			seq_number: init_seq_num + 10,
			buffer_available: 1,
			buffer_required: 2
		})
	);
	assert_eq!(buf.buffer_available(), 1);

	// normal, no overrun
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 9,
				..basic_pack()
			},
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert_eq!(buf.buffer_available(), 0);

	// past end, overrun
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 10,
				..basic_pack()
			},
		),
		Err(BufferFull {
			seq_number: init_seq_num + 10,
			buffer_size: 10
		})
	);
	assert_eq!(buf.buffer_available(), 0);

	// make room for last packetx
	buf.pop_next_message(start.saturating_add(tsbpd)).unwrap();
	assert_eq!(buf.buffer_available(), 1);

	// should work this time
	assert_eq!(
		buf.push_packet(
			start.saturating_add(tsbpd),
			DataPacket {
				seq_number: init_seq_num + 10,
				..basic_pack()
			},
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert_eq!(buf.buffer_available(), 0);
}

#[test]
fn rx_acknowledged_time() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(5);

	let mut buf = ReceiveBuffer::new(start, tsbpd, true, init_seq_num, PacketCount(10));

	let add_packet = |i, buf: &mut ReceiveBuffer| {
		buf.push_packet(
			start.saturating_add(Duration::from_micros(u64::from(i) * 10)),
			DataPacket {
				seq_number: init_seq_num + i,
				timestamp: TimeStamp::from_micros(i * 10),
				..basic_pack()
			},
		)
		.unwrap();
	};

	assert_eq!(buf.rx_acknowledged_time(), Duration::from_secs(0));

	add_packet(0, &mut buf);
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_secs(0));

	// in order, increases rx_acknowledged_time
	add_packet(1, &mut buf);
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_micros(10));

	// out of order, no change
	add_packet(3, &mut buf);
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_micros(10));

	// got missing paket, goes up
	add_packet(2, &mut buf);
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_micros(30));

	// pop packets
	buf.pop_next_message(start.saturating_add(tsbpd).saturating_add(Duration::from_micros(10)))
		.unwrap()
		.unwrap();
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_micros(20));

	buf.pop_next_message(start.saturating_add(tsbpd).saturating_add(Duration::from_micros(20)))
		.unwrap()
		.unwrap();
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_micros(10));

	buf.pop_next_message(start.saturating_add(tsbpd).saturating_add(Duration::from_micros(30)))
		.unwrap()
		.unwrap();
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_micros(0));

	buf.pop_next_message(start.saturating_add(tsbpd).saturating_add(Duration::from_micros(40)))
		.unwrap()
		.unwrap();
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_micros(0));

	assert_eq!(
		buf.pop_next_message(start.saturating_add(tsbpd).saturating_add(Duration::from_micros(40)))
			.unwrap(),
		None
	);
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_micros(0));
}

/// A NAK packs whole runs of losses until the next would overflow its capacity, and only the
/// losses it carries wait longer before they are reported again.
#[test]
fn a_nak_carries_whole_runs_within_its_capacity() {
	let start = Instant::ZERO;
	let mean_rtt = TimeSpan::from_millis(10);
	let mut buf = ReceiveBuffer::new(start, Duration::from_secs(2), true, SeqNumber(0), PacketCount(8192));
	// Losses: 1, 3..=5, 7, 9..=10.
	for n in [0, 2, 6, 8, 11] {
		let _ = buf.push_packet(
			start,
			DataPacket {
				seq_number: SeqNumber(n),
				..basic_pack()
			},
		);
	}
	buf.assert_bounded();
	assert!(buf.has_loss());
	let losses = |list: &[u32]| CompressedLossList::try_from_iter(list.iter().copied().map(SeqNumber));
	let now = start.saturating_add(Duration::from_secs(1));

	// 1 then 3..=5 fill three entries, and 7 would be a fourth.
	assert_eq!(buf.prepare_loss_list(now, mean_rtt, 3), losses(&[1, 3, 4, 5]));
	// 7 fits, but 9..=10 takes two entries, so it waits whole.
	assert_eq!(buf.prepare_loss_list(now, mean_rtt, 2), losses(&[7]));
	assert_eq!(buf.prepare_loss_list(now, mean_rtt, 2), losses(&[9, 10]));
	assert_eq!(buf.prepare_loss_list(now, mean_rtt, 2), None, "each waits k RTTs again");
	let later = now.saturating_add(Duration::from_millis(40));
	assert_eq!(
		buf.prepare_loss_list(later, mean_rtt, usize::MAX),
		losses(&[1, 3, 4, 5, 7, 9, 10])
	);
}

/// An empty live receiver resumes at a packet past its capacity, counting the gap the sender
/// dropped without notice, while one without late drop or with packets buffered refuses it.
#[test]
fn an_empty_buffer_resynchronizes_past_its_capacity() {
	let start = Instant::ZERO;
	let at = |seq_number| DataPacket {
		seq_number,
		..basic_pack()
	};
	let mut buf = ReceiveBuffer::new(start, Duration::ZERO, true, SeqNumber(5), PacketCount(10));
	assert_eq!(
		buf.push_packet(start, at(SeqNumber(25))),
		Ok(Received {
			lrsn: SeqNumber(26),
			recovered: false
		})
	);
	assert_eq!(buf.permanent_drops(), 20);
	buf.assert_bounded();
	assert_eq!(buf.pop_next_message(start).map(|m| m.is_some()), Ok(true));
	assert!(matches!(
		buf.push_packet(start, at(SeqNumber(24))),
		Err(PacketTooLate { .. })
	));

	// Packets still buffered mark the gap as the sender's to fill, not to skip.
	assert_eq!(
		buf.push_packet(start, at(SeqNumber(26))),
		Ok(Received {
			lrsn: SeqNumber(27),
			recovered: false
		})
	);
	assert!(matches!(
		buf.push_packet(start, at(SeqNumber(40))),
		Err(PacketTooEarly { .. })
	));

	let mut buf = ReceiveBuffer::new(start, Duration::ZERO, false, SeqNumber(5), PacketCount(10));
	assert!(matches!(
		buf.push_packet(start, at(SeqNumber(25))),
		Err(PacketTooEarly { .. })
	));
	assert_eq!(buf.permanent_drops(), 0);
}
