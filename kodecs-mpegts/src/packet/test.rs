use super::*;
// libklvanc public-sample cue: table_id 0xFC, section_length 0x1b (27), 30 bytes total.
const CUE: [u8; 30] = [
	0xfc, 0x30, 0x1b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xf0, 0x0a, 0x05, 0x00, 0x00, 0x2b, 0xb4, 0x7f,
	0xdf, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0xad, 0x25, 0xe8, 0x39,
];

/// Build a payload-only TS packet (PID 0x0021, afc 0b01). `body` is the bytes
/// after the pointer_field (when `pusi`) or after the 4-byte header, padded to
/// 188 with 0xff stuffing. A packet carrying a section that continues into the
/// next packet must fill `body` exactly (so no stuffing lands mid-section).
fn packet(pusi: bool, cc: u8, pointer: u8, body: &[u8]) -> Vec<u8> {
	let mut p = vec![0x47, 0x00, 0x21, 0x10 | (cc & 0x0f)];
	if pusi {
		p[1] |= 0x40;
		p.push(pointer);
	}
	p.extend_from_slice(body);
	assert!(p.len() <= 188, "test packet body overflows 188 bytes");
	p.resize(188, 0xff);
	p
}

/// A continuation packet (no PUSI) whose adaptation field sets
/// discontinuity_indicator, followed by `body`.
fn discontinuity_packet(cc: u8, body: &[u8]) -> Vec<u8> {
	// afc 0b11 (adaptation + payload); adaptation_field_length 1, flags 0x80.
	let mut p = vec![0x47, 0x00, 0x21, 0x30 | (cc & 0x0f), 0x01, 0x80];
	p.extend_from_slice(body);
	assert!(p.len() <= 188, "test packet body overflows 188 bytes");
	p.resize(188, 0xff);
	p
}

/// A continuation packet carrying PCR and/or OPCR in its adaptation field.
fn clock_packet(cc: u8, pcr: Option<[u8; 6]>, opcr: Option<[u8; 6]>, body: &[u8]) -> Vec<u8> {
	let flags = if pcr.is_some() { 0x10 } else { 0 } | if opcr.is_some() { 0x08 } else { 0 };
	let length = 1 + usize::from(pcr.is_some()) * 6 + usize::from(opcr.is_some()) * 6;
	let mut p = vec![0x47, 0x00, 0x21, 0x30 | (cc & 0x0f), length as u8, flags];
	if let Some(pcr) = pcr {
		p.extend_from_slice(&pcr);
	}
	if let Some(opcr) = opcr {
		p.extend_from_slice(&opcr);
	}
	p.extend_from_slice(body);
	assert!(p.len() <= 188, "test packet body overflows 188 bytes");
	p.resize(188, 0xff);
	p
}

/// A synthetic section: `table_id`, a 12-bit length, then `body_len` zero bytes.
fn fake_section(table_id: u8, body_len: usize) -> Vec<u8> {
	let mut s = vec![table_id, ((body_len >> 8) & 0x0f) as u8, (body_len & 0xff) as u8];
	s.resize(3 + body_len, 0x00);
	s
}

fn run(pkts: &[Vec<u8>]) -> Vec<Vec<u8>> {
	let mut r = SectionReassembler::default();
	let mut out = Vec::new();
	for p in pkts {
		r.push(p.as_slice().try_into().unwrap(), &mut out);
	}
	out
}

#[test]
fn single_section() {
	assert_eq!(run(&[packet(true, 0, 0, &CUE)]), vec![CUE.to_vec()]);
}

#[test]
fn carries_all_sections_verbatim() {
	// A non-SCTE table_id 0x00 section ahead of the cue: both are carried verbatim, and
	// back-to-back sections parse cleanly.
	let other = fake_section(0x00, 5);
	let mut body = other.clone();
	body.extend_from_slice(&CUE);
	assert_eq!(run(&[packet(true, 0, 0, &body)]), vec![other, CUE.to_vec()]);
}

#[test]
fn stuffing_only() {
	// A PUSI payload that is all 0xff stuffing emits nothing.
	assert!(run(&[packet(true, 0, 0, &[])]).is_empty());
}

#[test]
fn payload_split_across_packets() {
	// A 250-byte section spans two packets with intact continuity; it reassembles.
	let section = fake_section(0xfc, 247);
	let p1 = packet(true, 0, 0, &section[..183]);
	let p2 = packet(false, 1, 0, &section[183..]);
	assert_eq!(run(&[p1, p2]), vec![section]);
}

#[test]
fn header_split_across_packets() {
	// Section A fills packet 1 except for the cue's first two header bytes (`fc 30`);
	// the third (`1b`, which carries section_length) arrives in packet 2. The
	// reassembler must wait for it instead of dropping the start.
	let a = fake_section(0xfc, 178);
	let mut body = a.clone();
	body.extend_from_slice(&CUE[..2]);
	let p1 = packet(true, 0, 0, &body);
	let p2 = packet(false, 1, 0, &CUE[2..]);
	assert_eq!(run(&[p1, p2]), vec![a, CUE.to_vec()]);
}

#[test]
fn continuity_gap_drops_partial() {
	// Same split, but packet 2's continuity_counter jumps (1 -> 3): the partial
	// section is dropped rather than completed from the wrong bytes.
	let section = fake_section(0xfc, 247);
	let p1 = packet(true, 0, 0, &section[..183]);
	let p2 = packet(false, 3, 0, &section[183..]);
	assert!(run(&[p1, p2]).is_empty());
}

#[test]
fn discontinuity_drops_partial() {
	// Same split, but packet 2 carries an adaptation-field discontinuity, which
	// drops the partial even though the continuity_counter would line up.
	let section = fake_section(0xfc, 247);
	let p1 = packet(true, 0, 0, &section[..183]);
	let p2 = discontinuity_packet(1, &section[183..]);
	assert!(run(&[p1, p2]).is_empty());
}

#[test]
fn gap_then_unaligned_payload_is_not_emitted() {
	// After a gap on a non-PUSI packet, the payload is unaligned continuation of
	// the dropped section. Even if it happens to start with 0xFC, it must not be
	// mistaken for a new section (there is no pointer_field to realign on).
	let section = fake_section(0xfc, 247);
	let p1 = packet(true, 0, 0, &section[..183]);
	let p2 = packet(false, 2, 0, &CUE); // cc gap (expected 1), payload looks like a cue
	assert!(run(&[p1, p2]).is_empty());
}

#[test]
fn corrupt_pointer_field_is_dropped() {
	// A pointer_field that points past the payload marks a malformed packet; the
	// reassembler drops it instead of slicing out of bounds or fabricating a
	// section from the bytes that follow.
	assert!(run(&[packet(true, 0, 200, &CUE)]).is_empty());
}

#[test]
fn stays_desynced_until_next_pusi() {
	// After a gap drops the partial, EVERY following non-PUSI packet is unaligned
	// continuation and must be ignored, not just the one carrying the gap, until a
	// PUSI re-establishes a section boundary. p3 looks like a cue but arrives with
	// no PUSI since the drop, so only p4's cue is emitted.
	let section = fake_section(0xfc, 247);
	let p1 = packet(true, 0, 0, &section[..183]);
	let p2 = packet(false, 2, 0, &section[183..]); // cc gap (expected 1) -> drop
	let p3 = packet(false, 3, 0, &CUE); // continuous cc, but unaligned bytes
	let p4 = packet(true, 4, 0, &CUE); // a real PUSI -> resync and emit
	assert_eq!(run(&[p1, p2, p3, p4]), vec![CUE.to_vec()]);
}

#[test]
fn orphan_tail_before_section_is_skipped() {
	// A PUSI packet whose pointer_field skips a leading fragment (the tail of a
	// section we never saw the start of): the fragment is discarded even though it
	// looks like a cue, and only the section the pointer points to is emitted.
	let mut body = CUE.to_vec(); // orphan fragment ahead of the pointer
	body.extend_from_slice(&CUE); // the section the pointer points to
	let pkt = packet(true, 0, CUE.len() as u8, &body);
	assert_eq!(run(&[pkt]), vec![CUE.to_vec()]);
}

#[test]
fn tei_pusi_section_is_dropped() {
	// A PUSI flagged TEI must not start a section out of payload the demodulator has
	// already disowned. Resetting the counter is not enough: the packet itself is junk.
	let mut corrupt = packet(true, 0, 0, &CUE);
	corrupt[1] |= 0x80; // transport_error_indicator
	let clean = packet(true, 1, 0, &CUE);
	assert_eq!(
		run(&[corrupt, clean]),
		vec![CUE.to_vec()],
		"a section was emitted from a packet flagged corrupt"
	);
}

#[test]
fn duplicate_mid_section_packet_is_skipped() {
	// A 3-packet section with the central continuation duplicated (same cc, same
	// bytes): the duplicate is skipped so the section still reassembles.
	let section = fake_section(0xfc, 400); // 403 bytes, spans 3 packets
	let p1 = packet(true, 0, 0, &section[..183]);
	let p2 = packet(false, 1, 0, &section[183..367]);
	let p3 = packet(false, 2, 0, &section[367..]);
	assert_eq!(run(&[p1, p2.clone(), p2, p3]), vec![section]);
}

#[test]
fn duplicate_with_refreshed_clock_is_skipped() {
	let old = [0x00, 0x00, 0x00, 0x00, 0x7e, 0x00];
	let refreshed = [0x00, 0x00, 0x00, 0x01, 0x7e, 0x00];
	for (name, pcr, opcr) in [("PCR", Some(old), None), ("OPCR", None, Some(old))] {
		let section = fake_section(0xfc, 390);
		let p1 = packet(true, 0, 0, &section[..183]);
		let p2 = clock_packet(1, pcr, opcr, &section[183..359]);
		let duplicate = clock_packet(1, pcr.map(|_| refreshed), opcr.map(|_| refreshed), &section[183..359]);
		let p3 = packet(false, 2, 0, &section[359..]);
		assert_eq!(run(&[p1, p2, duplicate, p3]), vec![section], "refreshed {name}");
	}
}

#[test]
fn repeated_counter_after_fifteen_lost_packets_is_broken() {
	let mut continuity = Continuity::default();
	let previous: [u8; 188] = packet(false, 5, 0, &[0x11; 184]).try_into().unwrap();
	let after_loss: [u8; 188] = packet(false, 5, 0, &[0x22; 184]).try_into().unwrap();

	assert!(matches!(continuity.observe(&previous), Continuation::Contiguous));
	assert!(matches!(continuity.observe(&after_loss), Continuation::Broken));
}

#[test]
fn duplicate_pusi_packet_emits_once() {
	// A complete cue in one PUSI packet sent twice (legal duplicate) emits once.
	let p = packet(true, 0, 0, &CUE);
	assert_eq!(run(&[p.clone(), p]), vec![CUE.to_vec()]);
}

#[test]
fn tei_continuation_drops_partial_and_resyncs() {
	// A continuation flagged TEI corrupts the partial: drop it, ignore the
	// following unaligned bytes, and resync on the next clean PUSI.
	let section = fake_section(0xfc, 247);
	let p1 = packet(true, 0, 0, &section[..183]);
	let mut p2 = packet(false, 1, 0, &section[183..]);
	p2[1] |= 0x80; // transport_error_indicator
	let p3 = packet(false, 2, 0, &CUE); // unaligned after the drop: must not emit
	let p4 = packet(true, 3, 0, &CUE); // clean PUSI: resync and emit
	assert_eq!(run(&[p1, p2, p3, p4]), vec![CUE.to_vec()]);
}

#[test]
fn adaptation_field_past_the_packet_drops_partial() {
	let section = fake_section(0xfc, 300);
	let mut malformed = packet(false, 1, 0, &section[183..]);
	// afc 0b11 with an adaptation_field_length reaching past the packet.
	malformed[3] = 0x31;
	malformed[4] = 200;
	let rest = packet(false, 2, 0, &section[183..]);
	assert!(run(&[packet(true, 0, 0, &section[..183]), malformed, rest]).is_empty());
}

#[test]
fn adaptation_lengths_obey_the_packet_control() {
	for (control, length, valid) in [
		(0b10, 0, false),
		(0b10, 182, false),
		(0b10, 183, true),
		(0b10, 184, false),
		(0b11, 0, true),
		(0b11, 182, true),
		(0b11, 183, false),
		(0b11, 184, false),
	] {
		let mut packet: [u8; 188] = [0; 188];
		packet[3] = control << 4;
		packet[4] = length;
		packet[5] = 0;
		assert_eq!(
			super::adaptation_valid(&packet),
			valid,
			"control={control:b} length={length}"
		);
	}
}

#[test]
fn probe_preserves_split_sync_and_rejects_other_packet_sizes() {
	for stride in [188, 192, 204] {
		let mut bytes = vec![0; stride * 4];
		for packet in bytes.chunks_mut(stride) {
			packet[0] = 0x47;
		}
		let mut scratch = vec![0; 721];
		scratch.extend_from_slice(&bytes[..187]);
		assert!(!Framer::probe(&mut scratch, false).unwrap());
		scratch.extend_from_slice(&bytes[187..]);
		let result = Framer::probe(&mut scratch, false);
		if stride == 188 {
			assert!(result.unwrap());
			assert_eq!(scratch, bytes);
		} else {
			assert!(matches!(result,Err(Error::PacketSize(n)) if n==stride));
		}
	}
}
