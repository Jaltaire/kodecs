use std::time::Duration;

use crate::Instant;

use crate::packet::{TimeSpan, TimeStamp};

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct TimeBase {
	// Corresponding points on the local and peer clocks.
	reference_time: Instant,
	reference_ts: TimeStamp,
}

impl TimeBase {
	pub(crate) fn new(start_time: Instant) -> Self {
		Self {
			reference_time: start_time,
			reference_ts: TimeStamp::MIN,
		}
	}

	pub(crate) fn timestamp_from(&self, instant: Instant) -> TimeStamp {
		if instant < self.reference_time {
			self.reference_ts - (self.reference_time - instant)
		} else {
			self.reference_ts + (instant - self.reference_time)
		}
	}

	pub(crate) fn instant_from(&self, timestamp: TimeStamp) -> Instant {
		self.deadline(timestamp, Duration::ZERO)
	}

	/// Maps a peer timestamp plus a local delay, even when the send time predates the origin.
	pub(crate) fn deadline(&self, timestamp: TimeStamp, delay: Duration) -> Instant {
		let offset = (timestamp - self.reference_ts).as_micros();
		let span = Duration::from_micros(u64::from(offset.unsigned_abs()));
		if offset >= 0 {
			self.reference_time.saturating_add(delay).saturating_add(span)
		} else if span > delay {
			self.reference_time.saturating_sub(span - delay)
		} else {
			self.reference_time.saturating_add(delay - span)
		}
	}

	/// Aligns the peer timestamp at `now` by its measured drift from local time.
	pub(crate) fn adjust(&mut self, now: Instant, drift: TimeSpan) {
		// Anchor at the whole microsecond the timestamp at `now` names, so repeated adjustments
		// keep the sub-microsecond phase instead of losing up to a microsecond each.
		let whole = |gap: Duration| Duration::from_micros(u64::try_from(gap.as_micros()).unwrap_or(u64::MAX));
		let anchor = if now >= self.reference_time {
			self.reference_time.saturating_add(whole(now - self.reference_time))
		} else {
			self.reference_time.saturating_sub(whole(self.reference_time - now))
		};
		// Adjust on the wrapping peer clock: its epoch may predate the driver's origin.
		self.reference_ts = self.timestamp_from(anchor) - drift;
		self.reference_time = anchor;
	}
}

#[cfg(test)]
mod test;
