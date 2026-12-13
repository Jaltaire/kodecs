use std::time::Duration;

use crate::packet::TimeSpan;

/// A round-trip time estimate. Both parts are never negative, whatever a peer reports.
#[derive(Debug, Eq, PartialEq, Clone, Copy, Hash)]
pub(crate) struct Rtt {
	mean: TimeSpan,
	variance: TimeSpan,
}

impl Default for Rtt {
	fn default() -> Self {
		Self {
			mean: TimeSpan::from_micros(10_000),
			variance: TimeSpan::from_micros(1_000),
		}
	}
}

impl Rtt {
	/// An estimate from its parts, or `None` if either is negative.
	pub(crate) fn new(mean: TimeSpan, variance: TimeSpan) -> Option<Self> {
		(mean >= TimeSpan::ZERO && variance >= TimeSpan::ZERO).then_some(Self { mean, variance })
	}

	/// The estimate before any sample: a mean of the handshake's `rtt` and half that as its
	/// variance, as libsrt's. A caller's measurement spans its retries and the listener's
	/// access control, so the mean is at most libsrt's initial 100 ms.
	pub(crate) fn initial(rtt: Duration) -> Self {
		let mean = TimeSpan::saturating_from(rtt.min(Duration::from_millis(100)));
		Self {
			mean,
			variance: mean / 2,
		}
	}

	/// Folds in a sample, ignoring a negative one.
	pub(crate) fn update(&mut self, rtt: TimeSpan) {
		if rtt < TimeSpan::ZERO {
			return;
		}
		let (mean, sample) = (i64::from(self.mean.as_micros()), i64::from(rtt.as_micros()));
		let mean = (mean * 7 + sample) / 8;
		let variance = (i64::from(self.variance.as_micros()) * 3 + (mean - sample).abs()) / 4;
		// Weighted means of values within an i32 stay within one.
		self.mean = TimeSpan::from_micros(mean as i32);
		self.variance = TimeSpan::from_micros(variance as i32);
	}

	/// The estimate from a first sample alone, as libsrt starts from one: the sample as the
	/// mean, and half of it as the variance.
	fn sampled(rtt: TimeSpan) -> Self {
		Self {
			mean: rtt,
			variance: rtt / 2,
		}
	}

	pub(crate) fn mean(&self) -> TimeSpan {
		self.mean
	}

	pub(crate) fn variance(&self) -> TimeSpan {
		self.variance
	}

	pub(crate) fn mean_as_duration(&self) -> Duration {
		self.mean.as_duration()
	}

	pub(crate) fn variance_as_duration(&self) -> Duration {
		self.variance.as_duration()
	}
}

/// A side's own RTT estimate: the handshake's guess until the first sample replaces it, as
/// libsrt's does. Folded in at an eighth, a sample would leave libsrt's 100 ms guess pacing the
/// NAKs for dozens of ACKs, past a live stream's latency.
#[derive(Debug, Eq, PartialEq, Clone, Copy, Hash)]
pub(crate) enum RttEstimate {
	Guessed(Rtt),
	Sampled(Rtt),
}

impl RttEstimate {
	pub(crate) fn rtt(&self) -> &Rtt {
		match self {
			RttEstimate::Guessed(rtt) | RttEstimate::Sampled(rtt) => rtt,
		}
	}

	/// Takes in a sample, ignoring a negative one.
	pub(crate) fn update(&mut self, sample: TimeSpan) {
		match self {
			_ if sample < TimeSpan::ZERO => {}
			RttEstimate::Guessed(_) => *self = RttEstimate::Sampled(Rtt::sampled(sample)),
			RttEstimate::Sampled(rtt) => rtt.update(sample),
		}
	}
}
