mod base;
mod rtt;
mod timer;

pub(crate) use base::*;
pub(crate) use rtt::*;
pub(crate) use timer::*;

use std::{cmp::max, time::Duration};

use crate::Instant;

//   The recommended granularity of their periods is microseconds. The
//   system time is queried after each time bounded UDP receiving (there
//   will be additional necessary data processing time if a UDP packet is
//   received) to check if any of the ACK, NAK, or EXP event should be
//   triggered. The timeout value of UDP receiving should be at least SYN.
#[derive(Debug)]
pub(crate) struct Timers {
	snd: Timer,
	/// Whether the sender last had nothing to pace.
	snd_idle: bool,

	//   ACK is used to trigger an acknowledgement (ACK). Its period is set by
	//   the congestion control module. However, UDT will send an ACK no
	//   longer than every 0.01 second, even though the congestion control
	//   does not need timer-based ACK. Here, 0.01 second is defined as the
	//   SYN time, or synchronization time, and it affects many of the other
	//   timers used in UDT.
	full_ack: Timer,

	//   NAK is used to trigger a negative acknowledgement (NAK). Its period
	//   is dynamically updated to 4 * RTT_+ RTTVar + SYN, where RTTVar is the
	//   variance of RTT samples.
	nak: Timer,

	peer_idle: Timer,

	statistics: Timer,
}

impl Timers {
	pub(crate) const SYN: Duration = Duration::from_millis(10);

	pub(crate) fn new(now: Instant, statistics_interval: Duration, peer_idle_timeout: Duration, rtt: &Rtt) -> Self {
		Self {
			snd: Timer::new(now, Duration::from_millis(1)),
			snd_idle: true,
			full_ack: Timer::new(now, Self::SYN),
			nak: Timer::new(now, Self::nak_period(rtt)),
			peer_idle: Timer::new(now, peer_idle_timeout),
			// this isn't in the spec, but it's in the reference implementation
			// https://github.com/Haivision/srt/blob/1d7b391905d7e344d80b86b39ac5c90fda8764a9/srtcore/core.cpp#L10610-L10614
			statistics: Timer::new(now, statistics_interval),
		}
	}

	/// When the pacing timer next fires, if the sender is `busy`.
	pub(crate) fn next_snd(&self, busy: bool) -> Option<Instant> {
		busy.then(|| self.snd.next_instant())
	}

	pub(crate) fn next_full_ack(&self) -> Instant {
		self.full_ack.next_instant()
	}

	pub(crate) fn next_nak(&self) -> Instant {
		self.nak.next_instant()
	}

	pub(crate) fn next_peer_idle(&self) -> Instant {
		self.peer_idle.next_instant()
	}

	pub(crate) fn next_statistics(&self) -> Instant {
		self.statistics.next_instant()
	}

	/// The send periods elapsed for a `busy` sender. An idle sender earns no credit: one that
	/// becomes busy a period after its last send sends one period's worth, then paces from
	/// there rather than bursting what it missed.
	pub(crate) fn check_snd(&mut self, now: Instant, busy: bool) -> Option<u32> {
		if !busy {
			self.snd_idle = true;
			return None;
		}
		if std::mem::take(&mut self.snd_idle) && self.snd.next_instant() <= now {
			self.snd.reset(now);
			return Some(1);
		}
		self.snd.check_expired(now)
	}

	pub(crate) fn check_full_ack(&mut self, now: Instant) -> Option<u32> {
		self.full_ack.check_expired(now)
	}

	pub(crate) fn check_nak(&mut self, now: Instant) -> Option<u32> {
		self.nak.check_expired(now)
	}

	pub(crate) fn peer_idle_expired(&self, now: Instant) -> bool {
		now >= self.peer_idle.next_instant()
	}

	pub(crate) fn check_statistics(&mut self, now: Instant) -> Option<u32> {
		self.statistics.check_expired(now)
	}

	pub(crate) fn update_snd_period(&mut self, period: Duration) {
		self.snd.set_period(period)
	}

	pub(crate) fn update_rtt(&mut self, rtt: &Rtt) {
		self.nak.set_period(Self::nak_period(rtt));
	}

	pub(crate) fn peer_received(&mut self, now: Instant) {
		self.peer_idle.reset(now);
	}

	fn nak_period(rtt: &Rtt) -> Duration {
		max(
			(rtt.mean_as_duration() + 4 * rtt.variance_as_duration()) / 2,
			Duration::from_millis(20),
		)
	}
}

#[cfg(test)]
mod test;
