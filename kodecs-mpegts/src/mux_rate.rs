//! Measuring a transport stream's multiplex rate from its PCR clock.
//!
//! A constant-rate multiplexer paces its packets on the PCR clock, so the packets
//! between two PCRs over the ticks between them is the rate of the whole
//! multiplex, stuffing included. [`Meter`] takes every PCR on the clock PID, with
//! the input's packet count at it, and decides when that rate is worth recording: a full window
//! whose samples agree on one value publishes it, and a window that no longer
//! agrees clears it, so a VBR source (whose samples never agree) records nothing
//! and a rate change lands once rather than as churn. A clock break restarts the window but
//! keeps the rate: a constant-rate multiplex keeps its rate across one, and the next window
//! confirms, replaces, or clears it.

/// The PCR clock, in Hz.
const PCR_HZ: u64 = 27_000_000;
/// Bits per transport packet.
pub const PACKET_BITS: u64 = 188 * 8;
/// The 33-bit base times 300 plus the 9-bit extension: the PCR wraps here.
pub const PCR_WRAP: u64 = (1 << 33) * 300;
/// How much PCR time one window spans before it is judged.
const WINDOW: u64 = 2 * PCR_HZ;
/// How long a consumer that needs the rate waits for one to be recorded: the window that measures
/// it. A source that has not recorded one by then has none, or the consumer takes it up when it
/// does.
pub const WAIT: std::time::Duration = std::time::Duration::from_nanos(WINDOW * 1_000_000_000 / PCR_HZ);
/// Intervals are pooled into samples this long before they are compared. One
/// packet of rounding, or a clock a hardware muxer stamps at half-millisecond
/// granularity, is a few percent of one 25 ms interval but well inside the
/// tolerance over half a second.
const SAMPLE: u64 = WINDOW / 4;
/// A PCR interval longer than this is a gap or a wrap gone wrong, not a sample:
/// TR 101 290 already flags anything over 100 ms.
pub const MAX_INTERVAL: u64 = PCR_HZ;
/// How far one sample may sit from a rate and still agree with it, in thousandths.
/// A hardware multiplexer's rate wanders more than a percent between half-second
/// samples while its whole-window average holds far tighter; a VBR source is off by
/// multiples.
const AGREEMENT: u64 = 20;
/// How far a stable window must fall before the published rate follows it, in
/// thousandths, so packet loss does not keep lowering the estimate.
const DRIFT: u64 = 10;

/// Packets over the PCR ticks they were paced across.
#[derive(Clone, Copy, Default)]
struct Interval {
	packets: u64,
	ticks: u64,
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "intervals partition one monotonic packet count and one bounded measurement window, with ratios widened to u128"
)]
impl Interval {
	fn add(&mut self, other: Interval) {
		self.packets += other.packets;
		self.ticks += other.ticks;
	}

	fn rate(&self) -> u64 {
		rate(self.packets, self.ticks)
	}

	fn agrees(&self, rate: u64) -> bool {
		u128::from(self.rate().abs_diff(rate)) * 1000 <= u128::from(rate) * u128::from(AGREEMENT)
	}
}

/// Bits per second for `packets` spread over `ticks` of the 27 MHz clock.
#[expect(
	clippy::arithmetic_side_effects,
	reason = "a measured interval spans positive ticks and u64 packets times the fixed clock and packet size fits u128"
)]
fn rate(packets: u64, ticks: u64) -> u64 {
	(u128::from(packets) * u128::from(PACKET_BITS) * u128::from(PCR_HZ) / u128::from(ticks))
		.try_into()
		.unwrap_or(u64::MAX)
}

/// Tracks the multiplex rate and the value currently recorded for it.
#[derive(Clone, Default)]
pub struct Meter {
	/// The last PCR seen, in 27 MHz ticks.
	last: Option<u64>,
	/// The input's packet count at `last`.
	mark: u64,
	/// The sample being pooled from PCR intervals.
	sample: Interval,
	/// The completed samples of the window being collected.
	window: Vec<Interval>,
	/// The rate measured on the transport, if any.
	published: Option<u64>,
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "samples cover at most one window plus MAX_INTERVAL, with PCRs reduced modulo PCR_WRAP and ratios widened to u128"
)]
impl Meter {
	/// A meter whose caller already recorded `published`, measured on this multiplex before,
	/// which the next windows confirm, replace, or clear.
	pub fn measured(published: Option<u64>) -> Self {
		Self {
			published: published.filter(|&rate| rate > 0),
			..Default::default()
		}
	}

	/// The rate measured on the transport.
	pub fn published(&self) -> Option<u64> {
		self.published
	}

	/// Whether a PCR has started measurement on this import's clock.
	pub fn started(&self) -> bool {
		self.last.is_some()
	}

	/// A PCR arrived on the clock PID, carried by packet number `packets` of the input,
	/// counting every PID and null stuffing. Returns whether [`published`](Self::published)
	/// changed.
	pub fn pcr(&mut self, pcr: u64, packets: u64) -> bool {
		let pcr = pcr % PCR_WRAP;
		let last_mark = std::mem::replace(&mut self.mark, packets);
		if packets <= last_mark {
			self.discontinuity();
		}
		let packets = packets.saturating_sub(last_mark);
		let Some(last) = self.last.replace(pcr) else {
			return false;
		};
		// The clock wraps at 2^33 * 300 ticks, so a small forward step past the wrap
		// reads as a huge one here and is caught by the interval cap below.
		let ticks = (pcr + PCR_WRAP - last) % PCR_WRAP;
		if ticks == 0 || ticks > MAX_INTERVAL {
			// A stalled or backwards clock with no discontinuity flag is a break all the same.
			self.discontinuity();
			self.last = Some(pcr);
			return false;
		}
		self.sample.add(Interval { packets, ticks });
		if self.sample.ticks < SAMPLE && self.sample.ticks + self.window.iter().map(|s| s.ticks).sum::<u64>() < WINDOW {
			return false;
		}
		self.window.push(std::mem::take(&mut self.sample));
		if self.window.iter().map(|s| s.ticks).sum::<u64>() < WINDOW {
			return false;
		}
		self.judge()
	}

	/// The clock PID declared a system time-base discontinuity, or the clock PID
	/// itself changed. No interval spans it, so the window starts over, but the published rate
	/// stands until a window after it judges it: the multiplex's packets keep their pace across a
	/// break of the clock stamping them.
	pub fn discontinuity(&mut self) {
		self.last = None;
		self.sample = Interval::default();
		self.window.clear();
	}

	/// Judge the full window and discard it.
	fn judge(&mut self) -> bool {
		let window = std::mem::take(&mut self.window);
		let mut whole = Interval::default();
		window.iter().for_each(|s| whole.add(*s));
		let packet = (PACKET_BITS * PCR_HZ).div_ceil(whole.ticks);
		let rate = whole.rate();
		let stable = window.iter().all(|s| s.agrees(rate));
		match self.published {
			None if stable => {
				self.published = Some(rate);
				true
			}
			None => false,
			// Loss only lowers a measurement. Recover after one good window, while
			// tolerating one packet of rounding and retaining downward hysteresis.
			Some(published) if stable => {
				let drifted = if rate > published {
					rate - published > packet
				} else {
					u128::from(published - rate) * 1000 > u128::from(published) * u128::from(DRIFT)
				};
				if drifted {
					self.published = Some(rate);
				}
				drifted
			}
			// An unstable window still holding samples at the published rate is a
			// glitch in a source that is otherwise the same; one holding none is a
			// source that stopped being constant-rate.
			Some(published) => {
				let gone = !window.iter().any(|s| s.agrees(published));
				if gone {
					self.published = None;
				}
				gone
			}
		}
	}
}

#[cfg(test)]
mod test;
