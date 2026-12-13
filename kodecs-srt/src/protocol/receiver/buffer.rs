use std::{cmp::min, collections::VecDeque, convert::TryFrom, ops::Range, time::Duration};

use crate::Instant;

use bytes::{Bytes, BytesMut};

use crate::{options::PacketCount, packet::*};

use super::{
	DataPacketAction, DataPacketError,
	time::{ClockAdjustment, SynchronizedRemoteClock},
};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) struct LostPacket {
	data_sequence_number: SeqNumber,
	feedback_time: Instant,
	k: i32,
}

impl LostPacket {
	pub(super) fn new(data_sequence_number: SeqNumber, feedback_time: Instant) -> Self {
		Self {
			data_sequence_number,
			feedback_time,
			k: 2,
		}
	}
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) enum BufferPacket {
	Lost(LostPacket),
	Received(DataPacket),
	Dropped(SeqNumber),
}

impl BufferPacket {
	pub(super) fn data_sequence_number(&self) -> SeqNumber {
		match self {
			BufferPacket::Lost(LostPacket {
				data_sequence_number: seq_number,
				..
			})
			| BufferPacket::Dropped(seq_number)
			| BufferPacket::Received(DataPacket { seq_number, .. }) => *seq_number,
		}
	}

	pub(super) fn data_packet(&self) -> Option<&DataPacket> {
		match self {
			BufferPacket::Received(data) => Some(data),
			_ => None,
		}
	}

	pub(super) fn into_data_packet(self) -> Option<DataPacket> {
		match self {
			BufferPacket::Received(data) => Some(data),
			_ => None,
		}
	}

	pub(super) fn in_message(&self, message: MsgNumber) -> bool {
		self.data_packet().is_some_and(|d| d.message_number == message)
	}

	pub(super) fn is_first(&self) -> bool {
		matches!(self, BufferPacket::Received(data) if data.message_loc.contains(PacketLocation::FIRST))
	}

	pub(super) fn lost_ready_for_feedback_mut(&mut self, now: Instant, rtt_mean: TimeSpan) -> Option<&mut LostPacket> {
		match self {
			BufferPacket::Lost(lost) if now > lost.feedback_time + (rtt_mean * lost.k) => Some(lost),
			_ => None,
		}
	}

	pub(super) fn update_data(&mut self, data: DataPacket) -> Result<(), DataPacketError> {
		use BufferPacket::*;
		if matches!(self, Lost(_)) {
			*self = Received(data);
			Ok(())
		} else {
			Err(DataPacketError::DiscardedDuplicate {
				seq_number: data.seq_number,
			})
		}
	}

	pub(super) fn drop_unreceived(&mut self) -> Option<SeqNumber> {
		use BufferPacket::*;
		let dsn = self.data_sequence_number();
		if matches!(self, Lost(_)) {
			*self = Dropped(dsn);
			Some(dsn)
		} else {
			None
		}
	}
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct MessageError {
	pub too_late_packets: Range<SeqNumber>,
	pub delay: TimeSpan,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) struct ReceiveBuffer {
	tsbpd_latency: Duration,
	/// Adds an extra delay to the TSBPD threshold for dropping too late packets
	tsbpd_tolerance: Duration,

	// Sequence number that all packets up to have been received + 1
	lrsn: SeqNumber,

	// first sequence number in the list
	seqno0: SeqNumber,

	too_late_packet_drop: bool,
	discarding_fragments: bool,
	permanent_drops: u64,
	remote_clock: SynchronizedRemoteClock,
	buffer: VecDeque<BufferPacket>,
	max_buffer_size: PacketCount,
}

impl ReceiveBuffer {
	pub(super) fn new(
		socket_start_time: Instant,
		tsbpd_latency: Duration,
		too_late_packet_drop: bool,
		init_seq_num: SeqNumber,
		max_buffer_size: PacketCount,
	) -> Self {
		Self {
			tsbpd_latency,
			tsbpd_tolerance: Duration::from_millis(5),
			too_late_packet_drop,
			discarding_fragments: false,
			permanent_drops: 0,
			lrsn: init_seq_num,
			seqno0: init_seq_num,
			remote_clock: SynchronizedRemoteClock::new(socket_start_time),
			buffer: VecDeque::with_capacity(max_buffer_size.into()),
			max_buffer_size,
		}
	}

	pub(super) fn is_empty(&self) -> bool {
		self.buffer.is_empty()
	}

	/// Data Sequence Number of the packet following the last acknowledged packet
	pub(super) fn next_ack_dsn(&self) -> SeqNumber {
		self.lrsn
	}

	/// Panics if the buffer outgrows its capacity, holds packets out of order, or acknowledges
	/// past what it holds.
	#[cfg(any(test, feature = "fuzz"))]
	pub(super) fn assert_bounded(&self) {
		assert!(
			self.buffer.len() <= usize::from(self.max_buffer_size),
			"{} packets buffered",
			self.buffer.len()
		);
		for (index, packet) in self.buffer.iter().enumerate() {
			let expected = self.seqno0 + index as u32;
			assert_eq!(
				packet.data_sequence_number(),
				expected,
				"the receive buffer skips a sequence number"
			);
		}
		assert!(
			(self.lrsn - self.seqno0) as usize <= self.buffer.len(),
			"lrsn {:?} is outside the buffer at {:?} holding {}",
			self.lrsn,
			self.seqno0,
			self.buffer.len()
		);
		// The loss list starts at `lrsn`, which is how a NAK finds it without a scan.
		let first_lost = self.buffer.iter().position(|p| matches!(p, BufferPacket::Lost(_)));
		assert_eq!(
			first_lost.unwrap_or(self.buffer.len()),
			(self.lrsn - self.seqno0) as usize,
			"lrsn {:?} isn't the first loss",
			self.lrsn
		);
	}

	/// Whether a packet is missing. `lrsn` is the first loss, or the next packet without one.
	pub(super) fn has_loss(&self) -> bool {
		self.lrsn != self.next_packet_dsn()
	}

	/// Discard everything buffered, moving past it so a late copy is not taken as new.
	pub(super) fn clear(&mut self) {
		self.seqno0 = self.next_packet_dsn();
		self.lrsn = self.seqno0;
		self.buffer.clear();
	}

	pub(super) fn synchronize_clock(&mut self, now: Instant, now_ts: TimeStamp) -> Option<ClockAdjustment> {
		self.remote_clock.synchronize(now, now_ts)
	}

	/// Buffer available, in packets
	pub(super) fn buffer_available(&self) -> usize {
		usize::from(self.max_buffer_size) - self.buffer.len()
	}

	// next expected packet (1 + last received packet)
	fn next_packet_dsn(&self) -> SeqNumber {
		self.seqno0 + u32::try_from(self.buffer.len()).unwrap()
	}

	pub(super) fn permanent_drops(&self) -> u64 {
		self.permanent_drops
	}

	// index in buffer for a given sequence number clamped to 0 or buffer.len()
	fn clamped_index_for_seqno(&self, seq_number: SeqNumber) -> usize {
		min(seq_number.saturating_sub(self.seqno0), self.buffer.len())
	}

	pub(super) fn push_packet(&mut self, now: Instant, data: DataPacket) -> Result<DataPacketAction, DataPacketError> {
		use std::cmp::Ordering::*;
		let offset = data.seq_number - self.seqno0;
		if offset >= SeqNumber::MAX_DIFF {
			return Err(DataPacketError::PacketTooLate {
				seq_number: data.seq_number,
				seq_number_0: self.seqno0,
			});
		}
		if u64::from(offset) >= self.max_buffer_size.0 {
			if self.buffer.is_empty() && self.too_late_packet_drop {
				// The sender dropped what the full buffer refused as too late without announcing
				// it, as libsrt's does, so resume at its next packet and count the gap as dropped.
				self.permanent_drops += u64::from(offset);
				self.seqno0 = data.seq_number;
				self.lrsn = data.seq_number;
				self.append_data(data);
				return Ok(DataPacketAction::Received {
					lrsn: self.lrsn,
					recovered: false,
				});
			}
			if self.buffer_available() == 0 {
				return Err(DataPacketError::BufferFull {
					seq_number: data.seq_number,
					buffer_size: self.buffer.len(),
				});
			}
			return Err(DataPacketError::PacketTooEarly {
				seq_number: data.seq_number,
				buffer_available: self.buffer_available(),
				buffer_required: offset as usize + 1 - self.buffer.len(),
			});
		}
		match (offset as usize).cmp(&self.buffer.len()) {
			Equal => {
				self.append_data(data);
				Ok(DataPacketAction::Received {
					lrsn: self.lrsn,
					recovered: false,
				})
			}
			Greater => {
				let lost = self.next_packet_dsn()..data.seq_number;
				self.append_lost_packets(now, &lost);
				self.append_data(data);
				Ok(DataPacketAction::ReceivedWithLoss(lost.into()))
			}
			Less => self.recover_data(data, offset as usize),
		}
	}

	pub(super) fn pop_next_message(&mut self, now: Instant) -> Result<Option<(Instant, Bytes)>, MessageError> {
		self.discard_abandoned_prefix();
		let timestamp = match self.front_ts() {
			Some(timestamp) => timestamp,
			None => return self.drop_too_late_packets(now),
		};

		if now < self.remote_clock.deadline(timestamp, self.tsbpd_latency) {
			return Ok(None);
		}

		let packet_count = match self.message_packet_count_at(0) {
			Some(packet_count) => packet_count,
			None => return self.drop_too_late_packets(now),
		};

		self.seqno0 += u32::try_from(packet_count).unwrap();

		let release_time = self.remote_clock.monotonic_instant_from(timestamp);
		let message = if packet_count == 1 {
			self.release_single_packet_message(release_time)
		} else {
			self.release_full_message(release_time, packet_count)
		};
		Ok(message)
	}

	fn front_ts(&mut self) -> Option<TimeStamp> {
		self.buffer.front()?.data_packet().map(|d| d.timestamp)
	}

	fn release_single_packet_message(&mut self, release_time: Instant) -> Option<(Instant, Bytes)> {
		Some((release_time, self.buffer.pop_front()?.into_data_packet()?.payload))
	}

	fn release_full_message(&mut self, release_time: Instant, packet_count: usize) -> Option<(Instant, Bytes)> {
		Some((
			release_time,
			self.buffer
				.drain(0..packet_count)
				.fold(BytesMut::new(), |mut bytes, pack| {
					bytes.extend(pack.into_data_packet().unwrap().payload);
					bytes
				})
				.freeze(),
		))
	}

	/// The losses due feedback at `now`, in at most `capacity` loss list entries.
	pub(super) fn prepare_loss_list(
		&mut self,
		now: Instant,
		rtt_mean: TimeSpan,
		capacity: usize,
	) -> Option<CompressedLossList> {
		// Search the receiver's loss list, find out all those sequence numbers
		// whose last feedback time is k*RTT before, where k is initialized as 2
		// and increased by 1 each time the number is fed back. Compress
		// (according to section 6.4) and send these numbers back to the sender
		// in an NAK packet.
		//
		// Each run of consecutive losses costs one entry, or two as a range, and a run that
		// doesn't fit waits whole for a later NAK, as libsrt's does; only the losses sent count
		// as fed back.
		let first = self.lost_list_index();
		let mut runs: Vec<Range<usize>> = Vec::new();
		let mut entries = 0;
		for (offset, packet) in self.buffer.range_mut(first..).enumerate() {
			if packet.lost_ready_for_feedback_mut(now, rtt_mean).is_none() {
				continue;
			}
			let index = first + offset;
			match runs.last_mut().filter(|run| run.end == index) {
				Some(run) => {
					// A single loss becomes a two-entry range.
					entries += usize::from(run.len() == 1);
					run.end += 1;
				}
				None => {
					entries += 1;
					runs.push(index..index + 1);
				}
			}
			if entries > capacity {
				// The newest run doesn't fit whole, so it waits for a later NAK.
				runs.pop();
				break;
			}
		}

		let mut ranges = Vec::with_capacity(runs.len());
		for run in runs {
			let mut first = None;
			let mut last = None;
			for packet in self.buffer.range_mut(run) {
				let lost = packet
					.lost_ready_for_feedback_mut(now, rtt_mean)
					.expect("a run is ready for feedback");
				lost.k = lost.k.saturating_add(1);
				lost.feedback_time = now;
				first.get_or_insert(lost.data_sequence_number);
				last = Some(lost.data_sequence_number);
			}
			if let (Some(first), Some(last)) = (first, last) {
				ranges.push(first..last + 1);
			}
		}
		CompressedLossList::try_from_ranges(ranges)
	}

	/// Returns how many packets were actually dropped
	pub(super) fn drop_packets(&mut self, range: Range<SeqNumber>) -> usize {
		let span = range.end - range.start;
		if span == 0 || span > SeqNumber::MAX_DIFF {
			return 0;
		}
		// Intersect one forward interval with the buffer in a common coordinate system.
		let offset = range.start - self.seqno0;
		let start = if offset >= SeqNumber::MAX_DIFF {
			i64::from(offset) - i64::from(SeqNumber::MAX)
		} else {
			i64::from(offset)
		};
		let clamp = |offset: i64| (offset.max(0) as usize).min(self.buffer.len());
		let indices = clamp(start)..clamp(start + i64::from(span));
		let count = self
			.buffer
			.range_mut(indices)
			.filter_map(|p| p.drop_unreceived())
			.count();
		if count > 0 {
			self.permanent_drops += count as u64;
			self.discard_abandoned_prefix();
			self.recalculate_lrsn(0);
		}
		count
	}

	// A missing fragment explicitly abandoned by the sender makes the surrounding
	// message undeliverable, even when automatic late drop is disabled.
	fn discard_abandoned_prefix(&mut self) {
		loop {
			let mut count = 0;
			for packet in &self.buffer {
				match packet {
					BufferPacket::Dropped(_) => {
						count += 1;
						self.discarding_fragments = true;
						break;
					}
					BufferPacket::Received(_) if self.discarding_fragments && !packet.is_first() => {
						count += 1;
						break;
					}
					BufferPacket::Received(data) => {
						self.discarding_fragments = false;
						if data.message_loc.contains(PacketLocation::LAST) {
							return;
						}
						count += 1;
					}
					BufferPacket::Lost(_) => return,
				}
			}
			if !self.discarding_fragments || count == 0 {
				return;
			}
			self.drain_undeliverable(count);
			self.seqno0 += count as u32;
		}
	}

	pub(super) fn next_message_release_time(&self) -> Option<Instant> {
		let first = self.buffer.iter().find_map(BufferPacket::data_packet)?;
		let delay = if self.message_packet_count_at(0).is_some() {
			self.tsbpd_latency
		} else if self.too_late_packet_drop {
			self.tsbpd_latency.saturating_add(self.tsbpd_tolerance)
		} else {
			return None;
		};
		Some(self.remote_clock.deadline(first.timestamp, delay))
	}

	fn recover_data(&mut self, data: DataPacket, index: usize) -> Result<DataPacketAction, DataPacketError> {
		let seq_number = data.seq_number;
		let entry = &mut self.buffer[index];
		entry.update_data(data)?;

		// first lost packet was recovered, update LRSN
		if self.lrsn == seq_number {
			self.recalculate_lrsn(index);
		}
		Ok(DataPacketAction::Received {
			lrsn: self.lrsn,
			recovered: true,
		})
	}

	fn append_data(&mut self, data: DataPacket) {
		let seq_number = data.seq_number;
		if self.lrsn == seq_number {
			self.lrsn = seq_number + 1;
		}
		self.buffer.push_back(BufferPacket::Received(data));
	}

	fn append_lost_packets(&mut self, now: Instant, lost: &Range<SeqNumber>) {
		let lost_count = lost.end - lost.start;
		for i in 0..lost_count {
			let loss = LostPacket::new(lost.start + i, now);
			self.buffer.push_back(BufferPacket::Lost(loss));
		}
	}

	/// Where the losses start: no packet before `lrsn` is missing.
	fn lost_list_index(&self) -> usize {
		min((self.lrsn - self.seqno0) as usize, self.buffer.len())
	}

	fn message_packet_count_at(&self, start: usize) -> Option<usize> {
		let first = self.buffer.get(start)?;
		if !first.is_first() {
			return None;
		}
		let message = first.data_packet()?.message_number;
		for (index, packet) in self.buffer.range(start..).enumerate() {
			if !packet.in_message(message) || (index > 0 && packet.is_first()) {
				return None;
			}
			if packet.data_packet()?.message_loc.contains(PacketLocation::LAST) {
				return Some(index + 1);
			}
		}
		None
	}

	fn drop_too_late_packets(&mut self, now: Instant) -> Result<Option<(Instant, Bytes)>, MessageError> {
		if !self.too_late_packet_drop {
			return Ok(None);
		}
		let mut first_ts = None;
		let mut drop_count = 0;
		for (index, packet) in self.buffer.iter().enumerate() {
			let Some(data) = packet.data_packet() else { continue };
			if now
				< self
					.remote_clock
					.deadline(data.timestamp, self.tsbpd_latency.saturating_add(self.tsbpd_tolerance))
			{
				break;
			}
			first_ts.get_or_insert(data.timestamp);
			if self.message_packet_count_at(index).is_some() {
				// Its missing predecessors can expire; this message is ready to deliver.
				drop_count = index;
				break;
			}
			drop_count = index + 1;
		}

		let Some(first_ts) = first_ts.filter(|_| drop_count > 0) else {
			return Ok(None);
		};
		let begin_packet = self.seqno0;
		let end_packet = begin_packet + drop_count as u32;

		self.seqno0 = end_packet;
		self.drain_undeliverable(drop_count);
		self.recalculate_lrsn(0);

		Err(MessageError {
			delay: TimeSpan::from_interval(self.remote_clock.deadline(first_ts, self.tsbpd_latency), now),
			too_late_packets: begin_packet..end_packet,
		})
	}

	fn drain_undeliverable(&mut self, count: usize) {
		self.permanent_drops += self
			.buffer
			.drain(..count)
			.filter(|p| !matches!(p, BufferPacket::Dropped(_)))
			.count() as u64;
	}

	fn recalculate_lrsn(&mut self, start_idx: usize) {
		self.lrsn = self
			.buffer
			.range(start_idx..)
			.find(|p| matches!(p, BufferPacket::Lost(_)))
			.map(BufferPacket::data_sequence_number)
			.unwrap_or_else(|| self.next_packet_dsn())
	}

	pub(super) fn rx_acknowledged_time(&self) -> Duration {
		let start_idx = 0;
		let end_idx = self.clamped_index_for_seqno(self.lrsn - 1);

		if let (Some(BufferPacket::Received(s)), Some(BufferPacket::Received(e))) =
			(self.buffer.get(start_idx), self.buffer.get(end_idx))
		{
			Duration::from_micros(u64::try_from((e.timestamp - s.timestamp).as_micros()).unwrap_or(0))
		} else {
			Duration::from_micros(0)
		}
	}
}

#[cfg(test)]
mod test;
