//! The parsers on inputs chosen to hit each budget, scope, and boundary rule.

/// A length-prefixed sample can keep padding that the Annex B delimiter would consume.
#[test]
fn transport_padding() {
	use kodecs_h264::{Error, Nalu, NaluType, Parser, Sps, Unit};

	let stream = include_bytes!("data/seq_64x64_pattern_5f.h264");
	let mut remaining = stream.as_slice();
	let mut parser = Parser::new(stream.len());
	while let Some(nal) = Nalu::next(&mut remaining, parser.max_nal_bytes()).unwrap() {
		if nal.header.type_ == NaluType::Sps {
			let mut padded = vec![(nal.header.ref_idc << 5) | 7];
			padded.extend_from_slice(nal.payload);
			let plain = Sps::parse(&padded, stream.len()).unwrap();
			padded.extend_from_slice(&[0; 8]);
			assert_eq!(Sps::parse(&padded, stream.len()), Ok(plain.clone()));
			assert_eq!(parser.parse(&padded), Ok(Unit::Sps(plain.clone().into())));
			assert_eq!(parser.sps(plain.id).map(|s| &**s), Some(&plain));
			assert_eq!(parser.parse(&[0; 8]), Err(Error::Range));
			return;
		}
	}
	panic!("fixture must contain an SPS");
}

/// Recovery-point SEI payloads have an explicit byte length and can end at their last bit.
#[test]
fn sei_payload_boundary() {
	use kodecs_h264::{BitReader, Error};

	let mut reader = BitReader::new(&[0b0010_0000]).unwrap();
	assert_eq!(reader.read_ue(), Ok(3));
	assert_eq!(reader.skip_bits(4), Err(Error::Eof));
	assert_eq!(reader.read_bits(3), Ok(0));
	assert_eq!(reader.read_bit(), Err(Error::Eof));
}

/// moq-mux's field-coded 320x240 SPS and short-VUI 1280x720 SPS, both complete NALs.
#[test]
fn catalog_and_decoder_admission() {
	use kodecs_h264::{Error, Level, Parser, Profile, SpsMetadata, Timing};
	let field = [
		0x67, 0xf4, 0x00, 0x15, 0x91, 0x9d, 0x02, 0x82, 0x1f, 0x89, 0xc0, 0x44, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00,
		0x00, 0x03, 0x00, 0xca, 0x7c, 0x50, 0xaa, 0x80,
	];
	let short = [
		0x67, 0x42, 0xc0, 0x1f, 0xda, 0x01, 0x40, 0x16, 0xe9, 0xb8, 0x08, 0x08, 0x0a, 0x00, 0x00, 0x07, 0xd0, 0x00,
		0x01, 0xd4, 0xc0, 0x80,
	];
	let mut parser = Parser::new(field.len());
	let meta = SpsMetadata::parse(&field, field.len()).unwrap();
	assert_eq!((meta.width, meta.height, meta.frame_mbs_only), (320, 240, false));
	let vui = meta.vui.unwrap().unwrap();
	assert_eq!(
		vui.timing,
		Some(Timing {
			num_units_in_tick: 1,
			time_scale: 50,
			fixed_frame_rate: true
		})
	);
	// The parser takes the field-coded SPS, which the decoder's scope leaves out.
	let Ok(kodecs_h264::Unit::Sps(sps)) = parser.parse(&field) else {
		panic!("the field-coded SPS parses");
	};
	assert_eq!(sps.id, meta.id);
	assert_eq!(sps.check_decoder_scope(), Err(Error::Unsupported));
	let meta = SpsMetadata::parse(&short, short.len()).unwrap();
	assert_eq!(
		(meta.profile, meta.constraint_flags, meta.level),
		(Profile::Baseline, 0xc0, Level::L3_1)
	);
	assert_eq!((meta.width, meta.height, meta.frame_mbs_only), (1280, 720, true));
	assert!(meta.vui.is_err());
	assert!(parser.parse(&short).is_err());
	assert!(parser.sps(meta.id).is_none());
	assert_eq!(parser.max_nal_bytes(), field.len());

	let mut missing_flag = short[..9].to_vec();
	missing_flag[8] &= !7;
	let meta = SpsMetadata::parse(&missing_flag, short.len()).unwrap();
	assert_eq!((meta.width, meta.height, meta.vui), (1280, 720, Err(Error::Eof)));

	for level in [Level::Unknown(0), Level::L1] {
		let mut mislabeled = field;
		mislabeled[3] = level.value();
		let meta = SpsMetadata::parse(&mislabeled, mislabeled.len()).unwrap();
		assert_eq!((meta.width, meta.height, meta.level), (320, 240, level));
		assert!(meta.vui.unwrap().unwrap().timing.is_some());
	}

	// An invalid escape after the valid prefix also leaves its catalog fields intact.
	let mut damaged = short[..12].to_vec();
	damaged.extend([0, 0, 3, 4]);
	let meta = SpsMetadata::parse(&damaged, damaged.len()).unwrap();
	assert_eq!((meta.width, meta.height), (1280, 720));
	assert_eq!(meta.vui, Err(Error::Range));
	damaged.pop(); // A terminal escape leaves an SPS RBSP ending in zero.
	let meta = SpsMetadata::parse(&damaged, damaged.len()).unwrap();
	assert_eq!((meta.width, meta.height), (1280, 720));
	assert!(meta.vui.is_err());
	// No VUI was signalled in this 16x16 SPS, but its trailing data is damaged.
	let absent = [0x67, 66, 0, 10, 0xda, 0x79, 0, 0, 3, 4];
	let meta = SpsMetadata::parse(&absent, absent.len()).unwrap();
	assert_eq!((meta.width, meta.height, meta.vui), (16, 16, Err(Error::Range)));
	assert!(SpsMetadata::parse(&short[..4], short.len()).is_err());
}

#[test]
fn raw_budget_counts_padding_and_excludes_delimiters() {
	use kodecs_h264::{Error, Nalu, NaluType, Parser, Sps, SpsMetadata, Unit, unescape};
	let nal = [6, 0x80, 0, 0];
	assert_eq!(Parser::new(4).parse(&nal), Ok(Unit::Other(NaluType::Sei)));
	assert_eq!(Parser::new(3).parse(&nal), Err(Error::Budget));
	assert_eq!(Sps::parse(&nal, 3), Err(Error::Budget));
	assert_eq!(SpsMetadata::parse(&nal, 3), Err(Error::Budget));
	assert_eq!(unescape(&nal, 3), Err(Error::Budget));

	// Include the leading zero and the two padding bytes, even with a second delimiter.
	let stream = [0, 0, 0, 1, 6, 0x80, 0, 0, 0, 0, 1, 10];
	let mut remaining = stream.as_slice();
	let mut parser = Parser::new(5);
	assert_eq!(parser.next(&mut remaining), Ok(Some(Unit::Other(NaluType::Sei))));
	assert_eq!(parser.next(&mut remaining), Ok(Some(Unit::Other(NaluType::SeqEnd))));
	assert_eq!(parser.next(&mut remaining), Ok(None));
	for input in [&stream[..], &stream[..8], &[0; 20][..]] {
		let mut remaining = input;
		assert_eq!(Nalu::next(&mut remaining, 4), Err(Error::Budget));
		assert!(remaining.is_empty());
	}
}

#[test]
fn sps_sets_the_budget_for_both_transports() {
	use kodecs_h264::{Error, NaluType, Parser, Unit};
	// High profile, level 1: MaxCPB 175 * cpbBrNalFactor 1500 / 8.
	let sps = [
		0x67, 0x64, 0x00, 0x0a, 0xac, 0xd9, 0x44, 0x26, 0xc0, 0x44, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03,
		0x00, 0xca, 0x3c, 0x48, 0x96, 0x58,
	];
	let mut parser = Parser::new(100_000);
	assert!(matches!(parser.parse(&sps), Ok(Unit::Sps(set)) if set.id == 0));
	assert_eq!(parser.max_nal_bytes(), 32_812);
	let mut nal = vec![6];
	nal.resize(parser.max_nal_bytes(), 0);
	assert_eq!(parser.parse(&nal), Ok(Unit::Other(NaluType::Sei)));
	nal.push(0);
	assert_eq!(parser.parse(&nal), Err(Error::Budget));
	let mut stream = vec![0, 0, 1];
	stream.extend_from_slice(&nal);
	assert_eq!(parser.next(&mut stream.as_slice()), Err(Error::Budget));
	let mut small = Parser::new(sps.len());
	assert!(matches!(small.parse(&sps), Ok(Unit::Sps(set)) if set.id == 0));
	assert_eq!(small.max_nal_bytes(), sps.len());
}

#[test]
fn referenced_sps_selects_the_nal_limit() {
	use kodecs_h264::{Error, Parser, Unit};
	let mut parser = Parser::new(200_000);
	// Two one-macroblock Baseline sequences, with matching SPS and PPS ids.
	let high = [0x67, 66, 0, 40, 0xda, 0x79];
	let low = [0x67, 66, 0, 10, 0x56, 0x9e, 0x40];
	assert!(matches!(parser.parse(&high), Ok(Unit::Sps(set)) if set.id == 0));
	assert!(matches!(parser.parse(&low), Ok(Unit::Sps(set)) if set.id == 1));
	assert!(matches!(parser.parse(&[0x68, 0xce, 0x38, 0x80]), Ok(Unit::Pps(set)) if set.id == 0));
	assert!(matches!(parser.parse(&[0x68, 0x48, 0xe3, 0x88]), Ok(Unit::Pps(set)) if set.id == 1));
	for (id, header) in [(0, &[0x65, 0xb8, 0x4e][..]), (1, &[0x65, 0xb4, 0x13, 0x80][..])] {
		let mut nal = header.to_vec();
		nal.resize(100_000, 0);
		let mut framed = vec![0, 0, 1];
		framed.extend(&nal);
		for unit in [
			parser.parse(&nal),
			parser.next(&mut framed.as_slice()).map(Option::unwrap),
		] {
			if id == 0 {
				assert!(matches!(unit, Ok(Unit::Slice { header, .. }) if header.pps_id == id));
			} else {
				assert_eq!(unit, Err(Error::Budget));
			}
		}
	}
	let mut replaced = high;
	replaced[3] = 10;
	assert!(matches!(parser.parse(&replaced), Ok(Unit::Sps(set)) if set.id == 0));
	assert_eq!(parser.max_nal_bytes(), 26_250);
}

#[test]
fn escape_preserves_final_cabac_words() {
	use kodecs_h264::{Nalu, escape, unescape};
	let rbsp = [0x80, 0, 0, 0, 0];
	let mut stream = vec![0, 0, 1, 0x65];
	escape(&rbsp, &mut stream);
	assert_eq!(&stream[4..], &[0x80, 0, 0, 3, 0, 0, 3]);
	let nal = Nalu::next(&mut stream.as_slice(), stream.len()).unwrap().unwrap();
	assert_eq!(unescape(nal.payload, stream.len()).unwrap(), rbsp);
}

#[test]
fn parameter_set_headers() {
	use kodecs_h264::{Error, Nalu};
	for header in [7, 8] {
		assert_eq!(Nalu::new(&[header], 1), Err(Error::Range));
		for reference in 1..=3 {
			assert!(Nalu::new(&[header | reference << 5], 1).is_ok());
		}
	}
}

/// Every value has a variant, and each reads back as the value it came from.
#[test]
fn enums_keep_every_value() {
	use kodecs_h264::{Level, NaluType, Profile};
	for value in 0..=u8::MAX {
		assert_eq!(NaluType::new(value).value(), value & 0x1f);
		assert_eq!(Profile::new(value).value(), value);
		assert_eq!(Level::new(value).value(), value);
	}
}

#[test]
fn level_1b_signaling() {
	use kodecs_h264::{Error, Level, Limits, Profile};
	for profile in [Profile::Baseline, Profile::Main, Profile::Extended] {
		assert_eq!(Limits::new(profile, false, Level::L1B), Err(Error::Range));
		assert_eq!(Limits::new(profile, true, Level::L1_1).unwrap().max_nal_bytes, 52_500);
	}
	assert_eq!(
		Limits::new(Profile::High, false, Level::L1B).unwrap().max_nal_bytes,
		65_625
	);
}

#[test]
fn vui_motion_vector_bounds() {
	use kodecs_h264::{Error, Sps};
	// One Baseline macroblock with both VUI denominators set to 16.
	// Horizontal 16, vertical 16.
	let nal = [0x67, 0x42, 0x0, 0xa, 0xfb, 0xd0, 0xc, 0x22, 0x11, 0x8, 0x84, 0x78];
	assert!(Sps::parse(&nal, nal.len()).is_ok());
	// Horizontal 17, vertical 16.
	let nal = [0x67, 0x42, 0x0, 0xa, 0xfb, 0xd0, 0xc, 0x22, 0x11, 0x9, 0x04, 0x78];
	assert_eq!(Sps::parse(&nal, nal.len()), Err(Error::Range));
	// Horizontal 16, vertical 17.
	let nal = [0x67, 0x42, 0x0, 0xa, 0xfb, 0xd0, 0xc, 0x22, 0x11, 0x8, 0x84, 0xb8];
	assert_eq!(Sps::parse(&nal, nal.len()), Err(Error::Range));
}

/// `Nalu::next` skips empty units and malformed headers, and `Parser::next` skips empty units,
/// so `Ok(None)` comes only at the end of the stream.
#[test]
fn annex_b_skips_units_without_a_header() {
	use kodecs_h264::{Error, Nalu, NaluType, Parser, Unit, split_annex_b};
	let stream = [
		0, 0, 1, 0, 0, 0, 1, 0x09, 0x10, // An empty unit, then an access unit delimiter.
		0, 0, 1, 0x89, 0x10, 0, 0, // A set forbidden_zero_bit, and trailing zeros.
		0, 0, 1, 0x07, // An SPS with nal_ref_idc 0, which Nalu::new refuses.
		0, 0, 1, 0x0a, 0x00, 0, 0, 0, // An end of sequence with trailing zeros.
		0, 0, 1, // A trailing start code.
	];
	let mut remaining = &stream[..];
	let mut units = Vec::new();
	while let Some(unit) = split_annex_b(&mut remaining, stream.len()).unwrap() {
		units.push(unit);
	}
	let expected: [&[u8]; 6] = [&[], &[0x09, 0x10], &[0x89, 0x10], &[0x07], &[0x0a], &[]];
	assert_eq!(units, expected);

	let mut remaining = &stream[..];
	let aud = Nalu::next(&mut remaining, stream.len()).unwrap().unwrap();
	assert_eq!((aud.header.type_, aud.payload), (NaluType::AuDelimiter, &[0x10][..]));
	let end = Nalu::next(&mut remaining, stream.len()).unwrap().unwrap();
	assert_eq!((end.header.type_, end.payload), (NaluType::SeqEnd, &[][..]));
	assert_eq!(Nalu::next(&mut remaining, stream.len()), Ok(None));
	assert!(remaining.is_empty());

	// Parser::next skips only the empty units; a refused header is an error, past the unit.
	let mut remaining = &stream[..];
	let mut parser = Parser::new(stream.len());
	assert_eq!(
		parser.next(&mut remaining),
		Ok(Some(Unit::Other(NaluType::AuDelimiter)))
	);
	assert_eq!(parser.next(&mut remaining), Err(Error::Range));
	assert_eq!(parser.next(&mut remaining), Err(Error::Range));
	assert_eq!(parser.next(&mut remaining), Ok(Some(Unit::Other(NaluType::SeqEnd))));
	assert_eq!(parser.next(&mut remaining), Ok(None));
}

/// A replacement SPS with a corrupt header between good units is reported by `Parser::next`,
/// so a caller learns its slices may use a stale SPS, while `Nalu::next` passes over it.
#[test]
fn annex_b_reports_a_corrupt_replacement_sps() {
	use kodecs_h264::{Error, Nalu, NaluType, Parser, Unit};
	let sps = [0x67, 66, 0, 40, 0xda, 0x79];
	let pps = [0x68, 0xce, 0x38, 0x80];
	let slice = [0x65, 0xb8, 0x4e, 0x80];
	// The same SPS at level 1, sent with nal_ref_idc 0, then with forbidden_zero_bit set.
	let corrupt = [[0x07, 66, 0, 10, 0x56, 0x9e, 0x40], [0xe7, 66, 0, 10, 0x56, 0x9e, 0x40]];
	let mut stream = Vec::new();
	for unit in [&sps[..], &pps, &slice, &corrupt[0], &slice, &corrupt[1], &slice] {
		stream.extend_from_slice(&[0, 0, 0, 1]);
		stream.extend_from_slice(unit);
	}

	let mut remaining = stream.as_slice();
	let mut parser = Parser::new(200_000);
	assert!(matches!(parser.next(&mut remaining), Ok(Some(Unit::Sps(set))) if set.id == 0));
	assert!(matches!(parser.next(&mut remaining), Ok(Some(Unit::Pps(set))) if set.id == 0));
	for _ in 0..2 {
		assert!(matches!(parser.next(&mut remaining), Ok(Some(Unit::Slice { header, .. })) if header.pps_id == 0));
		assert_eq!(parser.next(&mut remaining), Err(Error::Range));
		// The damaged header names no trustworthy set, so the cached SPS stays.
		assert!(parser.sps(0).is_some());
	}
	assert!(matches!(parser.next(&mut remaining), Ok(Some(Unit::Slice { .. }))));
	assert_eq!(parser.next(&mut remaining), Ok(None));

	let mut remaining = stream.as_slice();
	let mut types = Vec::new();
	while let Some(nal) = Nalu::next(&mut remaining, stream.len()).unwrap() {
		types.push(nal.header.type_);
	}
	let slice = NaluType::SliceIdr;
	assert_eq!(types, [NaluType::Sps, NaluType::Pps, slice, slice, slice]);
}

/// The splitter agrees with a naive search for start codes on every fixture.
#[test]
fn annex_b_matches_a_naive_split() {
	use kodecs_h264::split_annex_b;
	for name in [
		"bframes_64x64_pattern_30f.h264",
		"idr_64x64_blue_2f.h264",
		"main_64x64_yellow_5f.h264",
		"seq_100x66_pattern_5f.h264",
	] {
		let data = std::fs::read(format!(
			"{}/tests/data/{name}",
			std::env::var("CARGO_MANIFEST_DIR").unwrap()
		))
		.unwrap();
		let starts: Vec<usize> = (0..data.len().saturating_sub(2))
			.filter(|&i| data[i..i + 3] == [0, 0, 1])
			.collect();
		let naive: Vec<&[u8]> = starts
			.iter()
			.enumerate()
			.map(|(n, &start)| {
				let unit = &data[start + 3..starts.get(n + 1).copied().unwrap_or(data.len())];
				let end = unit.iter().rposition(|&b| b != 0).map_or(0, |last| last + 1);
				&unit[..end]
			})
			.collect();
		let mut remaining = &data[..];
		let mut split = Vec::new();
		while let Some(unit) = split_annex_b(&mut remaining, data.len()).unwrap() {
			split.push(unit);
		}
		assert!(!split.is_empty(), "{name} holds NAL units");
		assert_eq!(split, naive, "{name}");
	}
}
