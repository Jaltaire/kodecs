//! Program-clock interpolation and elementary stream timing.
use crate::mux_rate::PCR_WRAP;
use std::collections::{HashMap, HashSet, VecDeque};
/// The PCR clock, in Hz.
pub const PCR_HZ: u64 = 27_000_000;
/// PCR ticks in a microsecond.
pub const TICKS_PER_MICRO: u64 = PCR_HZ / 1_000_000;

/// The longest step forward taken as elapsed time, in PCR ticks: the media-aware import's
/// [`LEAP`](super::step::LEAP).
const LEAP_TICKS: u64 = super::step::LEAP.as_micros() as u64 * TICKS_PER_MICRO;

/// The bytes a PCR sits into its packet: four of header, the adaptation field's length and flags,
/// and the five bytes the 33-bit base ends in.
pub const PCR_OFFSET: u64 = 10;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// A byte position paired with a sample of the unwrapped PCR.
pub struct Sample {
	/// Where the PCR's byte sits in the input.
	pub at: u64,
	/// The unwrapped PCR, in 27 MHz ticks.
	pub ticks: u64,
}
/// The PCR time of the byte at `at`, from the PCRs of its timebase.
///
/// Interpolated between the two PCRs either side of it; extrapolated at the rate of the nearest
/// interval when it lies before the timebase's first PCR or after its last. With a single PCR
/// there is no rate, and the byte takes that PCR's time.
/// Returns `None` without a sample, or for a reversed or empty interpolation interval.
#[expect(
	clippy::arithmetic_side_effects,
	reason = "the product of two u64 deltas fits u128 and the sample span is nonzero"
)]
pub fn locate(at: u64, samples: &VecDeque<Sample>) -> Option<u64> {
	let last = samples.back()?;
	let mut pairs = samples.iter().zip(samples.iter().skip(1));
	let Some((a, b)) = pairs.clone().find(|(_, b)| at < b.at).or_else(|| pairs.next_back()) else {
		return Some(last.ticks);
	};
	let span = std::num::NonZeroU128::new(u128::from(b.at.checked_sub(a.at)?))?;
	let ticks = u128::from(b.ticks.checked_sub(a.ticks)?);
	let delta = u128::from(at.abs_diff(a.at)) * ticks;
	if at >= a.at {
		a.ticks.checked_add((delta / span).try_into().ok()?)
	} else {
		Some(
			a.ticks
				.saturating_sub(delta.div_ceil(span.get()).try_into().unwrap_or(u64::MAX)),
		)
	}
}

/// A PCR step that belongs to another clock instead of extending this one: any a
/// `discontinuity_indicator` declares, and any back or too far forward to be elapsed time. A
/// step back wraps to more than half the period, far past the leap threshold.
pub fn splice(step: u64, flagged: bool) -> bool {
	flagged || step > LEAP_TICKS
}
/// The program clock at each input byte, from the PCRs of the current timebase, which places
/// whole PES and sections: a byte is interpolated at the rate between the PCRs either side of it.
#[derive(Default)]
pub struct Placement {
	/// The last two PCRs of the timebase, newest last, unwrapped from its first.
	samples: VecDeque<Sample>,
	/// The last PCR, raw.
	raw: u64,
	/// Counts the timebases ended, so a PES never takes a PCR from one it did not start in.
	pub generation: u64,
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "both operands are reduced modulo the 42-bit PCR period"
)]
impl Placement {
	/// A PCR of `raw` 27 MHz ticks whose reference byte sits at input offset `at`.
	pub fn pcr(&mut self, raw: u64, at: u64) -> Sample {
		let raw = raw % PCR_WRAP;
		let ticks = match self.samples.back() {
			Some(last) => last.ticks.saturating_add((raw + PCR_WRAP - self.raw) % PCR_WRAP),
			None => raw,
		};
		let sample = Sample { at, ticks };
		self.samples.push_back(sample);
		if self.samples.len() > 2 {
			self.samples.pop_front();
		}
		self.raw = raw;
		sample
	}

	/// Whether `raw` steps back from the last PCR, modulo the wrap.
	pub fn rewinds(&self, raw: u64) -> bool {
		!self.samples.is_empty() && (raw % PCR_WRAP + PCR_WRAP - self.raw) % PCR_WRAP >= PCR_WRAP / 2
	}

	/// The timebase's last PCR.
	pub fn last(&self) -> Option<Sample> {
		self.samples.back().copied()
	}

	/// A PES or section whose first byte sits at input offset `at`, after the last PCR;
	/// `None` before the first.
	pub fn span(&self, at: u64) -> Option<Span> {
		Some(Span {
			at,
			before: self.last()?,
			generation: self.generation,
			ticks: None,
		})
	}

	/// The program clock at input offset `at`, past the last PCR, at the rate of the interval
	/// before it; `None` without one.
	pub fn extrapolate(&self, at: u64) -> Option<u64> {
		(self.samples.len() == 2).then(|| locate(at, &self.samples)).flatten()
	}

	/// End the timebase.
	pub fn reset(&mut self) {
		self.samples.clear();
		self.generation = self.generation.wrapping_add(1);
	}
}

/// Where a PES or section starts in the input, and the program clock there once known.
#[derive(Clone, Copy)]
pub struct Span {
	/// The input offset of its first byte.
	at: u64,
	/// The last PCR before it.
	before: Sample,
	/// The [`Placement::generation`] it started in.
	pub generation: u64,
	/// The program clock at its first byte, in its timebase's unwrapped 27 MHz ticks.
	pub ticks: Option<u64>,
}

impl Span {
	/// Interpolate with `after`, the first PCR past it on its timebase.
	pub fn bracket(&mut self, generation: u64, after: Sample) {
		if self.ticks.is_none() && self.generation == generation {
			self.ticks = locate(self.at, &VecDeque::from([self.before, after]));
		}
	}

	/// Its timebase ended with no PCR after it: extrapolate from the last two.
	pub fn settle(&mut self, placement: &Placement) {
		if self.ticks.is_none() && self.generation == placement.generation {
			self.ticks = placement.extrapolate(self.at);
		}
	}
}

/// How long each elementary stream has gone without delivering an access unit.
///
/// Measured on the program clock, the PCR summed interval by interval, so it runs straight
/// through the 33-bit wrap, a signalled time-base reset and a corrupt PCR instead of jumping
/// with them. Not the media clock: that follows the video PTS, and stops with the very stream
/// this catches. An exporter runs the same meter on the PCR it writes.
#[derive(Default)]
pub struct Liveness {
	/// The last PCR in 27 MHz ticks, forgotten at a reset so no interval spans one.
	pcr: Option<u64>,
	/// PCR ticks elapsed since the first PCR, if one has arrived.
	elapsed: Option<u64>,
	/// Per PID: access units delivered, and `elapsed` at the last one, or at registration.
	/// Kept per PID rather than per route, so a PMT remap carries it like `retired_stats`.
	streams: HashMap<u16, (u64, u64)>,
	/// PIDs the PMT stopped listing: their counts stay, but they are not quiet.
	retired: HashSet<u16>,
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "raw samples are reduced modulo PCR_WRAP and last never exceeds elapsed"
)]
impl Liveness {
	/// A PCR arrived on the program's clock PID.
	///
	/// Stepped one interval at a time, so a corrupt PCR, or the clock stepping back without a
	/// flag, costs one interval rather than inventing hours of silence on every PID. The bound
	/// is the mux-rate meter's.
	pub fn pcr(&mut self, pcr: u64) {
		self.step(pcr, super::mux_rate::MAX_INTERVAL);
	}

	/// A PCR the caller wrote itself. Its clock breaks only where the caller flags a
	/// discontinuity, so every forward step counts, including the jump across a media gap
	/// longer than the backfill covers.
	pub fn written_pcr(&mut self, pcr: u64) {
		self.step(pcr, super::mux_rate::PCR_WRAP);
	}

	fn step(&mut self, pcr: u64, max: u64) {
		let pcr = pcr % PCR_WRAP;
		let elapsed = self.elapsed.get_or_insert(0);
		if let Some(last) = self.pcr.replace(pcr) {
			let step = (pcr + super::mux_rate::PCR_WRAP - last) % super::mux_rate::PCR_WRAP;
			if step <= max {
				*elapsed = elapsed.saturating_add(step);
			}
		}
	}

	/// PCR ticks elapsed on the program clock since its first PCR, or `None` before one.
	pub fn now(&self) -> Option<u64> {
		self.elapsed
	}

	/// The clock restarted or changed PID: the next interval measures nothing.
	pub fn discontinuity(&mut self) {
		self.pcr = None;
	}

	/// The PMT declared `pid`. Its silence counts from here until it delivers.
	pub fn register(&mut self, pid: u16) {
		let now = self.elapsed.unwrap_or(0);
		let entry = self.streams.entry(pid).or_insert((0, now));
		if self.retired.remove(&pid) {
			entry.1 = now;
		}
	}

	/// The route on `pid` ended. Until a PMT declares it again it is not silent, only gone.
	pub fn retire(&mut self, pid: u16) {
		if self.streams.contains_key(&pid) {
			self.retired.insert(pid);
		}
	}

	/// `pid` delivered `units` access units just now.
	pub fn delivered(&mut self, pid: u16, units: u64) {
		if units == 0 {
			return;
		}
		let now = self.elapsed.unwrap_or(0);
		if let Some((count, last)) = self.streams.get_mut(&pid) {
			*count = count.saturating_add(units);
			*last = now;
		}
	}

	/// `pid`'s access units and how long it has been quiet.
	pub fn stream(&self, pid: u16) -> (u64, Option<std::time::Duration>) {
		let Some(&(units, last)) = self.streams.get(&pid) else {
			return (0, None);
		};
		if self.retired.contains(&pid) {
			return (units, None);
		}
		let quiet = self.elapsed.map(|now| {
			std::time::Duration::from_nanos(((u128::from(now - last) * 1_000) / 27).try_into().unwrap_or(u64::MAX))
		});
		(units, quiet)
	}
}
/// Tracks the wrap-around of the 33-bit, 90 kHz PTS field so timestamps stay
/// monotonic across the ~26.5 hour wrap period.
///
/// A flagged clock break keeps the history: a forward jump across the wrap lands in the next
/// one, as the passthrough's PCR count does, while a step back of under half a wrap still reads
/// as the rewind it is. That holds before the first wrap too: a stream still behind a wrap the
/// first PTS already crossed (an import started while audio and video straddle it) reads as
/// negative, before the broadcast clock's zero, rather than a whole wrap ahead.
#[derive(Default)]
pub struct PtsUnwrap {
	last: Option<u64>,
	offset: i64,
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "33-bit PTS differences fit i64 and converting i64 eras to PCR fits i128"
)]
impl PtsUnwrap {
	/// The wrap offset `raw` falls in, nearest the last.
	fn era(&self, raw: u64) -> i64 {
		const WRAP: i64 = 1 << 33;
		let Some(last) = self.last else {
			return self.offset;
		};
		match (raw & ((1 << 33) - 1)) as i64 - last as i64 {
			diff if diff < -WRAP / 2 => self.offset.saturating_add(WRAP),
			diff if diff > WRAP / 2 => self.offset.saturating_sub(WRAP),
			_ => self.offset,
		}
	}

	/// Unwrap `raw` and make it the history the next reading follows.
	pub fn unwrap(&mut self, raw: u64) -> i64 {
		let raw = raw & ((1 << 33) - 1);
		self.offset = self.era(raw);
		self.last = Some(raw);
		self.offset.saturating_add(raw as i64)
	}

	/// Unwrap the PTS `raw`, or `None`, leaving the history as it was, for one that reads before
	/// the broadcast clock's zero: a straggler behind a wrap the first PTS already crossed.
	pub fn pts(&mut self, raw: u64) -> Option<u64> {
		let raw = raw & ((1 << 33) - 1);
		let ticks = u64::try_from(self.era(raw).checked_add(raw as i64)?).ok()?;
		self.unwrap(raw);
		Some(ticks)
	}

	/// `raw`, a 27 MHz PCR, in the wrap nearest the last PTS, or in the current one before any:
	/// signed, since a PCR just behind a wrap the PTS already crossed lands in the one before.
	pub fn pcr(&self, raw: u64) -> i128 {
		let period = i128::from(PCR_WRAP);
		let reference = (i128::from(self.offset) + i128::from(self.last.unwrap_or(raw / 300))) * 300;
		let raw = i128::from(raw);
		raw + (reference - raw + period / 2).div_euclid(period) * period
	}
}

#[cfg(test)]
mod test;
