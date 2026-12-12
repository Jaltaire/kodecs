use super::*;
use crate::is_complete_section;
#[test]
fn section_validation() {
	// section_length 27 (0x1b) -> 30 bytes total.
	let mut ok = vec![0xfc, 0x30, 0x1b];
	ok.resize(30, 0x00);
	assert!(is_complete_section(&ok));
	// minimal: section_length 0 -> exactly the 3-byte header.
	assert!(is_complete_section(&[0xfc, 0x00, 0x00]));
	// any table_id is accepted (verbatim carriage isn't SCTE-specific).
	assert!(is_complete_section(&[0x00, 0x00, 0x00]));

	// shorter than the 3-byte header.
	assert!(!is_complete_section(&[0xfc, 0x00]));
	// declared section_length (27) does not match the actual length (3).
	assert!(!is_complete_section(&[0xfc, 0x30, 0x1b]));
}

#[test]
fn bounded_pes_length_includes_the_optional_header() {
	for stream_id in [None, Some(0xbd)] {
		let unit = PesUnit {
			pid: 0x101,
			is_video: false,
			keyframe: false,
			pts: 0,
			dts: None,
			stream_id,
		};
		let limit = usize::from(u16::MAX) - 8;
		let mut out = Vec::new();
		pes_packets(&mut out, &unit, &vec![0; limit], false).unwrap();
		out.clear();
		assert!(pes_packets(&mut out, &unit, &vec![0; limit + 1], false).is_err());
		assert!(out.is_empty());
	}
}

/// A PES of `stream_id` with an optional header of `flags` and `fields`, its length right.
fn pes(stream_id: u8, flags: u8, fields: &[u8], payload: &[u8]) -> Vec<u8> {
	let mut pes = vec![0, 0, 1, stream_id];
	pes.extend_from_slice(&((3 + fields.len() + payload.len()) as u16).to_be_bytes());
	pes.extend_from_slice(&[0x84, flags, fields.len() as u8]);
	pes.extend_from_slice(fields);
	pes.extend_from_slice(payload);
	pes
}

#[test]
fn pes_packet_validation() {
	// A PTS of 0x1_2345_6789 behind the '0010' prefix, read back as written.
	let pts = [0x29, 0x8d, 0x15, 0xcf, 0x13];
	let parsed = PesPacket::parse(&pes(0xbd, 0x80, &pts, b"data"), 0x06).unwrap();
	assert_eq!(parsed.pts, Some(0x1_2345_6789));
	assert_eq!(parsed.payload, 14);
	assert_eq!(
		PesPacket::parse(&pes(0xbd, 0x00, &[], b"data"), 0x06).unwrap().pts,
		None
	);
	// private_stream_2 and padding carry no optional header.
	let bare = [0, 0, 1, 0xbf, 0, 2, 0xaa, 0xbb];
	assert_eq!(PesPacket::parse(&bare, 0x06).unwrap().payload, 6);

	// No start code, a length that disagrees, or a header that runs past the packet.
	assert!(PesPacket::parse(&[0, 0, 2, 0xbd, 0, 0], 0x06).is_err());
	let mut long = pes(0xbd, 0x00, &[], b"data");
	long.push(0);
	assert!(PesPacket::parse(&long, 0x06).is_err());
	let mut truncated = pes(0xbd, 0x00, &[], &[]);
	truncated[8] = 4;
	assert!(PesPacket::parse(&truncated, 0x06).is_err());
	// The marker bits, the forbidden PTS_DTS_flags, and fields past the header length.
	let mut marker = pes(0xbd, 0x00, &[], b"data");
	marker[6] = 0x44;
	assert!(PesPacket::parse(&marker, 0x06).is_err());
	assert!(PesPacket::parse(&pes(0xbd, 0x40, &pts, b""), 0x06).is_err());
	assert!(PesPacket::parse(&pes(0xbd, 0xc0, &pts, b""), 0x06).is_err());
	assert!(PesPacket::parse(&pes(0xbd, 0x01, &[0x80, 0, 0], b""), 0x06).is_err());
	// A clock field with the wrong prefix, or a marker bit cleared, PTS and DTS alike.
	let mut prefix = pts;
	prefix[0] = 0x39;
	assert!(PesPacket::parse(&pes(0xbd, 0x80, &prefix, b""), 0x06).is_err());
	let mut marker = pts;
	marker[2] &= !1;
	assert!(PesPacket::parse(&pes(0xbd, 0x80, &marker, b""), 0x06).is_err());
	let mut both = [pts, pts].concat();
	both[0] = 0x39;
	both[5] = 0x19;
	assert!(PesPacket::parse(&pes(0xbd, 0xc0, &both, b""), 0x06).is_ok());
	both[9] &= !1;
	assert!(PesPacket::parse(&pes(0xbd, 0xc0, &both, b""), 0x06).is_err());

	// Only video may leave the length unbounded: its stream IDs, or 0xFD under a video type.
	let unbounded = |stream_id: u8| {
		let mut pes = pes(stream_id, 0x00, &[], b"picture");
		pes[4..6].fill(0);
		pes
	};
	assert!(PesPacket::parse(&unbounded(0xe0), 0x06).is_ok());
	assert!(PesPacket::parse(&unbounded(0xfd), 0xea).is_ok());
	assert!(PesPacket::parse(&unbounded(0xfd), 0x06).is_err());
	assert!(PesPacket::parse(&unbounded(0xbd), 0x06).is_err());
}

#[test]
fn placed_pts_unwraps_near_its_placement() {
	// A PTS just past the 33-bit wrap belongs after a placement just before it.
	let at = (1u64 << 33) - 900;
	assert_eq!(unwrap_pts(900, at), (1u128 << 33) + 900);
	// A PTS a little ahead, and one a little behind, stay where they are.
	let at = 900_000;
	assert_eq!(unwrap_pts(90 * 10_100, at), 90 * 10_100);
	assert_eq!(unwrap_pts(90 * 9_900, at), 90 * 9_900);
}

#[test]
fn packetize_and_parse_every_stuffing_length() {
	use crate::{Payload, discontinuity_indicator, payload, pcr, random_access_indicator};
	for len in 0..=2 * 188 {
		let data = vec![0xab; len];
		let mut wire = Vec::new();
		let unit = PesUnit {
			pid: 100,
			is_video: false,
			keyframe: true,
			pts: (1 << 33) + 5,
			dts: Some((1 << 33) - 4),
			stream_id: None,
		};
		pes_packets(&mut wire, &unit, &data, true).unwrap();
		wire.extend_from_slice(&pcr_packet(100, 27_000_299).unwrap());
		let (packets, []) = wire.as_chunks_mut::<188>() else {
			panic!()
		};
		let mut counters = std::collections::HashMap::from([(100, 15)]);
		number(packets, &mut counters);
		let (clock, media) = packets.split_last().unwrap();
		assert_eq!(pcr(clock), Some(27_000_299));
		assert_eq!(clock[3] & 15, media.last().unwrap()[3] & 15);
		let mut pes = Vec::new();
		for (index, p) in media.iter().enumerate() {
			assert!(crate::adaptation_valid(p));
			assert_eq!(random_access_indicator(p), index == 0);
			assert_eq!(discontinuity_indicator(p), index == 0);
			assert_eq!(p[3] & 15, (15 + index as u8) & 15);
			let Payload::Bytes(bytes) = payload(p) else { panic!() };
			pes.extend_from_slice(bytes);
		}
		let parsed = PesPacket::parse(&pes, 0x0f).unwrap();
		assert_eq!((parsed.pts, parsed.dts), (Some(5), Some((1 << 33) - 4)));
		assert_eq!(&pes[parsed.payload..], data);
	}
}

#[test]
fn splice_lead_follows_clock_adjustment_and_preserves_bad_crc() {
	let mut section = vec![
		0xfc, 0x30, 22, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xf0, 5, 6, 0xfe, 0, 2, 0xbf, 0x20, 0, 0,
	];
	section.extend_from_slice(&psi::CRC.checksum(&section).to_be_bytes());
	assert_eq!(splice_lead(&section, 90_000), Some(Duration::from_secs(1)));
	adjust_splice(&mut section, 45_000);
	assert!(psi::crc_ok(&section));
	assert_eq!(splice_lead(&section, 90_000), Some(Duration::from_millis(1500)));
	section[16] ^= 1;
	let damaged = section.clone();
	adjust_splice(&mut section, 20);
	assert_eq!(section, damaged);
}
