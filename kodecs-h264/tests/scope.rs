//! What the parser takes beyond the decoder's scope: fields, MBAFF, high bit depth, 4:0:0,
//! 4:2:2, 4:4:4, and streams over their level, checked against ffmpeg's reading of them.

use kodecs_h264::{Error, Level, Marking, Mmco, Parser, Profile, SliceHeader, Sps, Unit};

fn fixture(name: &str) -> Vec<u8> {
	std::fs::read(format!(
		"{}/tests/data/{name}",
		std::env::var("CARGO_MANIFEST_DIR").unwrap()
	))
	.unwrap()
}

/// Every slice header of a stream, with the SPS and PPS `pic_init_qp` each parsed against.
fn slices(name: &str) -> Vec<(SliceHeader, Sps, i32)> {
	let data = fixture(name);
	let mut parser = Parser::new(1 << 20);
	let mut stream = &data[..];
	let mut out = Vec::new();
	while let Some(unit) = parser.next(&mut stream).unwrap_or_else(|err| panic!("{name}: {err}")) {
		if let Unit::Slice { header, sps, pps, .. } = unit {
			out.push((header, Sps::clone(&sps), pps.pic_init_qp));
		}
	}
	out
}

/// The memory management operations as `slices.tsv` lists them: `op:arg:arg`, comma separated.
fn mmco(marking: &Option<Marking>) -> String {
	let ops = match marking {
		Some(Marking::Adaptive(ops)) if !ops.is_empty() => ops,
		_ => return "-".into(),
	};
	let op = |op: &Mmco| match *op {
		Mmco::ForgetShort(d) => format!("1:{d}"),
		Mmco::ForgetLong(n) => format!("2:{n}"),
		Mmco::ShortToLong(d, i) => format!("3:{d}:{i}"),
		Mmco::MaxLong(m) => format!("4:{m}"),
		Mmco::ForgetAll => "5".into(),
		Mmco::CurrentToLong(i) => format!("6:{i}"),
	};
	ops.iter().map(op).collect::<Vec<_>>().join(",")
}

/// Each slice header reads as ffmpeg's `trace_headers` bitstream filter read it, to the bit.
/// `tests/data/slices.tsv` holds its reading: one row per slice of a fixture, in order.
#[test]
fn slice_headers_match_ffmpeg() {
	let table = std::fs::read_to_string(format!(
		"{}/tests/data/slices.tsv",
		std::env::var("CARGO_MANIFEST_DIR").unwrap()
	))
	.unwrap();
	let mut rows: Vec<Vec<&str>> = table.lines().map(|line| line.split('\t').collect()).collect();
	let mut checked = 0;
	while let Some(first) = rows.first() {
		let name = first[0];
		let count = rows.iter().take_while(|row| row[0] == name).count();
		let expected: Vec<_> = rows.drain(..count).collect();
		let parsed = slices(name);
		assert_eq!(parsed.len(), expected.len(), "{name}: slice count");
		for ((header, _, pic_init_qp), row) in parsed.iter().zip(&expected) {
			let field = |b: bool| u8::from(b).to_string();
			let actual = [
				name.to_string(),
				row[1].to_string(),
				header.slice_type_raw.to_string(),
				header.first_mb_in_slice.to_string(),
				header.frame_num.to_string(),
				field(header.field_pic),
				field(header.bottom_field),
				header.idr_pic_id.map_or("-".into(), |id| id.to_string()),
				header.pic_order_cnt_lsb.to_string(),
				header.delta_pic_order_cnt_bottom.to_string(),
				header.delta_pic_order_cnt[0].to_string(),
				header.delta_pic_order_cnt[1].to_string(),
				(header.slice_qp - pic_init_qp).to_string(),
				mmco(&header.marking),
				header.header_bit_size.to_string(),
			];
			assert_eq!(actual.as_slice(), row.as_slice(), "{name}");
			checked += 1;
		}
	}
	assert_eq!(checked, 210);
}

/// The sequence each stream codes, and whether the decoder's scope covers it.
#[test]
fn sequences_and_decoder_scope() {
	// name, profile, chroma_format_idc, luma and chroma bit depth, frame_mbs_only, MBAFF, the
	// decoder's verdict.
	let cases = [
		(
			"bframes_64x64_pattern_30f.h264",
			Profile::High,
			1,
			(8, 8),
			true,
			false,
			Ok(()),
		),
		(
			"gray_64x64_4f.h264",
			Profile::High,
			0,
			(8, 8),
			true,
			false,
			Err(Error::Unsupported),
		),
		(
			"high10_64x64_6f.h264",
			Profile::High10,
			1,
			(10, 10),
			true,
			false,
			Err(Error::Unsupported),
		),
		(
			"high422_interlaced_64x64_6f.h264",
			Profile::High422P,
			2,
			(10, 10),
			false,
			true,
			Err(Error::Unsupported),
		),
		(
			"high444_cqm_64x64_6f.h264",
			Profile::High444P,
			3,
			(8, 8),
			true,
			false,
			Err(Error::Unsupported),
		),
		(
			"high444_lossless_64x64_2f.h264",
			Profile::High444P,
			3,
			(8, 8),
			true,
			false,
			Err(Error::Unsupported),
		),
		(
			"kyrion_1080i_headers.h264",
			Profile::High,
			1,
			(8, 8),
			false,
			true,
			Err(Error::Unsupported),
		),
		(
			"mbaff_64x64_8f.h264",
			Profile::High,
			1,
			(8, 8),
			false,
			true,
			Err(Error::Unsupported),
		),
		(
			"overlevel_512x16_4f.h264",
			Profile::High,
			1,
			(8, 8),
			true,
			false,
			Err(Error::Level),
		),
	];
	for (name, profile, chroma, depth, frame_mbs_only, mbaff, scope) in cases {
		let parsed = slices(name);
		let (_, sps, _) = parsed.first().unwrap();
		assert_eq!(sps.profile, profile, "{name}");
		assert_eq!(sps.chroma_format_idc, chroma, "{name}");
		assert_eq!((sps.bit_depth_luma, sps.bit_depth_chroma), depth, "{name}");
		assert_eq!(
			(sps.frame_mbs_only, sps.mb_adaptive_frame_field),
			(frame_mbs_only, mbaff),
			"{name}"
		);
		assert_eq!(sps.check_decoder_scope(), scope, "{name}");
	}

	// The broadcast capture codes 1920x1080 as field pairs and MBAFF frames.
	let parsed = slices("kyrion_1080i_headers.h264");
	let (_, sps, _) = &parsed[0];
	assert_eq!((sps.width_mbs, sps.height_mbs, sps.level), (120, 68, Level::L4));
	let fields = parsed.iter().filter(|(h, ..)| h.field_pic).count();
	let bottom = parsed.iter().filter(|(h, ..)| h.bottom_field).count();
	assert_eq!((parsed.len(), fields, bottom), (174, 96, 48));

	// x264 writes level 1 for 512x16 with 16 references: 32 macroblocks wide, past
	// Sqrt(8 * MaxFS) = 28, and a DPB of 12 frames.
	let (_, sps, _) = &slices("overlevel_512x16_4f.h264")[0];
	assert_eq!(
		(sps.level, sps.width_mbs, sps.max_num_ref_frames, sps.max_dpb_frames),
		(Level::L1, 32, 16, 12)
	);

	// Lossless 4:4:4 bypasses the transform at QP'Y 0.
	let (_, sps, _) = &slices("high444_lossless_64x64_2f.h264")[0];
	assert!(sps.transform_bypass);
}

/// 4:4:4 brings six 8x8 scaling lists, and the chroma ones fall back to the list of their
/// kind before them.
#[test]
fn chroma_444_scaling_lists() {
	let data = fixture("high444_cqm_64x64_6f.h264");
	let mut parser = Parser::new(1 << 20);
	let mut stream = &data[..];
	while let Some(unit) = parser.next(&mut stream).unwrap() {
		if let Unit::Pps(pps) = unit {
			let scaling = pps.scaling.as_ref().unwrap();
			let lists: Vec<&[u8]> = scaling.lists_8x8.chunks(64).collect();
			assert_eq!(lists.len(), 6);
			// x264 was given intra lists of 6 to 69 and inter lists of 70 down to 7, in raster order.
			assert_eq!(lists[0][0], 6);
			assert_eq!(lists[1][0], 70);
			for (i, list) in lists.iter().enumerate().skip(2) {
				assert_eq!(list, &lists[i - 2], "list {}", i + 6);
			}
			return;
		}
	}
	panic!("the fixture holds a PPS");
}
