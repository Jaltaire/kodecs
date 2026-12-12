use std::collections::HashMap;

use super::*;

/// A unit of `count` packets on PID `pid`.
fn unit(pid: u8, count: usize) -> Vec<u8> {
	let mut packet = [0u8; crate::PACKET_SIZE];
	packet[0] = 0x47;
	packet[2] = pid;
	packet[3] = 0x10;
	packet.repeat(count)
}

fn timing(ms: u128) -> Timing {
	Timing {
		by: self::ms(ms),
		decode: self::ms(ms),
	}
}

fn ms(ms: u128) -> u128 {
	ms * 1_000_000
}

/// A PAT and a PMT on PID 100 of a packet each, the clock on PID 1.
fn set_psi(schedule: &mut Schedule) {
	schedule
		.set_psi(Psi {
			packets: [unit(0, 1), unit(100, 1)].concat(),
			flagged: None,
			clock: 1,
		})
		.unwrap();
}

/// 40 packets per slot, the clock packet included.
const RATE: u64 = 40 * PACKET;
/// A decoder buffer's reach past every window here, so the window bounds how far ahead a
/// unit goes.
const REACH: Duration = Duration::from_secs(1);
/// A video-like buffer: far more than a slot passes on, and a large decoder buffer.
const VIDEO: Buffer = Buffer {
	rate: 100_000_000,
	leak: None,
	size: Some(1_000_000),
	transport: 512,
	reach: REACH,
};

/// Every slot until the schedule is empty: (index, packets per PID, nulls).
fn drain(schedule: &mut Schedule) -> Vec<(u128, HashMap<u16, usize>, usize)> {
	let mut slots = Vec::new();
	while let Some(slot) = schedule.next(None).unwrap() {
		let mut per_pid = HashMap::new();
		for packet in slot.packets.as_chunks::<{ crate::PACKET_SIZE }>().0 {
			*per_pid.entry(pid(packet)).or_default() += 1;
		}
		slots.push((slot.index, per_pid, slot.nulls));
	}
	slots
}

/// Check actual wire positions against the receiver's transport buffer, clock included,
/// and count the packets' worth of payload PID 1 sent.
fn checked_transport(schedule: &mut Schedule, clock: u8) -> usize {
	let rate = schedule.rate().unwrap();
	let rx = schedule.buffers[&1].rate;
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let (mut fill, mut previous, mut sent) = (0.0f64, None::<f64>, 0);
	while let Some(mut slot) = schedule.next(None).unwrap() {
		sent += slot
			.packets
			.as_chunks::<{ crate::PACKET_SIZE }>()
			.0
			.iter()
			.filter(|packet| pid(*packet) == 1)
			.map(|packet| payload(packet).len())
			.sum::<usize>();
		for (position, packet) in slot
			.layout(packet(&unit(clock, 1)), 100, packet(&null))
			.0
			.chunks(188)
			.enumerate()
		{
			let at = packet_start(slot.pcr, rate as f64) + position as f64 * 1504.0 / rate as f64;
			if let Some(previous) = previous {
				fill = (fill - (at - previous) * rx as f64 / 8.0).max(0.0);
			}
			previous = Some(at);
			if pid(packet) == 1 {
				fill += 188.0;
			}
			assert!(fill <= 512.001, "PID1 transport buffer holds {fill} bytes");
		}
	}
	sent / PAYLOAD
}

/// Every packet laid until the schedule is empty, opening each slot with `clock` unless it
/// is clocked, with when its first byte goes out.
fn wire(schedule: &mut Schedule, clock: &[u8]) -> Vec<(f64, Vec<u8>)> {
	let rate = schedule.rate().unwrap() as f64;
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let mut out = Vec::new();
	while let Some(mut slot) = schedule.next(None).unwrap() {
		for (position, packet) in slot
			.layout(packet(clock), 100, packet(&null))
			.0
			.chunks(crate::PACKET_SIZE)
			.enumerate()
		{
			let at = packet_start(slot.pcr, rate) + position as f64 * 1504.0 / rate;
			out.push((at, packet.to_vec()));
		}
	}
	out
}

/// A placed picture five slots long, decoding a second out, shares the multiplex with a
/// unit due while it is still going out, rather than holding the rate until its last byte.
#[test]
fn a_placed_pes_yields_to_units_due_before_it_decodes() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(25));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_buffer(1, VIDEO).unwrap();
	let mut picture = unit(7, 200);
	picture[1] |= 0x40;
	schedule
		.push_placed(7, (ms(50), ms(1_000)), 0, picture, true, Vec::new())
		.unwrap();
	schedule.push(1, timing(100), unit(1, 30), true).unwrap();
	let slots = drain(&mut schedule);
	let last = slots
		.iter()
		.filter(|(_, pids, _)| pids.contains_key(&1))
		.map(|&(index, ..)| index)
		.max();
	assert!(
		last.is_some_and(|last| last <= slot(ms(100))),
		"the unit due at 100 ms goes out by slot {last:?}"
	);
	let sent: usize = slots.iter().filter_map(|(_, pids, _)| pids.get(&7)).sum();
	assert_eq!(sent, 200);
}

/// Tables leading a placed picture that decodes a second out go out by its placement, so
/// the tables leading a unit due sooner, which ride the same lane after them, are not held
/// past that unit's deadline.
#[test]
fn tables_leading_a_placed_pes_go_out_by_its_placement() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(25));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_tables(100);
	set_psi(&mut schedule);
	schedule.set_clock(1);
	schedule.set_buffer(1, VIDEO).unwrap();
	let tables = || Tables {
		rate: Some(RATE),
		added: Vec::new(),
	};
	let mut picture = unit(7, 200);
	picture[1] |= 0x40;
	schedule.lead(tables());
	schedule
		.push_placed(7, (ms(50), ms(1_000)), 0, picture, true, Vec::new())
		.unwrap();
	schedule.lead(tables());
	schedule.push(1, timing(100), unit(1, 30), true).unwrap();
	let slots = drain(&mut schedule);
	let last = slots
		.iter()
		.filter(|(_, pids, _)| pids.contains_key(&1))
		.map(|&(index, ..)| index)
		.max();
	assert!(
		last.is_some_and(|last| last <= slot(ms(100))),
		"the unit due at 100 ms goes out by slot {last:?}"
	);
	// The copies leading the units and the grid's while the picture is queued, each period
	// one and none while another is in Bsys.
	let tables: usize = slots.iter().filter_map(|(_, pids, _)| pids.get(&100)).sum();
	assert_eq!(tables, 3);
}

/// After a long silence, media keeps its send-ahead instead of riding the old clock.
#[test]
fn resumed_media_keeps_its_send_ahead() {
	for rate in [None, Some(RATE)] {
		for window in [Duration::ZERO, Duration::from_millis(500)] {
			let mut schedule = Schedule::<()>::new(window);
			schedule.set_rate(rate).unwrap();
			schedule.set_buffer(1, VIDEO).unwrap();
			for time in [1_000, 7_000] {
				schedule.push(1, timing(time), unit(1, 1), true).unwrap();
			}
			let mut sent = Vec::new();
			while let Some(slot) = schedule.next(None).unwrap() {
				if !slot.packets.is_empty() {
					sent.push(slot.index);
				}
			}
			assert_eq!(sent.len(), 2);
			assert!(sent[1] >= slot(ms(7_000)).saturating_sub(ahead(Some(&VIDEO), slot(window.as_nanos()))));
		}
	}
}

/// Advancing the known source horizon through silence skips slots without a delivery marker.
#[test]
fn a_source_stall_flags_only_skipped_slots() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		schedule.push(1, timing(1_000), unit(1, 1), true).unwrap();
		let mut slots = Vec::new();
		while let Some(slot) = schedule.next(None).unwrap() {
			slots.push((slot.index, slot.discontinuity));
		}
		for horizon in [1_500, 7_000, 13_000] {
			while let Some(slot) = schedule.next(Some(slot(ms(horizon)))).unwrap() {
				slots.push((slot.index, slot.discontinuity));
			}
		}
		assert!(!slots[0].1);
		for pair in slots.windows(2) {
			assert_eq!(pair[1].1, pair[1].0 > pair[0].0 + 1);
		}
		assert_eq!(slots.iter().filter(|slot| slot.1).count(), 2);
	}
}

/// A long silence ahead of a placed unit flags the PCR its clock jumps to, though the tables
/// leading the unit release slots before it.
#[test]
fn a_stall_flags_the_jump_to_the_tables_leading_a_placed_unit() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		schedule.set_tables(100);
		set_psi(&mut schedule);
		schedule.set_clock(1);
		let tables = || Tables {
			rate,
			added: Vec::new(),
		};
		let mut slots = Vec::new();
		for place in [ms(1_000), ms(10_000)] {
			schedule.lead(tables());
			schedule
				.push_placed(7, (place, place), 0, unit(7, 1), true, Vec::new())
				.unwrap();
			while let Some(slot) = schedule.next(None).unwrap() {
				slots.push((slot.index, slot.discontinuity));
			}
		}
		let flagged: Vec<u128> = slots
			.iter()
			.filter(|(_, flag)| *flag)
			.map(|&(index, _)| index)
			.collect();
		let jumps: Vec<u128> = slots
			.windows(2)
			.filter(|pair| pair[1].0 > pair[0].0 + 1)
			.map(|pair| pair[1].0)
			.collect();
		assert_eq!(flagged, jumps, "rate {rate:?}");
	}
}

/// A timeline that opens holds a placed unit until a PCR interval has followed its first
/// tables, while the unit they lead goes out where it would have without the opening, padded
/// or not.
#[test]
fn an_opening_holds_placed_units_for_a_pcr_interval() {
	for rate in [None, Some(RATE)] {
		let first = |open: bool| {
			let mut schedule = Schedule::<()>::new(Duration::ZERO);
			schedule.set_rate(rate).unwrap();
			schedule.set_tables(100);
			set_psi(&mut schedule);
			schedule.set_clock(1);
			schedule.set_buffer(1, VIDEO).unwrap();
			if open {
				schedule.open();
			}
			assert_eq!(schedule.clocking(), open);
			let mut section = unit(7, 1);
			section[1] |= 0x40;
			schedule.push_placed(7, (0, 0), 1, section, false, Vec::new()).unwrap();
			schedule.lead(Tables { rate, added: vec![1] });
			schedule.push(1, timing(10), unit(1, 3), true).unwrap();
			let slots = drain(&mut schedule);
			assert!(!schedule.clocking());
			let on = |pid: u16| {
				slots
					.iter()
					.find(|(_, pids, _)| pids.contains_key(&pid))
					.map(|&(index, ..)| index)
			};
			(on(100).unwrap(), on(1).unwrap(), on(7).unwrap())
		};
		let (tables, media, placed) = first(true);
		assert_eq!(placed, tables + OPENING, "{rate:?}");
		let (_, before, early) = first(false);
		assert_eq!(media, before, "{rate:?}: the media keeps its slot");
		assert!(early < placed, "{rate:?}: without the opening it goes in slot {early}");
	}
}

/// Packets held for the opening's clock go out once its PCR interval is, without holding
/// back the unit they were muxed ahead of, padded or not.
#[test]
fn clocked_packets_follow_the_opening_without_the_media() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		schedule.set_tables(100);
		set_psi(&mut schedule);
		schedule.set_clock(1);
		schedule.set_buffer(1, VIDEO).unwrap();
		schedule.set_buffer(0x11, Buffer::SYSTEM).unwrap();
		schedule.open();
		schedule.push_clocked(unit(0x11, 1)).unwrap();
		schedule.lead(Tables { rate, added: vec![1] });
		schedule.push(1, timing(10), unit(1, 3), true).unwrap();
		assert!(schedule.clocking());
		let slots = drain(&mut schedule);
		assert!(!schedule.clocking());
		let on = |pid: u16| {
			slots
				.iter()
				.find(|(_, pids, _)| pids.contains_key(&pid))
				.map(|&(index, ..)| index)
		};
		assert_eq!((on(100), on(1)), (Some(0), Some(0)), "{rate:?}");
		assert_eq!(on(0x11), Some(OPENING), "{rate:?}");
	}
}

/// A gap after the first frames skips no slot of the opening's PCR interval, so packets held
/// for it go out after consecutive PCRs rather than after a jump the reader cannot measure,
/// padded or not. Until they do, SI muxed after them is held behind them.
#[test]
fn clocked_packets_follow_the_opening_across_a_gap() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		schedule.set_tables(100);
		set_psi(&mut schedule);
		schedule.set_clock(1);
		schedule.set_buffer(1, VIDEO).unwrap();
		schedule.set_buffer(0x11, Buffer::SYSTEM).unwrap();
		schedule.open();
		schedule.push_clocked(unit(0x11, 1)).unwrap();
		schedule.lead(Tables { rate, added: vec![1] });
		schedule.push(1, timing(10), unit(1, 1), true).unwrap();
		// The next frame is ten seconds out, far past a skip.
		let known = Some(400);
		let mut indexes = Vec::new();
		let mut held = None;
		while let Some(slot) = schedule.next(known).unwrap() {
			indexes.push(slot.index);
			if slot
				.packets
				.as_chunks::<{ crate::PACKET_SIZE }>()
				.0
				.iter()
				.any(|packet| pid(packet) == 0x11)
			{
				held = Some(slot.index);
				break;
			}
			// SI muxed now goes behind what is held for the same PID, never ahead of it.
			assert!(schedule.clocking(), "{rate:?}: after slot {}", slot.index);
		}
		assert_eq!(held, Some(OPENING), "{rate:?}: slots {indexes:?}");
		assert_eq!(indexes, (0..=OPENING).collect::<Vec<_>>(), "{rate:?}");
		assert!(!schedule.clocking());
	}
}

/// A PAT and a PMT on PID 100 of `count` packets, each packet marked `mark`.
fn marked_tables(mark: u8, count: usize) -> Vec<u8> {
	let mut packets = [unit(0, 1), unit(100, count)].concat();
	for packet in packets.as_chunks_mut::<{ crate::PACKET_SIZE }>().0 {
		packet[4] = mark;
	}
	packets
}

/// The mark of each table packet laid in `slot`.
fn table_marks(slot: &Slot) -> Vec<u8> {
	slot.packets
		.as_chunks::<{ crate::PACKET_SIZE }>()
		.0
		.iter()
		.filter(|packet| matches!(pid(*packet), 0 | 100))
		.map(|packet| packet[4])
		.collect()
}

/// Each copy of the tables lays them as they stand when it begins: a change reaches every
/// copy still to begin, and never one already on its way, which goes out whole as it began.
#[test]
fn the_tables_lay_as_they_stand_when_they_begin() {
	let mut schedule = Schedule::<()>::new(Duration::from_secs(1));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_tables(100);
	schedule.set_clock(1);
	schedule.set_buffer(1, VIDEO).unwrap();
	let psi = |mark: u8| Psi {
		packets: marked_tables(mark, 12),
		flagged: None,
		clock: 1,
	};
	schedule.set_psi(psi(1)).unwrap();
	for ms in [500, 600] {
		schedule.lead(Tables {
			rate: Some(RATE),
			added: Vec::new(),
		});
		schedule.push(1, timing(ms), unit(1, 1), true).unwrap();
	}
	schedule.set_psi(psi(2)).unwrap();
	let mut marks = Vec::new();
	let mut begun = 0;
	while let Some(slot) = schedule.next(None).unwrap() {
		marks.extend(table_marks(&slot));
		begun += slot.begun;
		// Too large for Bsys to take at once, the first copy spans slots.
		if begun == 1 && slot.tables == 0 {
			schedule.set_psi(psi(3)).unwrap();
		}
	}
	assert_eq!(begun, 2);
	assert_eq!(marks, [[2; 13], [3; 13]].concat());
}

/// Under a mux rate, the grid's repeats never cost a deadline: every export that keeps its
/// deadlines without them keeps them with them, however short the send-ahead, large or
/// revised the tables, frequent the copies the media leads, or changed the rate.
#[test]
fn repeats_cost_no_deadline() {
	const AUDIO: Buffer = Buffer {
		rate: 2_000_000,
		leak: None,
		size: Some(3_584),
		transport: 512,
		reach: Duration::from_millis(40),
	};
	// Audio of a packet every 20 or 10 ms, or all-keyframe video at 25 fps of 8, 20 or 60
	// packets a frame, the last near the rate.
	let media = [
		(AUDIO, 20, 1),
		(AUDIO, 10, 1),
		(VIDEO, 40, 8),
		(VIDEO, 40, 20),
		(VIDEO, 40, 60),
	];
	// The media leads a copy every 500 ms, at keyframes every 200 ms, at a keyframe 40 ms
	// after each 500 ms copy, every 40 ms, or with every frame.
	let cadences: [fn(u128) -> bool; 5] = [
		|ms| ms % 500 == 0,
		|ms| ms % 200 == 0,
		|ms| ms % 500 == 0 || ms % 500 == 40,
		|ms| ms % 40 == 0,
		|_| true,
	];
	// Every 515 ms from 1 s, each landing elsewhere in its repeat period, the tables stay as
	// they are, swap with a PMT of 12, 8 or 1 packets, or the rate doubles and halves.
	#[derive(Clone, Copy, Debug)]
	enum Change {
		None,
		Resize(usize),
		Rate,
	}
	let changes = [
		Change::None,
		Change::Resize(12),
		Change::Resize(8),
		Change::Resize(1),
		Change::Rate,
	];
	struct Case {
		delay: Duration,
		count: usize,
		media: (Buffer, u128, usize),
		cadence: usize,
		change: Change,
	}
	// The error a run ends with, if any, and the PAT packets it laid.
	let run = |case: &Case, grid: bool| {
		let (buffer, step, size) = case.media;
		let mut schedule = Schedule::<()>::new(case.delay);
		schedule.grid = grid;
		schedule.set_rate(Some(RATE)).unwrap();
		schedule.set_tables(100);
		schedule.set_clock(1);
		schedule.set_buffer(1, buffer).unwrap();
		let psi = |mark: u8, count: usize| Psi {
			packets: marked_tables(mark, count),
			flagged: None,
			clock: 1,
		};
		schedule.set_psi(psi(1, case.count)).unwrap();
		let (mut mark, mut rate, mut pats) = (1, RATE, 0);
		for ms in (0..5_000).step_by(step as usize) {
			let changed = ms >= 1_000 && (ms - 1_000) % 515 < step;
			if changed {
				mark += 1;
				match case.change {
					Change::None => {}
					Change::Resize(to) => {
						let count = if mark % 2 == 0 { to } else { case.count };
						schedule.set_psi(psi(mark, count)).unwrap();
					}
					Change::Rate => rate = if rate == RATE { 2 * RATE } else { RATE },
				}
			}
			if cadences[case.cadence](ms) || changed {
				schedule.lead(Tables {
					rate: Some(rate),
					added: Vec::new(),
				});
			}
			schedule.push(1, timing(ms), unit(1, size), true).unwrap();
			loop {
				match schedule.next(Some(slot(self::ms(ms)))) {
					Ok(Some(slot)) => {
						let packets = slot.packets.as_chunks::<{ crate::PACKET_SIZE }>().0;
						pats += packets.iter().filter(|packet| pid(*packet) == 0).count();
					}
					Ok(None) => break,
					Err(err) => return (Some(err.to_string()), pats),
				}
			}
		}
		(None, pats)
	};
	let mut cases = Vec::new();
	for delay in [Duration::ZERO, Duration::from_millis(40), Duration::from_secs(1)] {
		for count in [1, 2, 3, 6] {
			for media in media {
				for cadence in 0..cadences.len() {
					cases.extend(changes.map(|change| Case {
						delay,
						count,
						media,
						cadence,
						change,
					}));
				}
			}
		}
	}
	let mut failed = Vec::new();
	for case in &cases {
		let (without, _) = run(case, false);
		let (with, pats) = run(case, true);
		let codex = case.media.2 == 8 && case.count == 1 && case.cadence == 3 && matches!(case.change, Change::None);
		let name = || {
			let (_, step, _) = case.media;
			format!(
				"{:?}, a {}-packet PMT, a frame every {step} ms, cadence {}, {:?}",
				case.delay, case.count, case.cadence, case.change
			)
		};
		// The video leading a copy with each frame at 25 fps completes without them.
		assert!(!codex || without.is_none(), "{}: {without:?}", name());
		// Ten copies are the media's; the tables also repeat on the grid.
		if with.is_none() && case.count == 1 && case.cadence == 0 && matches!(case.change, Change::None) {
			assert!(pats > 40, "{}: {pats} PATs", name());
		}
		if let (None, Some(err)) = (without, with) {
			failed.push(format!("{}: {err}", name()));
		}
	}
	assert!(failed.is_empty(), "{failed:#?}");
}

/// The slots a copy of a PAT and a `count`-packet PMT stays in Bsys under a mux `rate`, at
/// its Rsys floor, which a copy due meanwhile adds nothing to.
fn padded_drain(rate: Option<u64>, count: usize) -> u128 {
	let drain = ((1 + count) * crate::PACKET_SIZE) as u128 * 8 * 1_000_000_000 / system_rate(0);
	rate.map_or(0, |_| drain.div_ceil(PCR_INTERVAL.as_nanos()))
}

/// With the clock running, the grid repeats the tables in force each [`TABLE_REPEAT`]
/// between the copies the media leads, and only while media is still to go out, whether
/// drained to the source's horizon or to the end, as at a switch. A PMT spanning several
/// packets repeats too, padded or not, well inside TR 101 290's 500 ms.
#[test]
fn the_grid_repeats_the_tables_while_media_flows() {
	let horizons = [None, Some(slot(ms(4_000)))];
	for (rate, known, count) in [None, Some(RATE)]
		.into_iter()
		.flat_map(|rate| horizons.map(|known| (rate, known)))
		.flat_map(|(rate, known)| [1, 2, 6].map(|count| (rate, known, count)))
	{
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		schedule.set_tables(100);
		schedule.set_clock(1);
		schedule.set_buffer(1, VIDEO).unwrap();
		schedule
			.set_psi(Psi {
				packets: marked_tables(1, count),
				flagged: None,
				clock: 1,
			})
			.unwrap();
		for ms in (0..2_000).step_by(40) {
			if ms % 1_000 == 0 {
				schedule.lead(Tables {
					rate,
					added: Vec::new(),
				});
			}
			schedule.push(1, timing(ms), unit(1, 1), ms % 1_000 == 0).unwrap();
		}
		let mut pats = Vec::new();
		let mut last = 0;
		while let Some(slot) = schedule.next(known).unwrap() {
			let packets = slot.packets.as_chunks::<{ crate::PACKET_SIZE }>().0;
			if packets.iter().any(|packet| pid(packet) == 0) {
				pats.push(slot.index);
			}
			if packets.iter().any(|packet| pid(packet) == 1) {
				last = slot.index;
			}
		}
		assert!(
			pats.len() > 2,
			"{rate:?} {known:?} {count}: the grid repeats the tables"
		);
		for pair in pats.windows(2) {
			let apart = pair[1] - pair[0];
			assert!(
				apart <= REPEAT_SLOTS + padded_drain(rate, count),
				"{rate:?} {known:?} {count}: tables {pair:?} slots apart"
			);
			assert!(
				apart * PCR_INTERVAL.as_nanos() < Duration::from_millis(500).as_nanos(),
				"{rate:?} {known:?} {count}: past TR 101 290's limit"
			);
		}
		assert!(
			*pats.last().unwrap() <= last,
			"{rate:?} {known:?} {count}: the clock runs on with no tables"
		);
	}
}

/// The packets of a three-packet SI section on PID 0x11, its first starting it.
fn si_section() -> Vec<u8> {
	let mut packets = unit(0x11, 3);
	packets[1] = 0x40;
	packets[4..13].copy_from_slice(&[0, 0x42, 0xf0, 0x20, 0, 1, 0xc1, 0, 0]);
	packets
}

/// Video going out a second ahead of its decode time, then audio alone going out barely
/// ahead, each leading a copy of an SI table of a 1 s limit every 500 ms of media time:
/// the grid fills the gap the change of send-ahead leaves on the wire, and the sections on
/// the PID never interleave.
#[test]
fn the_grid_repeats_si_across_a_send_ahead_spread() {
	const AUDIO: Buffer = Buffer {
		rate: 2_000_000,
		leak: None,
		size: Some(3_584),
		transport: 512,
		reach: Duration::from_millis(40),
	};
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::from_secs(2));
		schedule.set_rate(rate).unwrap();
		schedule.set_tables(100);
		schedule.set_clock(1);
		schedule.set_buffer(1, VIDEO).unwrap();
		schedule.set_buffer(2, AUDIO).unwrap();
		schedule.set_buffer(0x11, Buffer::SYSTEM).unwrap();
		set_psi(&mut schedule);
		schedule
			.set_si(
				(0x11, 0x42),
				Si {
					packets: si_section(),
					period: Duration::from_millis(500),
				},
			)
			.unwrap();
		schedule.lead(Tables {
			rate,
			added: Vec::new(),
		});
		for ms in (0..6_000).step_by(40) {
			let (pid, media) = if ms < 2_000 { (1, unit(1, 2)) } else { (2, unit(2, 1)) };
			let packets = match ms % 500 < 40 {
				true => [si_section(), media].concat(),
				false => media,
			};
			schedule.push(pid, timing(ms), packets, ms == 0).unwrap();
		}
		let (mut copies, mut last, mut open) = (Vec::new(), 0, 0);
		while let Some(slot) = schedule.next(None).unwrap() {
			for packet in slot.packets.as_chunks::<{ crate::PACKET_SIZE }>().0 {
				match pid(packet) {
					0x11 if packet[1] & 0x40 != 0 => {
						assert_eq!(open, 0, "{rate:?}: a section begins inside another");
						copies.push(slot.index);
						open = 2;
					}
					0x11 => {
						assert!(open > 0, "{rate:?}: a section continues none");
						open -= 1;
					}
					2 => last = slot.index,
					_ => {}
				}
			}
		}
		let audio = copies.iter().filter(|&&index| index > slot(ms(1_000))).count();
		assert!(audio > 4, "{rate:?}: the SI repeats while the audio flows");
		copies.push(last);
		for pair in copies.windows(2) {
			assert!(
				(pair[1] - pair[0]) * PCR_INTERVAL.as_nanos() < ms(1_000),
				"{rate:?}: SI {pair:?} slots apart, past its 1 s limit"
			);
		}
	}
}

/// A revision muxed with audio going out barely ahead, after the copy before it went out far
/// ahead with video, of either of the table's two sub-tables: the grid repeats the version in
/// force across the gap, and never the revision ahead of its media or the old version after it.
#[test]
fn the_grid_repeats_si_in_force_across_a_revision() {
	const AUDIO: Buffer = Buffer {
		rate: 2_000_000,
		leak: None,
		size: Some(3_584),
		transport: 512,
		reach: Duration::from_millis(40),
	};
	const REVISED: u128 = 2_960;
	for (rate, sub) in [None, Some(RATE)]
		.into_iter()
		.flat_map(|rate| [0, 1].map(|sub| (rate, sub)))
	{
		// Two sub-tables (extensions 1 and 0x201), the revision bumping `sub`'s version.
		let section = |revised: bool| {
			let mut packets = [si_section(), si_section()].concat();
			packets[crate::PACKET_SIZE * 3 + 8] = 2;
			packets[crate::PACKET_SIZE * 3 * sub + 10] |= u8::from(revised) << 1;
			packets
		};
		let si = |revised: bool| Si {
			packets: section(revised),
			period: Duration::from_millis(500),
		};
		let mut schedule = Schedule::<()>::new(Duration::from_secs(2));
		schedule.set_rate(rate).unwrap();
		schedule.set_tables(100);
		schedule.set_clock(1);
		schedule.set_buffer(1, VIDEO).unwrap();
		schedule.set_buffer(2, AUDIO).unwrap();
		schedule.set_buffer(0x11, Buffer::SYSTEM).unwrap();
		set_psi(&mut schedule);
		schedule.set_si((0x11, 0x42), si(false)).unwrap();
		schedule.lead(Tables {
			rate,
			added: Vec::new(),
		});
		for ms in (0..6_000).step_by(40) {
			let (on, media) = if ms < 2_000 { (1, unit(1, 2)) } else { (2, unit(2, 1)) };
			let packets = match ms % 500 < 40 || ms == REVISED {
				true => {
					schedule.set_si((0x11, 0x42), si(ms >= REVISED)).unwrap();
					[section(ms >= REVISED), media].concat()
				}
				false => media,
			};
			schedule.push(on, timing(ms), packets, ms == 0).unwrap();
		}
		let (mut copies, mut last, mut revised) = (Vec::new(), 0, None);
		while let Some(slot) = schedule.next(None).unwrap() {
			for packet in slot.packets.as_chunks::<{ crate::PACKET_SIZE }>().0 {
				match pid(packet) {
					0x11 if packet[1] & 0x40 != 0 => {
						if usize::from(packet[8] / 2) == sub {
							let new = packet[10] & 0x02 != 0;
							assert!(
								new || revised.is_none(),
								"{rate:?} {sub}: the old version follows the revision"
							);
							if new && revised.is_none() {
								revised = Some(slot.index);
							}
						}
						if packet[8] == 0 {
							copies.push(slot.index);
						}
					}
					2 => last = slot.index,
					_ => {}
				}
			}
		}
		assert!(
			revised.is_some_and(|index| index >= slot(ms(REVISED - 40))),
			"{rate:?} {sub}: the revision goes out in slot {revised:?}, ahead of its media"
		);
		copies.push(last);
		for pair in copies.windows(2) {
			assert!(
				(pair[1] - pair[0]) * PCR_INTERVAL.as_nanos() < ms(1_000),
				"{rate:?} {sub}: SI {pair:?} slots apart, past its 1 s limit"
			);
		}
	}
}

/// Dropping the break flag once the flagged copy is on its way, as the export does, is no
/// revision: the grid repeats the tables from the next period.
#[test]
fn the_grid_repeats_on_after_the_flagged_copy() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_tables(100);
	schedule.set_clock(1);
	schedule.set_buffer(1, VIDEO).unwrap();
	let psi = |flagged: bool| Psi {
		packets: marked_tables(1, 1),
		flagged: flagged.then(|| marked_tables(2, 1)),
		clock: 1,
	};
	schedule.set_psi(psi(true)).unwrap();
	for ms in (0..2_000).step_by(40) {
		if ms % 1_000 == 0 {
			schedule.lead(Tables {
				rate: Some(RATE),
				added: Vec::new(),
			});
		}
		schedule.push(1, timing(ms), unit(1, 1), ms % 1_000 == 0).unwrap();
	}
	let mut pats = Vec::new();
	while let Some(slot) = schedule.next(Some(slot(ms(4_000)))).unwrap() {
		if slot.begun > 0 && pats.is_empty() {
			schedule.set_psi(psi(false)).unwrap();
		}
		let packets = slot.packets.as_chunks::<{ crate::PACKET_SIZE }>().0;
		if packets.iter().any(|packet| pid(packet) == 0) {
			pats.push(slot.index);
		}
	}
	assert!(pats.len() > 2, "the grid repeats the tables");
	for pair in pats.windows(2) {
		assert!(
			pair[1] - pair[0] <= REPEAT_SLOTS + padded_drain(Some(RATE), 1),
			"tables {pair:?} slots apart"
		);
	}
}

/// Unpadded, no copy of the tables interrupts another part-way through a section: the grid's
/// repeats and the copies the media leads lay each PMT whole before the next begins, however
/// they share the slots, whatever the send-ahead window, and with a frame falling due late.
#[test]
fn no_copy_interrupts_another_unpadded() {
	let every: Vec<u128> = (0..2_000).step_by(40).collect();
	let late: Vec<u128> = [0, 40, 50].into_iter().chain((80..2_000).step_by(40)).collect();
	let leads = [
		every.clone(),
		vec![0, 1_000, 1_040],
		vec![0, 40, 50, 1_000],
		vec![0, 120, 130, 140],
	];
	let mut cases = Vec::new();
	for window in [0, 100, 500, 1_000] {
		for count in [2, 6, 11, 20, 60] {
			for frames in [&every, &late] {
				cases.extend(leads.iter().map(|leads| (window, count, frames, leads)));
			}
		}
	}
	for (window, count, frames, leads) in cases {
		let mut schedule = Schedule::<()>::new(Duration::from_millis(window));
		schedule.set_tables(100);
		schedule.set_clock(1);
		schedule.set_buffer(1, VIDEO).unwrap();
		// Each PMT packet carries its place in the section.
		let mut packets = marked_tables(1, count);
		for (n, packet) in packets
			.as_chunks_mut::<{ crate::PACKET_SIZE }>()
			.0
			.iter_mut()
			.enumerate()
		{
			packet[5] = n.saturating_sub(1) as u8;
		}
		schedule
			.set_psi(Psi {
				packets,
				flagged: None,
				clock: 1,
			})
			.unwrap();
		for &ms in frames {
			if leads.contains(&ms) {
				schedule.lead(Tables {
					rate: None,
					added: Vec::new(),
				});
			}
			schedule.push(1, timing(ms), unit(1, 1), ms % 1_000 == 0).unwrap();
		}
		let mut places = Vec::new();
		while let Some(slot) = schedule.next(Some(slot(ms(4_000)))).unwrap() {
			let packets = slot.packets.as_chunks::<{ crate::PACKET_SIZE }>().0;
			places.extend(
				packets
					.iter()
					.filter(|packet| pid(*packet) == 100)
					.map(|packet| packet[5]),
			);
		}
		assert!(places.len() > count, "{window} {count} {leads:?}: the tables repeat");
		let interrupted = places
			.iter()
			.enumerate()
			.position(|(n, &place)| usize::from(place) != n % count);
		assert_eq!(interrupted, None, "{window} {count} {leads:?}: {places:?}");
	}
}

/// Unpadded, a slot lays each version of the tables once, however many copies the media and
/// the grid queue for it, since it lays them back to back; a revision still goes out, and
/// the tables keep repeating.
#[test]
fn a_slot_lays_each_version_once_unpadded() {
	for window in [0, 100, 1_000] {
		let mut schedule = Schedule::<()>::new(Duration::from_millis(window));
		schedule.set_tables(100);
		schedule.set_clock(1);
		schedule.set_buffer(1, VIDEO).unwrap();
		let psi = |mark: u8| Psi {
			packets: marked_tables(mark, 1),
			flagged: None,
			clock: 1,
		};
		schedule.set_psi(psi(1)).unwrap();
		let (mut versions, mut periods, mut media) = (Vec::new(), Vec::new(), 0);
		let mut lay = |schedule: &mut Schedule, horizon: u128| {
			while let Some(slot) = schedule.next(Some(slot(ms(horizon)))).unwrap() {
				let mut marks = table_marks(&slot);
				let laid = marks.len();
				marks.dedup();
				assert_eq!(
					laid,
					2 * marks.len(),
					"{window} ms, slot {}: {:?}",
					slot.index,
					table_marks(&slot)
				);
				if !marks.is_empty() {
					periods.push(slot.index / REPEAT_SLOTS);
				}
				if slot
					.packets
					.as_chunks::<{ crate::PACKET_SIZE }>()
					.0
					.iter()
					.any(|packet| pid(packet) == 1)
				{
					media = slot.index / REPEAT_SLOTS;
				}
				versions.extend(marks);
			}
		};
		// A frame every 10 ms, each leading a copy, and a revision at 1 s.
		for ms in (0..2_000).step_by(10) {
			if ms == 1_000 {
				schedule.set_psi(psi(2)).unwrap();
			}
			schedule.lead(Tables {
				rate: None,
				added: Vec::new(),
			});
			schedule.push(1, timing(ms), unit(1, 1), ms % 1_000 == 0).unwrap();
			lay(&mut schedule, ms);
		}
		lay(&mut schedule, 4_000);
		// While the media flows, every repeat period still carries a copy.
		periods.dedup();
		assert_eq!(periods, (0..=media).collect::<Vec<_>>(), "{window} ms");
		assert!(
			versions.contains(&1) && versions.contains(&2),
			"{window} ms: {versions:?}"
		);
	}
}

/// Only the first copy of the tables to go out after a switch flags the break.
#[test]
fn only_the_first_tables_flag_the_break() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		schedule.set_tables(100);
		schedule.set_clock(1);
		schedule.set_buffer(1, VIDEO).unwrap();
		schedule
			.set_psi(Psi {
				packets: marked_tables(1, 1),
				flagged: Some(marked_tables(2, 1)),
				clock: 1,
			})
			.unwrap();
		for ms in [10, 20] {
			schedule.lead(Tables {
				rate,
				added: Vec::new(),
			});
			schedule.push(1, timing(ms), unit(1, 1), true).unwrap();
		}
		let mut marks = Vec::new();
		while let Some(slot) = schedule.next(None).unwrap() {
			marks.extend(table_marks(&slot));
		}
		assert_eq!(marks, [2, 2, 1, 1], "{rate:?}");
	}
}

/// Packets held for the opening that take more than one slot to go out keep SI muxed after
/// them held behind them until the last has, padded or not.
#[test]
fn clocked_packets_stay_ahead_until_they_finish() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		schedule.set_tables(100);
		set_psi(&mut schedule);
		schedule.set_clock(1);
		schedule.set_buffer(1, VIDEO).unwrap();
		schedule.set_buffer(0x11, Buffer::SYSTEM).unwrap();
		schedule.open();
		schedule.push_clocked(unit(0x11, 100)).unwrap();
		schedule.lead(Tables { rate, added: vec![1] });
		schedule.push(1, timing(10), unit(1, 3), true).unwrap();
		let mut sent = 0;
		let mut slots = Vec::new();
		while let Some(slot) = schedule.next(None).unwrap() {
			let packets = slot.packets.as_chunks::<{ crate::PACKET_SIZE }>().0;
			let held = packets.iter().filter(|&packet| pid(packet) == 0x11).count();
			if held > 0 {
				slots.push(slot.index);
			}
			sent += held;
			if sent < 100 {
				assert!(
					schedule.clocking(),
					"{rate:?}: {sent} of 100 out by slot {}",
					slot.index
				);
			}
		}
		assert_eq!(sent, 100, "{rate:?}");
		assert!(!schedule.clocking(), "{rate:?}");
		if rate.is_some() {
			assert!(slots.len() > 1, "the held packets span slots {slots:?}");
		}
	}
}

/// The pointer byte goes just before placement, so it cannot cost a section another packet.
#[test]
fn placed_first_byte_accounts_for_the_section_pointer() {
	for prefix in [0, 1] {
		let mut schedule = Schedule::<()>::new(Duration::from_millis(500));
		schedule.set_rate(Some(1_600_000)).unwrap();
		let mut packet = unit(7, 1);
		packet[1] |= 0x40;
		// A packet starts at 69 ms on this rate's lattice; each byte takes 5 us.
		let place = 69_000_000 + (4 + prefix as u128) * 5_000;
		schedule
			.push_placed(7, (place, place), prefix, packet, true, Vec::new())
			.unwrap();
		let wire = wire(&mut schedule, &unit(8, 1));
		let (start, _) = wire.iter().find(|(_, packet)| pid(packet) == 7).unwrap();
		let first = start * 1_000_000_000.0 + (4 + prefix) as f64 * 5_000.0;
		assert!(
			(first - place as f64).abs() < 0.5,
			"prefix {prefix}: first byte at {first} ns, expected {place} ns"
		);
	}
}

/// The peak fills in bytes of a transport buffer fed by `pids` on the wire at `rate` and
/// drained at `rx` b/s, and of the main buffer it passes their bytes on into, drained at
/// `out` b/s whenever it holds one. Each packet arrives over its time on the wire, and a
/// byte leaves the transport buffer once those ahead of it have, never before it arrives.
fn peaks(wire: &[(f64, Vec<u8>)], rate: u64, pids: &[u16], rx: f64, out: f64) -> (f64, f64) {
	let duration = 1504.0 / rate as f64;
	let (mut leave, mut empty) = (f64::MIN, f64::MIN);
	let (mut tb, mut main) = (0.0f64, 0.0f64);
	for (start, _) in wire.iter().filter(|(_, packet)| pids.contains(&pid(packet))) {
		let free = leave.max(*start);
		leave = (start + duration).max(free + 1504.0 / rx);
		tb = tb.max((leave - start - duration) * rx / 8.0);
		// The main buffer takes the bytes faster than it drains, so it peaks as the last leaves.
		empty = empty.max(free) + 1504.0 / out;
		main = main.max((empty - leave) * out / 8.0);
	}
	(tb, main)
}

/// TBsys and Bsys peaks in bytes: PIDs 0-3 and the PMT on PID 100, at Rxsys and Rsys.
fn system_peaks(wire: &[(f64, Vec<u8>)], rate: u64) -> (f64, f64) {
	peaks(wire, rate, &[0, 1, 2, 3, 100], 1_000_000.0, system_rate(rate) as f64)
}

/// Distinct tune-in tables keep their copies, in the order they were muxed, and still fit
/// TBsys and Bsys, which the PAT and PMT share.
#[test]
fn system_packets_are_paced_with_media_admission() {
	for pids in [3u8, 4, 8] {
		for count in [10, 100] {
			for rate in [25_000_000, 50_000_000, 100_000_000] {
				let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
				schedule.set_rate(Some(rate)).unwrap();
				schedule.set_clock(0x11);
				schedule.set_tables(100);
				for pid in 0x11..=0x10 + pids {
					schedule.set_buffer(u16::from(pid), VIDEO).unwrap();
					let (mut pat, mut pmt) = (unit(0, 1), unit(100, 1));
					(pat[4], pmt[4]) = (pid, pid);
					let packets = [pat, pmt, unit(pid, count)].concat();
					schedule.push(u16::from(pid), timing(1_000), packets, true).unwrap();
				}
				let wire = wire(&mut schedule, &unit(0x11, 1));
				let (tbsys, bsys) = system_peaks(&wire, rate);
				let at = format!("{pids} PIDs x {count} packets at {rate}");
				assert!(tbsys <= 512.001, "{at}: TBsys peak {tbsys:.0} B");
				assert!(bsys <= 1536.001, "{at}: Bsys peak {bsys:.0} B");
				for table in [0, 100] {
					let copies: Vec<u8> = wire
						.iter()
						.filter(|(_, packet)| pid(packet) == table)
						.map(|(_, packet)| packet[4])
						.collect();
					assert_eq!(copies, (0x11..=0x10 + pids).collect::<Vec<_>>(), "{at}: PID {table}");
				}
			}
		}
	}
}

/// Sections on a reserved system PID share TBsys and Bsys with the PAT and PMT.
#[test]
fn reserved_system_pids_share_tbsys_with_the_tables() {
	let rate = 25_000_000;
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_clock(7);
	schedule.set_buffer(7, VIDEO).unwrap();
	schedule.set_tables(100);
	schedule.set_buffer(1, Buffer::SYSTEM).unwrap();
	// A CAT muxed with the tables ahead of a keyframe, as the export writes them, then two
	// PAT and PMT pairs: ten packets, more than Bsys holds.
	let pair = [unit(0, 1), unit(100, 1)].concat();
	let packets = [unit(0, 1), unit(100, 2), unit(1, 3), pair.clone(), pair, unit(7, 1)].concat();
	schedule.push(7, timing(1_000), packets, true).unwrap();
	let wire = wire(&mut schedule, &unit(7, 1));
	let (tbsys, bsys) = system_peaks(&wire, rate);
	assert!(tbsys <= 512.001, "TBsys peak {tbsys:.0} B");
	assert!(bsys <= 1536.001, "Bsys peak {bsys:.0} B");
	let system: Vec<u16> = wire
		.iter()
		.map(|(_, packet)| pid(packet))
		.filter(|&pid| pid != 0x1fff && pid != 7)
		.collect();
	assert_eq!(system, [0, 100, 100, 1, 1, 1, 0, 100, 0, 100]);
}

/// A run of tables that TBsys alone would pass in one slot overflows Bsys, which drains
/// at only 80 kb/s at 25 Mb/s, so it spreads over several slots, every copy kept in order.
#[test]
fn a_burst_that_fits_tbsys_is_spread_for_bsys() {
	let rate = 25_000_000;
	let mut schedule = Schedule::<()>::new(Duration::from_millis(500));
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_clock(7);
	schedule.set_buffer(7, VIDEO).unwrap();
	schedule.set_tables(100);
	let mut packets = Vec::new();
	for copy in 0..8 {
		let (mut pat, mut pmt) = (unit(0, 1), unit(100, 1));
		(pat[4], pmt[4]) = (copy, copy);
		packets.extend([pat, pmt].concat());
	}
	packets.extend(unit(7, 1));
	schedule.push(7, timing(1_000), packets, true).unwrap();
	let wire = wire(&mut schedule, &unit(7, 1));
	let (tbsys, bsys) = system_peaks(&wire, rate);
	assert!(tbsys <= 512.001, "TBsys peak {tbsys:.0} B");
	assert!(bsys <= 1536.001, "Bsys peak {bsys:.0} B");
	let tables: Vec<(f64, u8)> = wire
		.iter()
		.filter(|(_, packet)| [0, 100].contains(&pid(packet)))
		.map(|(at, packet)| (*at, packet[4]))
		.collect();
	let copies: Vec<u8> = tables.iter().map(|&(_, copy)| copy).collect();
	assert_eq!(copies, (0..8).flat_map(|copy| [copy, copy]).collect::<Vec<_>>());
	// The sixteen packets take 24 ms through TBsys; Bsys needs 1,472 B drained at 10 kB/s.
	let span = tables.last().unwrap().0 - tables[0].0;
	assert!(span > 0.140, "the run spans {span:.3} s");
}

/// Bsys keeps the bytes it holds when the multiplex rate falls and Rsys with it, so tables
/// still to go wait for the slower drain rather than overflow it, and a table still reaching
/// Bsys as the rate falls already fits at the slower drain. The rate falls after each slot
/// in turn, between rates whose packet lattices start the next slot up to a packet early.
#[test]
fn bsys_keeps_its_bytes_across_a_rate_fall() {
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	for (from, to) in [
		(100_000_000, 25_000_000),
		(95_250_000, 25_000_000),
		(95_250_000, 2_000_000),
		(60_500_000, 50_000_000),
	] {
		bsys_across_falls(&null, from, to);
	}
}

fn bsys_across_falls(null: &[u8], from: u64, to: u64) {
	let mut full = false;
	for fall in 0.. {
		let mut schedule = Schedule::<()>::new(Duration::from_millis(500));
		schedule.set_rate(Some(from)).unwrap();
		schedule.set_clock(7);
		schedule.set_buffer(7, VIDEO).unwrap();
		schedule.set_tables(100);
		let mut packets = Vec::new();
		for copy in 0..12 {
			let (mut pat, mut pmt) = (unit(0, 1), unit(100, 1));
			(pat[4], pmt[4]) = (copy, copy);
			packets.extend([pat, pmt].concat());
		}
		packets.extend(unit(7, 1));
		schedule.push(7, timing(1_000), packets, true).unwrap();
		// Bsys in bytes at `at`, as each system packet's last byte reaches it. Each slot's
		// Rsys drains it from the slot's start, where the receiver reads the new rate off
		// the PCR.
		let (mut leave, mut at, mut level, mut drain, mut peak) = (f64::MIN, f64::MIN, 0.0f64, 0.0f64, 0.0f64);
		let mut slots = 0;
		while let Some(mut slot) = schedule.next(None).unwrap() {
			let rate = schedule.rate().unwrap();
			let rsys = system_rate(rate) as f64;
			let begin = packet_start(slot.pcr, rate as f64);
			if at < begin {
				level = (level - (begin - at) * drain / 8.0).max(0.0);
			} else {
				level += (at - begin) * (drain - rsys) / 8.0;
				peak = peak.max(level);
			}
			(at, drain) = (at.max(begin), rsys);
			for (position, packet) in slot
				.layout(packet(&unit(7, 1)), 100, packet(null))
				.0
				.chunks(crate::PACKET_SIZE)
				.enumerate()
			{
				if ![0, 100].contains(&pid(packet)) {
					continue;
				}
				let start = begin + position as f64 * 1504.0 / rate as f64;
				let free = leave.max(start);
				leave = (start + 1504.0 / rate as f64).max(free + 1504.0 / 1_000_000.0);
				level = (level - (free - at).max(0.0) * rsys / 8.0).max(0.0);
				level += 188.0 - (leave - free) * rsys / 8.0;
				peak = peak.max(level);
				at = leave;
			}
			if slots == fall {
				full |= level > 1_000.0;
				schedule.set_rate(Some(to)).unwrap();
			}
			slots += 1;
		}
		assert!(
			peak <= 1536.001,
			"{from} to {to} b/s after slot {fall}: Bsys peak {peak:.2} B"
		);
		if fall >= slots {
			break;
		}
	}
	assert!(full, "Bsys never held 1,000 B at a fall from {from} b/s");
}

/// A clock on the PMT's PID rides TBsys and goes on into Bsys, so the tables leave room in
/// both for every slot's clock packet.
#[test]
fn a_clock_on_the_pmt_pid_counts_in_tbsys_and_bsys() {
	let rate = 100_000_000;
	let mut schedule = Schedule::<()>::new(Duration::from_millis(500));
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_clock(100);
	schedule.set_buffer(7, VIDEO).unwrap();
	schedule.set_tables(100);
	let mut packets = Vec::new();
	for copy in 0..12 {
		let (mut pat, mut pmt) = (unit(0, 1), unit(100, 1));
		(pat[4], pmt[4]) = (copy, copy);
		packets.extend([pat, pmt].concat());
	}
	packets.extend(unit(7, 1));
	schedule.push(7, timing(1_000), packets, true).unwrap();
	let wire = wire(&mut schedule, &unit(100, 1));
	let (tbsys, bsys) = system_peaks(&wire, rate);
	assert!(tbsys <= 512.001, "TBsys peak {tbsys:.0} B");
	assert!(bsys <= 1536.001, "Bsys peak {bsys:.0} B");
}

/// A changed table never overtakes the one muxed ahead of it on another PID's unit, even
/// ahead of a unit due first, so a changed PMT version follows the one it replaces.
#[test]
fn a_changed_pmt_follows_the_version_it_replaces() {
	let rate = 25_000_000;
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_clock(7);
	schedule.set_tables(100);
	for pid in [7, 8] {
		schedule.set_buffer(pid, VIDEO).unwrap();
	}
	for (pid, version, by) in [(8, 1, 1_100), (7, 2, 1_050)] {
		let (mut pat, mut pmt) = (unit(0, 1), unit(100, 1));
		(pat[4], pmt[4]) = (version, version);
		let packets = [pat, pmt, unit(pid, 4)].concat();
		schedule.push(pid.into(), timing(by), packets, true).unwrap();
	}
	let wire = wire(&mut schedule, &unit(7, 1));
	let versions: Vec<(u16, u8)> = wire
		.iter()
		.filter(|(_, packet)| [0, 100].contains(&pid(packet)))
		.map(|(_, packet)| (pid(packet), packet[4]))
		.collect();
	assert_eq!(versions, [(0, 1), (100, 1), (0, 2), (100, 2)]);
}

/// Units queued before their PIDs are held to TBsys keep their tables in order once they are.
#[test]
fn tables_queued_before_they_are_held_keep_their_order() {
	let rate = 25_000_000;
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_clock(7);
	for (pid, version, by) in [(8, 1, 1_100), (7, 2, 1_050)] {
		let (mut pat, mut pmt) = (unit(0, 1), unit(100, 1));
		(pat[4], pmt[4]) = (version, version);
		let packets = [pat, pmt, unit(pid, 4)].concat();
		schedule.push(pid.into(), timing(by), packets, true).unwrap();
	}
	for pid in [7, 8] {
		schedule.set_buffer(pid, VIDEO).unwrap();
	}
	schedule.set_tables(100);
	let versions: Vec<(u16, u8)> = wire(&mut schedule, &unit(7, 1))
		.iter()
		.filter(|(_, packet)| [0, 100].contains(&pid(packet)))
		.map(|(_, packet)| (pid(packet), packet[4]))
		.collect();
	assert_eq!(versions, [(0, 1), (100, 1), (0, 2), (100, 2)]);
}

/// The same tables muxed ahead of a unit released later hold back no unit due sooner: an
/// audio frame's copy waits for its frame, while a keyframe's goes ahead with the keyframe.
#[test]
fn a_copy_of_the_same_tables_holds_back_no_unit_due_sooner() {
	let rate = 25_000_000;
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_tables(100);
	for pid in [7, 8] {
		schedule.set_buffer(pid, VIDEO).unwrap();
	}
	for (pid, by) in [(8, 1_100), (7, 1_050)] {
		let packets = [unit(0, 1), unit(100, 1), unit(pid, 4)].concat();
		schedule.push(pid.into(), timing(by), packets, true).unwrap();
	}
	let order: Vec<u16> = wire(&mut schedule, &unit(9, 1))
		.iter()
		.map(|(_, packet)| pid(packet))
		.filter(|&pid| pid != 9 && pid != 0x1fff)
		.collect();
	assert_eq!(order, [0, 100, 7, 7, 7, 7, 0, 100, 8, 8, 8, 8]);
}

/// Copies of a PMT spanning four packets never interleave, so a receiver reassembles each
/// section whole: a unit due sooner, queued while another's copies are going out at Bsys's
/// rate, sends its own once they have gone.
#[test]
fn copies_of_a_multi_packet_table_never_interleave() {
	let rate = 25_000_000;
	let mut schedule = Schedule::<()>::new(Duration::from_secs(1));
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_tables(100);
	for pid in [7, 8] {
		schedule.set_buffer(pid, VIDEO).unwrap();
	}
	let mut pmt = unit(100, 4);
	for (part, packet) in pmt.chunks_mut(crate::PACKET_SIZE).enumerate() {
		packet[4] = part as u8;
	}
	// Three copies, twelve packets, more than Bsys holds, so they go out over several slots.
	let tables = pmt.repeat(3);
	schedule
		.push(8, timing(2_000), [tables.clone(), unit(8, 4)].concat(), true)
		.unwrap();
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let (mut parts, mut queued) = (Vec::new(), false);
	while let Some(mut slot) = schedule.next(None).unwrap() {
		let laid = slot.layout(packet(&unit(9, 1)), 100, packet(&null)).0;
		parts.extend(
			laid.chunks(crate::PACKET_SIZE)
				.filter(|packet| pid(packet) == 100)
				.map(|packet| packet[4]),
		);
		if !queued && !parts.is_empty() {
			schedule
				.push(7, timing(1_950), [tables.clone(), unit(7, 4)].concat(), true)
				.unwrap();
			queued = true;
		}
	}
	assert!(queued);
	assert_eq!(parts, [0, 1, 2, 3].repeat(6));
}

/// Where Bsys cannot pass a unit's tables before it is due, the export fails rather than
/// send it late or drop a table.
#[test]
fn tables_bsys_cannot_pass_in_time_fail_the_export() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(25_000_000)).unwrap();
	schedule.set_clock(7);
	schedule.set_buffer(7, VIDEO).unwrap();
	schedule.set_tables(100);
	let packets = [unit(0, 8), unit(100, 8), unit(7, 1)].concat();
	schedule.push(7, timing(1_000), packets, true).unwrap();
	let failed = loop {
		match schedule.next(None) {
			Ok(Some(_)) => continue,
			Ok(None) => break None,
			Err(err) => break Some(err.to_string()),
		}
	};
	assert!(
		failed
			.as_deref()
			.is_some_and(|err| err.contains("missed a decode deadline")),
		"{failed:?}"
	);
}

/// A teletext burst at a high multiplex rate keeps within its 480-byte transport buffer,
/// measured as the receiver sees it: each packet arriving over its time on the wire.
#[test]
fn teletext_keeps_within_its_smaller_transport_buffer() {
	let rate = 50_000_000;
	let teletext = Buffer {
		rate: 6_750_000,
		leak: None,
		size: None,
		transport: 480,
		reach: Duration::ZERO,
	};
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_clock(7);
	schedule.set_buffer(7, VIDEO).unwrap();
	schedule.set_buffer(9, teletext).unwrap();
	schedule.push(9, timing(1_000), unit(9, 40), false).unwrap();
	let wire = 1504.0 / rate as f64;
	let drain = 1504.0 / teletext.rate as f64;
	let (mut leave, mut peak, mut sent) = (f64::MIN, 0.0f64, 0);
	while let Some(mut slot) = schedule.next(None).unwrap() {
		for (position, packet) in slot
			.layout(packet(&unit(7, 1)), 100, packet(&[0xff; 188]))
			.0
			.chunks(188)
			.enumerate()
		{
			if pid(packet) != 9 {
				continue;
			}
			let start = packet_start(slot.pcr, 1504.0 / wire) + position as f64 * wire;
			leave = (start + wire).max(leave.max(start) + drain);
			peak = peak.max((leave - start - wire) * teletext.rate as f64 / 8.0);
			sent += 1;
		}
	}
	assert_eq!(sent, 40);
	assert!(peak <= 480.5, "teletext transport buffer holds {peak:.1} bytes");
}

/// A PID with more than a second's backlog at its Rx still lets its transport buffer
/// empty once a second, as the receiver sees it, including when the slots' mandatory
/// clock packets ride the same PID.
#[test]
fn a_busy_transport_buffer_empties_every_second() {
	let rate = 10_000_000;
	for (rx, count, clock) in [(1_000_000, 2_000, 7), (150_000, 150, 9), (120_000, 150, 9)] {
		let slow = Buffer {
			rate: rx,
			leak: None,
			size: Some(1_000_000),
			transport: 512,
			reach: Duration::from_secs(4),
		};
		let mut schedule = Schedule::<()>::new(Duration::from_secs(4));
		schedule.set_rate(Some(rate)).unwrap();
		schedule.set_clock(clock);
		schedule.set_buffer(7, VIDEO).unwrap();
		schedule.set_buffer(9, slow).unwrap();
		// More than a second of packets at the PID's Rx.
		schedule.push(9, timing(5_000), unit(9, count), false).unwrap();
		let wire = 1504.0 / rate as f64;
		let drain = 1504.0 / rx as f64;
		let (mut leave, mut since, mut longest, mut sent) = (f64::MIN, 0.0, 0.0f64, 0);
		while let Some(mut slot) = schedule.next(None).unwrap() {
			let laid = slot.layout(packet(&unit(clock as u8, 1)), 100, packet(&[0xff; 188])).0;
			for (position, packet) in laid.chunks(188).enumerate() {
				if pid(packet) != 9 {
					continue;
				}
				let start = packet_start(slot.pcr, 1504.0 / wire) + position as f64 * wire;
				if leave <= start {
					since = start;
				}
				leave = (start + wire).max(leave.max(start) + drain);
				longest = longest.max(leave - since);
				sent += 1;
			}
		}
		assert!(sent >= count, "{rx}: sent {sent}");
		assert!(
			longest <= 1.0,
			"{rx}: the transport buffer stayed busy for {longest:.4} s"
		);
	}
}

/// A unit goes out a window ahead of its due slot, as soon as it is released.
#[test]
fn a_unit_goes_out_as_soon_as_it_is_released() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_buffer(1, VIDEO).unwrap();
	schedule.push(1, timing(1_000), unit(1, 3), true).unwrap();
	let slots = drain(&mut schedule);
	assert_eq!(slots[0].0, 36, "a window ahead of its due slot");
	assert_eq!(slots[0].1[&1], 3);
	assert_eq!(slots[0].2, 36, "padded to the rate");
	let clock: Vec<u128> = slots.iter().map(|slot| slot.0).collect();
	assert_eq!(clock, [36, 37, 38, 39, 40], "the clock runs on to its decode time");
}

/// However long the window, a unit goes out no further ahead of its due slot than its
/// decoder buffer reaches.
#[test]
fn a_unit_goes_out_no_further_ahead_than_its_buffer_reaches() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(500));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule
		.set_buffer(
			1,
			Buffer {
				reach: Duration::from_millis(100),
				..VIDEO
			},
		)
		.unwrap();
	schedule.push(1, timing(1_000), unit(1, 3), true).unwrap();
	assert_eq!(
		drain(&mut schedule)[0].0,
		36,
		"the buffer's reach ahead of its due slot"
	);
}

/// A burst bigger than a slot fills the slots from its release on.
#[test]
fn a_burst_fills_the_slots_from_its_release() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_buffer(1, VIDEO).unwrap();
	schedule.push(1, timing(1_000), unit(1, 100), true).unwrap();
	let sent: Vec<_> = drain(&mut schedule)
		.into_iter()
		.map(|(index, per_pid, _)| (index, per_pid.get(&1).copied().unwrap_or(0)))
		.collect();
	assert_eq!(sent, [(36, 39), (37, 39), (38, 22), (39, 0), (40, 0)]);
}

/// A burst the window cannot carry by its due slot fails the export, naming the delay that
/// sends it as far ahead as its decoder buffer holds. Once the buffer rather than the
/// window stops it, only a faster multiplex helps.
#[test]
fn a_burst_too_big_for_the_window_fails() {
	for (window, reach, fix) in [
		(50, 1_000, "raise the delay to 1s"),
		(1_000, 50, "raise the multiplex rate"),
	] {
		let mut schedule = Schedule::<()>::new(Duration::from_millis(window));
		schedule.set_rate(Some(RATE)).unwrap();
		schedule
			.set_buffer(
				1,
				Buffer {
					reach: Duration::from_millis(reach),
					..VIDEO
				},
			)
			.unwrap();
		// Padding with room to spare before the burst is no part of its deficit.
		schedule.push(1, timing(950), unit(1, 10), true).unwrap();
		schedule.push(1, timing(1_000), unit(1, 200), true).unwrap();
		schedule.push(1, timing(2_000), unit(1, 10), false).unwrap();
		let err = std::iter::from_fn(|| schedule.next(None).transpose()).find_map(Result::err);
		let err = err.expect("a burst past the window must fail the export").to_string();
		assert!(err.contains(fix), "window {window} ms, reach {reach} ms: {err}");
		// Three full 40-packet slots each send 39 media packets. The 83 left over 75 ms
		// add 1,664,427 b/s to the grid; the unreleased future unit adds nothing.
		assert!(err.contains("estimated needed rate 4070827 b/s"), "{err}");
	}
}

/// Once every source has ended, a unit the window cannot carry by its due slot is the
/// tail going out late, not a failure.
#[test]
fn a_burst_too_big_for_the_window_goes_out_late_at_the_end() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(50));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_buffer(1, VIDEO).unwrap();
	schedule.push(1, timing(1_000), unit(1, 200), true).unwrap();
	schedule.set_ended(true);
	let sent: usize = drain(&mut schedule)
		.into_iter()
		.map(|(_, per_pid, _)| per_pid.get(&1).copied().unwrap_or(0))
		.sum();
	assert_eq!(sent, 200, "the whole unit goes out");
}

/// A unit bigger than its decoder buffer fails even once every source has ended: an ended
/// source relaxes deadlines, not buffer sizes.
#[test]
fn an_oversized_last_unit_fails_after_the_end() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(RATE)).unwrap();
	// Room for ten packets.
	let small = Buffer {
		rate: 100_000_000,
		leak: None,
		size: Some(10 * PAYLOAD),
		transport: 512,
		reach: REACH,
	};
	schedule.set_buffer(1, small).unwrap();
	schedule.set_ended(true);
	let error = schedule.push(1, timing(1_000), unit(1, 11), true).unwrap_err();
	assert!(error.to_string().contains("decoder buffer"), "{error}");
}

/// Below the PID's Rx, a packet's last byte arrives only at the end of its position on the
/// wire, so a unit still arriving at its decode time misses its deadline.
#[test]
fn a_packet_still_on_the_wire_at_decode_misses_its_deadline() {
	// Four positions a slot, each 6.25 ms on the wire.
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_rate(Some(4 * PACKET)).unwrap();
	schedule.set_buffer(1, VIDEO).unwrap();
	// Slot 40 carries three packets; the fourth starts at 1,006.25 ms in slot 41 and
	// arrives whole at 1,012.5 ms, after the unit decodes.
	schedule.push(1, timing(1_010), unit(1, 4), true).unwrap();
	let error = std::iter::from_fn(|| schedule.next(None).transpose()).find_map(Result::err);
	assert!(error.is_some(), "the last byte arrives after the decode time");
}

/// The unit due first goes first, whatever order the PIDs were pushed in.
#[test]
fn the_earliest_deadline_goes_first() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_buffer(1, VIDEO).unwrap();
	schedule.set_buffer(2, VIDEO).unwrap();
	schedule.push(1, timing(1_100), unit(1, 39), true).unwrap();
	schedule.push(2, timing(1_000), unit(2, 39), false).unwrap();
	let sent: Vec<_> = drain(&mut schedule)
		.into_iter()
		.filter(|(_, per_pid, _)| !per_pid.is_empty())
		.map(|(index, per_pid, _)| (index, per_pid.get(&1).copied(), per_pid.get(&2).copied()))
		.collect();
	assert_eq!(sent, [(36, None, Some(39)), (40, Some(39), None)]);
}

/// A PID takes no more packets in a slot than its transport buffer passes on, so a
/// backlog of small audio units spreads out rather than going out in bulk.
#[test]
fn a_pid_takes_what_its_transport_buffer_passes_on() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(RATE)).unwrap();
	// 2 Mb/s: 33.2 packets a slot.
	let audio = Buffer {
		rate: 2_000_000,
		leak: None,
		size: Some(100_000),
		transport: 512,
		reach: REACH,
	};
	schedule.set_buffer(1, audio).unwrap();
	for at in 0..20 {
		schedule.push(1, timing(1_000 + at), unit(1, 4), false).unwrap();
	}
	assert_eq!(checked_transport(&mut schedule, 9), 80);
}

/// The PCR opening every slot rides its PID's transport buffer too, in a clock packet or
/// one of the PID's own.
#[test]
fn the_clock_packet_counts_against_its_pid() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(RATE)).unwrap();
	// 2 Mb/s: 33.2 packets a slot, the clock packet among them.
	let audio = Buffer {
		rate: 2_000_000,
		leak: None,
		size: Some(100_000),
		transport: 512,
		reach: REACH,
	};
	schedule.set_buffer(1, audio).unwrap();
	schedule.set_clock(1);
	for at in 0..20 {
		schedule.push(1, timing(1_000 + at), unit(1, 4), false).unwrap();
	}
	assert_eq!(checked_transport(&mut schedule, 1), 80);
}

/// Video whose payload fills its level's leak keeps up: its transport buffer drains whole
/// packets at Rx, the clock packet among them, while MB passes only payload on at Rbx
/// (moq-dev/moq#5362). Charging whole packets, or the clock packet, to Rbx falls behind.
#[test]
fn video_keeps_up_with_its_full_leak() {
	// Level 4.0 without an HRD: Rx 1.2 x 24 Mb/s, Rbx 24 Mb/s, BSmux + BSoh 16,000 bytes.
	const RX: f64 = 28_800_000.0;
	const RBX: f64 = 24_000_000.0;
	let video = Buffer {
		rate: RX as u64,
		leak: Some(RBX as u64),
		size: Some(3_750_000),
		transport: 512,
		reach: REACH,
	};
	let rate = 26_000_000;
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_buffer(1, video).unwrap();
	schedule.set_clock(1);
	// 20 s of 40 ms frames, each 652 packets of payload: 23.99 Mb/s.
	for frame in 0..500 {
		schedule
			.push(1, timing(1_000 + 40 * frame), unit(1, 652), frame % 25 == 0)
			.unwrap();
	}
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let (mut tb, mut mb, mut previous, mut sent) = (0.0f64, 0.0f64, None::<f64>, 0);
	while let Some(mut slot) = schedule.next(None).unwrap() {
		let mut clock = unit(1, 1);
		(clock[3], clock[4]) = (0x20, 183);
		for (position, packet) in slot
			.layout(packet(&clock), 100, packet(&null))
			.0
			.chunks(188)
			.enumerate()
		{
			let at = packet_start(slot.pcr, rate as f64) + position as f64 * 1504.0 / rate as f64;
			if let Some(previous) = previous {
				tb = (tb - (at - previous) * RX / 8.0).max(0.0);
				mb = (mb - (at - previous) * RBX / 8.0).max(0.0);
			}
			previous = Some(at);
			if pid(packet) == 1 {
				tb += 188.0;
				mb += elementary(packet).len() as f64;
				sent += payload(packet).len();
			}
			assert!(tb <= 512.001, "TB holds {tb} bytes at {at}");
			assert!(mb <= 16_000.0, "MB holds {mb} bytes at {at}");
		}
	}
	assert_eq!(sent, 500 * 652 * PAYLOAD, "every frame goes out");
}

/// Audio due before the video takes a position or a few between video packets, and MB
/// holds enough payload ahead of the leak that the leak runs on through them: video with
/// frames queued passes on its whole Rbx. With only a transport buffer's worth ahead, the
/// leak idles after the audio's packets and video falls about 1 % below it.
#[test]
fn audio_between_video_packets_leaves_the_leak_running() {
	const RBX: u64 = 24_000_000;
	let video = Buffer {
		rate: 28_800_000,
		leak: Some(RBX),
		size: Some(3_750_000),
		transport: 512,
		reach: Duration::from_secs(2),
	};
	let audio = Buffer {
		rate: 2_000_000,
		leak: None,
		size: Some(3_584),
		transport: 512,
		reach: Duration::from_secs(2),
	};
	let rate = 26_000_000;
	let mut schedule = Schedule::<()>::new(Duration::from_secs(2));
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_buffer(7, video).unwrap();
	schedule.set_buffer(8, audio).unwrap();
	schedule.set_buffer(9, audio).unwrap();
	schedule.set_clock(7);
	// Two seconds of video due from 2 s on, so it is queued from the first slot, and audio
	// due within the first second: MP2's 24 ms frames and AC-3's 32 ms, four packets each.
	let mut units: Vec<(u128, u8, usize)> = (0..50).map(|frame| (2_000 + 40 * frame, 7, 652)).collect();
	units.extend((0..40).map(|frame| (24 * frame, 8, 4)));
	units.extend((0..30).map(|frame| (32 * frame, 9, 4)));
	units.sort();
	for (ms, pid, packets) in units {
		schedule
			.push(pid.into(), timing(ms), unit(pid, packets), false)
			.unwrap();
	}
	let mut video = 0;
	for _ in 0..40 {
		let slot = schedule.next(None).unwrap().unwrap();
		video += slot.packets.chunks(188).filter(|packet| pid(packet) == 7).count();
	}
	// A second of the leak is 16,304 packets of payload.
	assert!(video >= 16_290, "{video} video packets in a second");
}

/// Unpadded, a video PID's slot carries the lesser of Rx in whole packets and Rbx in
/// payload, fractions carried from slot to slot, and the clock packet counts against Rx
/// alone.
#[test]
fn unpadded_video_takes_the_lesser_of_rx_and_rbx() {
	let second = |buffer: Buffer| (0..40).map(|index| buffer.per_slot(index, true)).sum::<usize>();
	// Rbx binds: 24 Mb/s of 184-byte payloads, 16,304.3 a second.
	let leak = Buffer {
		rate: 28_800_000,
		leak: Some(24_000_000),
		size: None,
		transport: 512,
		reach: Duration::ZERO,
	};
	assert_eq!(second(leak), 16_304);
	// Rx binds: 20 Mb/s of 188-byte packets, 13,297.9 a second, less 40 clock packets.
	let transport = Buffer {
		rate: 20_000_000,
		..leak
	};
	assert_eq!(second(transport), 13_297 - 40);
}

/// A PID whose transport buffer passes on a single packet a slot still carries one of its
/// own beside the clock packet, so its units finish on time and the stream ends.
#[test]
fn a_one_packet_pid_still_progresses_beside_the_clock() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(500));
	schedule.set_rate(Some(RATE)).unwrap();
	// 76.8 kb/s: one packet a slot.
	let slow = Buffer {
		rate: 76_800,
		leak: None,
		size: Some(100_000),
		transport: 512,
		reach: REACH,
	};
	schedule.set_buffer(1, slow).unwrap();
	schedule.set_clock(1);
	schedule.push(1, timing(1_000), unit(1, 4), true).unwrap();
	schedule.push(1, timing(1_400), unit(1, 4), false).unwrap();
	assert_eq!(checked_transport(&mut schedule, 1), 8, "both units go out");
	assert!(schedule.is_empty(), "and the stream ends");
}

#[test]
fn an_overloaded_clock_pid_fails_instead_of_overflowing_its_transport_buffer() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_clock(1);
	schedule
		.set_buffer(
			1,
			Buffer {
				rate: 76_800,
				leak: None,
				size: Some(100_000),
				transport: 512,
				reach: REACH,
			},
		)
		.unwrap();
	// 76.8 kb/s passes on five packets in the window, the slots' PCRs among them.
	schedule.push(1, timing(1_000), unit(1, 6), false).unwrap();
	schedule.push(1, timing(1_200), unit(1, 6), false).unwrap();
	let error = std::iter::from_fn(|| schedule.next(None).transpose())
		.find_map(Result::err)
		.unwrap();
	assert!(error.to_string().contains("decode deadline"), "{error}");
}

/// A PID never holds more in its decoder buffer than it has: the next unit waits for the
/// one before it to decode.
#[test]
fn a_full_decoder_buffer_holds_the_next_unit() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule.set_rate(Some(RATE)).unwrap();
	// Room for ten packets.
	let small = Buffer {
		rate: 100_000_000,
		leak: None,
		size: Some(10 * PAYLOAD),
		transport: 512,
		reach: REACH,
	};
	schedule.set_buffer(1, small).unwrap();
	schedule.push(1, timing(1_000), unit(1, 8), true).unwrap();
	schedule.push(1, timing(1_100), unit(1, 8), false).unwrap();
	let sent: Vec<_> = drain(&mut schedule)
		.into_iter()
		.filter_map(|(index, per_pid, _)| per_pid.get(&1).map(|&n| (index, n)))
		.collect();
	// The first unit goes at once; the second fills what is left, then the rest once the
	// first decodes in slot 41.
	assert_eq!(sent, [(32, 8), (36, 2), (41, 6)]);
}

/// Packetize a PES with exactly `bytes` elementary bytes, each its offset's low byte, and
/// adaptation stuffing.
fn audio(bytes: usize) -> Vec<u8> {
	let mut pes: Vec<u8> = (0..14 + bytes).map(|i| i as u8).collect();
	pes[..14].copy_from_slice(&[0, 0, 1, 0xbd, 0, 0, 0x80, 0x80, 5, 0, 0, 0, 0, 0]);
	let mut out = Vec::new();
	for (index, body) in pes.chunks(PAYLOAD).enumerate() {
		let mut packet = [0xff; crate::PACKET_SIZE];
		packet[..4].copy_from_slice(&[0x47, if index == 0 { 0x40 } else { 0 }, 1, 0x10]);
		if body.len() < PAYLOAD {
			packet[3] |= 0x20;
			packet[4] = (PAYLOAD - body.len() - 1) as u8;
			if packet[4] > 0 {
				packet[5] = 0;
			}
		}
		packet[crate::PACKET_SIZE - body.len()..].copy_from_slice(body);
		out.extend(packet);
	}
	out
}

#[test]
fn an_oversized_ac3_frame_names_both_sizes_at_admission() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule
		.set_buffer(
			1,
			Buffer {
				rate: 2_000_000,
				leak: None,
				size: Some(2_592),
				transport: 512,
				reach: REACH,
			},
		)
		.unwrap();
	let error = schedule
		.push(1, timing(1_000), audio(2_688), false)
		.unwrap_err()
		.to_string();
	assert!(error.contains("2688"), "{error}");
	assert!(error.contains("2592"), "{error}");
	assert!(!schedule.queued(), "refusal must not partially queue a unit");
	// The 14-byte PES header waits in B with its unit (BSn includes BSoh, 2.4.2.3), so
	// 2,578 elementary bytes fill the buffer exactly and 2,580 overflow it.
	assert!(schedule.push(1, timing(1_000), audio(2_580), false).is_err());
	for bytes in [2_304, 2_436, 2_578] {
		schedule.push(1, timing(1_000), audio(bytes), false).unwrap();
	}
}

/// A unit with no packets, such as a dropped malformed section, has nothing to place.
#[test]
fn an_empty_unit_is_skipped() {
	for rate in [Some(RATE), None] {
		let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
		schedule.set_rate(rate).unwrap();
		schedule.set_buffer(1, VIDEO).unwrap();
		schedule.push(1, timing(1_000), Vec::new(), false).unwrap();
		schedule.push(1, timing(1_040), unit(1, 2), true).unwrap();
		let sent: usize = drain(&mut schedule)
			.iter()
			.filter_map(|(_, per_pid, _)| per_pid.get(&1))
			.sum();
		assert_eq!(sent, 2, "{rate:?}");
	}
}

#[test]
fn freed_decoder_room_is_used_after_the_exact_in_slot_instant() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule.set_rate(Some(25_000_000)).unwrap();
	schedule
		.set_buffer(
			1,
			Buffer {
				rate: 2_000_000,
				leak: None,
				size: Some(2 * PAYLOAD),
				transport: 512,
				reach: REACH,
			},
		)
		.unwrap();
	schedule
		.push(
			1,
			Timing {
				by: ms(1_006),
				decode: ms(1_007),
			},
			unit(1, 2),
			false,
		)
		.unwrap();
	schedule
		.push(
			1,
			Timing {
				by: ms(1_038),
				decode: ms(1_039),
			},
			unit(1, 2),
			false,
		)
		.unwrap();
	let mut sent = Vec::new();
	while let Some(slot) = schedule.next(None).unwrap() {
		for &position in slot.positions.as_ref().unwrap() {
			sent.push(packet_start(slot.pcr, 25_000_000.0) + position as f64 * 1504.0 / 25_000_000.0);
		}
	}
	assert_eq!(sent.len(), 4);
	assert!(sent[1] < 1.007);
	assert!(sent[2] >= 1.007 && sent[2] < 1.025, "exact release: {sent:?}");
}

/// The ATSC buffer holds each legal 48 kHz AC-3 frame until its own decode instant.
#[test]
fn atsc_ac3_frames_finish_at_every_high_bitrate() {
	for bitrate in [384_000usize, 448_000, 512_000, 640_000] {
		let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
		schedule.set_rate(Some(25_000_000)).unwrap();
		schedule
			.set_buffer(
				1,
				Buffer {
					rate: 2_000_000,
					leak: None,
					size: Some(2_592),
					transport: 512,
					reach: REACH,
				},
			)
			.unwrap();
		let bytes = bitrate / 8 * 32 / 1_000;
		let packets = (bytes + 14).div_ceil(PAYLOAD);
		for frame in 0..64 {
			schedule
				.push(
					1,
					Timing {
						by: ms(999 + frame * 32),
						decode: ms(1_000 + frame * 32),
					},
					audio(bytes),
					false,
				)
				.unwrap();
		}
		let mut sent = 0;
		let mut frames = 0;
		let mut held = [0usize; 64];
		let mut free = 0.0f64;
		while let Some(slot) = schedule
			.next(None)
			.unwrap_or_else(|error| panic!("{bitrate} b/s: {error}"))
		{
			for (&position, packet) in slot
				.positions
				.as_ref()
				.unwrap()
				.iter()
				.zip(slot.packets.as_chunks::<{ crate::PACKET_SIZE }>().0)
			{
				let at = packet_start(slot.pcr, 25_000_000.0) + position as f64 * 1504.0 / 25_000_000.0;
				if packet[1] & 0x40 != 0 {
					frames += 1;
				}
				let frame = frames - 1;
				free = free.max(at) + 1504.0 / 2_000_000.0;
				let decode = 1.0 + frame as f64 * 0.032;
				assert!(free <= decode + 1e-7, "{bitrate} frame{frame}: {free} > {decode}");
				held[frame] += payload(packet).len();
				let occupancy: usize = held
					.iter()
					.enumerate()
					.filter(|(i, _)| 1.0 + *i as f64 * 0.032 > at)
					.map(|(_, held)| held)
					.sum();
				assert!(occupancy <= 2_592, "{bitrate} at{at}: decoder holds{occupancy}");
				sent += 1;
			}
		}
		assert_eq!(sent, 64 * packets);
	}
}

/// A PID with no decoder buffer to respect goes out only in the slot before its own.
#[test]
fn an_unbounded_pid_goes_just_before_it_is_due() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.push(7, timing(1_000), unit(7, 2), false).unwrap();
	let sent: Vec<_> = drain(&mut schedule)
		.into_iter()
		.filter_map(|(index, per_pid, _)| per_pid.get(&7).map(|&n| (index, n)))
		.collect();
	assert_eq!(sent, [(39, 2)]);
}

/// Each PCR is the time of its slot's first byte at the rate, to within a tick of the
/// system clock, so a rate that does not divide into whole packets per slot moves it off
/// the grid by less than a packet. Under a rate set from the start, both are functions of
/// the slot alone, so a schedule started later lays the same slot alike.
#[test]
fn the_pcr_is_its_byte_position_at_the_rate() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	// 10 Mb/s is 166.2 packets a slot.
	let rate = 10_000_000;
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_buffer(1, VIDEO).unwrap();
	for at in 0..40 {
		schedule.push(1, timing(1_000 + 25 * at), unit(1, 1), false).unwrap();
	}
	let mut laid = 0u128;
	let mut first = None;
	while let Some(slot) = schedule.next(None).unwrap() {
		let base = *first.get_or_insert(u128::from(slot.pcr));
		let expected = base + laid * crate::PACKET_SIZE as u128 * 8 * SYSTEM_CLOCK / u128::from(rate);
		assert!(u128::from(slot.pcr).abs_diff(expected) <= 1, "slot {}", slot.index);
		assert_eq!(
			u128::from(slot.pcr),
			Pace::new(rate).pcr(slot.index),
			"slot {}",
			slot.index
		);
		let grid = grid_pcr(slot.index) + u128::from(crate::PCR_OFFSET) * 8 * SYSTEM_CLOCK / u128::from(rate);
		let packet = crate::PACKET_SIZE as u128 * 8 * SYSTEM_CLOCK / u128::from(rate);
		assert!(
			grid - u128::from(slot.pcr) < packet,
			"slot {} strays a packet off the grid",
			slot.index
		);
		laid += 1 + (slot.packets.len() / crate::PACKET_SIZE + slot.nulls) as u128;
	}
}

/// A rate that takes over from another mid-stream counts on from the last byte the old rate
/// laid, so each PCR stays the time of its reference byte to within a tick or two (TR 101 290 asks
/// for 500 ns, 13.5 ticks) and the clock never steps back, however often the rate changes:
/// counted from the start of the timeline instead, the new rate's lattice would put its first
/// slot up to a packet off. Every slot still trails its grid boundary by less than a packet.
#[test]
fn a_rate_change_keeps_each_pcr_on_its_byte() {
	let rates = [
		10_000_000,
		2_500_000,
		7_300_001,
		1_000_003,
		999_999_937,
		150_001,
		3_000_000,
	];
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_rate(Some(rates[0])).unwrap();
	schedule.set_buffer(1, VIDEO).unwrap();
	for at in 0..80 {
		schedule.push(1, timing(1_000 + 25 * at), unit(1, 1), false).unwrap();
	}
	// The PCR, the rate and the packets of the slot before.
	let mut last: Option<(u128, u64, u128)> = None;
	let mut changes = 0;
	while let Some(slot) = schedule.next(None).unwrap() {
		let pace = slot.pace.expect("padded");
		// Compare packet starts across the rate change. The reference byte
		// moves by a different time at each rate.
		let pcr = u128::from(slot.pcr) - u128::from(crate::PCR_OFFSET) * 8 * SYSTEM_CLOCK / u128::from(pace.rate);
		if let Some((before, rate, packets)) = last {
			let expected = before + packets * BITS * SYSTEM_CLOCK / u128::from(rate);
			assert!(
				pcr.abs_diff(expected) <= 2,
				"slot {}: PCR {pcr} after {packets} packets at {rate} b/s from {before}, not {expected}",
				slot.index
			);
			// The first slot at a new rate trails its boundary by less than a packet at the old one.
			let packet = BITS * SYSTEM_CLOCK / u128::from(rate.min(pace.rate)) + 1;
			assert!(
				grid_pcr(slot.index) - pcr < packet,
				"slot {} strays a packet off the grid",
				slot.index
			);
		}
		last = Some((
			pcr,
			pace.rate,
			1 + (slot.packets.len() / crate::PACKET_SIZE + slot.nulls) as u128,
		));
		// Change the rate every few slots, at uneven spacing.
		if slot.index % 7 == 3 {
			changes += 1;
			schedule.set_rate(Some(rates[changes % rates.len()])).unwrap();
		}
	}
	assert!(changes > rates.len(), "every rate change is crossed: {changes}");
}

/// After a rate takes over mid-stream, a PID waiting on its transport buffer resumes where
/// the buffer frees, counted from the pace's own first packet: counted from slot zero, the
/// jump would skip the rest of every slot the PID still fits in.
#[test]
fn a_waiting_pid_resumes_in_its_slot_after_a_rate_change() {
	// 1 Mb/s is 16.6 packets a slot, a few at a time through a 512-byte transport buffer.
	let slow = Buffer {
		rate: 1_000_000,
		leak: None,
		size: Some(1_000_000),
		transport: 512,
		reach: Duration::from_secs(4),
	};
	let mut schedule = Schedule::<()>::new(Duration::from_secs(4));
	schedule.set_rate(Some(20_000_000)).unwrap();
	schedule.set_clock(7);
	schedule.set_buffer(7, VIDEO).unwrap();
	schedule.set_buffer(9, slow).unwrap();
	schedule.push(9, timing(5_000), unit(9, 600), false).unwrap();
	let mut sent = Vec::new();
	let mut changed = false;
	while let Some(slot) = schedule.next(None).unwrap() {
		let packets = slot
			.packets
			.as_chunks::<{ crate::PACKET_SIZE }>()
			.0
			.iter()
			.filter(|packet| pid(*packet) == 9)
			.count();
		if changed {
			sent.push(packets);
		} else if packets > 0 {
			schedule.set_rate(Some(10_000_000)).unwrap();
			changed = true;
		}
	}
	while sent.last() == Some(&0) {
		sent.pop();
	}
	assert!(sent.len() > 10, "the backlog spans the change: {sent:?}");
	// Every slot but the backlog's last carries what the PID's Rx passes on.
	assert!(sent[..sent.len() - 1].iter().all(|&packets| packets >= 15), "{sent:?}");
}

/// A cleared schedule starts a new timeline, which counts its rate from slot zero again
/// however the old one changed rate: counted on from a change later than its slots, each
/// would carry a single packet behind one stuck PCR.
#[test]
fn a_cleared_schedule_counts_its_rate_from_slot_zero() {
	let rate = 7_300_001;
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_rate(Some(10_000_000)).unwrap();
	schedule.set_buffer(1, VIDEO).unwrap();
	for at in 0..40 {
		schedule.push(1, timing(1_000 + 25 * at), unit(1, 1), false).unwrap();
	}
	for _ in 0..20 {
		schedule.next(Some(slot(ms(2_000)))).unwrap().expect("a slot");
	}
	schedule.set_rate(Some(rate)).unwrap();
	while schedule.next(None).unwrap().is_some() {}
	schedule.clear();
	for at in 0..4 {
		schedule.push(1, timing(200 + 25 * at), unit(1, 1), false).unwrap();
	}
	let mut laid = 0;
	while let Some(slot) = schedule.next(None).unwrap() {
		assert_eq!(slot.pace, Some(Pace::new(rate)), "slot {}", slot.index);
		assert_eq!(
			u128::from(slot.pcr),
			Pace::new(rate).pcr(slot.index),
			"slot {}",
			slot.index
		);
		laid += 1;
	}
	assert!(laid > 0, "the new timeline lays slots");
}

/// A rate that turns up mid-stream takes over the queue from the next slot.
#[test]
fn a_rate_takes_over_from_the_next_slot() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_buffer(1, VIDEO).unwrap();
	schedule.push(1, timing(1_000), unit(1, 8), true).unwrap();
	schedule.push(1, timing(1_100), unit(1, 100), false).unwrap();
	// Unpadded, both go out as soon as they are released, a window ahead: the slots before
	// the second unit's release are settled.
	let first: Vec<_> = std::iter::from_fn(|| schedule.next(Some(slot(ms(1_000)))).unwrap())
		.map(|slot| (slot.index, slot.packets.len() / crate::PACKET_SIZE, slot.nulls))
		.collect();
	assert_eq!(first, [(36, 8, 0), (37, 0, 0), (38, 0, 0), (39, 0, 0)]);
	schedule.set_rate(Some(RATE)).unwrap();
	let sent: Vec<_> = drain(&mut schedule)
		.into_iter()
		.map(|(index, per_pid, _)| (index, per_pid.get(&1).copied().unwrap_or(0)))
		.collect();
	assert_eq!(sent, [(40, 39), (41, 39), (42, 22), (43, 0), (44, 0)]);
}

/// Unpadded, a unit still incomplete in its due slot goes out whole there, a unit goes out
/// from the slot after the one before it even without a window, and the clock runs on to
/// the last decode time.
#[test]
fn unpadded_units_go_out_by_their_decode_time() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	// 2 Mb/s passes 33 packets a slot.
	schedule
		.set_buffer(
			1,
			Buffer {
				rate: 2_000_000,
				leak: None,
				size: Some(100_000),
				transport: 512,
				reach: REACH,
			},
		)
		.unwrap();
	schedule.push(1, timing(1_000), unit(1, 50), true).unwrap();
	schedule.push(1, timing(1_100), unit(1, 4), false).unwrap();
	let sent: Vec<_> = drain(&mut schedule)
		.into_iter()
		.map(|(index, per_pid, nulls)| (index, per_pid.get(&1).copied().unwrap_or(0), nulls))
		.collect();
	assert_eq!(sent, [(40, 50, 0), (41, 4, 0), (42, 0, 0), (43, 0, 0), (44, 0, 0)]);
}

/// A slot of a 25 Mb/s CBR feed whose video takes 86 % of it still keeps the video within
/// its 512-byte transport buffer, which drains at Rx (moq-dev/moq#5142).
#[test]
fn a_full_slot_keeps_video_within_its_transport_buffer() {
	// 416 packets a slot at 25 Mb/s: the clock packet on the video PID, 358 video packets, 9 AC-3,
	// three MPEG audio PIDs of 5, 1 teletext, and nulls.
	let mut packets = unit(111, 358);
	packets.extend(unit(122, 9));
	for pid in [121, 123, 124] {
		packets.extend(unit(pid, 5));
	}
	packets.extend(unit(131, 1));
	let media = packets.len() / crate::PACKET_SIZE;
	let mut slot = Slot {
		discontinuity: false,
		index: 0,
		pace: None,
		pcr: 0,
		packets,
		nulls: 416 - 1 - media,
		keyframe: false,
		units: vec![],
		positions: None,
		clocked: false,
		clock: None,
		tables: 0,
		begun: 0,
		completions: Vec::<(usize, Vec<()>)>::new(),
	};
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let laid = slot.layout(packet(&unit(111, 1)), 100, packet(&null)).0;

	// TB: 188 B in per packet on the PID, drained at Rx = 1.2 x 17,999,872 b/s.
	let drain = 21_599_846.0 / 8.0 * (188.0 * 8.0 / 25_000_000.0);
	let (mut tb, mut peak) = (0.0f64, 0.0f64);
	for _ in 0..4 {
		for packet in laid.chunks(188) {
			tb = (tb - drain).max(0.0);
			if pid(packet) == 111 {
				tb += 188.0;
				peak = peak.max(tb);
			}
		}
	}
	assert!(peak <= 512.0, "TB peak {peak:.0} B");
}

/// The program tables go just ahead of the first packet muxed after them, on whichever PID
/// the round-robin lays out first, so they still lead the keyframe they were written for.
#[test]
fn the_tables_lead_every_packet_muxed_after_them() {
	// The PAT and PMT, a keyframe of one packet on PID 1, then four packets on PID 3.
	let mut packets = unit(0, 1);
	packets.extend(unit(100, 1));
	packets.extend(unit(1, 1));
	packets.extend(unit(3, 4));
	let mut slot = Slot {
		discontinuity: false,
		index: 0,
		pace: None,
		pcr: 0,
		packets,
		nulls: 2,
		keyframe: true,
		units: vec![1, 3],
		positions: None,
		clocked: false,
		clock: None,
		tables: 0,
		begun: 0,
		completions: vec![(2, vec![2]), (3, vec![3])],
	};
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let (laid, completions) = slot.layout(packet(&unit(1, 1)), 100, packet(&null));
	let laid: Vec<u16> = laid.chunks(188).map(pid).collect();
	assert_eq!(laid, [1, 0, 100, 3, 0x1fff, 3, 3, 1, 0x1fff, 3]);
	let completions: Vec<_> = completions
		.into_iter()
		.map(|(through, completions)| (through, completions[0]))
		.collect();
	assert_eq!(completions, [(4, 3), (8, 2)]);
}

/// A PAT and a multi-packet PMT go out at TBsys's rate rather than in a burst, still in
/// order ahead of the keyframe muxed after them, and the video they delay keeps within its
/// own transport buffer, even with a five-packet PMT or the video near its admission cap.
#[test]
fn a_multi_packet_pmt_is_paced_ahead_of_its_keyframe() {
	// The video's Rx is 1.2 x 17,999,872 b/s, as in the full-slot test above.
	const RX: u64 = 21_599_846;
	let video = Buffer {
		rate: RX,
		leak: None,
		size: Some(1_000_000),
		transport: 512,
		reach: REACH,
	};
	let audio = Buffer {
		rate: 2_000_000,
		leak: None,
		size: Some(3_584),
		transport: 512,
		reach: REACH,
	};
	// 25 Mb/s slots whose video takes most of each alongside AC-3, MPEG audio and teletext:
	// (video packets, PMT packets).
	for (count, parts) in [(300, 3), (300, 5), (352, 3)] {
		let rate = 25_000_000;
		let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
		schedule.set_rate(Some(rate)).unwrap();
		schedule.set_clock(111);
		schedule.set_tables(100);
		schedule.set_buffer(111, video).unwrap();
		let mut packets = unit(0, 1);
		for part in 0..parts {
			let mut pmt = unit(100, 1);
			pmt[4] = part;
			packets.extend(pmt);
		}
		packets.extend(unit(111, count));
		schedule.push(111, timing(1_000), packets, true).unwrap();
		for (pid, count) in [(122, 9), (121, 5), (123, 5), (124, 5), (131, 1)] {
			schedule.set_buffer(pid.into(), audio).unwrap();
			schedule
				.push(pid.into(), timing(1_000), unit(pid, count), false)
				.unwrap();
		}
		let mut clock = unit(111, 1);
		(clock[3], clock[4]) = (0x20, 183);
		let wire = wire(&mut schedule, &clock);

		let tables: Vec<usize> = (0..wire.len())
			.filter(|&k| [0, 100].contains(&pid(&wire[k].1)))
			.collect();
		let order: Vec<u8> = tables.iter().skip(1).map(|&k| wire[k].1[4]).collect();
		assert_eq!(order, (0..parts).collect::<Vec<_>>(), "the PMT keeps its order");
		let keyframe = (0..wire.len())
			.find(|&k| pid(&wire[k].1) == 111 && !payload(&wire[k].1).is_empty())
			.unwrap();
		assert!(tables.iter().all(|&k| k < keyframe), "the tables lead the keyframe");

		let (tbsys, bsys) = system_peaks(&wire, rate);
		assert!(tbsys <= 512.001, "TBsys peak {tbsys:.0} B, {parts} PMT packets");
		assert!(bsys <= 1536.001, "Bsys peak {bsys:.0} B, {parts} PMT packets");
		let (tb, _) = peaks(&wire, rate, &[111], RX as f64, f64::INFINITY);
		assert!(tb <= 512.001, "video TB peak {tb:.0} B, {parts} PMT packets");
	}
}

/// The PCR `packet`'s adaptation field carries, in system clock ticks.
fn pcr_of(packet: &[u8]) -> Option<u64> {
	let field = (packet[3] & 0x20 != 0 && packet[4] >= 7 && packet[5] & 0x10 != 0).then(|| &packet[6..12])?;
	let base = u64::from(field[0]) << 25
		| u64::from(field[1]) << 17
		| u64::from(field[2]) << 9
		| u64::from(field[3]) << 1
		| u64::from(field[4]) >> 7;
	Some(base * 300 + (u64::from(field[4] & 1) << 8 | u64::from(field[5])))
}

/// A PCR moves the PES it rides on by its field's bytes: into the last packet's stuffing,
/// or into one more packet where that has too little.
#[test]
fn a_pcr_reflows_the_pes_it_rides() {
	let body = |packets: &[u8]| -> Vec<u8> { packets.chunks(crate::PACKET_SIZE).flat_map(payload).copied().collect() };
	// With its 14-byte header: one packet with room, two with 7 bytes of stuffing, two full.
	for (bytes, count) in [(100, 1), (346, 2), (354, 3)] {
		let pes = audio(bytes);
		let ticks = 27_000_000 * 5 + 299;
		let out = with_pcr(&pes, ticks).expect("an exported PES takes a PCR");
		let packets: Vec<&[u8]> = out.chunks(crate::PACKET_SIZE).collect();
		assert_eq!(packets.len(), count, "{bytes} bytes");
		assert_eq!(out.len(), count * crate::PACKET_SIZE, "{bytes} bytes");
		assert_eq!(pcr_of(packets[0]), Some(ticks), "{bytes} bytes");
		assert!(
			packets[0][1] & 0x40 != 0,
			"{bytes} bytes: the first packet still starts the PES"
		);
		assert!(
			packets[1..]
				.iter()
				.all(|packet| packet[1] & 0x40 == 0 && pcr_of(packet).is_none()),
			"{bytes} bytes: the PCR and the PES start stay in the first packet"
		);
		assert_eq!(body(&out), body(&pes), "{bytes} bytes: the PES is unchanged");
		assert!(
			with_pcr(&out, ticks).is_none(),
			"a PES carrying a PCR already is left alone"
		);
	}
}

#[test]
fn identical_starts_are_separate_units() {
	let mut packets = audio(100);
	packets.extend_from_within(..);
	assert!(with_pcr(&packets, 0).is_none());
}

/// A slot's PCR rides the clock PID's packet when that PID can go out at once, sparing the
/// slot a clock packet; a slot with only another PID's packets opens with one of its own.
#[test]
fn the_pcr_rides_the_clock_pid_when_it_can() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_buffer(1, VIDEO).unwrap();
	schedule.set_buffer(2, VIDEO).unwrap();
	schedule.set_clock(1);
	schedule.push(1, timing(1_000), unit(1, 4), true).unwrap();
	schedule.push(2, timing(2_000), unit(2, 4), false).unwrap();
	let mut clock = unit(1, 1);
	(clock[3], clock[4]) = (0x20, 183);
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let (mut sent, mut clocked) = (HashMap::<u16, usize>::new(), Vec::new());
	while let Some(mut slot) = schedule.next(None).unwrap() {
		let laid = slot.layout(packet(&clock), 100, packet(&null)).0;
		assert_eq!(
			laid.len(),
			40 * crate::PACKET_SIZE,
			"slot {} keeps its size",
			slot.index
		);
		let first = &laid[..crate::PACKET_SIZE];
		match slot.clocked {
			true => {
				assert_eq!(pid(first), 1, "slot {}", slot.index);
				assert_eq!(pcr_of(first), Some(slot.pcr), "slot {}", slot.index);
			}
			false => assert_eq!(first, &clock[..], "slot {} opens with a clock packet", slot.index),
		}
		for packet in laid.chunks(crate::PACKET_SIZE).skip(usize::from(!slot.clocked)) {
			if [1, 2].contains(&pid(packet)) {
				*sent.entry(pid(packet)).or_default() += payload(packet).len();
				clocked.push((pid(packet), slot.clocked));
			}
		}
	}
	assert_eq!(
		sent,
		HashMap::from([(1, 4 * PAYLOAD), (2, 4 * PAYLOAD)]),
		"no payload is lost"
	);
	assert_eq!(
		clocked.first(),
		Some(&(1, true)),
		"the clock PID's unit carries its slot's PCR"
	);
	assert!(
		clocked
			.iter()
			.filter(|&&(pid, _)| pid == 2)
			.all(|&(_, clocked)| !clocked),
		"another PID's slot has its own clock packet"
	);
}

/// At 90 kb/s a slot alternates between one and two packets. In a one-packet slot, the
/// clock PID's packet carrying the PCR takes the only position, the one its clock packet
/// would have.
#[test]
fn the_pcr_rides_the_only_packet_of_a_one_packet_slot() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(500));
	schedule.set_rate(Some(90_000)).unwrap();
	schedule.set_buffer(1, VIDEO).unwrap();
	schedule.set_clock(1);
	for at in 0..8 {
		schedule.push(1, timing(1_000 + 125 * at), audio(100), at == 0).unwrap();
	}
	let mut clock = unit(1, 1);
	(clock[3], clock[4]) = (0x20, 183);
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let mut carried = Vec::new();
	while let Some(mut slot) = schedule.next(None).unwrap() {
		let laid = slot.layout(packet(&clock), 100, packet(&null)).0;
		if slot.clocked {
			assert_eq!(pcr_of(&laid), Some(slot.pcr), "slot {}", slot.index);
			carried.push(laid.len() / crate::PACKET_SIZE);
		}
	}
	assert_eq!(carried.len(), 8, "every PES carries its slot's PCR");
	assert!(carried.contains(&1), "some ride a one-packet slot: {carried:?}");
}

/// Each frame of a PES that packs several leaves B at its own decode time, the PES header
/// with the first, so the next PES goes in once the first frame is removed rather than the
/// last.
#[test]
fn packed_frames_leave_the_decoder_buffer_one_by_one() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule.set_rate(Some(RATE)).unwrap();
	// The packed PES's 1,514 bytes leave too little for the next one's 414 until its first
	// frame's 514 leave.
	schedule
		.set_buffer(
			1,
			Buffer {
				rate: 2_000_000,
				leak: None,
				size: Some(1_600),
				transport: 512,
				reach: REACH,
			},
		)
		.unwrap();
	let frames = vec![(ms(1_000), 500), (ms(1_024), 500), (ms(1_048), 500)];
	schedule
		.push_frames(
			1,
			Timing {
				by: ms(999),
				decode: ms(1_000),
			},
			audio(1_500),
			false,
			frames,
		)
		.unwrap();
	schedule
		.push(
			1,
			Timing {
				by: ms(1_099),
				decode: ms(1_100),
			},
			audio(400),
			false,
		)
		.unwrap();
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let mut starts = Vec::new();
	while let Some(mut slot) = schedule.next(None).unwrap() {
		for (position, packet) in slot
			.layout(packet(&unit(9, 1)), 100, packet(&null))
			.0
			.chunks(crate::PACKET_SIZE)
			.enumerate()
		{
			if pid(packet) == 1 && packet[1] & 0x40 != 0 {
				starts.push(packet_start(slot.pcr, RATE as f64) + position as f64 * 1504.0 / RATE as f64);
			}
		}
	}
	assert_eq!(starts.len(), 2);
	assert!(
		starts[1] >= 1.000 && starts[1] < 1.024,
		"the next PES starts at {}",
		starts[1]
	);
}

/// A packed PES must be whole by its first frame's decode time, so its send-ahead runs
/// from that frame's due slot, not its last's: here the PES needs over two slots at Rx.
#[test]
fn a_packed_pes_goes_out_ahead_of_its_first_frame() {
	let mut schedule = Schedule::<()>::new(Duration::from_secs(1));
	schedule.set_rate(Some(10_000_000)).unwrap();
	schedule
		.set_buffer(
			1,
			Buffer {
				rate: 2_000_000,
				leak: None,
				size: Some(12_896),
				transport: 512,
				reach: Duration::from_nanos(12_896 * 8 * 1_000_000_000 / 2_000_000),
			},
		)
		.unwrap();
	schedule.set_buffer(2, VIDEO).unwrap();
	// Video pushed ahead of it starts the PES no earlier than its own due slot.
	schedule.push(2, timing(3_160), unit(2, 2), true).unwrap();
	let frames = (0..5).map(|i| (ms(3_200 + 32 * i), 2_560)).collect();
	schedule
		.push_frames(
			1,
			Timing {
				by: ms(3_199),
				decode: ms(3_200),
			},
			audio(12_800),
			false,
			frames,
		)
		.unwrap();
	while schedule.queued() {
		schedule.next(Some(u128::MAX)).unwrap();
	}
}

fn packet(bytes: &[u8]) -> &crate::TsPacket {
	bytes.try_into().unwrap()
}

#[test]
fn packed_completions_follow_the_final_wire_packet_across_slots() {
	let mut schedule = Schedule::new(Duration::ZERO);
	schedule.set_clock(7);
	schedule.set_rate(Some(3 * PACKET)).unwrap();
	schedule.set_ended(true);
	schedule.complete("first");
	schedule.complete("second");
	schedule
		.push_frames(
			11,
			timing(0),
			unit(11, 5),
			false,
			vec![(0, 2 * PAYLOAD), (ms(25), 3 * PAYLOAD)],
		)
		.unwrap();
	let mut media = 0;
	let mut completed = Vec::new();
	let mut slots = 0;
	while let Some(mut slot) = schedule.advance(None, false).unwrap() {
		slots += 1;
		let (wire, mut done) = slot.layout(packet(&unit(7, 1)), 100, &crate::NULL_PACKET);
		for (index, p) in wire.as_chunks::<188>().0.iter().enumerate() {
			if pid(p) == 11 {
				media += 1;
			}
			if done.front().is_some_and(|(through, _)| *through == index + 1) {
				assert_eq!((pid(p), media), (11, 5));
				completed.extend(done.pop_front().unwrap().1);
			}
		}
		assert!(done.is_empty());
	}
	assert!(slots > 1);
	assert_eq!(completed, ["first", "second"]);
}

#[test]
fn refuse_invalid_grid_and_truncated_packets_before_queueing() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	for rate in [0, PACKET, MAX_MUX_RATE + 1] {
		assert!(matches!(schedule.set_rate(Some(rate)), Err(Error::MuxRate(_))));
	}
	assert!(matches!(
		schedule.set_buffer(7, Buffer { leak: Some(0), ..VIDEO }),
		Err(Error::Buffer(7))
	));
	let mut invalid = unit(7, 1);
	invalid[3] = 0x30;
	invalid[4] = 255;
	for packets in [vec![0x47; 187], invalid] {
		assert!(matches!(
			schedule.push(7, timing(10), packets, false),
			Err(Error::Packets)
		));
	}
	assert!(schedule.is_empty());
}

#[test]
fn placed_frames_free_room_at_the_next_slot_boundary() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_rate(Some(RATE)).unwrap();
	schedule
		.set_buffer(
			1,
			Buffer {
				size: Some(2592),
				..VIDEO
			},
		)
		.unwrap();
	schedule
		.push_placed(
			1,
			(ms(950), ms(1000)),
			0,
			audio(5120),
			false,
			vec![(ms(1000), 2560), (ms(1032), 2560)],
		)
		.unwrap();
	let out = drain(&mut schedule);
	let last = out.iter().rev().find(|(_, pids, _)| pids.contains_key(&1)).unwrap().0;
	assert_eq!(last, 41, "the second frame fits between 1000 and 1025 ms");
}

#[test]
fn rejected_unit_does_not_commit_tables_or_lose_delivery_data() {
	let mut schedule = Schedule::new(Duration::ZERO);
	schedule.set_tables(100);
	schedule
		.set_psi(Psi {
			packets: [unit(0, 1), unit(100, 1)].concat(),
			flagged: None,
			clock: 7,
		})
		.unwrap();
	schedule
		.set_buffer(
			1,
			Buffer {
				size: Some(256),
				..VIDEO
			},
		)
		.unwrap();
	schedule.lead(Tables {
		rate: Some(RATE),
		added: vec![1],
	});
	schedule.complete(77);
	assert!(matches!(
		schedule.push(1, timing(25), audio(300), false),
		Err(Error::Unit { .. })
	));
	assert!(schedule.advance(None, false).unwrap().is_none());
	schedule.push(1, timing(50), audio(200), false).unwrap();
	let mut tables = 0;
	let mut delivered = Vec::new();
	while let Some(mut out) = schedule.advance(None, false).unwrap() {
		tables += out.tables;
		for (_, items) in out.layout(packet(&unit(7, 1)), 100, &crate::NULL_PACKET).1 {
			delivered.extend(items);
		}
	}
	assert_eq!((tables, delivered), (1, vec![77]));
}

#[test]
fn final_removal_outlasts_the_transport_deadline() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule
		.push(
			1,
			Timing {
				by: ms(1000),
				decode: ms(1001),
			},
			unit(1, 1),
			false,
		)
		.unwrap();
	assert_eq!(drain(&mut schedule).last().unwrap().0, 41);
}

#[test]
fn skipping_an_empty_live_grid_flags_only_the_resumed_slot() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.push(1, timing(100), unit(1, 1), false).unwrap();
	drain(&mut schedule);
	schedule.skip_empty(200).unwrap();
	assert!(schedule.advance(Some(202), true).unwrap().unwrap().discontinuity);
	assert!(!schedule.advance(Some(202), true).unwrap().unwrap().discontinuity);
}

fn packet_start(pcr: u64, rate: f64) -> f64 {
	pcr as f64 / SYSTEM_CLOCK as f64 - crate::PCR_OFFSET as f64 * 8.0 / rate
}
