//! The ETSI TR 101 290 checks for transport streams.
//!
//! Counters only, at the fixed limits of TR 101 290 V1.4.1: nothing here decides what is
//! published, and nothing is configured. The parser grades every packet through
//! [`Multiplex::packet`] once, however many programs read it, and the media PIDs and the clock
//! route on its continuity verdict, so the counter and the PES reassembly cannot disagree about
//! which packets broke a chain. Each program times its own tables, PCR and PTS in [`Health`].
//!
//! Intervals run on each program's health `Clock`, which grades the encoder's insertion: its
//! PCR summed step by step, which the 33-bit wrap, a signalled reset or one corrupt value
//! cannot jump, carried between PCRs by each packet's place in the multiplex at the rate the
//! PCR measured. A stalled or absent PCR therefore cannot hide missing tables or PTS while the
//! multiplex runs on, however the input is batched. Where no constant rate is measured, the
//! clock falls back to arrival, read once per input chunk; there it grades ingestion. A fully
//! stopped input advances nothing until it resumes, when the PCR's own step counts an encoder
//! outage, and neither EOF nor a timer adds time.

use std::collections::{BTreeMap, HashMap};

use crate::Pid;
use std::time::Instant;

use super::mux_rate::{Meter, PACKET_BITS, PCR_WRAP};
use super::psi::PMT_TABLE_ID;
use crate::{Payload, discontinuity_indicator, payload, pcr};

const PCR_HZ: u64 = 27_000_000;
/// `PAT_error_2` and `PMT_error_2`: each table recurs at least every 0.5 s.
const TABLE_LIMIT: u64 = PCR_HZ / 2;
/// `PCR_repetition_error` and `PCR_discontinuity_indicator_error`: 100 ms. The 40 ms limit
/// left TS 101 154 in 2005.
const PCR_LIMIT: u64 = PCR_HZ / 10;
/// `PTS_error`: 700 ms.
pub const PTS_LIMIT: u64 = PCR_HZ * 7 / 10;
/// ISO/IEC 13818-1 G.1: sync is lost after two consecutive corrupt sync bytes, and acquired
/// after five consecutive correct ones.
const SYNC_LOST: u8 = 2;
const SYNC_ACQUIRED: u8 = 5;
const NULL_PID: u16 = 0x1fff;
const SYNC_BYTE: u8 = 0x47;

/// What one checker counted, kept per PID so programs reading the same PID can be merged
/// without counting a packet twice.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Errors {
	ts_sync_loss: u64,
	sync_byte_error: u64,
	pat_error: u64,
	pids: BTreeMap<u16, PidErrors>,
}

/// The checks a program times on a PID by the way it reads it, which programs reading the PID
/// the same way count alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Checks {
	/// The PTS cadence of an elementary stream it carries, and the PAT's interval on PID 0.
	Stream,
	/// The PCR checks on the PID it takes its clock from.
	Clock,
	/// The PMT interval on the PID it reads its PMT from.
	Table,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
/// TR 101 290 counters for one PID.
pub struct PidErrors {
	/// Packets with a continuity error.
	pub continuity_count_error: u64,
	/// Packets marked with the transport error indicator.
	pub transport_error: u64,
	/// Missed or malformed PMT occurrences.
	pub pmt_error: u64,
	/// Excessive intervals between PCRs.
	pub pcr_repetition_error: u64,
	/// Unsignalled jumps of the PCR.
	pub pcr_discontinuity_indicator_error: u64,
	/// Missed PTS intervals.
	pub pts_error: u64,
}

impl Errors {
	/// Fold in another checker's count of the same input. Programs sharing a PAT, PMT or PCR PID
	/// time the same packets, so each check takes the larger count rather than the sum.
	pub fn max(&mut self, other: &Self) {
		self.combine(other, u64::max);
	}

	/// Set each count to `f` of it and `other`'s, check by check and PID by PID.
	pub fn combine(&mut self, other: &Self, f: impl Fn(u64, u64) -> u64) {
		self.ts_sync_loss = f(self.ts_sync_loss, other.ts_sync_loss);
		self.sync_byte_error = f(self.sync_byte_error, other.sync_byte_error);
		self.pat_error = f(self.pat_error, other.pat_error);
		for (pid, theirs) in &other.pids {
			let ours = self.pids.entry(*pid).or_default();
			ours.continuity_count_error = f(ours.continuity_count_error, theirs.continuity_count_error);
			ours.transport_error = f(ours.transport_error, theirs.transport_error);
			ours.pmt_error = f(ours.pmt_error, theirs.pmt_error);
			ours.pcr_repetition_error = f(ours.pcr_repetition_error, theirs.pcr_repetition_error);
			ours.pcr_discontinuity_indicator_error = f(
				ours.pcr_discontinuity_indicator_error,
				theirs.pcr_discontinuity_indicator_error,
			);
			ours.pts_error = f(ours.pts_error, theirs.pts_error);
		}
	}

	/// The `checks` counted on `pid` alone.
	pub fn only(&self, pid: u16, checks: Checks) -> Self {
		let all = self.pids.get(&pid).copied().unwrap_or_default();
		let mut errors = PidErrors::default();
		let mut pat_error = 0;
		match checks {
			Checks::Stream => {
				errors.pts_error = all.pts_error;
				if pid == Pid::PAT {
					pat_error = self.pat_error;
				}
			}
			Checks::Clock => {
				errors.pcr_repetition_error = all.pcr_repetition_error;
				errors.pcr_discontinuity_indicator_error = all.pcr_discontinuity_indicator_error;
			}
			Checks::Table => errors.pmt_error = all.pmt_error,
		}
		Self {
			pat_error,
			pids: BTreeMap::from([(pid, errors)]),
			..Default::default()
		}
	}

	/// All per-PID counters, including table and clock PIDs.
	pub fn pids(&self) -> &BTreeMap<u16, PidErrors> {
		&self.pids
	}

	/// Transport-wide counters, summing each PID once.
	pub fn totals(&self) -> Totals {
		let sum = |field: fn(&PidErrors) -> u64| self.pids.values().map(field).fold(0, u64::saturating_add);
		Totals {
			ts_sync_loss: self.ts_sync_loss,
			sync_byte_error: self.sync_byte_error,
			pat_error: self.pat_error,
			continuity_count_error: sum(|pid| pid.continuity_count_error),
			transport_error: sum(|pid| pid.transport_error),
			pmt_error: sum(|pid| pid.pmt_error),
			pcr_repetition_error: sum(|pid| pid.pcr_repetition_error),
			pcr_discontinuity_indicator_error: sum(|pid| pid.pcr_discontinuity_indicator_error),
			pts_error: sum(|pid| pid.pts_error),
		}
	}
	/// Count `count` more `PMT_error_2` intervals on `pid`.
	pub fn pmt_error(&mut self, pid: u16, count: u64) {
		let errors = self.pid(pid);
		errors.pmt_error = errors.pmt_error.saturating_add(count);
	}

	fn pid(&mut self, pid: u16) -> &mut PidErrors {
		self.pids.entry(pid).or_default()
	}
}

/// The TR 101 290 checks that read packets alone: sync and per-PID continuity. One per input,
/// however many programs read it.
#[derive(Default)]
pub struct Multiplex {
	errors: Errors,
	sync: Sync,
	/// Per PID, every PID but the null PID.
	continuity: HashMap<u16, Continuity>,
}

impl Multiplex {
	/// Accumulated transport errors.
	pub fn errors(&self) -> &Errors {
		&self.errors
	}

	/// The framer found a packet at `at` in `buf`. Checks every sync byte position up to it.
	pub(crate) fn routed(&mut self, buf: &[u8], at: usize) {
		self.sync.routed(buf, at, &mut self.errors);
	}

	/// Grade the sync positions before `off` and carry the grid into the retained bytes.
	pub(crate) fn drained(&mut self, buf: &[u8], off: usize) {
		self.sync.drained(buf, off, &mut self.errors);
	}

	/// Grade one packet's continuity, and say what it means for the bytes already accumulated
	/// for its PID.
	///
	/// A packet with `transport_error_indicator` set counts `Transport_error` and nothing else:
	/// TR 101 290 derives no further error from it.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "at most one error per counter per u64 packet number"
	)]
	pub fn packet(&mut self, pkt: &[u8; crate::PACKET_SIZE]) -> Continuation {
		let pid = (u16::from(pkt[1] & 0x1f) << 8) | u16::from(pkt[2]);
		if pkt[1] & 0x80 != 0 {
			self.errors.pid(pid).transport_error += 1;
		}
		// The null PID's counter is undefined (ISO/IEC 13818-1 2.4.3.3).
		if pid == NULL_PID {
			return Continuation::Contiguous;
		}

		let continuity = self.continuity.entry(pid).or_default();
		let continuation = continuity.observe(pkt);
		match continuation {
			// ISO/IEC 13818-1 2.4.3.3 permits one duplicate; a third copy is an error.
			Continuation::Duplicate if continuity.repeats > 1 => {
				self.errors.pid(pid).continuity_count_error += 1;
			}
			Continuation::Broken if !discontinuity_indicator(pkt) => {
				self.errors.pid(pid).continuity_count_error += 1;
			}
			_ => {}
		}
		continuation
	}

	/// `pid` changed route: forget the chain behind it, so the new route's first packet is not
	/// judged against bytes it never accumulated.
	pub fn restart(&mut self, pid: u16) {
		self.continuity.remove(&pid);
	}
}

/// Where a packet sits in the input, for the health clock.
#[derive(Clone, Copy, Debug)]
pub struct At {
	/// Packets framed through it, every PID and null stuffing included.
	pub count: u64,
	/// When the input chunk that completed it arrived.
	pub arrival: Instant,
}

/// Where a program's health clock next reaches an interval's limit: an input packet count on
/// a measured multiplex, an arrival otherwise.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Due {
	count: Option<u64>,
	arrival: Option<Instant>,
	immediate: bool,
}

impl Due {
	/// Grade both clocks immediately after a handover may have moved a limit earlier.
	pub const NOW: Self = Self {
		count: None,
		arrival: None,
		immediate: true,
	};

	/// Whether to advance the packet clock before routing this packet.
	pub fn packet(self, count: u64) -> bool {
		self.immediate || self.count.is_some_and(|due| count >= due)
	}

	/// Whether to settle the arrival clock after routing a whole chunk.
	pub fn arrived(self, arrival: Instant) -> bool {
		self.immediate || self.arrival.is_some_and(|due| arrival >= due)
	}

	/// The earlier of each.
	pub fn min(self, other: Self) -> Self {
		fn min<T: Ord>(a: Option<T>, b: Option<T>) -> Option<T> {
			match (a, b) {
				(Some(a), Some(b)) => Some(a.min(b)),
				(a, b) => a.or(b),
			}
		}
		Self {
			count: min(self.count, other.count),
			arrival: min(self.arrival, other.arrival),
			immediate: self.immediate || other.immediate,
		}
	}
}

/// Table, PCR and PTS intervals on a program's health clock.
#[derive(Clone, Default)]
pub struct Health {
	errors: Errors,
	pcr_pid: Option<u16>,
	/// The last PCR value on the PCR PID, forgotten across a signalled discontinuity.
	pcr: Option<u64>,
	clock: Clock,
	/// Last advancing PCR, or when its PID was declared, on the health clock.
	progress: Option<i64>,
	/// Missing PCR counts once until its value advances or a flagged PCR resets it.
	missing: bool,
	/// The health clock reading at which the next interval can expire.
	due: Option<i64>,
	pat: Timer,
	/// The PMT PIDs the PAT names for the imported program.
	pmt: HashMap<u16, Timer>,
	/// The elementary streams with a PTS cadence, from their first PTS.
	pts: HashMap<u16, Timer>,
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "27 MHz interval arithmetic fits i64 for millennia and counters advance at most once per packet or expired interval"
)]
impl Health {
	/// When the packet just read occurred on the health clock, in 27 MHz ticks since the first
	/// packet read, or `None` before one. Without a measured rate that is its own arrival, which
	/// the clock itself reaches only once its chunk has been read whole.
	pub fn now(&self) -> Option<u64> {
		self.clock.at(self.clock.read?)
	}

	/// Where this clock next reaches a limit, for a caller that advances it without routing
	/// it a packet.
	pub fn due(&self) -> Due {
		self.due.map_or_else(Due::default, |due| self.clock.due(due))
	}

	/// Accumulated program errors.
	pub fn errors(&self) -> &Errors {
		&self.errors
	}

	/// The input reached the packet at `at`, whether this program reads it or not. A later
	/// chunk starting means the earlier one was read whole, so it is graded at its arrival.
	pub fn advance(&mut self, at: At) {
		if let Some(read) = self.clock.read
			&& at.arrival > read.arrival
		{
			self.settle(read.arrival);
		}
		self.clock.advance(at);
		self.check();
	}

	/// The input arrived through `arrival` with every packet in it read. Only a multiplex
	/// without a measured rate advances by arrival, and only here, once a chunk has been read
	/// whole: a chunk's own PCR, tables and PTS answer for its delivery delay first.
	pub fn settle(&mut self, arrival: Instant) {
		self.clock.settle(arrival);
		self.check();
	}

	/// Settle at the arrival of the last packet read.
	pub fn flush(&mut self) {
		if let Some(read) = self.clock.read {
			self.settle(read.arrival);
		}
	}

	fn check(&mut self) {
		if let Some(now) = self.clock.now
			&& self.due.is_none_or(|due| ticks(now) >= due)
		{
			self.tick();
		}
	}

	/// Time one packet the [`Multiplex`] graded as `continuation`, read at `at`. A corrupt
	/// packet or a duplicate feeds no table or PCR check.
	pub fn packet(&mut self, pkt: &[u8; crate::PACKET_SIZE], continuation: Continuation, at: At) {
		self.advance(at);
		if matches!(continuation, Continuation::Corrupt | Continuation::Duplicate) {
			return;
		}
		let pid = (u16::from(pkt[1] & 0x1f) << 8) | u16::from(pkt[2]);
		let scrambled = pkt[3] & 0xc0 != 0;
		let now = self.now();
		if pid == Pid::PAT {
			if scrambled {
				self.errors.pat_error += 1;
			} else {
				match section_start(pkt) {
					Some(0x00) => self.pat.reset(now),
					Some(_) => self.errors.pat_error += 1,
					None => {}
				}
			}
		} else if let Some(timer) = self.pmt.get_mut(&pid) {
			match PmtPacket::of(pkt, continuation) {
				PmtPacket::Scrambled => self.errors.pid(pid).pmt_error += 1,
				PmtPacket::Section => timer.reset(now),
				PmtPacket::Other => {}
			}
		}
		if self.pcr_pid == Some(pid) && self.pcr(pid, pkt, at.count) {
			self.tick();
		}
	}

	/// `PCR_repetition_error` and `PCR_discontinuity_indicator_error` on consecutive PCR values,
	/// and the PCR progression the health clock follows. Returns whether the clock moved.
	///
	/// On values alone a run of missing PCRs and an unsignalled jump are the same difference,
	/// so one forward difference over 100 ms counts under both. A backward one counts only as
	/// a discontinuity. The interval across a packet that sets `discontinuity_indicator` is
	/// dropped from both (ISO/IEC 13818-1 2.4.3.4), and the wrap is modular. A missing-PCR
	/// outage [`tick`](Self::tick) already counted is not counted again when the PCR returns.
	fn pcr(&mut self, pid: u16, pkt: &[u8; crate::PACKET_SIZE], count: u64) -> bool {
		let value = pcr(pkt);
		if discontinuity_indicator(pkt) {
			// A new time base voids the measured rate whether or not this packet carries its
			// first PCR. Progress waits for that PCR, so a flag alone cannot hide its absence.
			self.clock.meter.discontinuity();
			self.pcr = value;
			let Some(value) = value else {
				return false;
			};
			self.clock.meter.pcr(value, count);
			self.restart_progress();
			return true;
		}
		let Some(value) = value else {
			return false;
		};
		let Some(last) = self.pcr.replace(value) else {
			self.clock.meter.pcr(value, count);
			self.restart_progress();
			return true;
		};
		if value == last {
			// A frozen value is no progress, and no sample for the rate the clock runs on.
			return false;
		}
		self.clock.meter.pcr(value, count);
		let errors = self.errors.pid(pid);
		let step = match Delta::between(last, value, PCR_WRAP) {
			Delta::Forward(step) => {
				if step > PCR_LIMIT {
					errors.pcr_repetition_error += u64::from(!self.missing);
					errors.pcr_discontinuity_indicator_error += 1;
				}
				Some(step).filter(|&step| step <= super::mux_rate::MAX_INTERVAL)
			}
			Delta::Back(_) => {
				errors.pcr_discontinuity_indicator_error += 1;
				None
			}
		};
		match step {
			Some(step) => {
				self.clock.pcr(step, self.missing);
				self.progress = self.clock.anchor.map(|(now, _)| ticks(now));
				self.missing = false;
			}
			None => self.restart_progress(),
		}
		true
	}

	/// The PCR restarted: reanchor the clock where it reads, with nothing missing.
	fn restart_progress(&mut self) {
		self.clock.pcr(0, true);
		self.progress = self.now().map(ticks);
		self.missing = false;
	}

	/// Count every table and PTS overdue, and a missing PCR once per outage.
	fn tick(&mut self) {
		let Some(now) = self.clock.now else { return };
		let mut next = None;
		let mut due = |last: i64, limit: u64| {
			let at = last.saturating_add(ticks(limit)).saturating_add(1);
			next = Some(next.map_or(at, |next: i64| next.min(at)));
		};
		if let Some(pid) = self.pcr_pid {
			let progress = self.progress.get_or_insert(ticks(now));
			if ticks(now) - *progress > ticks(PCR_LIMIT) && !self.missing {
				self.errors.pid(pid).pcr_repetition_error += 1;
				self.missing = true;
			}
			if !self.missing {
				due(*progress, PCR_LIMIT);
			}
		}
		let (late, last) = self.pat.expired(now, TABLE_LIMIT);
		self.errors.pat_error += late;
		due(last, TABLE_LIMIT);
		for (pid, timer) in &mut self.pmt {
			let (late, last) = timer.expired(now, TABLE_LIMIT);
			if late > 0 {
				self.errors.pids.entry(*pid).or_default().pmt_error += late;
			}
			due(last, TABLE_LIMIT);
		}
		for (pid, timer) in &mut self.pts {
			let (late, last) = timer.expired(now, PTS_LIMIT);
			if late > 0 {
				self.errors.pids.entry(*pid).or_default().pts_error += late;
			}
			due(last, PTS_LIMIT);
		}
		self.due = next;
	}

	/// The PMT PIDs the latest PAT names for the imported program. A PID it no longer names is
	/// no longer graded; a new one is overdue 0.5 s from now.
	pub fn pmt_pids(&mut self, pids: &[u16], now: Option<u64>) {
		self.pmt.retain(|pid, _| pids.contains(pid));
		for &pid in pids {
			self.pmt.entry(pid).or_insert(Timer::at(now));
		}
	}

	/// The PMT named the PID that carries the program clock.
	pub fn pcr_pid(&mut self, pid: Option<u16>) {
		if self.pcr_pid != pid {
			self.pcr_pid = pid;
			self.pcr = None;
			// Another PID's PCR paces the multiplex too, but its samples start afresh.
			self.clock.meter.discontinuity();
			self.progress = self.now().map(ticks);
			self.missing = false;
			self.tick();
		}
	}

	/// An elementary stream with a PTS cadence started a PES that carries one.
	pub fn pts(&mut self, pid: u16, now: Option<u64>) {
		self.pts.entry(pid).or_default().reset(now);
	}

	/// The elementary PIDs the latest PMT lists. A PID it no longer lists has no PTS cadence
	/// left to grade.
	pub fn pmt_streams(&mut self, pids: &[u16]) {
		self.pts.retain(|pid, _| pids.contains(pid));
	}

	/// `pid` changed route: stop grading its PTS until it has one.
	pub fn restart(&mut self, pid: u16) {
		self.pts.remove(&pid);
	}

	/// Carry what this checker has timed on `pid` over to `to`, which reads the same packets and
	/// counts `pid` from here on, where `to` has not timed it yet: the PAT's interval on PID 0,
	/// the PMT's on a PMT PID `to` reads, the PTS cadence when `to` grades one there, and a PCR
	/// outage on a clock both take. So an interval running across the handover counts once,
	/// from where it began, even from before `to`'s clock started. Both clocks are read at the
	/// same point of the input, the later packet either has read, since either program may
	/// have last read an unrelated packet. Nothing carries over before both run.
	pub fn hand_over(&self, pid: u16, to: &mut Self, pts: bool) {
		let (Some(read), Some(theirs)) = (self.clock.read, to.clock.read) else {
			return;
		};
		let at = if read.count >= theirs.count { read } else { theirs };
		let (Some(now), Some(then)) = (self.clock.at(at), to.clock.at(at)) else {
			return;
		};
		let carry = |timer: &Timer, theirs: &mut Timer| {
			if theirs.last.is_none() {
				theirs.last = timer.last.map(|last| last + ticks(then) - ticks(now));
			}
		};
		if pid == Pid::PAT {
			carry(&self.pat, &mut to.pat);
		}
		if let (Some(timer), Some(theirs)) = (self.pmt.get(&pid), to.pmt.get_mut(&pid)) {
			carry(timer, theirs);
		}
		if pts && let Some(timer) = self.pts.get(&pid) {
			carry(timer, to.pts.entry(pid).or_default());
		}
		if self.pcr_pid == Some(pid) && to.pcr_pid == Some(pid) {
			to.progress = self.progress.map(|last| last + ticks(then) - ticks(now));
			to.missing = self.missing;
		}
		to.tick();
	}
}

/// A program's health clock: its PCR progression, carried between PCRs by the multiplex.
///
/// On a multiplex whose rate the program's PCR has measured as constant, each packet past the
/// last PCR adds its time at that rate, which speaks for the encoder's insertion however the
/// input was batched or delayed on its way. Without a measured rate, before the first window
/// completes, on VBR input, or after the PCR breaks, the clock advances by arrival instead,
/// only when a chunk has been read whole: ingestion, upstream delays included. The reading
/// never runs back, and a PCR that catches up adds nothing twice.
#[derive(Clone, Default)]
struct Clock {
	/// The reading, in 27 MHz ticks since the first packet read.
	now: Option<u64>,
	/// The reading at the last PCR, or the first packet or a reset, and where that sat in the
	/// input.
	anchor: Option<(u64, At)>,
	/// The latest packet read.
	read: Option<At>,
	/// The latest arrival read whole.
	settled: Option<Instant>,
	/// The multiplex rate, measured on advancing PCR values.
	meter: Meter,
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "u128 covers u64 packet and clock deltas scaled to ticks, nanoseconds or bits at a positive measured rate"
)]
impl Clock {
	/// The anchor extrapolated to the packet at `count`, read whole through `arrival`.
	fn reading(&self, count: u64, arrival: Option<Instant>) -> Option<u64> {
		let (ticks, from) = self.anchor?;
		let elapsed = match self.meter.published() {
			Some(rate) => {
				let packets = count.saturating_sub(from.count);
				(u128::from(packets) * u128::from(PACKET_BITS) * u128::from(PCR_HZ) / u128::from(rate)) as u64
			}
			None => arrival.map_or(0, |arrival| {
				(arrival.duration_since(from.arrival).as_nanos() * u128::from(PCR_HZ) / 1_000_000_000) as u64
			}),
		};
		Some(ticks.saturating_add(elapsed))
	}

	/// When the packet at `at` occurred: the reading there, as if its chunk had been read whole.
	fn at(&self, at: At) -> Option<u64> {
		let reading = self.reading(at.count, Some(at.arrival))?;
		Some(self.now.unwrap_or(0).max(reading))
	}

	fn update(&mut self) {
		if let Some(read) = self.read
			&& let Some(reading) = self.reading(read.count, self.settled)
		{
			self.now = Some(self.now.unwrap_or(0).max(reading));
		}
	}

	fn advance(&mut self, at: At) {
		self.anchor.get_or_insert((0, at));
		self.read = Some(at);
		self.update();
	}

	fn settle(&mut self, arrival: Instant) {
		if self.settled.is_some_and(|settled| arrival <= settled) {
			return;
		}
		self.settled = Some(arrival);
		self.update();
	}

	/// The PCR at the packet just read advanced by `step` ticks, or `reset` the timeline.
	fn pcr(&mut self, step: u64, reset: bool) {
		let Some(at) = self.read else { return };
		let source = self.anchor.map_or(0, |(ticks, _)| ticks) + step;
		let now = self.now.unwrap_or(0).max(source);
		self.now = Some(now);
		// Ordinary jitter must not accumulate into extra PCR time. Only a counted outage or
		// a clock reset restarts the PCR timeline at the reading.
		self.anchor = Some((if reset { now } else { source }, at));
	}

	/// Where the reading reaches `deadline`.
	fn due(&self, deadline: i64) -> Due {
		let Some((ticks, from)) = self.anchor else {
			return Due::default();
		};
		let ahead = u128::try_from(deadline.saturating_sub(self::ticks(ticks))).unwrap_or(0);
		match self.meter.published() {
			Some(rate) => {
				let packets = (ahead * u128::from(rate)).div_ceil(u128::from(PACKET_BITS) * u128::from(PCR_HZ));
				Due {
					immediate: false,
					count: u64::try_from(packets)
						.ok()
						.and_then(|packets| from.count.checked_add(packets)),
					arrival: None,
				}
			}
			None => {
				let nanos = (ahead * 1_000_000_000).div_ceil(u128::from(PCR_HZ));
				Due {
					immediate: false,
					count: None,
					arrival: u64::try_from(nanos)
						.ok()
						.and_then(|nanos| from.arrival.checked_add(std::time::Duration::from_nanos(nanos))),
				}
			}
		}
	}
}

/// The step between two readings of a clock that wraps: forward by up to half the range,
/// otherwise back, so a wrap reads as the small forward step it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Delta {
	/// Ahead by this many ticks.
	Forward(u64),
	/// Behind by this many ticks.
	Back(u64),
}

impl Delta {
	/// From `last` to `value`, both below `wrap`.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "both supported clock periods fit 42 bits and are nonzero"
	)]
	pub fn between(last: u64, value: u64, wrap: u64) -> Self {
		let step = (value % wrap + wrap - last % wrap) % wrap;
		if step <= wrap / 2 {
			Self::Forward(step)
		} else {
			Self::Back(wrap - step)
		}
	}
}

/// What a packet on a PMT PID means for its `PMT_error_2` timer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PmtPacket {
	/// It starts a PMT section, whatever its CRC, so the timer restarts.
	Section,
	/// It is scrambled, itself a `PMT_error_2`.
	Scrambled,
	/// Neither, as one continuing a section, or one the [`Multiplex`] graded corrupt or a
	/// duplicate.
	Other,
}

impl PmtPacket {
	/// Classify a packet on the PMT PID for the repetition timer.
	pub fn of(pkt: &[u8; crate::PACKET_SIZE], continuation: Continuation) -> Self {
		if matches!(continuation, Continuation::Corrupt | Continuation::Duplicate) {
			Self::Other
		} else if pkt[3] & 0xc0 != 0 {
			Self::Scrambled
		} else if section_start(pkt) == Some(PMT_TABLE_ID) {
			Self::Section
		} else {
			Self::Other
		}
	}
}

/// The table_id of the first section a PSI packet starts, if it starts one.
fn section_start(pkt: &[u8; crate::PACKET_SIZE]) -> Option<u8> {
	if pkt[1] & 0x40 == 0 {
		return None;
	}
	let Payload::Bytes(payload) = payload(pkt) else {
		return None;
	};
	let pointer = usize::from(*payload.first()?);
	payload.get(1 + pointer).copied().filter(|&table_id| table_id != 0xff)
}

/// How long since a table or a PTS last occurred, on the program clock.
#[derive(Clone, Copy, Default)]
struct Timer {
	/// `None` until the clock starts. Signed, since one [handed over](Health::hand_over) from
	/// an earlier clock may predate this one's start.
	last: Option<i64>,
}

impl Timer {
	fn at(now: Option<u64>) -> Self {
		Self { last: now.map(ticks) }
	}

	fn reset(&mut self, now: Option<u64>) {
		if now.is_some() {
			*self = Self::at(now);
		}
	}

	/// How many times `limit` ran out since the last occurrence, restarting the wait at each,
	/// so an outage counts once per limit it lasts rather than once in all.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "limit is a positive TR 101 290 interval and the elapsed whole intervals never exceed now"
	)]
	fn expired(&mut self, now: u64, limit: u64) -> (u64, i64) {
		let last = self.last.get_or_insert(ticks(now));
		let late = u64::try_from(ticks(now).saturating_sub(*last)).unwrap_or(0);
		if late <= limit {
			return (0, *last);
		}
		let count = (late - 1) / limit;
		*last += ticks(count * limit);
		(count, *last)
	}
}

/// A program clock reading as a signed tick count, which 27 MHz keeps in range for millennia.
fn ticks(now: u64) -> i64 {
	i64::try_from(now).unwrap_or(i64::MAX)
}

/// `TS_sync_loss` and `Sync_byte_error`, on a grid of its own.
///
/// The importer's framer re-scans at the first byte that is not a sync byte, which is right
/// for routing and wrong for grading: ISO/IEC 13818-1 G.1 keeps striding on the old grid, and
/// only declares sync lost after two corrupt sync bytes in a row. So this follows the grid
/// the framer last locked, checks every position on it whether or not a packet was routed
/// from there, and adopts the framer's next lock once it has lost its own.
#[derive(Default)]
struct Sync {
	/// The next sync byte position on the grid, relative to the importer's buffer. `None`
	/// until the framer locks, and again after sync is lost.
	next: Option<usize>,
	acquired: bool,
	/// Consecutive correct sync bytes while acquiring, or corrupt ones while acquired.
	run: u8,
}

#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "the sync grid advances by one packet within the demux buffer, dropping only the walked prefix"
)]
impl Sync {
	fn routed(&mut self, buf: &[u8], at: usize, errors: &mut Errors) {
		self.walk(buf, at, errors);
		match self.next {
			// A packet on the grid.
			Some(next) if next == at => {
				self.byte(true, errors);
				self.next = Some(at + crate::PACKET_SIZE);
			}
			// The framer locked another phase. The grid runs on into this packet's payload,
			// where it is checked when the bytes are walked.
			Some(_) => {}
			None => {
				self.next = Some(at + crate::PACKET_SIZE);
				self.byte(true, errors);
			}
		}
	}

	fn drained(&mut self, buf: &[u8], off: usize, errors: &mut Errors) {
		// Held packets are graded when they route.
		self.walk(buf, off, errors);
		self.next = self.next.map(|next| next - off);
	}

	/// Check every grid position before `end`.
	fn walk(&mut self, buf: &[u8], end: usize, errors: &mut Errors) {
		while let Some(next) = self.next
			&& next < end
		{
			self.next = Some(next + crate::PACKET_SIZE);
			self.byte(buf[next] == SYNC_BYTE, errors);
		}
	}

	fn byte(&mut self, good: bool, errors: &mut Errors) {
		if self.acquired {
			if good {
				self.run = 0;
				return;
			}
			errors.sync_byte_error += 1;
			self.run += 1;
			if self.run >= SYNC_LOST {
				errors.ts_sync_loss += 1;
				self.acquired = false;
				self.run = 0;
				self.next = None;
			}
		} else if good {
			self.run += 1;
			if self.run >= SYNC_ACQUIRED {
				self.acquired = true;
				self.run = 0;
			}
		} else {
			self.run = 0;
			self.next = None;
		}
	}
}

/// Whether one PID's TS packets are still an unbroken chain, for whoever is accumulating
/// bytes out of them.
///
/// Both reassemblers on this PID need the same answer: a section and a PES are equally
/// meaningless when spliced onto bytes that didn't follow them. Keeping one implementation
/// keeps a subtle rule (which packets advance the counter, which retransmissions to ignore)
/// from drifting into two, and `Continuity_count_error` reads the same verdict.
#[derive(Clone, Default)]
pub struct Continuity {
	/// Last continuity_counter, which advances only on packets carrying payload.
	last_cc: Option<u8>,
	/// Last payload packet, to identify ISO 13818-1 retransmissions.
	last_pkt: Option<[u8; 188]>,
	/// Copies of `last_pkt` since it arrived.
	repeats: u8,
}

/// What one packet says about the bytes already accumulated for its PID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Continuation {
	/// A retransmission, which may refresh PCR/OPCR. Ignore it entirely to avoid duplicate bytes.
	Duplicate,
	/// Contiguous with the previous payload packet.
	Contiguous,
	/// A counter gap or a declared discontinuity. Whatever was accumulating for this PID is
	/// lost, but this packet's own payload is intact and still worth routing.
	Broken,
	/// The demodulator flagged this packet corrupt. The partial is lost like [`Continuation::Broken`], and
	/// so is the packet: nothing in it can be trusted.
	Corrupt,
}

/// Whether two packets differ only in the clock fields a retransmission may refresh.
#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "PCR and OPCR occupy fixed six-byte fields inside a 188-byte packet"
)]
fn is_duplicate(last: &[u8; 188], pkt: &[u8; 188]) -> bool {
	if last == pkt {
		return true;
	}

	// A refreshed clock requires the same adaptation-field shape in both packets. Comparing
	// through the flags byte also pins the PID, payload-unit start, counter, length, and every
	// other header bit before any bytes are ignored.
	let afc = (last[3] >> 4) & 0x3;
	if afc & 0x2 == 0 || last[..6] != pkt[..6] {
		return false;
	}

	let af_len = last[4] as usize;
	let flags = last[5];
	let clock_len = usize::from(flags & 0x10 != 0) * 6 + usize::from(flags & 0x08 != 0) * 6;
	let clock_end = 6 + clock_len;
	let adaptation_end = 5 + af_len;
	if clock_len == 0 || clock_end > adaptation_end || adaptation_end > last.len() {
		return false;
	}

	last[clock_end..] == pkt[clock_end..]
}

impl Continuity {
	/// Classify one 188-byte packet, recording what the next call needs.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "the continuity counter is a four-bit field"
	)]
	pub fn observe(&mut self, pkt: &[u8; 188]) -> Continuation {
		// transport_error_indicator: the demodulator flagged this packet as corrupt, so its
		// payload can't be trusted (and only a PAT or PMT has its CRC-32 checked). Forgetting the counter
		// keeps the next clean packet from also looking like a gap.
		if pkt[1] & 0x80 != 0 {
			self.last_cc = None;
			self.last_pkt = None;
			return Continuation::Corrupt;
		}

		let afc = (pkt[3] >> 4) & 0x3;
		let has_payload = afc & 0x1 != 0;
		// Read the adaptation field before the no-payload case: a discontinuity can ride on
		// an adaptation-only packet, and it counts just the same.
		let discontinuity = discontinuity_indicator(pkt);

		let cc = pkt[3] & 0x0f;
		if !has_payload {
			if discontinuity {
				self.last_cc = None;
				self.last_pkt = None;
				return Continuation::Broken;
			}
			// Adaptation-only packets repeat the current value. On a gap,
			// resynchronize here so the next payload does not count it again.
			if afc == 2 && self.last_cc.replace(cc).is_some_and(|last| last != cc) {
				self.last_pkt = None;
				return Continuation::Broken;
			}
			return Continuation::Contiguous;
		}

		// A retransmission repeats the counter, and so does a loss of exactly 15 packets.
		// Only the bytes tell them apart, which is why the counter alone can't decide: taking
		// every repeat for a duplicate would carry a partial straight across that loss and
		// join it to unrelated bytes.
		if self.last_pkt.as_ref().is_some_and(|last| is_duplicate(last, pkt)) {
			self.repeats = self.repeats.saturating_add(1);
			return Continuation::Duplicate;
		}
		self.last_pkt = Some(*pkt);
		self.repeats = 0;

		// Only payload packets advance the counter, so this is the one place it moves.
		let cc_gap = matches!(self.last_cc, Some(last) if cc != (last + 1) & 0x0f);
		self.last_cc = Some(cc);
		if discontinuity || cc_gap {
			Continuation::Broken
		} else {
			Continuation::Contiguous
		}
	}
}

/// Transport-wide TR 101 290 counters. PAT and PMT CRC failures are counted separately.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Totals {
	/// 1.1 `TS_sync_loss`: sync lost after two consecutive corrupt sync bytes on the packet
	/// grid, and acquired again after five correct ones (ISO/IEC 13818-1 G.1).
	pub ts_sync_loss: u64,
	/// 1.2 `Sync_byte_error`: a byte other than 0x47 where the grid expects a sync byte, while
	/// in sync.
	pub sync_byte_error: u64,
	/// 1.3 `PAT_error_2`: each 0.5 s of health clock without a PAT section on PID 0, and each
	/// packet on PID 0 that is scrambled or starts a section other than a PAT.
	pub pat_error: u64,
	/// 1.4 `Continuity_count_error`, on every PID but the null PID: a counter gap, or a third
	/// copy of a packet. A gap declared by `discontinuity_indicator`, the one duplicate ISO/IEC
	/// 13818-1 2.4.3.3 permits, and a payload-less packet repeating its counter are not errors.
	/// A loss of exactly 16 packets leaves the counter in step, and only a byte comparison
	/// tells a loss of 15 from a duplicate, so the count is a floor.
	pub continuity_count_error: u64,
	/// 1.5 `PMT_error_2`: each 0.5 s of health clock without a PMT section on a PMT PID the
	/// PAT names for the imported program, and each scrambled packet on one.
	pub pmt_error: u64,
	/// 2.1 `Transport_error`: packets with `transport_error_indicator` set, on any PID. Such a
	/// packet counts nothing else.
	pub transport_error: u64,
	/// 2.3a `PCR_repetition_error`: consecutive PCR values more than 100 ms apart, or no
	/// advancing PCR for over 100 ms of health clock, counted once until the PCR advances.
	/// The health clock follows the PCR and, across a stall, the packets the multiplex carries
	/// at the constant rate the PCR measured, so it grades the encoder's insertion however the
	/// input is batched. Without a measured rate it falls back to arrival, read once per input
	/// chunk, which includes upstream delays. A PCR-bearing signalled discontinuity resets the
	/// outage, and its PCR value difference is not graded.
	pub pcr_repetition_error: u64,
	/// 2.3b `PCR_discontinuity_indicator_error`: consecutive PCR values outside 0 to 100 ms
	/// apart, backwards included, without `discontinuity_indicator`. On values a run of missing
	/// PCRs and an unsignalled jump are the same difference, so a forward step over 100 ms
	/// counts here and as a repetition error both.
	pub pcr_discontinuity_indicator_error: u64,
	/// 2.5 `PTS_error`: each 700 ms of health clock without a PTS on an elementary stream
	/// that has carried one. Verbatim streams are not graded: SCTE-35 and subtitles have no
	/// cadence to hold.
	pub pts_error: u64,
}
#[cfg(test)]
mod test;
