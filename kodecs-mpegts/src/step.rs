//! Whether the source's clock stepped onto another timeline, or its PAT named another
//! program, either of which ends the import's identity.
//!
//! A contribution switched between two encoders whose clocks were never locked steps every
//! timestamp at once without `discontinuity_indicator`. A caller can start a new timeline at
//! the step to avoid splicing together timestamps from unrelated clocks.
//!
//! The step is judged the way ffmpeg infers an unflagged one: the program clock and every
//! elementary stream that keeps a timestamp cadence step together, forward by more than
//! [`LEAP`] or back by any amount short of the 33-bit wrap. TR 101 290's 100 ms bound would
//! read SRT loss as a step. One clock stepping alone, such as a corrupt PCR or a stream whose
//! PTS jumps, is not a new source and is left to the import. After a flagged break, the
//! streams stepping back is a rewind; one stepping forward splices as before.
//!
//! A PAT naming another `transport_stream_id` or program number is another source too, even
//! when it arrives before the new source's first clock reading. The new identity reads from
//! the packet that completes that PAT, so one spanning packets is read at its next repetition.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crate::Pid;
use bytes::Bytes;

use super::demux::Demux;
use super::error::Result;
use super::health::{Continuation, Continuity, Delta, PTS_LIMIT};
use super::mux_rate::PCR_WRAP;
use super::psi::{self, Pat, PesStart, Pmt};
use crate::PCR_HZ;
use crate::{
	Framer, Listing, PatReader, Payload, STAGING_BYTES_MAX, SectionReassembler, adaptation_valid,
	discontinuity_indicator, payload, pcr,
};

/// A forward step beyond this is another timeline: ffmpeg's `dts_delta_threshold`.
pub const LEAP: Duration = Duration::from_secs(10);
const PTS_HZ: u64 = 90_000;
const PTS_WRAP: u64 = 1 << 33;

/// Unconsumed input from a clock or program change, with original chunk times.
#[derive(Clone, Debug)]
pub struct Restart {
	/// How the source changed.
	pub step: Step,
	/// The input from the step on, which this import did not read, in the chunks it came in, each
	/// with when the transport says it was sent, for the clock of the identity that reads it.
	pub remainder: Vec<(Bytes, crate::Arrival)>,
}

impl Restart {
	/// The remainder's bytes, joined.
	pub fn rest(&self) -> Vec<u8> {
		self.remainder
			.iter()
			.flat_map(|(chunk, _)| chunk.iter().copied())
			.collect()
	}
}

/// How the source changed, ending an import's identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Step {
	/// Back by `by`, after a `discontinuity_indicator` when `flagged`.
	Rewind {
		/// How far back.
		by: Duration,
		/// Whether the clock PID flagged the break.
		flagged: bool,
	},
	/// Forward by `by`, more than 10 s, without a `discontinuity_indicator`.
	Leap {
		/// How far forward.
		by: Duration,
	},
	/// The PAT named another `transport_stream_id` or program number for the imported program.
	Identity {
		/// The new `transport_stream_id`.
		transport_stream_id: u16,
		/// The new program number.
		program_number: u16,
	},
}

impl std::fmt::Display for Step {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Rewind { by, flagged: true } => write!(f, "clock went back {by:?} after a flagged break"),
			Self::Rewind { by, flagged: false } => {
				write!(f, "clock went back {by:?} without a discontinuity_indicator")
			}
			Self::Leap { by } => write!(f, "clock jumped forward {by:?} without a discontinuity_indicator"),
			Self::Identity {
				transport_stream_id,
				program_number,
			} => write!(
				f,
				"PAT named transport_stream_id {transport_stream_id} program {program_number}"
			),
		}
	}
}

/// What the import routes: which packets carry the clocks being watched.
pub struct Routes<'a> {
	/// The PID the PMT names for the program clock.
	pub pcr_pid: Option<u16>,
	/// Whether a PID routes to an elementary stream whose PES are timestamped.
	pub timed: &'a dyn Fn(u16) -> bool,
	/// The program clock: PCR ticks summed since the first, in 27 MHz ticks.
	pub now: Option<u64>,
	/// The transport stream and program being read.
	pub identity: Option<(u16, u16)>,
	/// Current PMT PID and partially reassembled table.
	pub pmt: Option<&'a (Pid, SectionReassembler)>,
	/// Program number selected from the PAT.
	pub program: Option<u16>,
	/// Current elementary stream listings by PID.
	pub listed: &'a HashMap<Pid, Listing>,
}

/// How a complete PAT affects the program being scanned.
enum Association {
	Unchanged,
	Follow(Pid),
	Restart(Step),
	Invalid,
}

impl Routes<'_> {
	fn association(&self, pat: &Pat) -> Association {
		match crate::select(self.program, pat) {
			Ok(Some((entry, _))) => {
				let (transport_stream_id, program_number) = (pat.transport_stream_id, entry.program_number);
				if self
					.identity
					.is_some_and(|id| id != (transport_stream_id, program_number))
				{
					Association::Restart(Step::Identity {
						transport_stream_id,
						program_number,
					})
				} else {
					Association::Follow(entry.pmt_pid)
				}
			}
			Ok(None) => Association::Unchanged,
			Err(_) => Association::Invalid,
		}
	}
}

/// What to do with the next packet.
pub enum Verdict {
	/// Route it.
	Route,
	/// Route nothing yet: a step is being judged on input still to come.
	Hold,
	/// The clock stepped at it: end the identity there.
	Restart(Step),
}

/// Watches the program clock and each timed PID, holding the input while a step is judged.
#[derive(Default)]
pub struct Steps {
	/// The last PCR routed for this program.
	last_pcr: Option<u64>,
	/// Each timed PID's last DTS, or PTS without one, as routed.
	pids: HashMap<u16, Seen>,
	/// Packets before this input offset were judged already, so they route without a lookahead.
	cleared: u64,
	/// The step being judged, from the next packet to route on.
	ahead: Option<Ahead>,
	/// The PES headers begun on the timed PIDs, as routed.
	headers: Headers,
}

/// A PID's last timestamp.
#[derive(Clone, Copy)]
struct Seen {
	/// Raw 90 kHz.
	ticks: u64,
	/// The program clock when it was routed.
	at: Option<u64>,
}

/// Which way a clock stepped.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
	Back,
	Leap,
}

/// One clock reading against the last.
#[derive(Clone, Copy)]
enum Reading {
	Inline,
	Stepped(Way, Duration),
}

impl Reading {
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "the longest possible clock step is half the 42-bit PCR wrap"
	)]
	fn new(last: u64, value: u64, wrap: u64, hz: u64) -> Self {
		let duration = |ticks: u64| {
			Duration::from_nanos(u64::try_from(u128::from(ticks) * 1_000_000_000 / u128::from(hz)).unwrap_or(u64::MAX))
		};
		match Delta::between(last, value, wrap) {
			Delta::Back(ticks) => Self::Stepped(Way::Back, duration(ticks)),
			Delta::Forward(ticks) if duration(ticks) > LEAP => Self::Stepped(Way::Leap, duration(ticks)),
			Delta::Forward(_) => Self::Inline,
		}
	}

	fn way(self) -> Option<Way> {
		match self {
			Self::Inline => None,
			Self::Stepped(way, _) => Some(way),
		}
	}
}

/// The clock readings one packet carries.
#[derive(Default)]
struct Marks {
	/// A `discontinuity_indicator` on the clock PID.
	flagged: bool,
	/// A PCR on the clock PID.
	pcr: Option<u64>,
	/// The DTS, or PTS without one, of a PES header this packet completes on a timed PID.
	pes: Option<u64>,
	/// Its timed PID's chain after it, or `None` when it leaves the chain as it was.
	chain: Option<Chain>,
}

impl Marks {
	fn read(pkt: &[u8; crate::PACKET_SIZE], pcr_pid: Option<u16>, timed: bool, headers: &Headers) -> Self {
		let mut marks = Self::default();
		let pid = (u16::from(pkt[1] & 0x1f) << 8) | u16::from(pkt[2]);
		// A timed PID's chain follows every packet the import's does, the damaged ones too.
		if timed {
			(marks.chain, marks.pes) = headers.read(pid, pkt);
		}
		// A packet the demodulator flagged corrupt, or whose adaptation field overruns itself,
		// says nothing the import trusts.
		if pkt[1] & 0x80 != 0 || !adaptation_valid(pkt) {
			return marks;
		}
		if pcr_pid == Some(pid) {
			marks.flagged = discontinuity_indicator(pkt);
			marks.pcr = pcr(pkt);
		}
		marks
	}
}

/// One timed PID's packets so far: whether they still chain, and the PES header begun on it.
#[derive(Clone, Default)]
struct Chain {
	continuity: Continuity,
	begun: Option<Vec<u8>>,
}

/// The PES headers begun on each timed PID, so one split across packets still reads.
///
/// Packets join under the import's continuity rules, so a retransmission or a loss cannot
/// splice a timestamp out of bytes the import never joins.
#[derive(Clone, Default)]
struct Headers(HashMap<u16, Chain>);

impl Headers {
	/// What `pkt` does on `pid` without retaining it: the chain after it, `None` when unchanged,
	/// and the DTS, or PTS without one, of a header it completes.
	fn read(&self, pid: u16, pkt: &[u8; crate::PACKET_SIZE]) -> (Option<Chain>, Option<u64>) {
		let mut chain = self.0.get(&pid).cloned().unwrap_or_default();
		match chain.continuity.observe(pkt) {
			// The import ignores a retransmission entirely.
			Continuation::Duplicate => return (None, None),
			Continuation::Contiguous => {}
			// The bytes joined so far are lost, as the import's partial PES is.
			Continuation::Broken => chain.begun = None,
			Continuation::Corrupt => {
				chain.begun = None;
				return (Some(chain), None);
			}
		}
		// The import ends on a malformed adaptation field and cannot read a scrambled payload.
		if !adaptation_valid(pkt) || pkt[3] & 0xc0 != 0 {
			chain.begun = None;
			return (Some(chain), None);
		}
		let Payload::Bytes(payload) = payload(pkt) else {
			return (Some(chain), None);
		};
		// A PES start abandons whatever header was begun before it, where the import ends.
		let begun = chain.begun.take();
		let header = if pkt[1] & 0x40 != 0 {
			payload.to_vec()
		} else if let Some(mut begun) = begun {
			begun.extend_from_slice(payload);
			begun
		} else {
			return (Some(chain), None);
		};
		// The optional fields are at most 255 bytes, so a held header stays small.
		let ticks = match PesStart::header_len(&header) {
			Ok(len) if header.len() >= len => match PesStart::parse(&header) {
				Ok(PesStart {
					pts: Some(pts), dts, ..
				}) => Some(dts.unwrap_or(pts)),
				_ => None,
			},
			Ok(_) => {
				chain.begun = Some(header);
				None
			}
			Err(_) => None,
		};
		(Some(chain), ticks)
	}

	/// Retain the chain a packet left on `pid`.
	fn apply(&mut self, pid: u16, chain: Option<Chain>) {
		if let Some(chain) = chain {
			self.0.insert(pid, chain);
		}
	}
}

/// Map each comparable new stream to its predecessor. Keep unchanged routes first, then
/// pair a moved listing only when exactly one unmatched stream on each side has it.
fn matching(old: &HashMap<Pid, Listing>, new: &HashMap<Pid, Listing>) -> HashMap<u16, u16> {
	let removed: Vec<_> = old
		.iter()
		.filter(|(pid, listing)| new.get(pid) != Some(listing))
		.collect();
	let added: Vec<_> = new
		.iter()
		.filter(|(pid, listing)| old.get(pid) != Some(listing))
		.collect();
	new.iter()
		.filter_map(|(pid, listing)| {
			if old.get(pid) == Some(listing) {
				return Some((pid.as_u16(), pid.as_u16()));
			}
			let mut candidates = removed.iter().filter(|(_, entry)| *entry == listing);
			let (from, _) = candidates.next()?;
			(candidates.next().is_none() && added.iter().filter(|(_, entry)| *entry == listing).count() == 1)
				.then_some((pid.as_u16(), from.as_u16()))
		})
		.collect()
}

/// The speculative PMT and the original PID of each stream that still has a counterpart.
struct Remap {
	listed: HashMap<Pid, Listing>,
	origins: HashMap<u16, u16>,
}

/// A step being judged, from the packet that showed it on.
struct Ahead {
	/// The input offset of that packet, where a new identity starts.
	at: u64,
	/// The way it stepped and by how much, or `None` for the clock PID's flagged break, which
	/// ends the identity only if the streams step back.
	stepped: Option<(Way, Duration)>,
	/// Whether the PCR still has to step with it.
	pcr: bool,
	/// The PIDs that still have to step with it.
	pids: HashSet<u16>,
	/// The PIDs whose first PES since was judged.
	heard: HashSet<u16>,
	/// The PES headers begun on the timed PIDs, as read ahead.
	headers: Headers,
	/// How far back the first PID to step back went, which a flagged rewind reports.
	back: Option<Duration>,
	/// The first PCR read since, which times how long the silent streams are waited for.
	since: Option<u64>,
	/// The next input offset to read, never before `at`, and the framer's state there.
	scan: u64,
	framer: Framer,
	/// PAT sections completed while reading ahead, including across input chunks.
	pat: Option<PatReader>,
	pmt: Option<(Pid, SectionReassembler)>,
	/// Current listings and their PIDs at the trigger, after a revision during lookahead.
	remap: Option<Remap>,
	clock_pid: Option<u16>,
	/// The step, once every clock confirmed it.
	confirmed: Option<Step>,
}

impl Steps {
	/// Judge the next packet the import would route on `demux`.
	pub fn judge(&mut self, demux: &Demux, routes: &Routes) -> Verdict {
		let (mut cursor, mut framer) = demux.cursor();
		let Some((at, pkt)) = demux.peek(&mut cursor, &mut framer) else {
			return Verdict::Route;
		};
		let pid = (u16::from(pkt[1] & 0x1f) << 8) | u16::from(pkt[2]);
		// The PAT never routes, so every later call peeks it again and repeats the restart.
		if pid == Pid::PAT
			&& let Some(pat) = demux.pat_reader().push(pkt, &mut 0)
			&& let Association::Restart(step) = routes.association(&pat)
		{
			return Verdict::Restart(step);
		}
		let marks = Marks::read(pkt, routes.pcr_pid, (routes.timed)(pid), &self.headers);

		if self.ahead.is_none() && at >= self.cleared {
			self.ahead = self.trigger(at, pid, &marks, routes, framer);
		}
		let Some(ahead) = &mut self.ahead else {
			self.observe(pid, marks, routes);
			return Verdict::Route;
		};
		if let Some(step) = ahead.confirmed {
			return Verdict::Restart(step);
		}
		match ahead.scan(demux, routes, self.last_pcr, &self.pids) {
			Some(Ok(step)) => {
				ahead.confirmed = Some(step);
				Verdict::Restart(step)
			}
			Some(Err(cleared)) => {
				self.cleared = cleared;
				self.ahead = None;
				self.observe(pid, marks, routes);
				Verdict::Route
			}
			None => Verdict::Hold,
		}
	}

	/// No input follows. A step still being judged never completed, so its input routes as
	/// read; returns whether there is any.
	pub fn settle(&mut self) -> bool {
		if self.ahead.as_ref().is_some_and(|ahead| ahead.confirmed.is_none()) {
			self.ahead = None;
			self.cleared = u64::MAX;
			return true;
		}
		false
	}

	/// Carry comparable timestamps across a PMT revision. A new PID starts its own byte chain.
	pub fn revise(&mut self, old: &HashMap<Pid, Listing>, new: &HashMap<Pid, Listing>, clock: Option<Pid>) {
		if old != new {
			let previous = std::mem::take(&mut self.pids);
			self.pids = matching(old, new)
				.into_iter()
				.filter_map(|(to, from)| Some((to, *previous.get(&from)?)))
				.collect();
			self.headers.0.retain(|pid, _| {
				Pid::new(*pid).is_ok_and(|pid| old.get(&pid).is_some_and(|entry| new.get(&pid) == Some(entry)))
			});
		}
		if clock.is_none() {
			self.last_pcr = None;
		}
	}

	/// Start judging a step at the packet at `at` if it shows one, with the clocks expected to
	/// step with it. `framer` is locked onto that packet, so the scan reads it again from `at`
	/// rather than from the junk a resync skipped before it.
	fn trigger(&self, at: u64, pid: u16, marks: &Marks, routes: &Routes, framer: Framer) -> Option<Ahead> {
		let last_pcr = self.last_pcr;
		let stepped = if marks.flagged {
			None
		} else {
			// Without a clock to step with them, the streams alone say nothing of the source.
			last_pcr?;
			let pcr = marks
				.pcr
				.zip(last_pcr)
				.map(|(value, last)| Reading::new(last, value, PCR_WRAP, PCR_HZ));
			let pes = marks
				.pes
				.zip(self.pids.get(&pid))
				.map(|(value, last)| Reading::new(last.ticks, value, PTS_WRAP, PTS_HZ));
			let stepped = [pcr, pes].into_iter().flatten().find_map(|reading| match reading {
				Reading::Stepped(way, by) => Some((way, by)),
				Reading::Inline => None,
			});
			Some(stepped?)
		};
		// A PID that kept TR 101 290's PTS cadence up to here is expected to step too.
		let mut pids: HashSet<u16> = self
			.pids
			.iter()
			.filter(|(pid, seen)| {
				(routes.timed)(**pid)
					&& match (seen.at, routes.now) {
						(_, None) => true,
						(Some(at), Some(now)) => now.saturating_sub(at) <= PTS_LIMIT,
						(None, Some(_)) => false,
					}
			})
			.map(|(pid, _)| *pid)
			.collect();
		if marks.pes.is_some() && self.pids.contains_key(&pid) {
			pids.insert(pid);
		}
		Some(Ahead {
			at,
			stepped,
			pcr: !marks.flagged && last_pcr.is_some(),
			pids,
			heard: HashSet::new(),
			headers: self.headers.clone(),
			back: None,
			since: None,
			scan: at,
			framer,
			pat: None,
			pmt: routes.pmt.cloned(),
			remap: None,
			clock_pid: routes.pcr_pid,
			confirmed: None,
		})
	}

	/// Record the readings of a packet routed.
	fn observe(&mut self, pid: u16, marks: Marks, routes: &Routes) {
		if let Some(value) = marks.pcr {
			self.last_pcr = Some(value);
		}
		if let Some(ticks) = marks.pes {
			self.pids.insert(pid, Seen { ticks, at: routes.now });
		}
		self.headers.apply(pid, marks.chain);
	}
}

impl Ahead {
	/// Read on until every clock expected to step has, `Some(Ok)`, or one did not, `Some(Err)`
	/// with the offset judged through. `None` waits for more input.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "lookahead advances monotonically from its trigger within the staged byte stream"
	)]
	fn scan(
		&mut self,
		demux: &Demux,
		routes: &Routes,
		last_pcr: Option<u64>,
		pids: &HashMap<u16, Seen>,
	) -> Option<Result<Step, u64>> {
		loop {
			// Held no longer than the import stages bytes awaiting a timestamp.
			if self.scan - self.at > STAGING_BYTES_MAX as u64 {
				return Some(Err(self.scan));
			}
			let (at, pkt) = demux.peek(&mut self.scan, &mut self.framer)?;
			let end = at + crate::PACKET_SIZE as u64;
			let pid = (u16::from(pkt[1] & 0x1f) << 8) | u16::from(pkt[2]);
			if pid == Pid::PAT
				&& let Some(pat) = self.pat.get_or_insert_with(|| demux.pat_reader()).push(pkt, &mut 0)
			{
				match routes.association(&pat) {
					Association::Restart(_) | Association::Invalid => {
						// Route the prefix before the actual import processes this PAT.
						return Some(Err(at));
					}
					Association::Follow(pmt_pid) if self.pmt.as_ref().is_none_or(|(pid, _)| *pid != pmt_pid) => {
						self.pmt = Some((pmt_pid, SectionReassembler::default()));
					}
					Association::Unchanged | Association::Follow(_) => {}
				}
			}
			let source = match &self.remap {
				Some(remap) => remap.origins.get(&pid).copied(),
				None => Some(pid),
			};
			let marks = Marks::read(pkt, self.clock_pid, source.is_some_and(routes.timed), &self.headers);

			if self.pcr && marks.flagged {
				// The break declares a forward splice. Only streams rewinding make it a restart.
				if matches!(self.stepped, Some((Way::Leap, _))) {
					return Some(Err(end));
				}
				self.stepped = None;
				self.pcr = false;
			}
			if self.pcr
				&& let (Some(value), Some(last)) = (marks.pcr, last_pcr)
			{
				let reading = Reading::new(last, value, PCR_WRAP, PCR_HZ);
				if reading.way() != self.stepped.map(|(way, _)| way) {
					return Some(Err(end));
				}
				self.pcr = false;
			}
			// A cadenced stream speaks within TR 101 290's PTS interval, so one still silent
			// that long after the step dropped out with the old source: those that spoke decide.
			if let Some(value) = marks.pcr {
				let since = *self.since.get_or_insert(value);
				if let Delta::Forward(elapsed) = Delta::between(since, value, PCR_WRAP)
					&& elapsed >= PTS_LIMIT
					&& !self.pcr
				{
					return Some(self.verdict(end, !self.heard.is_empty()));
				}
			}
			// Every PID with a timestamp to step from has its say, once: a sparse one too, which
			// only the cadenced ones are waited for.
			if let Some(pid) = source
				&& let (Some(value), Some(last)) = (marks.pes, pids.get(&pid))
				&& self.heard.insert(pid)
			{
				self.pids.remove(&pid);
				let reading = Reading::new(last.ticks, value, PTS_WRAP, PTS_HZ);
				let wanted = match self.stepped {
					Some((way, _)) => way,
					None => Way::Back,
				};
				let Reading::Stepped(way, by) = reading else {
					return Some(Err(end));
				};
				if way != wanted {
					return Some(Err(end));
				}
				self.back.get_or_insert(by);
			}
			self.headers.apply(pid, marks.chain);

			// The adaptation field belongs to the old routes; this payload's PMT applies after it.
			if let Some((pmt_pid, reader)) = &mut self.pmt
				&& pmt_pid.as_u16() == pid
			{
				let mut sections = Vec::new();
				reader.push(pkt, &mut sections);
				for section in sections {
					if section.first() == Some(&psi::PMT_TABLE_ID)
						&& psi::crc_ok(&section)
						&& let Some(pmt) = Pmt::parse(&section)
						&& pmt.matches(routes.program)
					{
						if pmt.pcr_pid.is_none() && self.pcr {
							// The outstanding PCR vote can no longer arrive.
							return Some(Err(end));
						}
						self.revise(&pmt, routes);
					}
				}
			}

			// A clock alone, such as one corrupt PCR, needs a stream to step with it.
			if !self.pcr && self.pids.is_empty() && (self.stepped.is_none() || !self.heard.is_empty()) {
				return Some(self.verdict(end, true));
			}
		}
	}

	/// Update the speculative routes without changing what the import will replay.
	fn revise(&mut self, pmt: &Pmt, routes: &Routes) {
		let clock = pmt.pcr_pid.map(|pid| pid.as_u16());
		if clock != self.clock_pid {
			self.clock_pid = clock;
			if clock.is_some() {
				self.pcr = self.stepped.is_some();
			}
			self.since = None;
		}
		let new = Listing::table(pmt);
		let old = self.remap.as_ref().map_or(routes.listed, |remap| &remap.listed);
		if *old == new {
			return;
		}
		let mut origins = matching(old, &new);
		self.headers.0.retain(|pid, _| origins.get(pid) == Some(pid));
		if let Some(previous) = &self.remap {
			origins.retain(|_, origin| {
				let Some(pid) = previous.origins.get(origin) else {
					return false;
				};
				*origin = *pid;
				true
			});
		}
		let remaining: HashSet<_> = origins.values().copied().collect();
		self.pids.retain(|pid| remaining.contains(pid));
		self.remap = Some(Remap { listed: new, origins });
	}

	/// The step every clock heard from agreed on, `stepped` when that is enough to end the
	/// identity, or the offset judged through when it is not.
	fn verdict(&self, end: u64, stepped: bool) -> Result<Step, u64> {
		match self.stepped {
			Some((Way::Back, by)) if stepped => Ok(Step::Rewind { by, flagged: false }),
			Some((Way::Leap, by)) if stepped => Ok(Step::Leap { by }),
			Some(_) => Err(end),
			// A flagged break no PID has stepped back from is a splice.
			None => self.back.map(|by| Step::Rewind { by, flagged: true }).ok_or(end),
		}
	}
}

#[cfg(test)]
mod test;
