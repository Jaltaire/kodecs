use std::collections::HashMap;
const VIDEO: u16 = 0x101;
const MS: u64 = 27_000;
#[derive(Default)]
struct Feed {
	cc: HashMap<u16, u8>,
	out: Vec<u8>,
}
impl Feed {
	fn header(&mut self, pid: u16, pusi: bool, adaptation: bool, payload: bool) -> Vec<u8> {
		let counter = self.cc.entry(pid).or_default();
		// Only a payload packet advances the counter; one without repeats the last.
		let cc = if payload {
			let cc = *counter;
			*counter = (cc + 1) & 0x0f;
			cc
		} else {
			counter.wrapping_sub(1) & 0x0f
		};
		let afc = (u8::from(adaptation) << 1) | u8::from(payload);
		vec![
			0x47,
			(u8::from(pusi) << 6) | (pid >> 8) as u8,
			pid as u8,
			(afc << 4) | cc,
		]
	}

	fn push(&mut self, mut pkt: Vec<u8>) {
		pkt.resize(188, 0xff);
		self.out.extend(pkt);
	}

	fn pcr(&mut self, ticks: u64, flag: bool) {
		let (base, ext) = (ticks / 300, ticks % 300);
		let mut pkt = self.header(VIDEO, false, true, false);
		pkt.extend_from_slice(&[
			183,
			0x10 | if flag { 0x80 } else { 0 },
			(base >> 25) as u8,
			(base >> 17) as u8,
			(base >> 9) as u8,
			(base >> 1) as u8,
			((base as u8 & 1) << 7) | 0x7e | (ext >> 8) as u8,
			ext as u8,
		]);
		self.push(pkt);
	}

	fn last_packet(&mut self) -> &mut [u8] {
		let len = self.out.len();
		&mut self.out[len - 188..]
	}
}
fn at(count: u64, arrival: std::time::Instant) -> super::At {
	super::At { count, arrival }
}

/// Without a measured rate the clock falls back to arrival, read once per chunk. Jitter in
/// when chunks arrive does not accumulate past the PCR.
#[test]
fn arrival_jitter_does_not_accumulate_on_the_health_clock() {
	let mut health = super::Health::default();
	let start = std::time::Instant::now();
	health.advance(at(0, start));
	health.pcr_pid(Some(VIDEO));
	let mut feed = Feed::default();
	for i in 0..=30 {
		let ms = i * 50 + if i % 2 == 0 { 0 } else { 30 };
		feed.pcr(i * 50 * MS, false);
		health.packet(
			(&*feed.last_packet()).try_into().unwrap(),
			super::Continuation::Contiguous,
			at(i + 1, start + (std::time::Duration::from_millis(ms))),
		);
		health.flush();
	}
	assert_eq!(health.now(), Some(1_500 * MS));
	assert_eq!(health.errors.pids[&VIDEO].pcr_repetition_error, 0);
}
#[test]
fn discontinuity_without_pcr_does_not_hide_its_absence() {
	let start = std::time::Instant::now();
	let mut health = super::Health::default();
	health.advance(at(0, start));
	health.pcr_pid(Some(VIDEO));
	let mut feed = Feed::default();
	let mut flag = feed.header(VIDEO, false, true, false);
	flag.extend_from_slice(&[183, 0x80]);
	feed.push(flag);
	for (count, ms) in [50, 100, 150, 201].into_iter().enumerate() {
		health.packet(
			(&*feed.last_packet()).try_into().unwrap(),
			super::Continuation::Broken,
			at(count as u64 + 1, start + (std::time::Duration::from_millis(ms))),
		);
		health.flush();
	}
	assert_eq!(
		health.errors.pids.get(&VIDEO).map_or(0, |pid| pid.pcr_repetition_error),
		1
	);
}
#[test]
fn a_held_packet_is_graded_only_when_consumed() {
	let mut sync = super::Sync::default();
	let mut errors = super::Errors::default();
	let good = [0x47; 188];
	for _ in 0..super::SYNC_ACQUIRED {
		sync.routed(&good, 0, &mut errors);
		sync.drained(&good, 188, &mut errors);
	}
	let bad = [0; 188];
	sync.drained(&bad, 0, &mut errors);
	assert_eq!(errors.sync_byte_error, 0);
	sync.drained(&bad, 188, &mut errors);
	assert_eq!(errors.sync_byte_error, 1);
}

#[test]
fn adaptation_only_repeats_the_counter_without_advancing_it() {
	let mut mux = super::Multiplex::default();
	let mut clock: crate::TsPacket = crate::pcr_packet(42, 27).unwrap().try_into().unwrap();
	for cc in [14, 14, 15, 15] {
		clock[3] = 0x20 | cc;
		mux.packet(&clock);
	}
	clock[3] = 0x10;
	mux.packet(&clock);
	assert_eq!(mux.errors().totals().continuity_count_error, 1);
}
