use super::*;

use std::time::Duration;

use crate::Instant;

use assert_matches::assert_matches;
use bytes::Bytes;

use crate::options::{PacketCount, PacketSize};

const MILLIS: Duration = Duration::from_millis(1);
const TSBPD: Duration = Duration::from_secs(2);

fn at(elapsed: Duration) -> Instant {
	Instant::from_elapsed(elapsed)
}

fn new_settings() -> ConnectionSettings {
	ConnectionSettings {
		remote: ([127, 0, 0, 1], 2223).into(),
		remote_sockid: SocketId(2),
		local_sockid: SocketId(2),
		peer_last_seen: Instant::ZERO,
		peer_too_late_packet_drop: true,
		socket_start_time: Instant::ZERO,
		rtt: Duration::default(),
		init_seq_num: SeqNumber::new_truncate(0),
		max_payload_size: PacketSize(1316),
		max_recv_payload_size: PacketSize(1456),
		max_flow_size: PacketCount(8192),
		send_tsbpd_latency: TSBPD,
		recv_tsbpd_latency: TSBPD,
		stream_id: None,
		bandwidth: Default::default(),
		recv_buffer_size: PacketCount(8196),
		send_buffer_size: PacketCount(8196),
		statistics_interval: Duration::from_secs(10),
		peer_idle_timeout: Duration::from_secs(5),
		too_late_packet_drop: true,
	}
}

fn test_data_packet(n: u32, retransmitted: bool) -> DataPacket {
	DataPacket {
		seq_number: SeqNumber(n),
		message_loc: PacketLocation::ONLY,
		in_order_delivery: false,
		encryption: DataEncryption::None,
		message_number: MsgNumber(n / 2),
		timestamp: TimeStamp::MIN + n * MILLIS,
		dest_sockid: SocketId(2),
		payload: Bytes::new(),
		retransmitted,
	}
}

/// The wire bytes of `count` test packets.
fn wire(count: u64) -> ByteCount {
	ByteCount(count * test_data_packet(0, false).wire_size() as u64)
}

fn send_data_packet(n: u32) -> SenderAction {
	SenderAction::Send(test_data_packet(n, false), None)
}

fn nak_retransmit_packet(n: u32) -> SenderAction {
	SenderAction::RetransmitNak(test_data_packet(n, true))
}

#[test]
fn queued_plaintext_rotates_at_send_and_retains_retransmittable_keys() {
	use crate::{protocol::encryption::Decryption, settings::*};
	let key_settings = KeySettings {
		passphrase: Passphrase::try_from("window test".to_owned()).unwrap(),
		key_size: KeySize::AES128,
		direction: MediaDirection::Send,
	};
	let cipher = CipherSettings::new_random(
		&key_settings,
		&KeyMaterialRefreshSettings::new(4, 2).unwrap(),
		&mut crate::rng::test_rng(),
	);
	let mut receiver = Decryption::new(Some(cipher.peer(&key_settings)));
	let mut buffer = SendBuffer::new(&new_settings(), Some(cipher));
	let ts = Instant::ZERO;
	let payload = Bytes::from_static(b"rotate while retained");
	for n in 0..12 {
		buffer
			.push_data(DataPacket {
				payload: payload.clone(),
				..test_data_packet(n, false)
			})
			.unwrap();
	}
	let mut first = None;
	let mut announced = Vec::new();
	let mut last = None;
	for n in 0..12 {
		if n == 10 {
			let losses = [SeqNumber(0)].iter().collect();
			assert_eq!(buffer.add_to_loss_list(losses).count(), 1);
			let mut retry = buffer.send_next_lost_packet(ts).unwrap();
			assert_eq!(Some(&retry.payload), first.as_ref());
			receiver.decrypt(&mut retry).unwrap();
			assert_eq!(retry.payload, payload);
			buffer
				.update_largest_acked_seq_number(SeqNumber(10), None, None)
				.unwrap();
		}
		let Some(SenderAction::Send(mut packet, km)) = buffer.send_next_packet(ts) else {
			panic!("first transmission");
		};
		if n == 0 {
			first = Some(packet.payload.clone());
		}
		assert_eq!(km.is_some(), n == 2 || n == 10);
		if let Some(km) = km {
			announced.push(km.clone());
			let echo = receiver.refresh_key_material(km).unwrap();
			buffer.encryption.handle_key_refresh_response(echo).unwrap();
		}
		assert_eq!(
			packet.encryption,
			if (4..=10).contains(&n) {
				DataEncryption::Odd
			} else {
				DataEncryption::Even
			}
		);
		last = Some(packet.clone());
		receiver.decrypt(&mut packet).unwrap();
		assert_eq!(packet.payload, payload);
	}

	// A late copy of the first refresh is acknowledged, but keeps the newer keys.
	let km = announced.swap_remove(0);
	assert_eq!(receiver.refresh_key_material(km.clone()), Ok(km));
	let mut last = last.unwrap();
	receiver.decrypt(&mut last).unwrap();
	assert_eq!(last.payload, payload);
}

#[test]
fn eviction_removes_retransmissions_and_bytes() {
	let settings = ConnectionSettings {
		send_buffer_size: PacketCount(1),
		..new_settings()
	};
	let mut buffer = SendBuffer::new(&settings, None);
	let first = test_data_packet(0, false);
	let next = test_data_packet(1, false);
	buffer.push_data(first).unwrap();
	buffer.send_next_packet(Instant::ZERO).unwrap();
	assert!(buffer.push_data(next.clone()).is_err());
	assert_eq!(buffer.len_bytes(), next.wire_size());
	buffer.send_next_packet(Instant::ZERO).unwrap();
	assert_eq!(
		buffer.send_next_rto_packet(at(TSBPD)).unwrap().seq_number,
		next.seq_number
	);
	assert!(buffer.drop_too_late_packets(at(2 * TSBPD)).is_some());
	assert!(buffer.rto_queue.is_empty());
	assert_eq!(buffer.len_bytes(), 0);
}

#[test]
fn send_packets() {
	use SenderAction::*;
	let start = Instant::ZERO;
	let mut buffer = SendBuffer::new(&new_settings(), None);
	for n in 0..=16u32 {
		let _ = buffer.push_data(test_data_packet(n, false));
	}

	assert_eq!(
		buffer.next_snd_actions(start, 1, None).collect::<Vec<_>>(),
		vec![send_data_packet(0), send_data_packet(1)]
	);
	for n in 2..=16 {
		assert_eq!(
			buffer.next_snd_actions(start, 1, None).collect::<Vec<_>>(),
			vec![send_data_packet(n)]
		);
	}
	assert_eq!(
		buffer.next_snd_actions(start, 1, None).collect::<Vec<_>>(),
		vec![WaitForInput]
	);

	assert!(!buffer.has_packets_to_send(Instant::ZERO, None));
	assert!(!buffer.is_flushed());
}

#[test]
fn nak_retransmit() {
	use SenderAction::*;
	let start = Instant::ZERO;
	let mut buffer = SendBuffer::new(&new_settings(), None);

	for n in 0..=13 {
		let _ = buffer.push_data(test_data_packet(n, false));
	}

	let actions = buffer
		.next_snd_actions(start, 14, None)
		.filter(|a| !matches!(a, &Send(..)))
		.collect::<Vec<_>>();
	assert_eq!(actions, vec![]);
	assert!(!buffer.has_packets_to_send(Instant::ZERO, None));

	// simulate NAKs with overlapping nad out of order sequence numbers
	let _ = buffer
		.add_to_loss_list([SeqNumber(11), SeqNumber(13)].iter().collect())
		.count();
	let _ = buffer
		.add_to_loss_list([SeqNumber(7), SeqNumber(12)].iter().collect())
		.count();
	assert!(buffer.has_packets_to_send(Instant::ZERO, None));

	// retransmit lost packets
	// prioritize the oldest packets: retransmit in order of ascending sequence number
	let actions = buffer.next_snd_actions(start, 2, None).collect::<Vec<_>>();
	assert_eq!(actions, vec![nak_retransmit_packet(7), nak_retransmit_packet(11),]);
	assert!(buffer.has_packets_to_send(Instant::ZERO, None));

	// when there are no packets left to retransmit, wait for more data
	let actions = buffer.next_snd_actions(start, 3, None).collect::<Vec<_>>();
	assert_eq!(
		actions,
		vec![nak_retransmit_packet(12), nak_retransmit_packet(13), WaitForInput,]
	);
	assert!(!buffer.has_packets_to_send(Instant::ZERO, None));
}

#[test]
fn rto_retransmit() {
	use SenderAction::*;
	let start = Instant::ZERO;
	let mut buffer = SendBuffer::new(&new_settings(), None);

	for n in 0..=2 {
		let _ = buffer.push_data(test_data_packet(n, false));
	}

	assert_eq!(buffer.next_snd_actions(start, 3, None).count(), 3);

	assert_eq!(
		buffer.next_snd_actions(start, 3, None).collect::<Vec<_>>(),
		vec![WaitForInput]
	);

	let now = at(Duration::from_secs(1));

	let actions = buffer.next_snd_actions(now, 3, None).collect::<Vec<_>>();
	assert_eq!(
		actions,
		vec![
			RetransmitRto(test_data_packet(0, true)),
			RetransmitRto(test_data_packet(1, true)),
			RetransmitRto(test_data_packet(2, true)),
		]
	);
}

/// A packet sent on the handshake's 100 ms RTT guess is resent on the RTT the peer reports
/// after: libsrt NAKs a loss once, so against it the timeout alone recovers a lost NAK, and
/// held to the guess it waits 100 + 4 × 50 + 20 = 320 ms, past a 200 ms latency.
#[test]
fn retransmission_follows_the_rtt_learned_since_sending() {
	use SenderAction::*;
	let settings = ConnectionSettings {
		rtt: 100 * MILLIS,
		..new_settings()
	};
	let mut buffer = SendBuffer::new(&settings, None);
	for n in 0..2 {
		buffer.push_data(test_data_packet(n, false)).unwrap();
	}
	assert_eq!(buffer.next_snd_actions(Instant::ZERO, 2, None).count(), 2);
	assert_eq!(buffer.next_deadline(Instant::ZERO), Some(at(320 * MILLIS)));

	// The peer acknowledges the first and measures a 1 ms round trip.
	let rtt = Rtt::new(TimeSpan::from_micros(1_000), TimeSpan::from_micros(500)).unwrap();
	let full_ack = FullAckSeqNumber::new(1);
	assert_eq!(
		buffer.update_largest_acked_seq_number(SeqNumber(1), full_ack, Some(rtt)),
		Ok(())
	);
	// 1 + 4 × 0.5 + 2 × 10 ms.
	let rto = at(23 * MILLIS);
	assert_eq!(buffer.next_deadline(Instant::ZERO), Some(rto));
	assert_eq!(
		buffer.next_snd_actions(rto, 1, None).collect::<Vec<_>>(),
		vec![RetransmitRto(test_data_packet(1, true))]
	);
}

/// A higher RTT the peer reports after a packet was sent never postpones its retransmission:
/// libsrt's first full ACK carries its unmeasured 100 ms guess, which would push a 23 ms retry
/// on a measured 1 ms link to 320 ms, past a 200 ms latency if the packet's only NAK was lost.
#[test]
fn retransmission_keeps_the_deadline_it_was_armed_with() {
	use SenderAction::*;
	let settings = ConnectionSettings {
		rtt: MILLIS,
		..new_settings()
	};
	let mut buffer = SendBuffer::new(&settings, None);
	for n in 0..2 {
		buffer.push_data(test_data_packet(n, false)).unwrap();
	}
	assert_eq!(buffer.next_snd_actions(Instant::ZERO, 2, None).count(), 2);
	// 1 + 4 × 0.5 + 2 × 10 ms.
	let rto = at(23 * MILLIS);
	assert_eq!(buffer.next_deadline(Instant::ZERO), Some(rto));

	// The peer acknowledges the first with its unmeasured guess.
	let guess = Rtt::new(TimeSpan::from_micros(100_000), TimeSpan::from_micros(50_000)).unwrap();
	let full_ack = FullAckSeqNumber::new(1);
	assert_eq!(
		buffer.update_largest_acked_seq_number(SeqNumber(1), full_ack, Some(guess)),
		Ok(())
	);
	assert_eq!(buffer.next_deadline(Instant::ZERO), Some(rto));
	assert_eq!(
		buffer.next_snd_actions(rto, 1, None).collect::<Vec<_>>(),
		vec![RetransmitRto(test_data_packet(1, true))]
	);
	buffer.assert_bounded();
}

#[test]
fn ack() {
	use AckError::*;
	let now = Instant::ZERO;
	let mut buffer = SendBuffer::new(&new_settings(), None);

	for n in 0..=5 {
		let _ = buffer.push_data(test_data_packet(n, false));
	}

	let _ = buffer.next_snd_actions(now, 5, None).count();
	assert_eq!(buffer.update_largest_acked_seq_number(SeqNumber(2), None, None), Ok(()));
	assert_eq!(buffer.len(), 4);
	let full_ack = FullAckSeqNumber::new(1);
	assert_eq!(
		buffer.update_largest_acked_seq_number(SeqNumber(4), full_ack, None),
		Ok(())
	);
	assert_eq!(buffer.len(), 2);

	// ACK with from a Full ACK from the past should be ignored
	assert_eq!(
		buffer.update_largest_acked_seq_number(SeqNumber(5), full_ack, None),
		Err(InvalidFullAck {
			received_full_ack: full_ack.unwrap(),
			next_full_ack: full_ack.unwrap() + 1
		})
	);

	// ACK for packets from the past should be ignored
	assert_eq!(
		buffer.update_largest_acked_seq_number(SeqNumber(1), None, None),
		Err(InvalidAck {
			ack_number: SeqNumber(1),
			first: SeqNumber(4),
			next: SeqNumber(5)
		})
	);

	// ACK for unsent packets should be ignored
	assert_eq!(
		buffer.update_largest_acked_seq_number(SeqNumber(6), None, None),
		Err(InvalidAck {
			ack_number: SeqNumber(6),
			first: SeqNumber(4),
			next: SeqNumber(5)
		})
	);
}

#[test]
fn nak() {
	use Loss::*;
	let now = Instant::ZERO;
	let mut buffer = SendBuffer::new(&new_settings(), None);

	for n in 0..=2 {
		let _ = buffer.push_data(test_data_packet(n, false));
	}

	let _ = buffer.next_snd_actions(now, 3, None).count();
	assert!(!buffer.has_packets_to_send(Instant::ZERO, None));

	let _ = buffer.update_largest_acked_seq_number(SeqNumber(1), None, None);

	let loss = buffer
		.add_to_loss_list(
			[SeqNumber(0), SeqNumber(1), SeqNumber(2), SeqNumber(3)]
				.iter()
				.collect(),
		)
		.collect::<Vec<_>>();
	assert_eq!(
		loss,
		vec![
			(Dropped, SeqNumber(0)..SeqNumber(1)),
			(Added, SeqNumber(1)..SeqNumber(3)),
			(Ignored, SeqNumber(3)..SeqNumber(4)),
		]
	);
	assert!(buffer.has_packets_to_send(Instant::ZERO, None));

	// handle duplicate NAKs gracefully
	let loss = buffer
		.add_to_loss_list([SeqNumber(1), SeqNumber(2)].iter().collect())
		.collect::<Vec<_>>();
	assert_eq!(loss, vec![(Added, SeqNumber(1)..SeqNumber(3)),]);
}

#[test]
fn nak_then_ack() {
	let now = Instant::ZERO;
	let mut buffer = SendBuffer::new(&new_settings(), None);

	for n in 0..=2 {
		let _ = buffer.push_data(test_data_packet(n, false));
	}

	let _ = buffer.next_snd_actions(now, 3, None).count();
	let _ = buffer.add_to_loss_list([SeqNumber(1)].iter().collect()).count();

	// three packets received, one of them was lost but recovered
	assert_eq!(buffer.update_largest_acked_seq_number(SeqNumber(3), None, None), Ok(()));
	assert!(buffer.is_flushed());
}

#[test]
fn loss_ranges_spanning_half_the_space() {
	use Loss::*;
	let mut buffer = SendBuffer::new(&new_settings(), None);
	for n in 0..=4 {
		let _ = buffer.push_data(test_data_packet(n, false));
	}
	let _ = buffer.next_snd_actions(Instant::ZERO, 5, None).count();

	let half = SeqNumber::MAX_DIFF;
	// From inside the buffer to the edge of never sent.
	assert_eq!(
		buffer
			.add_to_loss_list(CompressedLossList::from(SeqNumber(2)..SeqNumber(2 + half)))
			.collect::<Vec<_>>(),
		vec![
			(Added, SeqNumber(2)..SeqNumber(5)),
			(Ignored, SeqNumber(5)..SeqNumber(2 + half))
		]
	);
	assert_eq!(buffer.lost_list.iter().copied().collect::<Vec<_>>(), [2, 3, 4]);
	buffer.lost_list.clear();

	// Its start compares after the buffer's front and its end before the next to send, yet
	// it never touches the buffer.
	let start = SeqNumber(half / 2);
	assert_eq!(
		buffer
			.add_to_loss_list(CompressedLossList::from(start..start + half))
			.collect::<Vec<_>>(),
		vec![
			(Dropped, SeqNumber(half + 5)..start + half),
			(Ignored, start..SeqNumber(half + 5))
		]
	);
	assert!(buffer.lost_list.is_empty());
}

#[test]
fn drop_too_late_packets() {
	use Loss::*;
	use SenderAction::*;
	let mut buffer = SendBuffer::new(&new_settings(), None);
	for n in 0..=4 {
		let _ = buffer.push_data(test_data_packet(n, false));
	}

	// drop queued packets when they are too late
	// send the reset or leave them queued
	let ts_now = at(TSBPD + TSBPD / 4 + 2 * MILLIS);
	let actions = buffer.next_snd_actions(ts_now, 1, None).collect::<Vec<_>>();
	assert_eq!(
		actions,
		vec![Drop(SeqNumber(0)..SeqNumber(2), wire(2)), send_data_packet(2)]
	);
	assert!(buffer.has_packets_to_send(Instant::ZERO, None));

	// drop sent packets too
	let ts_now = ts_now.saturating_add(2 * MILLIS);
	let actions = buffer.next_snd_actions(ts_now, 1, None).collect::<Vec<_>>();
	assert_eq!(
		actions,
		vec![Drop(SeqNumber(2)..SeqNumber(4), wire(2)), send_data_packet(4)]
	);
	assert!(!buffer.has_packets_to_send(Instant::ZERO, None));

	// drop lost packets too
	assert_eq!(
		buffer
			.add_to_loss_list([SeqNumber(4)].iter().collect())
			.collect::<Vec<_>>(),
		vec![(Added, SeqNumber(4)..SeqNumber(5))]
	);
	assert!(buffer.has_packets_to_send(Instant::ZERO, None));
	let ts_now = ts_now.saturating_add(4 * MILLIS);
	let actions = buffer.next_snd_actions(ts_now, 1, None).collect::<Vec<_>>();
	assert_eq!(actions, vec![Drop(SeqNumber(4)..SeqNumber(5), wire(1)), WaitForInput]);
	assert!(!buffer.has_packets_to_send(Instant::ZERO, None));
	assert!(buffer.lost_list.is_empty());
}

#[test]
fn buffer_duration_size() {
	use SenderAction::*;

	let mut buffer = SendBuffer::new(&new_settings(), None);
	assert_eq!(buffer.duration(), Duration::from_micros(0));

	let wire_size = test_data_packet(0, false).wire_size();

	for n in 0..10 {
		let _ = buffer.push_data(test_data_packet(n, false));
		assert_eq!(buffer.duration(), Duration::from_millis(1) * n);
		assert_eq!(buffer.len(), n as usize + 1);
		assert_eq!(buffer.len_bytes(), wire_size * (n as usize + 1));
	}

	for n in 0..9 {
		let actions = buffer.next_snd_actions(at(n * MILLIS), 1, None).collect::<Vec<_>>();
		assert_eq!(actions.len(), if n == 0 { 2 } else { 1 });
		assert!(actions.iter().all(|action| matches!(action, Send(..))));
		assert_eq!(buffer.duration(), Duration::from_millis(9)); // not removed from buffer until ack

		assert_eq!(buffer.len(), 10);
		assert_eq!(buffer.len_bytes(), wire_size * 10);
	}

	for n in 0..10 {
		buffer
			.update_largest_acked_seq_number(SeqNumber(n + 1), None, None)
			.unwrap();

		assert_eq!(buffer.duration(), Duration::from_millis(8u64.saturating_sub(n.into())));
		assert_eq!(buffer.len(), 9 - n as usize);
		assert_eq!(buffer.len_bytes(), wire_size * (9 - n as usize));
	}
}

#[test]
fn flow_window_exceeded() {
	let mut buffer = SendBuffer::new(&new_settings(), None);

	let max_flow_size = new_settings().max_flow_size.0 as u32 + 1;
	for n in 0..max_flow_size {
		assert_eq!(buffer.push_data(test_data_packet(n, false)), Ok(()));
	}

	// if the buffer is full of unsent packets it
	assert!(!buffer.flow_window_exceeded());

	// if the buffer is full of too many packets sent and un-ACKed packets, it will exceed the flow window
	let actions = buffer.next_snd_actions(Instant::ZERO, max_flow_size, None);
	assert_eq!(actions.count(), max_flow_size as usize);
	assert!(buffer.flow_window_exceeded());
	// The unsent packet behind the full window gives the pacing timer nothing to do.
	assert!(buffer.get(buffer.next_send).is_some());
	assert!(!buffer.has_packets_to_send(Instant::ZERO, None));

	// if the sent packets in the buffer are then dropped before they are ACKed, it will no longer exceed the flow window
	let latency = Duration::from_secs(10);
	let action = buffer.next_snd_actions(at(latency), max_flow_size, None);
	assert!(action.count() > 1);
	assert!(!buffer.flow_window_exceeded());
}

/// On close, an unacknowledged last packet whose retransmission timeout would miss the
/// drain deadline is resent once, early, even through a full flow window, and stays buffered.
#[test]
fn closing_retries_the_tail_once() {
	let mut buffer = SendBuffer::new(&new_settings(), None);
	for n in 0..2 {
		assert_eq!(buffer.push_data(test_data_packet(n, false)), Ok(()));
	}
	assert_eq!(buffer.next_snd_actions(Instant::ZERO, 2, None).count(), 2);
	// The tail fills the window the peer granted.
	buffer.apply_credit(SeqNumber(0), 1);
	assert!(buffer.flow_window_exceeded());

	// Its timeout falls before a generous deadline, so the normal path retries it.
	let generous = Some(at(Duration::from_millis(500)));
	assert!(!buffer.has_packets_to_send(Instant::ZERO, generous));

	let tight = Some(at(Duration::from_millis(10)));
	assert!(buffer.has_packets_to_send(Instant::ZERO, tight));
	let actions: Vec<_> = buffer.next_snd_actions(Instant::ZERO, 2, tight).collect();
	assert_eq!(actions[0], SenderAction::RetransmitRto(test_data_packet(1, true)));
	assert_eq!(buffer.len(), 2);
	assert!(!buffer.has_packets_to_send(Instant::ZERO, tight), "once");
}

/// An ACK's advertised space bounds new sends, never below one packet nor above the
/// handshake's window.
#[test]
fn ack_credit_bounds_the_flow_window() {
	let mut buffer = SendBuffer::new(&new_settings(), None);
	for n in 0..4 {
		assert_eq!(buffer.push_data(test_data_packet(n, false)), Ok(()));
	}
	buffer.apply_credit(SeqNumber(0), 2);
	let sent = buffer
		.next_snd_actions(Instant::ZERO, 4, None)
		.filter(|action| matches!(action, SenderAction::Send(..)))
		.count();
	assert_eq!(sent, 2);
	assert!(!buffer.has_packets_to_send(Instant::ZERO, None));
	// A Lite ACK leaves one packet able to probe after the last outstanding ACK.
	buffer
		.update_largest_acked_seq_number(SeqNumber(2), None, None)
		.unwrap();
	assert!(buffer.has_packets_to_send(Instant::ZERO, None));
	assert_eq!(
		buffer.next_snd_actions(Instant::ZERO, 1, None).next(),
		Some(send_data_packet(2))
	);
	assert!(!buffer.has_packets_to_send(Instant::ZERO, None));
	buffer
		.update_largest_acked_seq_number(SeqNumber(3), None, None)
		.unwrap();
	// No space still lets one packet probe for more.
	buffer.apply_credit(SeqNumber(3), 0);
	assert!(buffer.has_packets_to_send(Instant::ZERO, None));
	buffer.apply_credit(SeqNumber(2), u32::MAX);
	assert_eq!(buffer.credit_limit, Some(SeqNumber(2) + SeqNumber::MAX_DIFF));
}

#[test]
fn ack_credit_survives_evicting_the_unsent_packet() {
	let mut buffer = SendBuffer::new(
		&ConnectionSettings {
			send_buffer_size: PacketCount(2),
			..new_settings()
		},
		None,
	);
	buffer.apply_credit(SeqNumber(0), 1);
	buffer.push_data(test_data_packet(0, false)).unwrap();
	buffer.push_data(test_data_packet(1, false)).unwrap();
	assert!(buffer.push_data(test_data_packet(2, false)).is_err());
	assert!(buffer.has_packets_to_send(Instant::ZERO, None));
	assert_eq!(
		buffer.next_snd_actions(Instant::ZERO, 1, None).next(),
		Some(send_data_packet(1))
	);
	assert!(!buffer.has_packets_to_send(Instant::ZERO, None));
}

#[test]
fn max_send_buffer_size() {
	let mut buffer = SendBuffer::new(&new_settings(), None);

	let send_buffer_size = new_settings().send_buffer_size.0 as u32;
	for n in 0..send_buffer_size {
		assert_eq!(buffer.push_data(test_data_packet(n, false)), Ok(()));
	}

	let expected_dropped_bytes = test_data_packet(0, false).wire_size() as u64;
	let overflow_packet = test_data_packet(send_buffer_size, false);
	assert_eq!(
		buffer.push_data(overflow_packet),
		Err((PacketCount(1), ByteCount(expected_dropped_bytes)))
	);
}

#[test]
fn loss_then_fill_buffer() {
	let now = Instant::ZERO;
	let mut buffer = SendBuffer::new(&new_settings(), None);

	for n in 0..=2 {
		assert_matches!(buffer.push_data(test_data_packet(n, false)), Ok(_));
	}

	let _ = buffer.next_snd_actions(now, 3, None).count();
	let _ = buffer.add_to_loss_list([SeqNumber(1)].iter().collect()).count();

	for n in 3..=8195 {
		assert_matches!(buffer.push_data(test_data_packet(n, false)), Ok(_));
	}
	assert_matches!(buffer.push_data(test_data_packet(8296, false)), Err(_));
	assert_matches!(buffer.push_data(test_data_packet(8297, false)), Err(_));

	buffer.send_next_lost_packet(now);
}

/// Behind a full flow window, the oldest packet still drops once too late, and a peer's huge
/// RTT delays its retransmission no longer than the peer may stay idle.
#[test]
fn late_packets_drop_behind_a_full_window() {
	use SenderAction::*;
	let settings = new_settings();
	let mut buffer = SendBuffer::new(&settings, None);
	// What a Full ACK at the wire's limit reports.
	let longest = TimeSpan::from_micros(i32::MAX);
	buffer.rtt = Rtt::new(longest, longest).unwrap();
	for n in 0..2 {
		buffer.push_data(test_data_packet(n, false)).unwrap();
	}
	assert_eq!(
		buffer.next_snd_actions(Instant::ZERO, 1, None).next(),
		Some(send_data_packet(0))
	);
	buffer.apply_credit(SeqNumber(0), 1);
	assert!(buffer.flow_window_exceeded());
	let rto = buffer.next_rto().map(|(rto, _)| rto);
	assert_eq!(rto, Some(at(settings.peer_idle_timeout)), "capped");

	// 125% of the 2 s latency, a microsecond past which packet 0 is too late.
	let expiry = at(TSBPD + TSBPD / 4 + Duration::from_micros(1));
	assert_eq!(buffer.next_deadline(Instant::ZERO), Some(expiry));
	assert!(!buffer.has_packets_to_send(at(TSBPD + TSBPD / 4), None));
	assert!(buffer.has_packets_to_send(expiry, None));
	assert_eq!(
		buffer.next_snd_actions(expiry, 1, None).next(),
		// Packet 1 shares packet 0's message.
		Some(Drop(SeqNumber(0)..SeqNumber(2), wire(2)))
	);
}
