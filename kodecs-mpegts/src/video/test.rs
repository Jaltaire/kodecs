use super::*;
use std::sync::{Arc, atomic::Ordering};

fn pending(staging: &Arc<crate::Staging>, data: &[u8], pts: Option<u64>) -> Pes {
	let start = crate::psi::PesStart {
		header: &[],
		stream_id: 0xe0,
		pts,
		dts: None,
		data_len: None,
		data,
	};
	Pes::start(staging.clone(), &start, pts, crate::Carriage::Payload).unwrap()
}

fn drain(assembly: &mut Assembly, eof: bool, units: &mut Vec<Unit>) {
	while let Some(unit) = assembly.next(eof).unwrap() {
		units.push(unit);
	}
}

#[test]
fn prefix_ownership_and_staging_follow_the_bytes() {
	// Every cut of the required prefix and slice, for both 3/4-byte prefixes,
	// with and without a preceding AU awaiting its boundary. A continuation's
	// unrelated PTS never restamps this AU.
	for lead in [false, true] {
		for prefix in [&[0, 0, 1][..], &[0, 0, 0, 1][..]] {
			let data = [prefix, &[0x65, 0x80, 0xab, 0xcd]].concat();
			for cut in 1..data.len() {
				let staging = Arc::default();
				let mut assembly = Assembly::new(Codec::Avc);
				let mut units = Vec::new();
				if lead {
					assembly
						.push(pending(&staging, &[0, 0, 1, 0x65, 0x80, 0x11], None))
						.unwrap();
				}
				assembly.push(pending(&staging, &data[..cut], Some(90_000))).unwrap();
				drain(&mut assembly, false, &mut units);
				if !lead {
					assert_eq!(staging.bytes.load(Ordering::Relaxed), cut);
				}
				assembly.push(pending(&staging, &data[cut..], Some(180_000))).unwrap();
				drain(&mut assembly, false, &mut units);
				drain(&mut assembly, true, &mut units);
				assert_eq!(units.len(), 1 + usize::from(lead));
				let unit = units.last().unwrap();
				let owner = if prefix.len() == 4 && cut == 1 { 2 } else { 1 };
				assert_eq!(unit.pts.unwrap().micros() / 1_000_000, owner, "lead {lead} cut {cut}");
				assert_eq!(
					unit.data.as_ref(),
					[START_CODE.as_ref(), &[0x65, 0x80, 0xab, 0xcd]].concat()
				);
				if !lead {
					assert_eq!(staging.bytes.load(Ordering::Relaxed), unit.data.len());
				}
				drop(units);
				assembly.reset();
				assert_eq!(staging.bytes.load(Ordering::Relaxed), 0);
				assert_eq!(staging.units.load(Ordering::Relaxed), 0);
			}
		}
	}
}

#[test]
fn every_standard_opener_starts_the_next_au() {
	let avc = [6, 7, 8, 9, 14, 15, 16, 17, 18].map(|kind| vec![kind]);
	let hevc = [32, 33, 34, 35, 39, 41, 44, 48, 55].map(|kind| vec![kind << 1, 0x01]);
	let cases = [
		(Codec::Avc, vec![0x65, 0x80], vec![0x61, 0x80], avc),
		(Codec::Hevc, vec![0x26, 0x01, 0x80], vec![0x02, 0x01, 0x80], hevc),
	];
	for (codec, first, next, openers) in cases {
		for opener in openers {
			let staging = Arc::default();
			let mut assembly = Assembly::new(codec);
			let data = [&[0, 0, 1][..], &first, &[0, 0, 1], &opener, &[0, 0, 1], &next].concat();
			assembly.push(pending(&staging, &data, Some(90_000))).unwrap();
			let mut units = Vec::new();
			drain(&mut assembly, true, &mut units);
			assert_eq!(units.len(), 2, "opener {opener:?}");
			assert_eq!(
				&units[1].data[..START_CODE.len() + opener.len()],
				[START_CODE.as_ref(), &opener].concat()
			);
		}
	}
}

/// An enhancement layer's picture and the non-VCL units before it ride in their base
/// picture's AU, as `h265::Split` frames them, and only the base layer's EOS ends it.
#[test]
fn hevc_enhancement_layers_stay_in_the_base_access_unit() {
	// nuh_layer_id 1 sets 0x08 of the second header byte.
	let base = [0x26, 0x01, 0x80, 0xaa];
	let layered = [
		vec![0x40, 0x09, 0x01],       // VPS
		vec![0x42, 0x09, 0x01],       // SPS
		vec![0x44, 0x09, 0x01],       // PPS
		vec![0x46, 0x09, 0x50],       // AUD
		vec![0x4e, 0x09, 0x01],       // prefix SEI
		vec![0x48, 0x09, 0x01],       // EOS
		vec![0x26, 0x09, 0x80, 0xbb], // IDR, first slice segment
	];
	let next = [0x02, 0x01, 0x80, 0xcc];
	for nal in layered {
		let staging = Arc::default();
		let mut assembly = Assembly::new(Codec::Hevc);
		let data = [&[0, 0, 1][..], &base, &[0, 0, 1], &nal, &[0, 0, 1], &next].concat();
		assembly.push(pending(&staging, &data, Some(90_000))).unwrap();
		let mut units = Vec::new();
		drain(&mut assembly, true, &mut units);
		assert_eq!(units.len(), 2, "layer 1 {nal:02x?}");
		assert_eq!(
			units[0].data.as_ref(),
			[START_CODE.as_ref(), &base, &START_CODE, &nal].concat()
		);
		assert!(!units[0].end_sequence);
		assert_eq!(units[1].data.as_ref(), [START_CODE.as_ref(), &next].concat());
	}

	// A layer-1 EOS trailing the base EOS that closed the AU joins neither AU.
	let (eos, layered_eos) = ([0x48, 0x01], [0x48, 0x09]);
	let staging = Arc::default();
	let mut assembly = Assembly::new(Codec::Hevc);
	let data = [
		&[0, 0, 1][..],
		&base,
		&[0, 0, 1],
		&eos,
		&[0, 0, 1],
		&layered_eos,
		&[0, 0, 1],
		&next,
	]
	.concat();
	assembly.push(pending(&staging, &data, Some(90_000))).unwrap();
	let mut units = Vec::new();
	drain(&mut assembly, true, &mut units);
	assert_eq!(units.len(), 2);
	assert_eq!(
		units[0].data.as_ref(),
		[START_CODE.as_ref(), &base, &START_CODE, &eos].concat()
	);
	assert!(units[0].end_sequence);
	assert_eq!(units[1].data.as_ref(), [START_CODE.as_ref(), &next].concat());
}

/// A reserved VCL type opens no picture, as `h265::Split` frames it, even with the bit a
/// first slice segment sets.
#[test]
fn hevc_reserved_vcl_types_open_no_access_unit() {
	let base = [0x26, 0x01, 0x80, 0xaa];
	let next = [0x02, 0x01, 0x80, 0xcc];
	for kind in [10u8, 15, 24, 31] {
		let reserved = [kind << 1, 0x01, 0x80];
		let staging = Arc::default();
		let mut assembly = Assembly::new(Codec::Hevc);
		let data = [&[0, 0, 1][..], &base, &[0, 0, 1], &reserved, &[0, 0, 1], &next].concat();
		assembly.push(pending(&staging, &data, Some(90_000))).unwrap();
		let mut units = Vec::new();
		drain(&mut assembly, true, &mut units);
		assert_eq!(units.len(), 2, "type {kind}");
		assert_eq!(
			units[0].data.as_ref(),
			[START_CODE.as_ref(), &base, &START_CODE, &reserved].concat()
		);
	}
}

/// A partition B or C whose partition A was lost joins no AU, and its PES stamp stays with
/// the next AU that opens.
#[test]
fn avc_orphaned_data_partitions_are_dropped() {
	let (p, a, b, c, aud) = (
		[0x41, 0x80, 0x01],
		[0x62, 0x80, 0x11],
		[0x63, 0x80, 0x22],
		[0x64, 0x80, 0x33],
		[0x09, 0xf0, 0x00],
	);
	let annexb = |nals: &[&[u8]]| -> Vec<u8> {
		nals.iter()
			.flat_map(|nal| [START_CODE.as_ref(), nal].concat())
			.collect()
	};
	let staging = Arc::default();
	let mut assembly = Assembly::new(Codec::Avc);
	for (pts, nals) in [
		// Leading the stream, then behind an unpartitioned picture, then once an AUD has
		// opened the next AU.
		(9_000, &[&b[..], &c][..]),
		(90_000, &[&p]),
		(180_000, &[&b, &c]),
		(270_000, &[&a, &b, &c]),
		(360_000, &[&aud, &b, &c]),
		(450_000, &[&a, &b, &c]),
	] {
		assembly.push(pending(&staging, &annexb(nals), Some(pts))).unwrap();
	}
	let mut units = Vec::new();
	drain(&mut assembly, true, &mut units);
	let got: Vec<_> = units
		.iter()
		.map(|unit| (unit.pts.unwrap().micros(), unit.data.to_vec()))
		.collect();
	assert_eq!(
		got,
		[
			(1_000_000, annexb(&[&p])),
			(3_000_000, annexb(&[&a, &b, &c])),
			(4_000_000, annexb(&[&aud, &a, &b, &c])),
		]
	);
}

/// Back-to-back start codes frame an empty NAL, which is refused rather than classified.
#[test]
fn an_empty_nal_is_refused() {
	for codec in [Codec::Avc, Codec::Hevc] {
		let staging = Arc::default();
		let mut assembly = Assembly::new(codec);
		assembly
			.push(pending(&staging, &[0, 0, 1, 0, 0, 1, 0x41, 0x80], Some(90_000)))
			.unwrap();
		assert!(assembly.next(true).is_err());
	}
}

/// Data partitions B and C open with slice_id, whose 0 sets the bit first_mb_in_slice 0
/// would, yet belong to the picture their partition A began.
#[test]
fn avc_data_partitions_b_and_c_stay_with_their_picture() {
	let picture = [
		&[0, 0, 1, 0x62, 0x80, 0x11][..],
		&[0, 0, 1, 0x63, 0x80, 0x22],
		&[0, 0, 1, 0x64, 0x80, 0x33],
	]
	.concat();
	let staging = Arc::default();
	let mut assembly = Assembly::new(Codec::Avc);
	assembly
		.push(pending(&staging, &[&picture[..], &picture].concat(), Some(90_000)))
		.unwrap();
	let mut units = Vec::new();
	drain(&mut assembly, true, &mut units);
	assert_eq!(units.len(), 2);
	let expected = [
		START_CODE.as_ref(),
		&[0x62, 0x80, 0x11],
		&START_CODE,
		&[0x63, 0x80, 0x22],
		&START_CODE,
		&[0x64, 0x80, 0x33],
	]
	.concat();
	for unit in &units {
		assert_eq!(unit.data.as_ref(), expected);
	}
}

#[test]
fn tiny_pes_fragments_release_spent_stamp_metadata() {
	let staging = Arc::default();
	let mut assembly = Assembly::new(Codec::Avc);
	let data = [&[0, 0, 1, 0x65, 0x80][..], &vec![0xff; 4096]].concat();
	for (i, byte) in data.iter().enumerate() {
		assembly
			.push(pending(&staging, &[*byte], Some(if i == 0 { 90_000 } else { 180_000 })))
			.unwrap();
		assert!(assembly.next(false).unwrap().is_none());
		// At most three possible prefix bytes, one scanned byte range,
		// and the current AU's stamp remain independently owned.
		assert!(staging.units.load(Ordering::Relaxed) <= 5);
	}
	assembly
		.push(pending(&staging, &[0, 0, 1, 0x65, 0x80], Some(270_000)))
		.unwrap();
	let first = assembly.next(false).unwrap().unwrap();
	assert_eq!(first.pts.unwrap().micros() / 1_000_000, 1);
	assert_eq!(&first.data[4..], &data[3..]);
	let second = assembly.next(true).unwrap().unwrap();
	assert_eq!(second.pts.unwrap().micros() / 1_000_000, 3);
	drop((first, second));
	assembly.reset();
	assert_eq!(staging.bytes.load(Ordering::Relaxed), 0);
	assert_eq!(staging.units.load(Ordering::Relaxed), 0);
}

#[test]
fn a_pes_opening_mid_nal_is_acquired_at_its_first_start_code() {
	// The orphan bytes end in a partial start code the next PES completes, at a join and
	// after a break alike.
	for reset in [false, true] {
		let staging = Arc::default();
		let mut assembly = Assembly::new(Codec::Avc);
		if reset {
			assembly
				.push(pending(&staging, &[0, 0, 1, 0x65, 0x80, 0x11], Some(90_000)))
				.unwrap();
			assert!(assembly.next(false).unwrap().is_none());
			assembly.reset();
		}
		assembly
			.push(pending(&staging, &[0x9a, 0xbc, 0xde, 0xf0, 0, 0, 0], Some(180_000)))
			.unwrap();
		assert!(assembly.next(false).unwrap().is_none());
		assert_eq!(
			staging.bytes.load(Ordering::Relaxed),
			3,
			"only a possible start code is kept"
		);
		assembly.push(pending(&staging, &[1, 0x65, 0x80, 0x22], None)).unwrap();
		let unit = assembly
			.next(true)
			.unwrap()
			.expect("the picture after the orphan bytes");
		assert_eq!(unit.data.as_ref(), [START_CODE.as_ref(), &[0x65, 0x80, 0x22]].concat());
		assert_eq!(unit.pts.unwrap().micros() / 1_000_000, 2, "its PES's timestamp");
		drop(unit);
		assembly.reset();
		assert_eq!(staging.bytes.load(Ordering::Relaxed), 0);
		assert_eq!(staging.units.load(Ordering::Relaxed), 0);
	}
}

#[test]
fn lost_tail_releases_bytes_stamps_and_clock() {
	let staging = Arc::default();
	let mut assembly = Assembly::new(Codec::Avc);
	assembly
		.push(pending(&staging, &[0, 0, 1, 0x65, 0x80], Some(90_000)))
		.unwrap();
	assert!(assembly.next(false).unwrap().is_none());
	assembly.reset();
	assert_eq!(staging.bytes.load(Ordering::Relaxed), 0);
	assert_eq!(staging.units.load(Ordering::Relaxed), 0);
	assembly.push(pending(&staging, &[0, 0, 1, 0x65, 0x80], None)).unwrap();
	let unit = assembly.next(true).unwrap().unwrap();
	assert!(unit.pts.is_none());
}

#[test]
fn empty_pes_split_preserves_the_picture_timestamp() {
	let mut pes = pending(&Arc::default(), &[], Some(90_000));
	pes.dts = Some(87_000);
	let mut assembly = Assembly::new(Codec::Avc);
	assembly.push(pes.split().unwrap()).unwrap();
	pes.push(&[0, 0, 1, 0x65, 0x80, 0xcd]).unwrap();
	assembly.push(pes).unwrap();
	let unit = assembly.next(true).unwrap().unwrap();
	assert_eq!((unit.pts, unit.reorder), (Some(Timestamp::Ticks(90_000)), Some(3000)));
}

#[test]
fn a_join_mid_hevc_picture_keeps_the_stamp_for_the_first_intact_picture() {
	let bytes = [0, 0, 1, 0x02, 1, 0x21, 0xaa, 0, 0, 1, 0x26, 1, 0x80, 0xbb];
	let mut assembly = Assembly::new(Codec::Hevc);
	assembly.push(pending(&Arc::default(), &bytes, Some(90_000))).unwrap();
	let unit = assembly.next(true).unwrap().unwrap();
	assert_eq!(unit.data.as_ref(), [0, 0, 0, 1, 0x26, 1, 0x80, 0xbb]);
	assert_eq!(unit.pts, Some(Timestamp::Ticks(90_000)));
	assert!(assembly.next(true).unwrap().is_none());
}
