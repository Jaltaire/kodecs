/// Input that never frames a packet keeps no arrival record once drained.
#[test]
fn junk_keeps_no_arrival_history() {
	let mut demux = super::Demux::default();
	for _ in 0..100 {
		demux.push(&[0; 1_000], std::time::Instant::now().into());
		while demux.next().is_some() {}
		demux.drain();
	}
	assert!(demux.held() < 188, "held {} bytes", demux.held());
	assert!(demux.arrivals.len() <= 1, "{} arrival records", demux.arrivals.len());
}

#[test]
fn restart_preserves_completion_times_and_cached_pcr() {
	use crate::{Arrival, Demux, NULL_PACKET, Restart, Step, pcr_packet};
	use std::time::{Duration, Instant, SystemTime};
	let start = Instant::now();
	let t = Arrival {
		arrival: start + Duration::from_millis(4),
		sent: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(7)),
	};
	let mut demux = Demux::default();
	let pcr = pcr_packet(42, 27_000_001).unwrap();
	demux.push(&NULL_PACKET, start.into());
	demux.push(&pcr[..70], start.into());
	demux.push(&pcr[70..], t);
	demux.push(&NULL_PACKET, (start + Duration::from_millis(10)).into());
	assert_eq!(demux.next().unwrap().pid, 0x1fff);
	let restart = Restart {
		step: Step::Leap {
			by: Duration::from_secs(20),
		},
		remainder: demux.remainder(),
	};
	assert_eq!(restart.rest(), [pcr, NULL_PACKET.to_vec()].concat());
	let mut replay = Demux::default();
	for (bytes, stamp) in restart.remainder {
		replay.push(&bytes, stamp)
	}
	let packet = replay.next().unwrap();
	assert_eq!((packet.arrival, packet.sent), (t.arrival, t.sent));
	let second = replay.next().unwrap();
	assert_eq!(second.sent, None);
	let cached = second.pcrs[&42];
	assert_eq!(
		(cached.arrival, cached.sent, cached.sample.ticks),
		(t.arrival, t.sent, 27_000_001)
	);
}
