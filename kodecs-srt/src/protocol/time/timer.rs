use std::cmp::max;
use std::time::Duration;

use crate::Instant;

//4. Timers
//
//   UDT uses four timers to trigger different periodical events. Each
//   event has its own period and they are all independent. They use the
//   system time as origins and should process wrapping if the system time
//   wraps.
//
//   For a certain periodical event E in UDT, suppose the time variable is
//   ET and its period is p. If E is set or reset at system time t0 (ET =
//   t0), then at any time t1, (t1 - ET >= p) is the condition to check if
//   E should be triggered.
//
//   The four timers are ACK, NAK, EXP and SND. SND is used in the sender
//   only for rate-based packet sending (see Section 6.1), whereas the
//   other three are used in the receiver only.
//
//   ACK is used to trigger an acknowledgement (ACK). Its period is set by
//   the congestion control module. However, UDT will send an ACK no
//   longer than every 0.01 second, even though the congestion control
//   does not need timer-based ACK. Here, 0.01 second is defined as the
//   SYN time, or synchronization time, and it affects many of the other
//   timers used in UDT.
//
//   NAK is used to trigger a negative acknowledgement (NAK). Its period
//   is dynamically updated to 4 * RTT_+ RTTVar + SYN, where RTTVar is the
//   variance of RTT samples.
//
//   EXP is used to trigger data packets retransmission and maintain
//   connection status. Its period is dynamically updated to 4 * RTT +
//   RTTVar + SYN.
//
//   The recommended granularity of their periods is microseconds. The
//   system time is queried after each time bounded UDP receiving (there
//   will be additional necessary data processing time if a UDP packet is
//   received) to check if any of the ACK, NAK, or EXP event should be
//   triggered. The timeout value of UDP receiving should be at least SYN.
//
//   In the rest of this document, a name of a time variable will be used
//   to represent the associated event, the variable itself, or the value
//   of its period, depending on the context. For example, ACK can mean
//   either the ACK event or the value of ACK period.
#[derive(Debug)]
pub(crate) struct Timer {
	period: Duration,
	last: Instant,
}

impl Timer {
	const MIN_PERIOD: Duration = Duration::from_micros(1);

	pub(crate) fn new(now: Instant, period: Duration) -> Timer {
		Timer {
			period: max(period, Self::MIN_PERIOD),
			last: now,
		}
	}

	pub(crate) fn next_instant(&self) -> Instant {
		self.last.saturating_add(self.period)
	}

	pub(crate) fn reset(&mut self, now: Instant) {
		self.last = now;
	}

	pub(crate) fn set_period(&mut self, period: Duration) {
		self.period = max(period, Self::MIN_PERIOD);
	}

	/// The whole periods elapsed by `now`, if any, moving on by them. The count saturates, but the
	/// timer still moves to the period boundary just before `now`, so no credit carries over.
	pub(crate) fn check_expired(&mut self, now: Instant) -> Option<u32> {
		if now < self.next_instant() {
			return None;
		}
		let elapsed = (now - self.last).as_nanos();
		let period = self.period.as_nanos();
		// Below one period, so it fits in a duration.
		let phase = elapsed % period;
		let phase = Duration::new((phase / 1_000_000_000) as u64, (phase % 1_000_000_000) as u32);
		self.last = now.saturating_sub(phase);
		Some(u32::try_from(elapsed / period).unwrap_or(u32::MAX))
	}
}

#[cfg(test)]
mod test;
