//! Bounded warning bursts for damaged transport units.

use std::collections::BTreeMap;

use std::time::Instant;

const INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

#[derive(Default)]
/// Rate-limited summaries of dropped units, keyed by PID.
pub struct Log {
	bursts: BTreeMap<u16, Burst>,
	next: Option<Instant>,
}

struct Burst {
	last: Instant,
	pending: u64,
}

impl Burst {
	fn flush(&mut self, pid: u16) {
		let count = std::mem::take(&mut self.pending);
		if count != 0 {
			tracing::warn!(pid, count, "TS damaged-unit summary");
		}
	}
}

impl Log {
	/// Record one damaged unit at the supplied monotonic time.
	pub fn record(&mut self, pid: u16, error: &impl std::fmt::Display, now: Instant) {
		self.flush(now);
		let first = match self.bursts.entry(pid) {
			std::collections::btree_map::Entry::Occupied(mut entry) => {
				let burst = entry.get_mut();
				// A PID's quiet interval can end before the global summary cadence.
				let first = now.duration_since(burst.last) >= INTERVAL;
				if first {
					burst.flush(pid);
				} else {
					burst.pending = burst.pending.saturating_add(1);
				}
				burst.last = now;
				first
			}
			std::collections::btree_map::Entry::Vacant(entry) => {
				entry.insert(Burst { last: now, pending: 0 });
				true
			}
		};
		if first {
			tracing::warn!(pid, count = 1, %error, "dropped a damaged TS unit");
		}
		if self.next.is_none() {
			self.next = now.checked_add(INTERVAL);
		}
	}

	/// Report pending counts at the end of each warning interval.
	pub fn flush(&mut self, now: Instant) {
		if self.next.is_none_or(|next| now < next) {
			return;
		}
		self.bursts.retain(|&pid, burst| {
			burst.flush(pid);
			// A quiet interval ends the burst, so its next damage warns immediately.
			now.duration_since(burst.last) < INTERVAL
		});
		self.next = now.checked_add(INTERVAL).filter(|_| !self.bursts.is_empty());
	}
}

impl Drop for Log {
	// Input can end through finish, a drop, or an error, so the final burst summarizes on drop.
	fn drop(&mut self) {
		for (&pid, burst) in &mut self.bursts {
			burst.flush(pid);
		}
	}
}

#[cfg(test)]
mod test;
