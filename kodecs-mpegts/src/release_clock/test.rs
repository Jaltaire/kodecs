use super::*;
use crate::{NULL_PACKET, pcr_packet};

#[test]
fn runs_keep_their_input_times_and_pid_across_wrap() {
	let mut clock = Clock::default();
	clock.declare(Some(101), None).unwrap();
	let arrived = Instant::now();
	let read = arrived + Duration::from_millis(9);
	let input = |bytes: Vec<u8>| Input {
		payload: bytes.into(),
		arrived,
		read,
		after_loss: false,
		keyframe: true,
	};
	assert!(matches!(clock.push(input(vec![0x47; 189])), Err(Error::InvalidObject)));
	let first = pcr_packet(101, PCR_WRAP - 270_000).unwrap();
	let second = pcr_packet(101, 270_000).unwrap();
	let bytes = [first, NULL_PACKET.to_vec(), second].concat();
	clock.push(input(bytes.clone())).unwrap();
	let run = clock.next(false).unwrap().unwrap();
	assert_eq!((run.arrived, run.read, run.pcr_pid), (arrived, read, Some(101)));
	assert!(run.keyframe);
	assert_eq!(run.payload.as_ref(), &bytes[..376]);

	let tail = clock.next(false).unwrap().unwrap();
	assert_eq!(tail.timestamp - run.timestamp, Duration::from_millis(20));
	assert_eq!((tail.arrived, tail.read, tail.pcr_pid), (arrived, read, Some(101)));
	assert_eq!(tail.payload.as_ref(), &bytes[376..]);
	assert!(!tail.keyframe);
	assert_eq!(clock.restarts, 0);
	clock.push(input(NULL_PACKET.to_vec())).unwrap();
	assert!(clock.next(false).unwrap().is_none());
	clock.finish().unwrap();
	let eof = clock.next(false).unwrap().unwrap();
	assert_eq!(eof.timestamp - tail.timestamp, Duration::from_millis(10));
	assert_eq!(eof.payload.as_ref(), &NULL_PACKET);
	assert!(clock.is_empty());
}

#[test]
fn one_packet_reads_reach_the_next_table_or_clock_at_high_rates() {
	let now = Instant::now();
	for pid in [None, Some(101)] {
		let mut clock = Clock::default();
		clock.declare(pid, None).unwrap();
		for _ in 0..6650 {
			clock
				.push(Input {
					payload: bytes::Bytes::from_static(&NULL_PACKET),
					keyframe: false,
					arrived: now,
					read: now,
					after_loss: false,
				})
				.unwrap();
			assert!(clock.next(false).unwrap().is_none());
		}
	}
}
