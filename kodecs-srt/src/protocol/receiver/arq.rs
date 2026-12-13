use std::{ops::Range, time::Duration};

use crate::Instant;

use array_init::from_iter;
use arraydeque::{ArrayDeque, behavior::Wrapping};
use bytes::Bytes;

use crate::{
	options::PacketCount,
	packet::*,
	protocol::{
		receiver::{
			DataPacketAction, DataPacketError,
			buffer::{MessageError, ReceiveBuffer},
			history::AckHistoryWindow,
			time::ClockAdjustment,
		},
		time::{Rtt, RttEstimate},
	},
};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) struct ArrivalSpeed {
	/// https://tools.ietf.org/html/draft-gg-udt-03#page-12
	/// PKT History Window: A circular array that records the arrival time
	/// of each data packet.
	///
	/// Instead of arrival time we store packet arrival intervals and data size
	/// in the PKT History Window.
	packet_history_window: ArrayDeque<(TimeSpan, u64), 16, Wrapping>,
	last_arrival_time: Option<Instant>,
}

impl ArrivalSpeed {
	pub(super) fn new() -> Self {
		Self {
			packet_history_window: ArrayDeque::new(),
			last_arrival_time: None,
		}
	}

	pub(super) fn record_data_packet(&mut self, now: Instant, size: usize) {
		// Calculate the median value of the last 16 packet arrival
		// intervals (AI) using the values stored in PKT History Window.
		if let Some(last) = self.last_arrival_time {
			let interval = TimeSpan::from_interval(last, now);
			let _ = self.packet_history_window.push_back((interval, size as u64));
		}
		self.last_arrival_time = Some(now);
	}

	pub(super) fn calculate(&self) -> Option<(u32, u32)> {
		// 4) Calculate the packet arrival speed according to the following
		// algorithm:

		if !self.packet_history_window.is_full() {
			return None;
		}

		let mut window: [_; 16] = from_iter(self.packet_history_window.iter())?;

		// the median AI
		let ai = window
			.select_nth_unstable_by_key(16 / 2, |k| k.0)
			.1 // get median
			.0; // get interval

		// In these 16 values, remove those either greater than AI*8 or
		// less than AI/8.
		let filtered: ArrayDeque<_, 16> = window
			.iter()
			.filter(|(interval, _)| *interval / 8 < ai && *interval > ai / 8)
			.collect();

		if filtered.len() <= 8 {
			return None;
		}

		// If more than 8 values are left, calculate the
		// average of the left values AI', and the packet arrival speed is
		// 1/AI' (number of packets per second). Otherwise, return 0.

		// A driver's clock can stand still or step back, leaving no positive interval to divide.
		let sum_us = filtered.iter().map(|(dt, _)| i64::from(dt.as_micros())).sum::<i64>();
		let sum_us = u64::try_from(sum_us).ok().filter(|sum| *sum > 0)?;

		let sum_bytes: u64 = filtered.iter().map(|(_, size)| size).sum();

		// 1e6 / (sum / len) = len * 1e6 / sum
		let rr_packets = (1_000_000 * filtered.len() as u64) / sum_us;

		// 1e6 / (sum / bytes) = bytes * 1e6 / sum
		let rr_bytes = sum_bytes.saturating_mul(1_000_000) / sum_us;

		let saturate = |rate: u64| u32::try_from(rate).unwrap_or(u32::MAX);
		Some((saturate(rr_packets), saturate(rr_bytes)))
	}
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) struct LinkCapacityEstimate {
	/// https://tools.ietf.org/html/draft-gg-udt-03#page-12
	/// Packet Pair Window: A circular array that records the time
	/// interval between each probing packet pair.
	packet_pair_window: ArrayDeque<TimeSpan, 16, Wrapping>,
	/// The timestamp of the probe time
	/// Used to calculate duration between packets
	probe_time: Option<Instant>,
}

impl LinkCapacityEstimate {
	pub(super) fn new() -> Self {
		Self {
			probe_time: None,
			packet_pair_window: ArrayDeque::new(),
		}
	}

	pub(super) fn calculate(&self) -> Option<u32> {
		if !self.packet_pair_window.is_full() {
			return None;
		}

		// 5) Calculate the estimated link capacity according to the following algorithm:
		//  Calculate the median value of the last 16 packet pair
		//  intervals (PI) using the values in Packet Pair Window, and the
		//  link capacity is 1/PI (number of packets per second).
		let window = self.packet_pair_window.iter().copied();
		let mut sorted: [TimeSpan; 16] = from_iter(window)?;
		sorted.sort_unstable();
		// A median pair that arrived together, or out of order, measures no capacity.
		let median = sorted[7].as_secs_f64();
		(median > 0.).then(|| (1. / median) as u32)
	}

	pub(super) fn record_data_packet(&mut self, now: Instant, seq_number: SeqNumber) {
		if seq_number % 16 == 0 {
			self.probe_time = Some(now)
		} else if seq_number % 16 == 1 {
			if let Some(pt) = self.probe_time {
				let interval = TimeSpan::from_interval(pt, now);
				let _ = self.packet_pair_window.push_back(interval);
			}
			self.probe_time = None
		}
	}
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct AutomaticRepeatRequestAlgorithm {
	link_capacity_estimate: LinkCapacityEstimate,
	arrival_speed: ArrivalSpeed,

	/// https://tools.ietf.org/html/draft-gg-udt-03#page-12
	/// Receiver's Loss List: It is a list of tuples whose values include:
	/// the sequence numbers of detected lost data packets, the latest
	/// feedback time of each tuple, and a parameter k that is the number
	/// of times each one has been fed back in NAK. Values are stored in
	/// the increasing order of packet sequence numbers.
	receive_buffer: ReceiveBuffer,

	/// https://tools.ietf.org/html/draft-gg-udt-03#page-12
	/// ACK History Window: A circular array of each sent ACK and the time
	/// it is sent out. The most recent value will overwrite the oldest
	/// one if no more free space in the array.
	ack_history_window: AckHistoryWindow,

	rtt: RttEstimate,

	/// The most loss list entries a NAK carries: as many as fit the negotiated payload.
	nak_capacity: usize,
}

impl AutomaticRepeatRequestAlgorithm {
	#[cfg(test)]
	pub(crate) fn new(
		socket_start_time: Instant,
		tsbpd_latency: Duration,
		too_late_packet_drop: bool,
		init_seq_num: SeqNumber,
		buffer_size_packets: PacketCount,
	) -> Self {
		Self::with_link(
			socket_start_time,
			tsbpd_latency,
			too_late_packet_drop,
			init_seq_num,
			buffer_size_packets,
			Rtt::default(),
			usize::MAX,
		)
	}

	/// A receiver starting from the handshake's `rtt`, whose NAKs carry at most `nak_capacity`
	/// loss list entries.
	pub(crate) fn with_link(
		socket_start_time: Instant,
		tsbpd_latency: Duration,
		too_late_packet_drop: bool,
		init_seq_num: SeqNumber,
		buffer_size_packets: PacketCount,
		rtt: Rtt,
		nak_capacity: usize,
	) -> Self {
		Self {
			link_capacity_estimate: LinkCapacityEstimate::new(),
			arrival_speed: ArrivalSpeed::new(),
			receive_buffer: ReceiveBuffer::new(
				socket_start_time,
				tsbpd_latency,
				too_late_packet_drop,
				init_seq_num,
				buffer_size_packets,
			),
			ack_history_window: AckHistoryWindow::new(tsbpd_latency, init_seq_num),
			rtt: RttEstimate::Guessed(rtt),
			// A range takes two entries, so a NAK always fits one.
			nak_capacity: nak_capacity.max(2),
		}
	}

	pub(crate) fn permanent_drops(&self) -> u64 {
		self.receive_buffer.permanent_drops()
	}

	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		self.receive_buffer.assert_bounded();
	}

	/// Whether every received message was released or dropped. Only this matters once the
	/// network is gone.
	pub(crate) fn is_drained(&self) -> bool {
		self.receive_buffer.is_empty()
	}

	/// Whether a packet is missing, which the NAK timer reports.
	pub(crate) fn has_loss(&self) -> bool {
		self.receive_buffer.has_loss()
	}

	pub(crate) fn unacked_packet_count(&self) -> u32 {
		self.ack_history_window
			.unacked_packet_count(self.receive_buffer.next_ack_dsn())
	}

	pub(crate) fn next_message_release_time(&self) -> Option<Instant> {
		self.receive_buffer.next_message_release_time()
	}

	pub(crate) fn clear(&mut self) {
		self.receive_buffer.clear();
		self.ack_history_window.reset(self.receive_buffer.next_ack_dsn());
	}

	pub(crate) fn synchronize_clock(&mut self, now: Instant, now_ts: TimeStamp) -> Option<ClockAdjustment> {
		self.receive_buffer.synchronize_clock(now, now_ts)
	}

	pub(crate) fn on_full_ack_event(&mut self, now: Instant) -> Option<Acknowledgement> {
		// NOTE: if a Full ACK is sent when the receive buffer is full, the Sender will stall
		if self.receive_buffer.buffer_available() == 0 {
			return None;
		}

		let (fasn, dsn) =
			self.ack_history_window
				.next_full_ack(now, self.rtt.rtt().mean(), self.receive_buffer.next_ack_dsn())?;

		let arrival_speed = self.arrival_speed.calculate();
		let estimated_link_capacity = arrival_speed.and(self.link_capacity_estimate.calculate());

		// The wire carries each rate only after the ones before it, so the byte rate goes only
		// with a link capacity, and that only with a packet rate.
		let statistics = AckStatistics {
			rtt: *self.rtt.rtt(),
			buffer_available: self.receive_buffer.buffer_available() as u32,
			packet_receive_rate: arrival_speed.map(|(packets, _)| packets),
			estimated_link_capacity,
			data_receive_rate: estimated_link_capacity.and(arrival_speed.map(|(_, bytes)| bytes)),
		};

		Some(Acknowledgement::Full(dsn, statistics, fasn))
	}

	pub(crate) fn on_nak_event(&mut self, now: Instant) -> Option<CompressedLossList> {
		self.receive_buffer
			.prepare_loss_list(now, self.rtt.rtt().mean(), self.nak_capacity)
	}

	pub(crate) fn handle_data_packet(
		&mut self,
		now: Instant,
		packet: DataPacket,
	) -> Result<DataPacketAction, DataPacketError> {
		let seq_number = packet.seq_number;
		let size = packet.payload.len();
		let action = match self.receive_buffer.push_packet(now, packet)? {
			DataPacketAction::Received { lrsn, recovered } => {
				if !recovered {
					self.update_link_estimates(now, seq_number, size);
				}
				self.next_light_ack(lrsn, recovered)
			}
			action => action,
		};
		Ok(action)
	}

	fn update_link_estimates(&mut self, now: Instant, seq_number: SeqNumber, size: usize) {
		// 4) If the sequence number of the current data packet is 16n + 1,
		//     where n is an integer, record the time interval between this
		self.link_capacity_estimate.record_data_packet(now, seq_number);

		// 5) Record the packet arrival time in PKT History Window.
		self.arrival_speed.record_data_packet(now, size);
	}

	fn next_light_ack(&mut self, lrsn: SeqNumber, recovered: bool) -> DataPacketAction {
		use DataPacketAction::*;
		self.ack_history_window
			.next_light_ack(lrsn)
			.map(|light_ack| ReceivedWithLightAck { light_ack, recovered })
			.unwrap_or(Received { lrsn, recovered })
	}

	pub(crate) fn handle_ack2_packet(&mut self, now: Instant, ack_seq_num: FullAckSeqNumber) -> Option<&Rtt> {
		if let Some(rtt) = self.ack_history_window.calculate_ack2_rtt(now, ack_seq_num) {
			// 3) Calculate new rtt according to the ACK2 arrival time and the ACK
			//    , and update the RTT value as: RTT = (RTT * 7 +
			//    rtt) / 8
			// 4) Update RTTVar by: RTTVar = (RTTVar * 3 + abs(RTT - rtt)) / 4.
			//
			// The first sample replaces the handshake's guess instead.
			self.rtt.update(rtt);
			Some(self.rtt.rtt())
		} else {
			None
		}
	}

	pub(crate) fn handle_drop_request(&mut self, _now: Instant, range: Range<SeqNumber>) -> usize {
		self.receive_buffer.drop_packets(range)
	}

	#[cfg(test)]
	pub(crate) fn buffer_available(&self) -> usize {
		self.receive_buffer.buffer_available()
	}

	pub(crate) fn pop_next_message(&mut self, now: Instant) -> Result<Option<(Instant, Bytes)>, MessageError> {
		self.receive_buffer.pop_next_message(now)
	}

	pub(crate) fn rx_acknowledged_time(&self) -> Duration {
		self.receive_buffer.rx_acknowledged_time()
	}
}

#[cfg(test)]
mod test;
