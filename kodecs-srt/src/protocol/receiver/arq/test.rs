use assert_matches::assert_matches;
use bytes::Bytes;

use DataPacketAction::*;

use super::*;

fn basic_pack() -> DataPacket {
	DataPacket {
		seq_number: SeqNumber(0),
		message_loc: PacketLocation::FIRST,
		in_order_delivery: false,
		encryption: DataEncryption::None,
		retransmitted: false,
		message_number: MsgNumber(0),
		timestamp: TimeStamp::from_micros(0),
		dest_sockid: SocketId(4),
		payload: Bytes::from(vec![0; 10]),
	}
}

#[test]
fn handle_data_packet_with_loss() {
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(5);
	let mut arq =
		AutomaticRepeatRequestAlgorithm::new(start, Duration::from_secs(2), true, init_seq_num, PacketCount(8192));

	assert_eq!(arq.on_full_ack_event(start), None);
	assert_eq!(arq.on_nak_event(start), None);
	assert_eq!(
		arq.pop_next_message(start.saturating_add(Duration::from_secs(10))),
		Ok(None)
	);
	assert!(arq.is_drained());

	assert_eq!(
		arq.handle_data_packet(
			start,
			DataPacket {
				seq_number: init_seq_num,
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert!(!arq.is_drained());
	assert_eq!(
		arq.handle_data_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 3,
				..basic_pack()
			}
		),
		Ok(ReceivedWithLoss((init_seq_num + 1..init_seq_num + 3).into()))
	);

	assert!(!arq.is_drained());

	assert_eq!(
		arq.pop_next_message(start.saturating_add(Duration::from_secs(10))),
		Err(MessageError {
			too_late_packets: SeqNumber(5)..SeqNumber(9),
			delay: TimeSpan::from_millis(8_000)
		})
	);
}

#[test]
fn ack_event() {
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(1);
	let mut arq =
		AutomaticRepeatRequestAlgorithm::new(start, Duration::from_secs(2), true, init_seq_num, PacketCount(8192));

	assert_eq!(
		arq.handle_data_packet(
			start,
			DataPacket {
				seq_number: init_seq_num,
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert_eq!(
		arq.handle_data_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 1,
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 2,
			recovered: false
		})
	);
	assert_eq!(
		arq.on_full_ack_event(start),
		Some(Acknowledgement::Full(
			init_seq_num + 2,
			AckStatistics {
				rtt: Rtt::default(),
				buffer_available: 8190,
				packet_receive_rate: None,
				estimated_link_capacity: None,
				data_receive_rate: None
			},
			FullAckSeqNumber::INITIAL
		))
	);

	assert_eq!(
		arq.handle_data_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 2,
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 3,
			recovered: false
		})
	);
	assert!(!arq.is_drained());
}

#[test]
fn ack2_packet() {
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(1);
	let mut arq =
		AutomaticRepeatRequestAlgorithm::new(start, Duration::from_secs(2), true, init_seq_num, PacketCount(8192));

	let _ = arq.handle_data_packet(
		start,
		DataPacket {
			seq_number: init_seq_num,
			..basic_pack()
		},
	);
	let _ = arq.handle_data_packet(
		start,
		DataPacket {
			seq_number: init_seq_num + 1,
			..basic_pack()
		},
	);
	let _ = arq.on_full_ack_event(start);
	let _ = arq.handle_data_packet(
		start,
		DataPacket {
			seq_number: init_seq_num + 2,
			..basic_pack()
		},
	);
	assert_eq!(arq.rtt.rtt().mean(), Rtt::default().mean());
	assert!(!arq.is_drained());

	let rtt = arq.handle_ack2_packet(
		start.saturating_add(Duration::from_millis(1)),
		FullAckSeqNumber::INITIAL,
	);
	assert_ne!(rtt.map(|r| r.mean()), Some(Rtt::default().mean()));
	assert!(!arq.is_drained());
}

#[test]
fn is_drained() {
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(1);
	let mut arq =
		AutomaticRepeatRequestAlgorithm::new(start, Duration::from_secs(1), true, init_seq_num, PacketCount(8192));

	let _ = arq.handle_data_packet(
		start,
		DataPacket {
			seq_number: init_seq_num,
			message_loc: PacketLocation::ONLY,
			..basic_pack()
		},
	);

	assert_eq!(
		arq.on_full_ack_event(start),
		Some(Acknowledgement::Full(
			init_seq_num + 1,
			AckStatistics {
				rtt: Rtt::default(),
				buffer_available: 8191,
				packet_receive_rate: None,
				estimated_link_capacity: None,
				data_receive_rate: None
			},
			FullAckSeqNumber::INITIAL
		))
	);

	let now = start.saturating_add(Duration::from_millis(10));
	assert_matches!(arq.handle_ack2_packet(now, FullAckSeqNumber::INITIAL), Some(_));
	assert_eq!(arq.pop_next_message(now), Ok(None));

	let now = start.saturating_add(Duration::from_secs(10));
	assert_eq!(arq.pop_next_message(now), Ok(Some((start, Bytes::from(vec![0u8; 10])))));
	assert!(arq.is_drained());
}

#[test]
fn nak_event() {
	let start = Instant::ZERO;
	let tsbpd_latency = Duration::from_secs(2);
	let init_seq_num = SeqNumber(5);
	let mut arq = AutomaticRepeatRequestAlgorithm::new(start, tsbpd_latency, true, init_seq_num, PacketCount(8192));

	let now = start;
	let _ = arq.handle_data_packet(
		now,
		DataPacket {
			seq_number: init_seq_num,
			..basic_pack()
		},
	);
	let _ = arq.handle_data_packet(
		now,
		DataPacket {
			seq_number: init_seq_num + 4,
			..basic_pack()
		},
	);
	assert_eq!(arq.on_nak_event(now), None);

	let now = start + arq.rtt.rtt().mean();
	assert_eq!(arq.on_nak_event(now), None);

	let now = start + arq.rtt.rtt().mean() * 4;
	assert_eq!(arq.on_nak_event(now), Some((init_seq_num + 1..init_seq_num + 4).into()));

	let now = start + arq.rtt.rtt().mean() * 5;
	assert_eq!(arq.on_nak_event(now), None);

	let now = start + arq.rtt.rtt().mean() * 8;
	assert_eq!(arq.on_nak_event(now), Some((init_seq_num + 1..init_seq_num + 4).into()));

	let now = start
		.saturating_add(tsbpd_latency)
		.saturating_add(Duration::from_millis(10));
	// should drop late messages, not pop them
	assert_eq!(
		arq.pop_next_message(now),
		Err(MessageError {
			too_late_packets: SeqNumber(5)..SeqNumber(10),
			delay: TimeSpan::from_millis(10)
		})
	);
	assert_eq!(arq.on_nak_event(now), None);
}

#[test]
fn arrival_speed() {
	let seconds = Duration::from_secs;
	let mut now = Instant::ZERO;

	let mut arrival_speed = ArrivalSpeed::new();

	let bytes_per_second = 1_000_000;
	let packets_per_second = bytes_per_second / 1_000;
	let packet_interval = seconds(1) / packets_per_second;
	for _ in 1..=7 {
		assert_eq!(arrival_speed.calculate(), None);
		now = now.saturating_add(packet_interval);
		arrival_speed.record_data_packet(now, 1_000);
	}

	// these outliers should be tossed out
	assert_eq!(arrival_speed.calculate(), None);
	now = now.saturating_add(packet_interval / 8);
	arrival_speed.record_data_packet(now, 1_000);

	assert_eq!(arrival_speed.calculate(), None);
	now = now.saturating_add(packet_interval * 8);
	arrival_speed.record_data_packet(now, 1_000);

	for _ in 10..=17 {
		assert_eq!(arrival_speed.calculate(), None);
		now = now.saturating_add(packet_interval);
		arrival_speed.record_data_packet(now, 1_000);
	}

	assert_eq!(arrival_speed.calculate(), Some((packets_per_second, bytes_per_second)));
}

#[test]
fn link_capacity_estimate() {
	let seconds = Duration::from_secs;
	let mut now = Instant::ZERO;
	let mut data_seq_number = SeqNumber(0);
	let mut link_capacity_estimate = LinkCapacityEstimate::new();

	assert_eq!(link_capacity_estimate.calculate(), None);

	for pairs in 1..=16 {
		let packets_per_second = pairs * 100;
		for _ in 1..=16 {
			now = now.saturating_add(seconds(1) / packets_per_second);
			link_capacity_estimate.record_data_packet(now, data_seq_number);
			data_seq_number += 1;
		}
	}

	assert_eq!(link_capacity_estimate.calculate(), Some(900));

	let packets_per_second = 1700;
	let interval = seconds(1) / packets_per_second;
	// skip seq_number % 16 == 0
	for n in 0..16 {
		if n != 0 {
			now = now.saturating_add(interval);
			link_capacity_estimate.record_data_packet(now, data_seq_number);
		}
		data_seq_number += 1;
	}
	assert_eq!(link_capacity_estimate.calculate(), Some(900));

	// skip seq_number % 16 == 1
	for n in 0..16 {
		if n != 1 {
			now = now.saturating_add(interval);
			link_capacity_estimate.record_data_packet(now, data_seq_number);
		}
		data_seq_number += 1;
	}
	assert_eq!(link_capacity_estimate.calculate(), Some(900));

	// the median calculation should update as the oldest data packet pairs leave
	// the link capacity estimate window window
	for _ in 1..=2 {
		now = now.saturating_add(interval);
		link_capacity_estimate.record_data_packet(now, data_seq_number);
		data_seq_number += 1;
	}
	assert_eq!(link_capacity_estimate.calculate(), Some(1_000));
}
