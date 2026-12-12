use super::*;

#[test]
fn pmt_encoding_rejects_unrepresentable_lengths() {
	let descriptor = |tag, len| Descriptor {
		tag,
		data: bytes::Bytes::from(vec![0; len]),
	};
	let mut pmt = Pmt {
		program_number: 1,
		pcr_pid: None,
		program_info: vec![descriptor(0x80, 256)],
		streams: Vec::new(),
	};
	let version = crate::VersionNumber::default();
	assert!(encode_pmt(&pmt, version).unwrap_err().to_string().contains("255 bytes"));
	pmt.program_info = vec![descriptor(0x80, 250); 4];
	let section = encode_pmt(&pmt, version).unwrap();
	assert!(crc_ok(&section));
	assert_eq!(section.len(), 1024);
	pmt.program_info.push(descriptor(0x81, 0));
	assert!(
		encode_pmt(&pmt, version)
			.unwrap_err()
			.to_string()
			.contains("1021 bytes")
	);
}

/// The encoder writes the raw stream_type, so a byte no codec claims survives a round trip.
#[test]
fn pmt_encoding_round_trips_unnamed_stream_types() {
	let pmt = Pmt {
		program_number: 9,
		pcr_pid: Some(Pid::new(0x100).unwrap()),
		program_info: Vec::new(),
		streams: vec![Es {
			stream_type: 0x99,
			pid: Pid::new(0x104).unwrap(),
			descriptors: vec![Descriptor {
				tag: 0x05,
				data: bytes::Bytes::from_static(b"TEST"),
			}],
		}],
	};
	let section = encode_pmt(&pmt, crate::VersionNumber::default()).unwrap();
	assert_eq!(Pmt::parse(&section), Some(pmt));
}

#[test]
fn crc_matches_mpeg2() {
	// The single-program PAT ffmpeg writes: TSID 1, program 1 on PID 0x1000.
	let pat = [
		0x00, 0xb0, 0x0d, 0x00, 0x01, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xf0, 0x00, 0x2a, 0xb1, 0x04, 0xb2,
	];
	assert!(crc_ok(&pat));
	let mut flipped = pat;
	flipped[9] ^= 0x01;
	assert!(!crc_ok(&flipped));
	assert!(!crc_ok(&pat[..3]));
}

#[test]
fn pat_waits_for_every_section() {
	let mut pat = PatAssembler::default();
	let first = section(0, 7, 3, 0, 1, &[0x00, 0x01, 0xe1, 0x00]);
	let second = section(0, 7, 3, 1, 1, &[0x00, 0x02, 0xe2, 0x00]);
	assert_eq!(pat.section(&first), None);
	let whole = pat.section(&second).expect("both sections are in");
	assert_eq!(whole.transport_stream_id, 7);
	let numbers: Vec<_> = whole.programs.iter().map(|entry| entry.program_number).collect();
	assert_eq!(numbers, [1, 2]);
	// A repetition of either section repeats the whole table.
	assert_eq!(pat.section(&first), Some(whole));

	// A new version starts over rather than mixing with the old one's sections.
	let next = section(0, 7, 4, 0, 1, &[0x00, 0x03, 0xe3, 0x00]);
	assert_eq!(pat.section(&next), None);
}

#[test]
fn pat_skips_a_table_not_yet_in_force() {
	let mut next = section(0, 1, 0, 0, 0, &[0x00, 0x01, 0xe1, 0x00]);
	next[5] &= !0x01;
	assert_eq!(PatAssembler::default().section(&next), None);
}

#[test]
fn pmt_keeps_unnamed_stream_types_and_descriptors() {
	let body = [
		0xe1, 0x00, // PCR PID 0x100
		0xf0, 0x06, 0x05, 0x04, b'C', b'U', b'E', b'I', // program_info: CUEI registration
		0x2d, 0xe1, 0x01, 0xf0, 0x00, // MPEG-H 3D audio, no descriptors
		0x1b, 0xe1, 0x00, 0xf0, 0x03, 0x0a, 0x01, 0x00, // H.264 with a language descriptor
	];
	let pmt = Pmt::parse(&section(0x02, 9, 0, 0, 0, &body)).unwrap();
	assert_eq!(pmt.program_number, 9);
	assert_eq!(pmt.pcr_pid, Some(Pid::new(0x100).unwrap()));
	assert_eq!(pmt.program_info[0].tag, 0x05);
	assert_eq!(&pmt.program_info[0].data[..], b"CUEI");
	assert_eq!(pmt.streams.len(), 2);
	assert_eq!(pmt.streams[0].stream_type, 0x2d);
	assert_eq!(pmt.streams[1].pid, Pid::new(0x100).unwrap());
	assert_eq!(pmt.streams[1].descriptors[0].tag, 0x0a);
}

/// A PID listed again takes the later entry, in the place of the first.
#[test]
fn pmt_repeated_pid_keeps_the_last_entry() {
	let body = [
		0xe1, 0x00, 0xf0, 0x00, // PCR PID 0x100, no program_info
		0x1b, 0xe1, 0x00, 0xf0, 0x00, // H.264 on 0x100
		0x0f, 0xe1, 0x01, 0xf0, 0x00, // AAC on 0x101
		0x06, 0xe1, 0x00, 0xf0, 0x03, 0x0a, 0x01, 0x00, // private data on 0x100, with a descriptor
	];
	let pmt = Pmt::parse(&section(0x02, 1, 0, 0, 0, &body)).unwrap();
	let streams: Vec<_> = pmt.streams.iter().map(|es| (es.stream_type, es.pid.as_u16())).collect();
	assert_eq!(streams, [(0x06, 0x100), (0x0f, 0x101)]);
	assert_eq!(pmt.streams[0].descriptors[0].tag, 0x0a);
}

#[test]
fn pmt_refuses_an_overrun() {
	let body = [0xff, 0xff, 0xf0, 0x00, 0x1b, 0xe1, 0x00, 0xf0, 0x09, 0x0a];
	assert_eq!(Pmt::parse(&section(0x02, 1, 0, 0, 0, &body)), None);
	// PCR PID 0x1FFF: no clock.
	let body = [0xff, 0xff, 0xf0, 0x00];
	assert_eq!(Pmt::parse(&section(0x02, 1, 0, 0, 0, &body)).unwrap().pcr_pid, None);
}

#[test]
fn pes_header_reads_timestamps_and_skips_optional_fields() {
	// PTS 0x1_2345_6789 and DTS 90000, then an ES rate field and three stuffing bytes.
	let mut payload = vec![0, 0, 1, 0xe0, 0x00, 0x00, 0x80, 0xd0, 16];
	payload.extend_from_slice(&[0x39, 0x8d, 0x15, 0xcf, 0x13]);
	payload.extend_from_slice(&[0x11, 0x00, 0x05, 0xbf, 0x21]);
	payload.extend_from_slice(&[0x80, 0x00, 0x01, 0xff, 0xff, 0xff]);
	payload.extend_from_slice(b"data");
	let pes = PesStart::parse(&payload).unwrap();
	assert_eq!(pes.stream_id, 0xe0);
	assert_eq!(pes.pts, Some(0x1_2345_6789));
	assert_eq!(pes.dts, Some(90_000));
	assert_eq!(pes.data_len, None);
	assert_eq!(pes.data, b"data");
}

#[test]
fn bounded_pes_length_counts_header_stuffing() {
	// PTS only, one stuffing byte, four payload bytes: 3 + 6 + 4 = 13.
	let mut payload = vec![0, 0, 1, 0xc0, 0x00, 13, 0x80, 0x80, 6];
	payload.extend_from_slice(&[0x21, 0x00, 0x01, 0x00, 0x01, 0xff]);
	payload.extend_from_slice(b"mp2!");
	let pes = PesStart::parse(&payload).unwrap();
	assert_eq!(pes.pts, Some(0));
	assert_eq!(pes.data_len, Some(4));
	assert_eq!(pes.data, b"mp2!");
}

#[test]
fn bounded_pes_length_refuses_a_header_overrun() {
	// The length includes the three fixed bytes and all optional header bytes.
	for packet_len in 1..8 {
		let payload = [0, 0, 1, 0xc0, 0, packet_len, 0x80, 0x80, 5, 0x21, 0, 1, 0, 1];
		assert!(PesStart::parse(&payload).is_err(), "accepted PES length {packet_len}");
	}
}

#[test]
fn bounded_pes_can_have_an_empty_payload() {
	let payload = [0, 0, 1, 0xc0, 0, 8, 0x80, 0x80, 5, 0x21, 0, 1, 0, 1];
	let pes = PesStart::parse(&payload).unwrap();
	assert_eq!(pes.data_len, Some(0));
	assert!(pes.data.is_empty());
}

#[test]
fn pes_without_optional_header() {
	let payload = [0, 0, 1, 0xbf, 0x00, 0x02, 0xaa, 0xbb];
	let pes = PesStart::parse(&payload).unwrap();
	assert_eq!((pes.pts, pes.data_len, pes.data), (None, Some(2), &[0xaa, 0xbb][..]));
}

#[test]
fn not_a_pes_header() {
	assert!(PesStart::parse(&[0xfc, 0x30, 0x11, 0x00, 0x00, 0x00, 0x00]).is_err());
	assert!(PesStart::parse(&[0, 0, 1, 0xe0, 0, 0, 0x80, 0x40, 0]).is_err());
}
