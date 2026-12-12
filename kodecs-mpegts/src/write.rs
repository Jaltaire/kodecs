//! TS, PES and section serialization. Continuity counters are assigned in wire order.
use crate::{
	Result,
	error::{ensure, malformed},
	psi,
};
use std::time::Duration;
/// TR 101 290 V1.4.1 flags a gap over 100 ms; broadcast muxes emit every 25-40 ms.
pub const PCR_INTERVAL: Duration = Duration::from_millis(25);
/// A null packet: PID 0x1FFF, payload only, all stuffing. Its continuity counter
/// is don't-care (ISO 13818-1), so one template serves every one.
pub const NULL_PACKET: [u8; crate::PACKET_SIZE] = {
	let mut packet = [0xff; crate::PACKET_SIZE];
	packet[0] = 0x47;
	packet[1] = 0x1f;
	packet[2] = 0xff;
	packet[3] = 0x10;
	packet
};

/// Apply per-PID continuity counters after scheduling, when the wire order is known.
/// The map holds the next payload counter. An adaptation-only packet repeats its predecessor.
pub fn number<S: std::hash::BuildHasher>(
	packets: &mut [crate::TsPacket],
	counters: &mut std::collections::HashMap<u16, u8, S>,
) {
	for packet in packets {
		let pid = crate::Pid::field([packet[1], packet[2]]).as_u16();
		if pid == 0x1fff {
			continue;
		}
		let next = counters.entry(pid).or_default();
		let cc = if packet[3] & 0x10 != 0 {
			std::mem::replace(next, next.wrapping_add(1) & 15) & 15
		} else {
			next.wrapping_sub(1) & 15
		};
		packet[3] = (packet[3] & 0xf0) | cc;
	}
}

/// Mask for the PTS and DTS fields.
pub const TS_TIMESTAMP_MASK: u64 = (1 << 33) - 1;
/// Parameters for writing one PES. Timestamps are continuous 90 kHz ticks.
#[derive(Debug, Clone, Copy)]
pub struct PesUnit {
	/// Output PID.
	pub pid: u16,
	/// Write an unbounded video PES instead of a bounded audio PES.
	pub is_video: bool,
	/// Signal random access in the adaptation field.
	pub keyframe: bool,
	/// Presentation time in 90 kHz ticks.
	pub pts: u64,
	/// Optional decode time in 90 kHz ticks.
	pub dts: Option<u64>,
	/// Explicit stream id, or the first video or audio id.
	pub stream_id: Option<u8>,
}

fn timestamp(prefix: u8, ticks: u64) -> [u8; 5] {
	let ticks = ticks & TS_TIMESTAMP_MASK;
	[
		prefix << 4 | ((ticks >> 29) as u8 & 14) | 1,
		(ticks >> 22) as u8,
		(ticks >> 14) as u8 | 1,
		(ticks >> 7) as u8,
		(ticks << 1) as u8 | 1,
	]
}

/// Append a timestamped PES to the transport packet buffer.
#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "the prefix has room for two five-byte timestamps and a bounded payload length is checked before writing"
)]
pub fn pes_packets(out: &mut Vec<u8>, unit: &PesUnit, payload: &[u8], flag: bool) -> Result<()> {
	let id = unit.stream_id.unwrap_or(if unit.is_video { 0xe0 } else { 0xc0 });
	ensure!(psi::has_optional_header(id), "stream id {id} does not carry timestamps");
	let stamps = if unit.dts.is_some() { 10 } else { 5 };
	let len = if unit.is_video {
		0
	} else {
		u16::try_from(3 + stamps + payload.len())
			.map_err(|_| malformed!("non-video PES exceeds the 65535-byte PES_packet_length"))?
	};
	let mut prefix = [0u8; 19];
	prefix[..9].copy_from_slice(&[
		0,
		0,
		1,
		id,
		(len >> 8) as u8,
		len as u8,
		0x84,
		if unit.dts.is_some() { 0xc0 } else { 0x80 },
		stamps as u8,
	]);
	prefix[9..14].copy_from_slice(&timestamp(if unit.dts.is_some() { 3 } else { 2 }, unit.pts));
	if let Some(dts) = unit.dts {
		prefix[14..].copy_from_slice(&timestamp(1, dts));
	}
	packetize(
		out,
		unit.pid,
		&prefix[..9 + stamps],
		payload,
		(u8::from(flag) << 7) | (u8::from(unit.keyframe) << 6),
	)
}

/// Carry an already validated whole PES unchanged.
pub fn whole_pes_packets(out: &mut Vec<u8>, pid: u16, pes: &[u8], flag: bool) -> Result<()> {
	ensure!(!pes.is_empty(), "empty PES");
	packetize(out, pid, &[], pes, u8::from(flag) << 7)
}

/// Append one complete section, with a zero pointer field on the first packet.
pub fn section_packets(out: &mut Vec<u8>, pid: u16, section: &[u8], flag: bool) -> Result<()> {
	ensure!(crate::is_complete_section(section), "incomplete section");
	packetize(out, pid, &[0], section, u8::from(flag) << 7)
}

// The first payload begins with a PES header, a section pointer, or no prefix for a whole PES.
// Use adaptation stuffing even for a one-byte gap (a length byte without a flags byte).
#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "prefixes have at most 19 bytes, flags reserve two bytes and take is capped at the remaining packet space"
)]
fn packetize(out: &mut Vec<u8>, pid: u16, mut prefix: &[u8], mut data: &[u8], mut flags: u8) -> Result<()> {
	ensure!(pid < 0x1fff, "PID out of range: {pid}");
	let mut start = 0x40;
	loop {
		let take = data.len().min(184 - prefix.len() - if flags == 0 { 0 } else { 2 });
		let field = 184 - prefix.len() - take;
		out.extend_from_slice(&[
			0x47,
			start | (pid >> 8) as u8,
			pid as u8,
			if field == 0 { 0x10 } else { 0x30 },
		]);
		if field != 0 {
			out.push((field - 1) as u8);
		}
		if field > 1 {
			out.push(flags);
			out.resize(out.len() + field - 2, 0xff);
		}
		out.extend_from_slice(prefix);
		out.extend_from_slice(&data[..take]);
		data = &data[take..];
		if data.is_empty() {
			return Ok(());
		}
		prefix = &[];
		flags = 0;
		start = 0;
	}
}

/// An adaptation-only packet with a PCR in 27 MHz ticks.
pub fn pcr_packet(pid: u16, pcr: u64) -> Result<Vec<u8>> {
	ensure!(pid <= 0x1FFF, "PID out of range: {pid}");
	let mut p = Vec::with_capacity(crate::PACKET_SIZE);
	p.push(0x47);
	p.push((pid >> 8) as u8);
	p.push(pid as u8);
	// adaptation_field_control = adaptation field only, no scrambling.
	p.push(0x20);
	// adaptation_field_length covers the rest of the packet.
	p.push(183);
	// PCR_flag alone.
	p.push(0x10);
	p.extend_from_slice(&super::schedule::pcr_field(pcr));
	p.resize(crate::PACKET_SIZE, 0xff);
	Ok(p)
}
/// Validated header information for a complete verbatim PES.
pub struct PesPacket {
	/// Its PTS in 90 kHz ticks, as the 33-bit field carries it.
	pub pts: Option<u64>,
	/// Its DTS, likewise, where it differs from the PTS.
	pub dts: Option<u64>,
	/// Where its payload begins, past the header.
	pub payload: usize,
}

impl PesPacket {
	/// Read `bytes` as exactly one well-formed PES packet of a stream of `stream_type`:
	/// the start code, a `PES_packet_length` that matches, and a complete optional header
	/// where the `stream_id` has one (ISO 13818-1 2.4.3.6). Only video may leave the
	/// length zero, unbounded, as 2.4.3.7 permits.
	pub fn parse(bytes: &[u8], stream_type: u8) -> Result<Self> {
		// The importer refuses with this same check, so a PES it published never fails here.
		let pes = psi::PesStart::parse(bytes)?;
		// The clock fields it refuses ride through unchanged.
		pes.whole(stream_type)?;
		if let Some(len) = pes.data_len {
			ensure!(
				len == pes.data.len(),
				"PES_packet_length declares {len} payload bytes where the frame holds {}",
				pes.data.len()
			);
		}
		Ok(Self {
			pts: pes.pts,
			dts: pes.dts,
			payload: pes.header.len(),
		})
	}
}

/// A 33-bit PTS read off a placed PES, on the media timeline in 90 kHz ticks: the value
/// nearest its placement `at` that the wrapped field allows, since a PES decodes close to
/// where it is placed.
#[expect(
	clippy::arithmetic_side_effects,
	reason = "two u64 times and the 33-bit wrap fit i128"
)]
pub fn unwrap_pts(pts: u64, at: u64) -> u128 {
	const WRAP: i128 = 1 << 33;
	let base = i128::from(at);
	let ahead = (i128::from(pts) - base).rem_euclid(WRAP);
	let ticks = base + if ahead >= WRAP / 2 { ahead - WRAP } else { ahead };
	ticks.max(0) as u128
}

/// Lead from transport placement (`place` in 90 kHz ticks) to the earliest explicit SCTE-35 splice time.
/// Encrypted, cancelled and immediate commands don't establish a later deadline.
#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "clock fields have 33 bits, command lengths have 12 and component offsets are checked against the command"
)]
pub fn splice_lead(section: &[u8], place: u64) -> Option<Duration> {
	fn specified(time: &[u8]) -> Option<u64> {
		let (&flags, pts) = time.split_first()?;
		if flags & 0x80 == 0 {
			return None;
		}
		Some((u64::from(flags & 1) << 32) | u64::from(u32::from_be_bytes(pts.get(..4)?.try_into().ok()?)))
	}

	if !crate::is_complete_section(section) || section.first() != Some(&0xfc) || *section.get(4)? & 0x80 != 0 {
		return None;
	}
	let adjustment =
		(u64::from(section[4] & 1) << 32) | u64::from(u32::from_be_bytes(section.get(5..9)?.try_into().ok()?));
	let len = (usize::from(*section.get(11)? & 0x0f) << 8) | usize::from(*section.get(12)?);
	let command = section.get(14..14 + len)?;
	let unwrap = |pts| unwrap_pts((pts + adjustment) & TS_TIMESTAMP_MASK, place);
	let ticks = match *section.get(13)? {
		0x06 => unwrap(specified(command)?), // time_signal
		0x05 => {
			// splice_insert: event id, cancel indicator, then splice flags.
			if *command.get(4)? & 0x80 != 0 || *command.get(5)? & 0x10 != 0 {
				return None;
			}
			if command[5] & 0x40 != 0 {
				unwrap(specified(command.get(6..)?)?)
			} else {
				let (&count, mut components) = command.get(6..)?.split_first()?;
				let mut earliest = None;
				for _ in 0..count {
					let ticks = unwrap(specified(components.get(1..)?)?);
					earliest = Some(earliest.map_or(ticks, |first: u128| first.min(ticks)));
					components = components.get(6..)?;
				}
				earliest?
			}
		}
		_ => return None,
	};
	let lead = ticks.checked_sub(u128::from(place))?;
	Some(Duration::from_nanos(u64::try_from(lead * 1_000_000_000 / 90_000).ok()?))
}
/// Shift a SCTE-35 `splice_info_section`'s splice times by `offset`, the shift its media took
/// onto the output clock.
///
/// Its `pts_time` fields name the source's PTS base, which nothing downstream can recover once
/// the media moved, so the section's `pts_adjustment` (added to every `pts_time`, modulo 2^33)
/// absorbs the offset and the `CRC_32` is recomputed. The field is outside the encrypted part, so
/// an encrypted section is adjusted alike. Any other section, one too short to be a SCTE-35
/// section, or one failing its CRC is left alone.
#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "a validated 14-byte minimum covers the adjustment and CRC and the shift is reduced modulo 33 bits"
)]
pub fn adjust_splice(section: &mut [u8], offset: i128) {
	const TABLE_ID: u8 = 0xFC;
	const FIELD: i128 = 1 << 33;
	// table_id through cw_index, plus the CRC_32: the shortest section carrying the field.
	if offset == 0 || section.len() < 14 || section[0] != TABLE_ID {
		return;
	}
	// A corrupt section stays corrupt rather than gaining a CRC that vouches for it.
	if psi::CRC.checksum(section) != 0 {
		return;
	}

	// pts_adjustment: the low bit of byte 4, then bytes 5..9.
	let field =
		((section[4] as u64 & 1) << 32) | u32::from_be_bytes([section[5], section[6], section[7], section[8]]) as u64;
	let adjusted = (field as i128 + offset.rem_euclid(FIELD)).rem_euclid(FIELD) as u64;
	section[4] = (section[4] & !1) | (adjusted >> 32) as u8;
	section[5..9].copy_from_slice(&(adjusted as u32).to_be_bytes());

	let body = section.len() - 4;
	let crc = psi::CRC.checksum(&section[..body]);
	section[body..].copy_from_slice(&crc.to_be_bytes());
}

/// Move a whole PES's PTS and DTS onto the output clock in place, modulo 2^33 as a media PTS
/// moves, leaving their prefix and marker bits and every other byte as they were. The PES CRC
/// covers the previous packet's data bytes, not this header, so it stays valid.
#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "PesStart validates the optional header and timestamp fields and the shift is reduced modulo 33 bits"
)]
pub fn rebase(pes: &mut [u8], offset: i128) {
	const FIELD: i128 = 1 << 33;
	if offset == 0 || psi::PesStart::parse(pes).is_err() || !psi::has_optional_header(pes[3]) {
		return;
	}
	let fields = match pes[7] >> 6 {
		0b10 => 1,
		0b11 => 2,
		_ => 0,
	};
	for field in pes[9..9 + 5 * fields].as_chunks_mut::<5>().0 {
		let value = (u64::from(field[0] >> 1) & 0x07) << 30
			| u64::from(field[1]) << 22
			| u64::from(field[2] >> 1) << 15
			| u64::from(field[3]) << 7
			| u64::from(field[4] >> 1);
		let value = (i128::from(value) + offset.rem_euclid(FIELD)).rem_euclid(FIELD) as u64;
		field[0] = (field[0] & 0xf1) | ((value >> 29) & 0x0e) as u8;
		field[1] = (value >> 22) as u8;
		field[2] = (field[2] & 0x01) | ((value >> 14) & 0xfe) as u8;
		field[3] = (value >> 7) as u8;
		field[4] = (field[4] & 0x01) | ((value << 1) & 0xfe) as u8;
	}
}

#[cfg(test)]
mod test;
