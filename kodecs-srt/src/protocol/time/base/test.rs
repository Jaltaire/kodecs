use proptest::prelude::*;

use super::*;

proptest! {
	#[test]
	fn timestamp_roundtrip(expected_ts: u32) {
		let timebase = TimeBase::new(Instant::from_elapsed(Duration::from_micros(expected_ts as u64)));
		let expected_ts = TimeStamp::from_micros(expected_ts);

		let ts = timebase.timestamp_from(timebase.instant_from(expected_ts));

		prop_assert_eq!(ts, expected_ts);
	}

	#[test]
	fn timestamp_from(expected_offset: i32, n in -2..2) {
		let expected_offset = TimeSpan::from_micros(expected_offset / 2);
		let now = Instant::from_elapsed(Duration::from_micros(u32::MAX as u64) * 3);
		let timebase = TimeBase::new(now);
		// adjust the test instant time enough so that
		// 1) underflow and overflow are avoided
		// 2) TimeStamp rollover is covered
		let adjustment = ((u32::MAX as u64 + 1) as i64) * (n as i64);
		let instant = if adjustment > 0 {
			now.saturating_add(Duration::from_micros(adjustment as u64)) + expected_offset
		} else {
			now.saturating_sub(Duration::from_micros(-adjustment as u64)) + expected_offset
		};

		let ts = timebase.timestamp_from(instant);

		prop_assert_eq!(ts, TimeStamp::MIN + expected_offset);
	}

	#[test]
	fn adjust(drift: i16, clock_delta: i16) {
		// Both signed i16 offsets must fit before and after the start.
		let start = Instant::from_elapsed(Duration::from_micros(1 << 16));
		let drift = TimeSpan::from_micros(drift as i32);
		let clock_delta = TimeSpan::from_micros(clock_delta as i32);
		let mut timebase = TimeBase::new(start);
		let original_ts = timebase.timestamp_from(start);
		let now = start + clock_delta;

		timebase.adjust(now, drift);

		let original_time = timebase.instant_from(original_ts);
		assert_eq!(start + drift, original_time);

		let ts = timebase.timestamp_from(start);
		prop_assert_eq!(ts, original_ts - drift);
	}
}

#[test]
fn timestamp_from_past() {
	let now = Instant::from_elapsed(Duration::from_micros(u32::MAX as u64));
	let timebase = TimeBase::new(now);

	let ts = timebase.timestamp_from(now + TimeSpan::MIN);

	assert_eq!(ts, TimeStamp::MIN + TimeSpan::MIN);
}

#[test]
fn timestamp_from_future() {
	let now = Instant::ZERO;
	let timebase = TimeBase::new(now);

	let ts = timebase.timestamp_from(now + TimeSpan::MAX);

	assert_eq!(ts, TimeStamp::MIN + TimeSpan::MAX);
}

/// Adjusting without drift between microseconds leaves the mapping where it was.
#[test]
fn adjusting_keeps_the_sub_microsecond_phase() {
	let start = Instant::from_elapsed(Duration::from_nanos(300));
	let mut base = TimeBase::new(start);
	let later = start.saturating_add(Duration::from_secs(10));
	let expected = base.timestamp_from(later);
	let mut now = start;
	for _ in 0..1000 {
		now = now.saturating_add(Duration::from_nanos(1_500));
		base.adjust(now, TimeSpan::ZERO);
	}
	assert_eq!(base.timestamp_from(later), expected);
}
