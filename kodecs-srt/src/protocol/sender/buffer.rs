use std::{
	cmp::max,
	collections::{BTreeSet, VecDeque},
	convert::TryFrom,
	ops::Range,
	time::Duration,
};

use crate::{
	Instant,
	connection::ConnectionSettings,
	options::{ByteCount, PacketCount},
	packet::*,
	protocol::{
		encryption::Encryption,
		time::{Rtt, TimeBase, Timers},
	},
	settings::CipherSettings,
};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) struct SendBuffer {
	pub(super) encryption: Encryption,
	/// Maps the driver's clock to packet timestamps.
	time_base: TimeBase,
	/// Each packet's place in the stream, which unlike its sequence number never wraps: the
	/// loss list and retransmission timers order by it.
	next_ordinal: u64,
	latency_window: Option<Duration>,
	/// The handshake's flow window: the most packets in flight.
	flow_window_size: usize,
	/// The first sequence number the peer's last advertised receive space doesn't cover.
	credit_limit: Option<SeqNumber>,
	buffer: VecDeque<SendBufferEntry>,
	max_buffer_size: usize,
	buffer_len_bytes: usize, // Invariant: buffer_len_bytes = sum of wire sizes of buffer
	next_send: SeqNumber,
	next_full_ack: FullAckSeqNumber,
	// 1) Sender's Loss List: The sender's loss list is used to store the
	//    sequence numbers of the lost packets fed back by the receiver
	//    through NAK packets or inserted in a timeout event. The numbers
	//    are stored in increasing order.
	//
	// Kept as ordinals, which order transitively where sequence numbers only order within
	// half their space.
	lost_list: BTreeSet<u64>,
	rtt: Rtt,
	/// The longest retransmission timeout, whatever RTT the peer reports.
	max_rto: Duration,
	/// Each sent packet's transmit count, last transmission, and ordinal: the
	/// [`SendBufferEntry::sent`]s. A packet's retransmission deadline follows from these and the
	/// RTT at the time it is checked, unless the one it was armed with is earlier: a packet sent
	/// on the handshake's initial estimate would otherwise wait out that estimate however fast
	/// the link proves to be, past the peer's latency. Within one transmit count the deadline
	/// orders by the last transmission, so the earliest is among each count's first.
	rto_queue: BTreeSet<(u32, Instant, u64)>,
	/// Each sent packet's deadline on the RTT when it was last sent, and its ordinal: a packet is
	/// resent by the earlier of this and its deadline on the current RTT, so a higher RTT
	/// reported after it was sent, such as a peer's unmeasured guess, never postpones it.
	armed_queue: BTreeSet<(Instant, u64)>,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct SendBufferEntry {
	ordinal: u64,
	packet: DataPacket,
	// this is transmit count, including the one that may be lost
	// ie, the first time a packet is sent, this is one
	transmit_count: u32,
	/// When it was last sent, once it has been.
	sent: Option<Sent>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct Sent {
	at: Instant,
	/// The retransmission deadline on the RTT at the time.
	armed: Instant,
}

type DroppedPackets = (PacketCount, ByteCount);
type PushDataResult = Result<(), DroppedPackets>;

impl SendBuffer {
	pub(super) fn new(settings: &ConnectionSettings, cipher: Option<CipherSettings>) -> Self {
		Self {
			encryption: Encryption::new(cipher),
			time_base: TimeBase::new(settings.socket_start_time),
			next_ordinal: 0,
			buffer: VecDeque::new(),
			buffer_len_bytes: 0,
			next_send: settings.init_seq_num,
			next_full_ack: FullAckSeqNumber::INITIAL,
			lost_list: BTreeSet::new(),
			flow_window_size: settings.max_flow_size.0 as usize,
			credit_limit: None,
			max_buffer_size: settings.send_buffer_size.0 as usize,
			latency_window: settings.peer_too_late_packet_drop.then(|| {
				max(
					settings.send_tsbpd_latency + settings.send_tsbpd_latency / 4, // 125% of TSBPD
					Duration::from_secs(1),
				)
			}),
			rtt: Rtt::initial(settings.rtt),
			max_rto: settings.peer_idle_timeout,
			rto_queue: Default::default(),
			armed_queue: Default::default(),
		}
	}

	pub(super) fn push_data(&mut self, packet: DataPacket) -> PushDataResult {
		let result = if self.buffer.len() < self.max_buffer_size {
			Ok(())
		} else if let Some(entry) = self.pop_front() {
			Err((PacketCount(1), ByteCount(entry.packet.wire_size() as u64)))
		} else {
			Ok(())
		};

		self.buffer_len_bytes += packet.wire_size();
		let ordinal = self.next_ordinal;
		self.next_ordinal = ordinal.checked_add(1).expect("packet ordinal exhausted");
		self.buffer.push_back(SendBufferEntry {
			ordinal,
			packet,
			transmit_count: 0,
			sent: None,
		});

		result
	}

	pub(super) fn is_flushed(&self) -> bool {
		self.lost_list.is_empty() && self.buffer.is_empty()
	}

	/// Whether the pacing timer has work at `now`: a lost packet, a new one the flow window
	/// lets out, a retransmission timeout or late packet drop that has come due, or the closing
	/// retry of the last packet before the sender's drain `deadline`. Behind a full window only
	/// an ACK or one of those deadlines changes anything; [`next_deadline`](Self::next_deadline)
	/// wakes for the latter.
	pub(super) fn has_packets_to_send(&self, now: Instant, deadline: Option<Instant>) -> bool {
		!self.lost_list.is_empty()
			|| (self.get(self.next_send).is_some() && !self.flow_window_exceeded())
			|| self.next_deadline(now).is_some_and(|due| due <= now)
			|| deadline.is_some_and(|deadline| self.tail_retry(deadline).is_some())
	}

	/// The earliest retransmission timeout or late packet drop, whatever the flow window.
	pub(super) fn next_deadline(&self, now: Instant) -> Option<Instant> {
		let rto = self.next_rto().map(|(rto, _)| rto);
		[rto, self.next_drop(now)].into_iter().flatten().min()
	}

	/// How long after its `count`th transmission a packet is resent: RTT + 4 * RTTVar + 2 * SYN,
	/// and each retransmission backs off by another multiple. The peer reports the RTT, so
	/// however long it claims, a lost packet is resent before the peer could have gone idle.
	fn retransmission_timeout(&self, count: u32) -> Duration {
		let base = self
			.rtt
			.mean_as_duration()
			.saturating_add(self.rtt.variance_as_duration().saturating_mul(4))
			.saturating_add(2 * Timers::SYN);
		let rto = match count {
			0 | 1 => base,
			count => base.saturating_mul(count - 1).saturating_add(Timers::SYN),
		};
		rto.min(self.max_rto)
	}

	/// The earliest retransmission deadline, and the ordinal of the packet it is for.
	fn next_rto(&self) -> Option<(Instant, u64)> {
		let mut next = self.armed_queue.first().copied();
		let mut first = self.rto_queue.first();
		while let Some(&(count, sent, ordinal)) = first {
			let due = (sent.saturating_add(self.retransmission_timeout(count)), ordinal);
			next = Some(next.map_or(due, |next| next.min(due)));
			// The next transmit count's first packet.
			first = count
				.checked_add(1)
				.and_then(|count| self.rto_queue.range((count, Instant::ZERO, 0)..).next());
		}
		next
	}

	/// When the oldest packet becomes too late to deliver: a microsecond past its latency
	/// window, measured from `now` on the wrapping timestamp clock as the drop itself is.
	fn next_drop(&self, now: Instant) -> Option<Instant> {
		let window = self.latency_window?;
		let front = self.buffer.front()?;
		let remaining = (front.packet.timestamp + window) - self.time_base.timestamp_from(now);
		Some(now + remaining + TimeSpan::from_micros(1))
	}

	pub(super) fn duration(&self) -> Duration {
		match (self.buffer.front(), self.buffer.back()) {
			(Some(f), Some(l)) => {
				Duration::from_micros(u64::try_from((l.packet.timestamp - f.packet.timestamp).as_micros()).unwrap_or(0))
			}
			_ => Duration::from_secs(0),
		}
	}

	pub(super) fn len(&self) -> usize {
		self.buffer.len()
	}

	pub(super) fn len_bytes(&self) -> usize {
		self.buffer_len_bytes
	}

	/// Limit new packets to the receive space an accepted ACK of `ack_number` advertises,
	/// counted from that ACK, so a later Lite ACK can't spend it again. At least one packet
	/// stays allowed, so a peer that acknowledged everything while full hears from us again
	/// once playout frees space, as it never ACKs unprompted.
	pub(super) fn apply_credit(&mut self, ack_number: SeqNumber, buffer_available: u32) {
		let credit = buffer_available.clamp(1, SeqNumber::MAX_DIFF);
		self.credit_limit = Some(ack_number + credit);
	}

	pub(super) fn update_largest_acked_seq_number(
		&mut self,
		ack_number: SeqNumber,
		full_ack: Option<FullAckSeqNumber>,
		rtt: Option<Rtt>,
	) -> Result<(), AckError> {
		use AckError::*;
		let first = match self.front_packet() {
			Some(first) => first,
			None if full_ack.is_some() && ack_number == self.next_send => self.next_send,
			None => return Err(SendBufferEmpty),
		};
		let next = self.next_send;
		if ack_number < first || ack_number > next {
			return Err(InvalidAck {
				ack_number,
				first,
				next,
			});
		}

		if let Some(received_full_ack) = full_ack {
			if received_full_ack - self.next_full_ack > (u32::MAX / 2) as usize {
				if first == next && received_full_ack + 1 == self.next_full_ack {
					return Ok(());
				}
				return Err(InvalidFullAck {
					received_full_ack,
					next_full_ack: self.next_full_ack,
				});
			}
			self.next_full_ack = received_full_ack + 1;
		}

		if let Some(rtt) = rtt {
			self.rtt = rtt;
		}

		// Popping a packet takes it off the loss list and its retransmission timer.
		for _ in 0..ack_number - first {
			self.pop_front();
		}

		Ok(())
	}

	/// Add the NAK's losses that are in the buffer to the loss list, classifying every
	/// range it names.
	///
	/// Works range by range, so a peer naming a huge range costs no more than one the size of
	/// the send buffer.
	pub(super) fn add_to_loss_list(
		&mut self,
		nak: CompressedLossList,
	) -> impl Iterator<Item = (Loss, Range<SeqNumber>)> {
		use Loss::*;
		// Modular sequence numbers only order transitively within half the space, and a peer's
		// range can span that. So place everything by its offset from `base`, half the space
		// before `next_send`: [base, front) was acknowledged or dropped, [front, next_send) is
		// buffered, and the half from `next_send` on was never sent.
		const HALF: u64 = SeqNumber::MAX_DIFF as u64;
		let window = u64::from(self.front_packet().map_or(0, |front| self.next_send - front));
		let base = self.next_send - SeqNumber::MAX_DIFF;
		let segments = [
			(Dropped, 0, HALF - window),
			(Added, HALF - window, HALF),
			(Ignored, HALF, 2 * HALF),
		];

		let mut pieces = Vec::new();
		for (start, last) in nak.iter_ranges() {
			let lo = u64::from(start - base);
			let hi = lo + u64::from(last - start) + 1;
			pieces.push((lo, hi.min(2 * HALF)));
			if hi > 2 * HALF {
				pieces.push((0, hi - 2 * HALF));
			}
		}
		pieces.sort_unstable();
		let mut losses: Vec<(Loss, Range<SeqNumber>)> = Vec::new();
		let mut covered = 0;
		for (lo, hi) in pieces {
			let lo = lo.max(covered);
			if lo >= hi {
				continue;
			}
			covered = hi;
			for (loss, seg_lo, seg_hi) in segments {
				let (lo, hi) = (lo.max(seg_lo), hi.min(seg_hi));
				if lo >= hi {
					continue;
				}
				let range = base + lo as u32..base + hi as u32;
				if loss == Added {
					// Offsets in the buffered segment index the buffer from its front.
					let front = self.buffer.front().map_or(0, |entry| entry.ordinal);
					let skip = HALF - window;
					self.lost_list.extend((lo - skip..hi - skip).map(|index| front + index));
				}
				match losses.last_mut() {
					Some((last, last_range)) if *last == loss && last_range.end == range.start => {
						last_range.end = range.end
					}
					_ => losses.push((loss, range)),
				}
			}
		}
		losses.into_iter()
	}

	pub(super) fn next_snd_actions(
		&mut self,
		now: Instant,
		packets_to_send: u32,
		closing: Option<Instant>,
	) -> impl Iterator<Item = SenderAction> + '_ {
		SenderAlgorithmIterator::new(self, now, packets_to_send, closing)
	}

	fn send_next_packet(&mut self, now: Instant) -> Option<SenderAction> {
		let front = self.buffer.front()?;
		let oldest = front.packet.encryption;
		let index = (self.next_send - front.packet.seq_number) as usize;
		let entry = self.buffer.get_mut(index)?;
		let announcement = match self.encryption.encrypt(&mut entry.packet, entry.ordinal, oldest) {
			Ok(km) => km,
			Err(_) => return Some(SenderAction::Close),
		};
		let packet = self.send_packet(now, index).expect("entry is buffered");
		self.next_send += 1;
		Some(SenderAction::Send(packet, announcement))
	}

	fn send_next_lost_packet(&mut self, now: Instant) -> Option<DataPacket> {
		let ordinal = self.pop_lost_list()?;
		let index = self.index_of(ordinal).expect("lost packets are buffered");
		self.send_packet(now, index)
	}

	fn send_next_rto_packet(&mut self, now: Instant) -> Option<DataPacket> {
		let (_, ordinal) = self.next_rto().filter(|(rto, _)| *rto <= now)?;
		let index = self
			.index_of(ordinal)
			.expect("retransmission timers are for buffered packets");
		self.send_packet(now, index)
	}

	/// The buffer index of the packet at `ordinal`, if it is buffered.
	fn index_of(&self, ordinal: u64) -> Option<usize> {
		let index = usize::try_from(ordinal.checked_sub(self.buffer.front()?.ordinal)?).ok()?;
		(index < self.buffer.len()).then_some(index)
	}

	// All packets that are sent go through this function
	// It records transmit count and arms the per entry RTO timer
	fn send_packet(&mut self, now: Instant, index: usize) -> Option<DataPacket> {
		let count = self.buffer.get(index)?.transmit_count.saturating_add(1);
		let armed = now.saturating_add(self.retransmission_timeout(count));
		let entry = self.buffer.get_mut(index)?;
		if let Some(previous) = entry.sent.replace(Sent { at: now, armed }) {
			self.rto_queue
				.remove(&(entry.transmit_count, previous.at, entry.ordinal));
			self.armed_queue.remove(&(previous.armed, entry.ordinal));
		}
		entry.transmit_count = count;
		self.rto_queue.insert((count, now, entry.ordinal));
		self.armed_queue.insert((armed, entry.ordinal));

		// clone packet first, then update retransmitted flag
		// this way, only the first will have it as false
		let packet = entry.packet.clone();
		entry.packet.retransmitted = true;

		Some(packet)
	}

	/// Drop the packets too late to deliver, with their wire bytes.
	fn drop_too_late_packets(&mut self, now: Instant) -> Option<(Range<SeqNumber>, ByteCount)> {
		let latency_window = self.latency_window?;
		let ts_now = self.time_base.timestamp_from(now);
		let front = &self
			.buffer
			.front()
			.filter(|p| ts_now > p.packet.timestamp + latency_window)?
			.packet;

		let first = front.seq_number;
		let mut last = first;
		let mut message = front.message_number;
		for next in self.buffer.iter() {
			if ts_now > next.packet.timestamp + latency_window {
				message = next.packet.message_number;
				last = next.packet.seq_number;
			} else if next.packet.message_number == message {
				last = next.packet.seq_number;
			} else {
				break;
			}
		}

		let drop_range = first..last + 1;

		let mut bytes = 0;
		for _ in 0..=last - first {
			bytes += self.pop_front().map_or(0, |entry| entry.packet.wire_size() as u64);
		}
		Some((drop_range, ByteCount(bytes)))
	}

	/// The last packet, if the data stream ended with it sent once and unacknowledged and its
	/// retransmission timeout falls past the sender's drain `deadline`: with nothing after it,
	/// the peer can't NAK it, so it is resent once, early. It stays buffered until acknowledged
	/// or dropped.
	fn tail_retry(&self, deadline: Instant) -> Option<usize> {
		let tail = self.buffer.back().filter(|entry| entry.transmit_count == 1)?;
		let sent = tail.sent?;
		let rto = sent.armed.min(sent.at.saturating_add(self.retransmission_timeout(1)));
		(rto > deadline).then_some(self.buffer.len() - 1)
	}

	fn retry_tail(&mut self, now: Instant, deadline: Instant) -> Option<DataPacket> {
		let index = self.tail_retry(deadline)?;
		self.send_packet(now, index)
	}

	fn flow_window_exceeded(&self) -> bool {
		let in_flight = self.number_of_unacked_packets();
		// With nothing in flight the peer needs a new packet to advertise fresh credit.
		in_flight >= self.flow_window_size
			|| (in_flight > 0 && self.credit_limit.is_some_and(|limit| self.next_send >= limit))
	}

	fn number_of_unacked_packets(&self) -> usize {
		self.buffer.front().map_or(0, |e| self.next_send - e.packet.seq_number) as usize
	}

	fn pop_lost_list(&mut self) -> Option<u64> {
		self.lost_list.pop_first()
	}

	fn pop_front(&mut self) -> Option<SendBufferEntry> {
		let entry = self.buffer.pop_front()?;
		let seq = entry.packet.seq_number;
		if let Some(sent) = entry.sent {
			self.rto_queue.remove(&(entry.transmit_count, sent.at, entry.ordinal));
			self.armed_queue.remove(&(sent.armed, entry.ordinal));
		}
		self.lost_list.remove(&entry.ordinal);
		self.buffer_len_bytes -= entry.packet.wire_size();
		if self.next_send == seq {
			self.next_send += 1;
		}
		Some(entry)
	}

	fn get(&self, seq: SeqNumber) -> Option<&SendBufferEntry> {
		self.buffer.get((seq - self.front_packet()?) as usize)
	}

	fn front_packet(&self) -> Option<SeqNumber> {
		self.buffer.front().map(|p| p.packet.seq_number)
	}

	/// Panics if the buffer outgrows its capacity, or its loss list or retransmission timers
	/// name a packet it no longer holds.
	#[cfg(any(test, feature = "fuzz"))]
	pub(super) fn assert_bounded(&self) {
		assert!(
			self.buffer.len() <= self.max_buffer_size,
			"{} packets buffered",
			self.buffer.len()
		);
		let mut bytes = 0;
		for (index, entry) in self.buffer.iter().enumerate() {
			let expected = self.buffer[0].packet.seq_number + index as u32;
			assert_eq!(
				entry.packet.seq_number, expected,
				"the send buffer skips a sequence number"
			);
			bytes += entry.packet.wire_size();
		}
		assert_eq!(bytes, self.buffer_len_bytes, "the send buffer miscounts its bytes");
		for (index, entry) in self.buffer.iter().enumerate() {
			assert_eq!(
				entry.ordinal,
				self.buffer[0].ordinal + index as u64,
				"the send buffer skips an ordinal"
			);
		}
		let timed: BTreeSet<_> = self
			.buffer
			.iter()
			.filter_map(|entry| Some((entry.transmit_count, entry.sent?.at, entry.ordinal)))
			.collect();
		assert_eq!(
			timed, self.rto_queue,
			"the retransmission timers disagree with the packets' deadlines"
		);
		let armed: BTreeSet<_> = self
			.buffer
			.iter()
			.filter_map(|entry| Some((entry.sent?.armed, entry.ordinal)))
			.collect();
		assert_eq!(
			armed, self.armed_queue,
			"the armed retransmission timers disagree with the packets' deadlines"
		);
		for ordinal in self
			.lost_list
			.iter()
			.copied()
			.chain(self.rto_queue.iter().map(|(_, _, ordinal)| *ordinal))
		{
			assert!(
				self.index_of(ordinal)
					.is_some_and(|index| index < self.number_of_unacked_packets()),
				"packet {ordinal} is lost or awaiting retransmission but not buffered and sent"
			);
		}
	}
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum AckError {
	InvalidFullAck {
		received_full_ack: FullAckSeqNumber,
		next_full_ack: FullAckSeqNumber,
	},
	InvalidAck {
		ack_number: SeqNumber,
		first: SeqNumber,
		next: SeqNumber,
	},
	SendBufferEmpty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Loss {
	Added,
	Dropped,
	Ignored,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SenderAction {
	Send(DataPacket, Option<KeyingMaterialMessage>),
	Close,
	// Retransmission from RTO
	RetransmitRto(DataPacket),
	// Retransmission from NAK
	RetransmitNak(DataPacket),
	/// Packets dropped as too late to deliver, and their wire bytes.
	Drop(Range<SeqNumber>, ByteCount),
	WaitForInput,
	/// The flow window is full.
	WaitForAck,
}

pub(super) struct SenderAlgorithmIterator<'a> {
	buffer: &'a mut SendBuffer,
	now: Instant,
	/// The sender's drain deadline, once the data stream ended: no later packet will reveal a
	/// lost last one to the peer.
	closing: Option<Instant>,
	packets_to_send: u32,
	attempt_16n_packet: bool,
}

impl<'a> SenderAlgorithmIterator<'a> {
	pub(super) fn new(
		buffer: &'a mut SendBuffer,
		now: Instant,
		packets_to_send: u32,
		closing: Option<Instant>,
	) -> Self {
		Self {
			buffer,
			now,
			closing,
			packets_to_send,
			attempt_16n_packet: false,
		}
	}

	fn retransmit_nak(&mut self, p: DataPacket) -> Option<SenderAction> {
		self.packets_to_send = self.packets_to_send.saturating_sub(1);
		Some(SenderAction::RetransmitNak(p))
	}

	fn retransmit_rto(&mut self, p: DataPacket) -> Option<SenderAction> {
		self.packets_to_send = self.packets_to_send.saturating_sub(1);
		Some(SenderAction::RetransmitRto(p))
	}

	fn wait_for_input(&mut self) -> Option<SenderAction> {
		self.packets_to_send = 0;
		Some(SenderAction::WaitForInput)
	}

	fn wait_for_ack(&mut self) -> Option<SenderAction> {
		self.packets_to_send = 0;
		Some(SenderAction::WaitForAck)
	}
}

impl<'a> Iterator for SenderAlgorithmIterator<'a> {
	type Item = SenderAction;

	fn next(&mut self) -> Option<Self::Item> {
		if self.attempt_16n_packet {
			self.attempt_16n_packet = false;
			if self.buffer.next_send % 16 == 1
				&& !self.buffer.flow_window_exceeded()
				&& let Some(action) = self.buffer.send_next_packet(self.now)
			{
				self.packets_to_send = self.packets_to_send.saturating_sub(1);
				return Some(action);
			}
		}

		// respect congestion control
		if self.packets_to_send == 0 {
			return None;
		}

		// NOTE: 2) before 1) so we drop loss list packets if they are too late
		//
		//   2) In messaging mode, if the packets have been in the loss list for a
		//      time more than the application specified TTL, send a message drop
		//      request and remove all related packets from the loss list. Go to
		//      1).
		if let Some((range, bytes)) = self.buffer.drop_too_late_packets(self.now) {
			Some(SenderAction::Drop(range, bytes))
		}
		//   1) If the sender's loss list is not empty, retransmit the first
		//      packet in the list and remove it from the list. Go to 5).
		//
		// NOTE: the reference implementation doesn't jump to 5), so we don't either
		else if let Some(p) = self.buffer.send_next_lost_packet(self.now) {
			self.retransmit_nak(p)
		} else if let Some(p) = self.buffer.send_next_rto_packet(self.now) {
			self.retransmit_rto(p)
		} else if let Some(p) = self
			.closing
			.and_then(|deadline| self.buffer.retry_tail(self.now, deadline))
		{
			self.retransmit_rto(p)
		}
		//   4)
		//        a. If the number of unacknowledged packets exceeds the
		//           flow/congestion window size, wait until an ACK comes. Go to
		//           1).
		else if self.buffer.flow_window_exceeded() {
			self.wait_for_ack()
		} else if let Some(p) = self.buffer.send_next_packet(self.now) {
			//        b. Pack a new data packet and send it out.
			//   5) If the sequence number of the current packet is 16n, where n is an
			//      integer, go to 2).
			//
			//      NOTE: to get the closest timing, we ignore congestion control
			//      and send the 16th packet immediately, instead of proceeding to step 2
			self.attempt_16n_packet = true;

			self.packets_to_send -= 1;
			Some(p)
		} else {
			// NOTE: we wait the same amount regardless if we are waiting for packets or data
			//
			//   3) Wait until there is application data to be sent.
			//
			//   6) Wait (SND - t) time, where SND is the inter-packet interval
			//      updated by congestion control and t is the total time used by step
			//      1 to step 5. Go to 1).

			// NOTE: because this sender algorithm iterator code only runs when SND is triggered,
			// exiting the SND event handler will satisfy 6), though we'll update SND as well to
			// ensure congestion control is respected.
			self.wait_for_input()
		}
	}
}

#[cfg(test)]
mod test;
