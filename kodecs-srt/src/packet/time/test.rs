use super::*;

#[test]
fn timestamp_operators() {
	let ts = TimeStamp::from_micros(u32::MAX >> 1);
	let a = ts + Duration::from_micros(10);
	let b = ts + Duration::from_micros(11);

	assert_eq!(a - a, TimeSpan::ZERO);
	assert_eq!(b - a, TimeSpan::from_micros(1));
	assert_eq!(a - b, TimeSpan::from_micros(-1));
	assert!(b > a);

	let d = Duration::from_micros(10);
	assert_eq!(d + TimeSpan::from_micros(1), Duration::from_micros(11));
	assert_eq!(d + TimeSpan::from_micros(1), d - TimeSpan::from_micros(-1));

	let max = TimeStamp::MIN - TimeSpan::from_micros(1);
	let min = TimeStamp::MAX + TimeSpan::from_micros(1);
	assert_eq!(max.as_micros(), u32::MAX);
	assert_eq!(min.as_micros(), u32::MIN);
	assert_eq!(max - min, TimeSpan::from_micros(-1));
	assert_eq!(min - max, TimeSpan::from_micros(1));
	assert!(max > a);
	assert!(b < max);
	// this is counter intuitive, but a modulo counter wraps
	//  so max + 1 == min and max + 1 > max
	assert!(min > max);
	assert!(max < min);
}

#[test]
fn debug_fmt() {
	assert_eq!("00:00.000001", format!("{:?}", TimeStamp::from_micros(1)));
	assert_eq!("01:02.030040", format!("{:?}", TimeStamp::from_micros(62030040)));
	assert_eq!("-35:47.483648", format!("{:?}", TimeSpan::from_micros(i32::MIN)));
}

/// Span arithmetic saturates at the ends of its range instead of overflowing, whatever span a
/// peer's timestamps or RTT name.
#[test]
fn span_arithmetic_saturates() {
	let max = TimeSpan::from_micros(i32::MAX);
	let min = TimeSpan::from_micros(i32::MIN);
	let one = TimeSpan::from_micros(1);
	assert_eq!(-min, max);
	assert_eq!(max * 2, max);
	assert_eq!(2 * min, min);
	assert_eq!(min / -1, max);
	assert_eq!(max + one, max);
	assert_eq!(min - one, min);
	assert_eq!(max + Duration::MAX, max);
	assert_eq!(min - Duration::MAX, min);
	assert_eq!(TimeSpan::saturating_from(Duration::MAX), max);
	assert_eq!(TimeSpan::from_millis(i32::MAX), max);
	assert_eq!(TimeSpan::from_millis(i32::MIN), min);
	assert_eq!(min.as_duration(), Duration::ZERO);
	assert_eq!(Duration::from_micros(3) + TimeSpan::from_micros(-10), Duration::ZERO);
	assert_eq!(Duration::MAX + max, Duration::MAX);
	assert_eq!(Instant::ZERO + min, Instant::ZERO);
}
