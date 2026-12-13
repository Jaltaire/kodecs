use super::*;

fn slice(frame: u32, lsb: u16, reference: bool, idr: bool) -> AvcSlice {
	AvcSlice {
		header: AvcHeader {
			frame_num: frame,
			pic_order_cnt_lsb: lsb.into(),
			..Default::default()
		},
		idr,
		reference,
	}
}

/// POC type 0 with a four-bit LSB, the narrowest the syntax allows.
fn lsb_sps() -> AvcSps {
	AvcSps {
		log2_max_frame_num: 4,
		pic_order_cnt: kodecs_h264::PicOrderCnt::Lsb { log2_max_lsb: 4 },
	}
}

#[test]
fn sparse_reordered_pocs_and_wrap_use_the_previous_reference() {
	let mut state = AvcPoc::default();
	let sps = lsb_sps();
	for (frame, lsb, reference, expected) in [
		(0, 0, true, 0),
		(1, 6, true, 6),
		(2, 2, false, 2),
		(2, 7, false, 7),
		(2, 14, true, 14),
		(3, 2, true, 18),
		(4, 15, false, 15),
		(4, 4, true, 20),
	] {
		assert_eq!(
			state
				.compute(&slice(frame, lsb, reference, frame == 0), &sps)
				.unwrap()
				.0,
			expected
		);
	}
}

#[test]
fn poc_types_one_and_two_keep_cycle_offsets_and_nonreference_pictures() {
	let mut sps = AvcSps {
		log2_max_frame_num: 4,
		pic_order_cnt: kodecs_h264::PicOrderCnt::Cycle {
			delta_always_zero: false,
			offset_for_non_ref_pic: -1,
			offset_for_top_to_bottom_field: 0,
			offset_for_ref_frame: vec![2, 4],
		},
	};
	let mut state = AvcPoc::default();
	for (frame, reference, expected) in [(0, true, 0), (1, true, 2), (2, true, 6), (3, false, 5), (3, true, 8)] {
		assert_eq!(
			state.compute(&slice(frame, 0, reference, frame == 0), &sps).unwrap().0,
			expected
		);
	}
	sps.pic_order_cnt = kodecs_h264::PicOrderCnt::Decode;
	let mut state = AvcPoc::default();
	for (frame, reference, expected) in [
		(0, true, 0),
		(15, true, 30),
		(0, false, 31),
		(0, true, 32),
		(1, true, 34),
	] {
		assert_eq!(
			state
				.compute(&slice(frame, 0, reference, frame == 0 && expected == 0), &sps)
				.unwrap()
				.0,
			expected
		);
	}
}

#[test]
fn mmco_five_renumbers_future_pictures_without_reusing_the_old_clock() {
	let sps = lsb_sps();
	let mut state = AvcPoc::default();
	state.compute(&slice(0, 0, true, true), &sps).unwrap();
	let mut reset = slice(1, 6, true, false);
	reset.header.mmco5 = true;
	assert_eq!(state.compute(&reset, &sps).unwrap(), (6, true));
	assert_eq!(state.compute(&slice(1, 2, true, false), &sps).unwrap().0, 2);
}

/// A time before the media clock's zero is refused, even one under a microsecond that integer
/// division would truncate to 0.
#[test]
fn inferred_clock_refuses_a_negative_time() {
	let mut clock = Clock::default();
	let rate = Rate::new(1, 1_000_000_000);
	clock.stamp(Some(Timestamp::Ticks(0)), 1, rate, true).unwrap();
	assert!(clock.stamp(None, 0, rate, false).is_err());
	assert_eq!(clock.stamp(None, 2, rate, false).unwrap().micros(), 0);
}

/// The VUI requires both terms positive, so a zero signals no clock rather than dividing by it.
#[test]
fn a_zero_vui_term_signals_no_clock() {
	assert!(Rate::new(0, 90_000).is_none());
	assert!(Rate::new(1, 0).is_none());
	assert!(Rate::new(1, 90_000).is_some());
}

#[test]
fn inferred_clock_rounds_only_after_combining_anchor_and_signed_poc_distance() {
	let mut clock = Clock::default();
	let rate = Rate::new(1001, 60_000);
	let anchor = Timestamp::Ticks(123_123);
	clock.stamp(Some(anchor), 6, rate, true).unwrap();
	for poc in [2, 7, 12, 60_006] {
		let got = clock.stamp(None, poc, rate, false).unwrap();
		let expected = (123_123i128 * 2 + (i128::from(poc) - 6) * 3003) * 1_000_000 / 180_000;
		assert_eq!(got.micros(), expected as u128);
	}
	assert!(
		clock.stamp(None, 0, rate, true).is_err(),
		"a new POC epoch needs its own anchor"
	);
	assert!(
		clock.stamp(None, 1, None, false).is_err(),
		"a missing clock never repeats an earlier PTS"
	);
}

/// Each field of a pair takes its own count: the top field's, or the bottom's past
/// `offset_for_top_to_bottom_field`.
#[test]
fn fields_take_their_own_parity_count() {
	let field = |frame, lsb, bottom, idr| {
		let mut slice = slice(frame, lsb, true, idr);
		slice.header.field_pic = true;
		slice.header.bottom_field = bottom;
		slice
	};
	let mut state = AvcPoc::default();
	for (frame, lsb, bottom, expected) in [(0, 0, false, 0), (0, 1, true, 1), (1, 4, false, 4), (1, 5, true, 5)] {
		assert_eq!(
			state
				.compute(&field(frame, lsb, bottom, expected == 0), &lsb_sps())
				.unwrap()
				.0,
			expected
		);
	}
	let sps = AvcSps {
		log2_max_frame_num: 4,
		pic_order_cnt: kodecs_h264::PicOrderCnt::Cycle {
			delta_always_zero: true,
			offset_for_non_ref_pic: 0,
			offset_for_top_to_bottom_field: 1,
			offset_for_ref_frame: vec![2],
		},
	};
	let mut state = AvcPoc::default();
	for (frame, bottom, expected) in [(0, false, 0), (0, true, 1), (1, false, 2), (1, true, 3)] {
		assert_eq!(
			state
				.compute(&field(frame, 0, bottom, frame == 0 && !bottom), &sps)
				.unwrap()
				.0,
			expected
		);
	}
}

// libx264's Constrained Baseline 64x64 stream: its SPS, PPS, and the start of its IDR slice.
const SPS: [u8; 23] = [
	0x67, 0x42, 0xc0, 0x0a, 0xd9, 0x04, 0x26, 0xc0, 0x44, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0xf0,
	0x3c, 0x48, 0x99, 0x20,
];
const PPS: [u8; 5] = [0x68, 0xcb, 0x83, 0xcb, 0x20];
const IDR: [u8; 12] = [0x65, 0x88, 0x84, 0x1d, 0xf1, 0x08, 0x8a, 0xb8, 0x30, 0x21, 0x69, 0xc0];

fn annexb(nals: &[&[u8]]) -> Vec<u8> {
	nals.iter().flat_map(|nal| [&[0, 0, 0, 1][..], nal].concat()).collect()
}

fn unit(nals: &[&[u8]]) -> Unit {
	Unit {
		data: annexb(nals).into(),
		pts: Some(Timestamp::Micros(0)),
		reorder: None,
		end_sequence: false,
		_retained: super::super::Retained::new(Arc::default()),
	}
}

/// Only parameter sets and slices reach the AVC parser, so an SEI with a damaged header
/// costs no access unit its clock.
#[test]
fn avc_skips_a_damaged_sei() {
	// An SEI setting forbidden_zero_bit.
	let mut clock = Clock::default();
	clock
		.avc(&unit(&[&SPS, &PPS, &[0x86, 0x05], &IDR]), std::iter::empty())
		.unwrap();
	assert!(clock.avc_ctx.is_some(), "the damaged SEI dropped the parser");
}

/// A retained set the parser refuses, here a PPS the splitter kept after reading only its id,
/// is parsed once per snapshot, not once per picture, and new retained sets are still taken.
#[test]
fn avc_bootstrap_parses_each_retained_snapshot_once() {
	// pic_parameter_set_id 1, cut short after its first flags.
	const TRUNCATED: [u8; 2] = [0x68, 0x4e];
	let bad = [
		Bytes::from_static(&SPS),
		Bytes::from_static(&PPS),
		Bytes::from_static(&TRUNCATED),
	];
	let mut clock = Clock::default();
	clock
		.avc(&unit(&[&SPS, &PPS, &TRUNCATED, &IDR]), std::iter::empty())
		.unwrap();
	assert!(clock.avc_ctx.is_none(), "the truncated PPS is refused");
	let mut offered = 0;
	for _ in 0..4 {
		if clock.bootstrap(1) {
			offered += 1;
			clock.avc(&unit(&[&IDR]), bad.iter()).unwrap();
		}
	}
	assert_eq!(offered, 1);
	assert!(clock.avc_ctx.is_none());

	assert!(clock.bootstrap(2));
	clock.avc(&unit(&[&IDR]), bad[..2].iter()).unwrap();
	assert!(clock.avc_ctx.is_some());
	assert!(!clock.bootstrap(2 + 1), "a primed clock needs no sets");
}

#[test]
fn hevc_times_only_a_first_slice_segment() {
	// An x265 200x130 IDR in two slices: its parameter sets and each slice's header and first bytes.
	const VPS: &str = "40010c01ffff01600000030090000003000003003c959009";
	const SPS: &str =
		"42010101600000030090000003000003003ca01920227c996564b932bc05a020000003002000000303cc0192cdc003d08000f42440";
	const PPS: &str = "4401c173d109";
	const FIRST: &str = "2801af08215d24c2e22387bd390c";
	const SECOND: &str = "2801273c20c545a614f2e3ccfffb5b87";
	let hex = |s: &str| -> Vec<u8> {
		(0..s.len())
			.step_by(2)
			.map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
			.collect()
	};
	let mut ctx = kodecs_h265::Parser::new(usize::MAX);
	ctx.parse_vps(&kodecs_h265::Nalu::new(&hex(VPS), usize::MAX).unwrap())
		.unwrap();
	ctx.parse_sps(&kodecs_h265::Nalu::new(&hex(SPS), usize::MAX).unwrap())
		.unwrap();
	ctx.parse_pps(&kodecs_h265::Nalu::new(&hex(PPS), usize::MAX).unwrap())
		.unwrap();

	let first = hex(FIRST);
	assert_eq!(
		hevc_picture(&mut ctx, kodecs_h265::Nalu::new(&first, usize::MAX).unwrap())
			.unwrap()
			.0,
		0
	);

	// The second slice parses, but carries a POC only by inheritance from the first.
	let second = hex(SECOND);
	assert!(
		ctx.parse_slice_header(kodecs_h265::Nalu::new(&second, usize::MAX).unwrap())
			.is_ok()
	);
	assert!(hevc_picture(&mut ctx, kodecs_h265::Nalu::new(&second, usize::MAX).unwrap()).is_err());

	// Neither an SEI with an invalid header (nuh_temporal_id_plus1 0) nor a truncated PPS of
	// an id the picture does not use costs it its POC.
	let mut data = Vec::new();
	for nal in [
		hex(VPS),
		hex(SPS),
		hex(PPS),
		vec![0x4e, 0x00, 0x05],
		vec![0x44, 0x01, 0x50],
		first,
	] {
		data.extend_from_slice(&[0, 0, 0, 1]);
		data.extend_from_slice(&nal);
	}
	let unit = Unit {
		data: data.into(),
		pts: Some(Timestamp::Micros(0)),
		reorder: None,
		end_sequence: false,
		_retained: super::super::Retained::new(Arc::default()),
	};
	let mut clock = Clock::default();
	clock.hevc(&unit, std::iter::empty()).unwrap();
	assert!(clock.hevc.is_some());
}
