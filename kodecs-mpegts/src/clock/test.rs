use std::time::Duration;
#[test]
fn liveness_steps_over_a_corrupt_pcr_and_the_wrap() {
	const MS: u64 = 27_000;
	let mut liveness = super::Liveness::default();
	liveness.register(0x100);
	let mut pcr = super::super::mux_rate::PCR_WRAP - 100 * MS;
	for _ in 0..10 {
		liveness.pcr(pcr);
		pcr = (pcr + 40 * MS) % super::super::mux_rate::PCR_WRAP;
	}
	assert_eq!(liveness.stream(0x100), (0, Some(Duration::from_millis(360))));

	// A PCR hours ahead, then the clock carrying on where it was: neither step counts.
	liveness.pcr(pcr + 23_861_000 * MS);
	liveness.pcr(pcr);
	assert_eq!(liveness.stream(0x100).1, Some(Duration::from_millis(360)));

	liveness.pcr(pcr + 40 * MS);
	liveness.delivered(0x100, 3);
	liveness.pcr(pcr + 80 * MS);
	assert_eq!(liveness.stream(0x100), (3, Some(Duration::from_millis(40))));
}

/// A PTS read before the broadcast clock's zero leaves the unwrap history as it was, so the
/// next PTS still follows the last good one.
#[test]
fn a_pts_before_zero_leaves_the_unwrap_history() {
	const WRAP: u64 = 1 << 33;
	let mut pts = super::PtsUnwrap::default();
	assert_eq!(pts.pts(90_000), Some(90_000));
	assert_eq!(pts.pts(WRAP - 90_000), None, "a straggler behind the wrap");
	assert_eq!((pts.last, pts.offset), (Some(90_000), 0));
	assert_eq!(pts.pts(180_000), Some(180_000));
	// A genuine wrap still carries into the next one.
	assert_eq!(pts.pts(WRAP / 2 + 180_000), Some(WRAP / 2 + 180_000));
	assert_eq!(pts.pts(1_000), Some(WRAP + 1_000));
}
