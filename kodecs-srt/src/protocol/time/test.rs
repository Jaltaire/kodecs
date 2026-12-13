use proptest::prelude::*;

use super::*;

use crate::packet::TimeSpan;

proptest! {
	#[test]
	fn nak(simulated_rtt in 0i32..500_000) {
		let mut rtt = Rtt::default();
		for _ in 0..1000 {
			rtt.update(TimeSpan::from_micros(simulated_rtt));
		}

		let ms = Duration::from_millis;
		let rtt_mean = rtt.mean_as_duration();
		let rtt_variance = rtt.variance_as_duration();

		// above lower bound of NAK
		prop_assume!((rtt_mean + 4 * rtt_variance) / 2 > ms(20));

		let start = Instant::ZERO;
		let mut timers = Timers::new(start, ms(10_000), ms(5_000), &Rtt::default());

		timers.update_rtt(&rtt);

		// NAKInterval = min(RTT + 4 * RTTVar / 2, 20ms) - i.e. floor 20ms
		assert_eq!(timers.nak.next_instant() - start, (rtt_mean + 4 * rtt_variance) / 2);

		// ACK is always 10ms
		assert_eq!(timers.full_ack.next_instant() - start, ms(10));
	}

	#[test]
	fn nak_lower_bound(simulated_rtt in 10_000i32..100_000) {
		let mut rtt = Rtt::default();
		for _ in 0..1000 {
			rtt.update(TimeSpan::from_micros(simulated_rtt));
		}

		let ms = Duration::from_millis;
		let rtt_mean = rtt.mean_as_duration();
		let rtt_variance = rtt.variance_as_duration();

		// below lower bound of NAK
		prop_assume!((rtt_mean + 4 * rtt_variance) / 2 <= ms(20));

		let start = Instant::ZERO;
		let mut timers = Timers::new(start, ms(10_000), ms(5_000), &Rtt::default());

		timers.update_rtt(&rtt);

		// NAKInterval = min(RTT + 4 * RTTVar / 2, 20ms) - i.e. floor 20ms
		assert_eq!(timers.nak.next_instant() - start, ms(20));

		// ACK is always 10ms
		assert_eq!(timers.full_ack.next_instant() - start, ms(10));
	}
}

#[test]
fn timers() {
	let ms = TimeSpan::from_millis;
	let start = Instant::ZERO;
	let mut timers = Timers::new(start, Duration::MAX, Duration::from_millis(5_000), &Rtt::default());

	// ACK every SYN, NAK no more often than 20ms.
	assert_eq!(timers.next_full_ack(), start + ms(10));
	assert_eq!(timers.next_nak(), start + ms(20));

	let now = start + ms(15);
	assert!(timers.check_full_ack(now).is_some());
	assert!(timers.check_nak(now).is_none());
	assert!(!timers.peer_idle_expired(now));

	let nak = timers.next_nak();
	assert!(timers.check_nak(nak).is_some());

	timers.peer_received(nak);
	assert!(!timers.peer_idle_expired(start + ms(5000)));
	assert!(timers.peer_idle_expired(nak + ms(5000)));
}

/// The handshake's RTT sets the first NAK period.
#[test]
fn the_handshake_rtt_sets_the_nak_period() {
	let rtt = Rtt::initial(Duration::from_millis(100));
	// A handshake slowed by retries or access control seeds no longer an estimate.
	assert_eq!(Rtt::initial(Duration::from_secs(2)), rtt);
	let timers = Timers::new(Instant::ZERO, Duration::MAX, Duration::from_secs(5), &rtt);
	// (100 + 4 * 50) / 2
	assert_eq!(timers.next_nak(), Instant::from_elapsed(Duration::from_millis(150)));
}

/// A sender that sat idle earns no burst: it sends one period's worth when it has work again,
/// then paces from there, and one idle for less than a period still waits it out.
#[test]
fn an_idle_sender_earns_no_credit() {
	let ms = Duration::from_millis;
	let mut timers = Timers::new(Instant::ZERO, Duration::MAX, ms(5_000), &Rtt::default());
	timers.update_snd_period(ms(1));
	let busy = Instant::from_elapsed(ms(1_000));
	assert_eq!(timers.check_snd(Instant::from_elapsed(ms(1)), false), None);
	assert_eq!(timers.next_snd(false), None);
	assert_eq!(timers.next_snd(true), Some(Instant::from_elapsed(ms(1))));
	assert_eq!(timers.check_snd(busy, true), Some(1));
	assert_eq!(timers.check_snd(busy, true), None);
	let next = busy.saturating_add(ms(1));
	assert_eq!(timers.next_snd(true), Some(next));
	assert_eq!(timers.check_snd(next, true), Some(1));

	// Idle again for half a period, it still waits for the rest.
	assert_eq!(timers.check_snd(next, false), None);
	let half = next.saturating_add(ms(1) / 2);
	assert_eq!(timers.check_snd(half, true), None);
	assert_eq!(timers.check_snd(next.saturating_add(ms(1)), true), Some(1));
}
