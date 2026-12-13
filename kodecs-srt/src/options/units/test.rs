use super::*;

/// Dividing by an empty size, rate, or spacing yields nothing rather than panicking, and
/// products saturate.
#[test]
fn zero_divisors_and_overflow() {
	assert_eq!(ByteCount(1500) / PacketSize(0), PacketCount(0));
	assert_eq!(DataRate(1500) / PacketRate(0), PacketSize(0));
	assert_eq!(
		PacketCount::for_time_window(Duration::from_secs(1), Duration::ZERO),
		PacketCount(0)
	);
	assert_eq!(PacketPeriod::try_from(DataRate(0), PacketSize(1316)), None);
	assert_eq!(
		PacketPeriod::try_from(DataRate(1), PacketSize(u64::MAX)),
		Some(Duration::from_micros(u64::MAX))
	);
	assert_eq!(
		PacketPeriod(Duration::from_secs(1)) * PacketCount(u64::MAX),
		Duration::from_secs(u64::from(u32::MAX))
	);
	assert_eq!(DataRate(u64::MAX) * Duration::from_secs(2), ByteCount(u64::MAX));
	assert_eq!(
		PacketRate(u64::MAX) * Duration::from_millis(1_500),
		PacketCount(u64::MAX)
	);
	assert_eq!(Percent(200) * DataRate(u64::MAX), DataRate(u64::MAX / 100));
}
