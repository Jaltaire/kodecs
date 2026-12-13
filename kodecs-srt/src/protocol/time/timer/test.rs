use super::*;

/// A timer far behind `now` reports its elapsed periods, saturating rather than truncating,
/// and lands on the boundary just before `now` instead of keeping the remainder as credit.
#[test]
fn elapsed_periods_saturate_without_credit() {
	let ms = Duration::from_millis;
	let mut timer = Timer::new(Instant::ZERO, ms(1));
	assert_eq!(timer.check_expired(Instant::ZERO), None);
	let now = Instant::from_elapsed(ms(10) + Duration::from_micros(500));
	assert_eq!(timer.check_expired(now), Some(10));
	assert_eq!(timer.next_instant(), Instant::from_elapsed(ms(11)));
	assert_eq!(timer.check_expired(now), None);

	// 2^32 periods and then some: a truncating count would report a handful.
	let mut timer = Timer::new(Instant::ZERO, Duration::from_millis(1));
	timer.set_period(Duration::ZERO);
	let far = Instant::from_elapsed(Duration::from_micros((1 << 32) + 5));
	assert_eq!(timer.check_expired(far), Some(u32::MAX));
	assert_eq!(timer.next_instant(), far.saturating_add(Duration::from_micros(1)));
}

/// A timer polled exactly at its deadline fires there.
#[test]
fn fires_at_its_deadline() {
	let mut timer = Timer::new(Instant::ZERO, Duration::from_secs(1));
	let deadline = timer.next_instant();
	assert_eq!(timer.check_expired(deadline), Some(1));
	assert!(timer.next_instant() > deadline);
}
