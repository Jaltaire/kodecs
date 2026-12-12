//! MPEG transport packets, adaptation fields and section assembly.
use crate::{
	Descriptor, Error, Placement, Result, Span,
	health::{Continuation, Continuity},
	psi,
	psi::Pmt,
};
use std::collections::HashMap;

/// A 188-byte transport packet.
pub type TsPacket = [u8; 188];
/// Size of the only supported packet format.
pub const PACKET_SIZE: usize = 188;

/// The 13-bit packet identifier, including the null PID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pid(u16);
impl Pid {
	/// The PAT is always on PID zero.
	pub const PAT: u16 = 0;
	/// Read a PID from a field with three reserved high bits.
	pub(crate) fn field(bytes: [u8; 2]) -> Self {
		Self(u16::from_be_bytes(bytes) & 0x1fff)
	}
	/// Reject identifiers outside the wire field.
	pub fn new(value: u16) -> Result<Self> {
		if value <= 0x1fff {
			Ok(Self(value))
		} else {
			Err(Error::Malformed(format!("PID out of range: {value}")))
		}
	}
	/// Return the raw 13-bit identifier.
	pub const fn as_u16(&self) -> u16 {
		self.0
	}
}

/// The rotating five-bit version of a PSI table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VersionNumber(u8);
impl VersionNumber {
	/// Validate a five-bit version.
	pub fn from_u8(value: u8) -> Result<Self> {
		if value < 32 {
			Ok(Self(value))
		} else {
			Err(Error::Malformed(format!("version out of range: {value}")))
		}
	}
	/// The version to put on the wire.
	pub const fn as_u8(self) -> u8 {
		self.0
	}
	/// Advance to the next table revision, wrapping after 31.
	pub fn increment(&mut self) {
		self.0 = (self.0.wrapping_add(1)) & 31;
	}
}

/// Named PMT stream types. Unknown and private values stay intact in [`psi::Es`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[repr(u8)]
pub enum StreamType {
	/// MPEG-1 video.
	Mpeg1Video = 1,
	/// MPEG-2 video.
	Mpeg2Video = 2,
	/// MPEG-1 audio.
	Mpeg1Audio = 3,
	/// MPEG-2 audio.
	Mpeg2Audio = 4,
	/// Private sections.
	PrivateSections = 5,
	/// Private PES data.
	PrivateData = 6,
	/// ADTS-framed AAC.
	AdtsAac = 15,
	/// AVC video.
	H264 = 0x1b,
	/// HEVC video.
	H265 = 0x24,
	/// AC-3 audio.
	Ac3 = 0x81,
	/// SCTE-35 when registered as CUEI.
	Scte35 = 0x86,
	/// Enhanced AC-3 audio.
	Eac3 = 0x87,
}
impl StreamType {
	/// Interpret a known PMT code. 0x86 needs the CUEI registration to identify SCTE-35.
	pub fn from_u8(value: u8) -> Option<Self> {
		use StreamType::*;
		[
			Mpeg1Video,
			Mpeg2Video,
			Mpeg1Audio,
			Mpeg2Audio,
			PrivateSections,
			PrivateData,
			AdtsAac,
			H264,
			H265,
			Ac3,
			Scte35,
			Eac3,
		]
		.into_iter()
		.find(|ty| *ty as u8 == value)
	}
}
/// The entry `pat` lists for `program`, or for its only program when none is selected, and
/// whether it is the only one. `None` while an unselected PAT lists no program.
pub fn select(program: Option<u16>, pat: &psi::Pat) -> Result<Option<(psi::Association, bool)>> {
	// program_number 0 is the network PID association, not a program.
	let programs: Vec<_> = pat.programs.iter().filter(|entry| entry.program_number != 0).collect();
	let numbers = || programs.iter().map(|entry| entry.program_number).collect::<Vec<_>>();
	let entry = match program {
		Some(program) => match programs.iter().find(|entry| entry.program_number == program) {
			Some(entry) => entry,
			None => {
				return Err(Error::MissingProgram {
					program,
					programs: numbers(),
				});
			}
		},
		None => match programs.as_slice() {
			[] => return Ok(None),
			[entry] => entry,
			_ => return Err(Error::MultiplePrograms { programs: numbers() }),
		},
	};
	Ok(Some((**entry, programs.len() == 1)))
}

/// What a PMT says of one elementary stream. A route lasts as long as its PID's listing does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
	/// Raw PMT stream type.
	pub stream_type: u8,
	/// Elementary stream descriptors in wire order.
	pub descriptors: Vec<Descriptor>,
	/// Reassembled as sections: [`section_framed`] under the program descriptors it came with.
	pub sections: bool,
}

impl Listing {
	/// Index a PMT by elementary PID, resolving CUEI registration at program scope.
	pub fn table(pmt: &Pmt) -> HashMap<Pid, Self> {
		// SCTE-35 is announced by a program-level registration descriptor with
		// format_identifier 'CUEI' (ITU-T J.181). The stream itself uses
		// stream_type 0x86, which is also a DTS audio variant, so detection keys
		// off the CUEI descriptor, not the stream type alone.
		let cuei = crate::registered(&pmt.program_info, b"CUEI");
		pmt.streams
			.iter()
			.map(|es| {
				let listing = Listing {
					stream_type: es.stream_type,
					descriptors: es.descriptors.clone(),
					sections: section_framed(es.stream_type, cuei),
				};
				(es.pid, listing)
			})
			.collect()
	}
}

/// Whether a stream of `stream_type` carries sections rather than PES: private sections (0x05),
/// the ISO 13818-6 DSM-CC types, each of which rides DSM-CC sections (0x0A multiprotocol
/// encapsulation, 0x0B U-N messages and carousels, 0x0C stream descriptors, 0x0D any DSM-CC
/// section), and SCTE-35 (0x86) in a program whose descriptors carry the 'CUEI' registration.
/// 0x86 is also a DTS audio type, so without it the stream is not read as cues.
pub fn section_framed(stream_type: u8, cuei: bool) -> bool {
	matches!(stream_type, 0x05 | 0x0a..=0x0d) || (cuei && stream_type == StreamType::Scte35 as u8)
}
///
/// What that declares depends on the PID: a continuity-counter break on an elementary
/// stream, and additionally a system time-base break on the program's PCR PID. It rides an
/// adaptation-only packet (a clock packet with no payload) as readily as a payload one.
pub fn discontinuity_indicator(pkt: &[u8; 188]) -> bool {
	pkt[3] & 0x20 != 0 && pkt[4] > 0 && pkt[5] & 0x80 != 0
}

/// The PCR a packet's adaptation field carries, in 27 MHz ticks, so below the 2^33 * 300
/// wrap. `None` for an extension past 299, which no clock counts to.
#[expect(
	clippy::arithmetic_side_effects,
	reason = "33 base bits times 300 plus the extension fits u64"
)]
pub fn pcr(pkt: &[u8; 188]) -> Option<u64> {
	if pkt[3] & 0x20 == 0 || pkt[4] < 7 || pkt[5] & 0x10 == 0 {
		return None;
	}
	let base = (u64::from(pkt[6]) << 25)
		| (u64::from(pkt[7]) << 17)
		| (u64::from(pkt[8]) << 9)
		| (u64::from(pkt[9]) << 1)
		| (u64::from(pkt[10]) >> 7);
	let ext = (u64::from(pkt[10] & 0x01) << 8) | u64::from(pkt[11]);
	(ext < 300).then_some(base * 300 + ext)
}
/// Locks onto the 188-byte packet grid of a TS byte stream.
///
/// 0x47 is the packet sync byte but also occurs freely in payload (TS has no byte
/// stuffing), so a lone 0x47 isn't a boundary.
#[derive(Clone, Copy, Default)]
pub struct Framer {
	/// False until a candidate is confirmed by the next packet's sync byte; once true we
	/// stride 188 at a time and trust the per-packet check. Persists across calls so a
	/// candidate pending confirmation at a buffer tail is re-confirmed, not trusted blindly.
	synced: bool,
}

impl Framer {
	/// Where the next whole packet in `buf` at or after `*off` starts, advancing `*off` past
	/// it. `None` once no confirmed packet remains, with `*off` at the first byte the next
	/// call still needs.
	#[expect(
		clippy::arithmetic_side_effects,
		clippy::indexing_slicing,
		reason = "the outer loop requires a whole packet and memchr returns an offset inside the remaining slice"
	)]
	pub fn next(&mut self, buf: &[u8], off: &mut usize) -> Option<usize> {
		while buf.len().saturating_sub(*off) >= crate::PACKET_SIZE {
			if self.synced && buf[*off] == 0x47 {
				let at = *off;
				*off += crate::PACKET_SIZE;
				return Some(at);
			}
			self.synced = false;
			// Scan (SIMD via memchr) for a candidate whose next packet also begins with 0x47,
			// confirming the 188 stride before locking onto it. Striding past a false
			// candidate would route one bogus packet; jumping a flat 188 instead would only
			// re-align on exact multiples and could desync forever.
			loop {
				let Some(rel) = memchr::memchr(0x47, &buf[*off..]) else {
					// No sync byte left: the buffer is junk, drop it.
					*off = buf.len();
					break;
				};
				*off += rel;
				match buf.get(*off + crate::PACKET_SIZE) {
					// Next packet also starts with a sync byte: lock onto this candidate.
					Some(&0x47) => {
						self.synced = true;
						break;
					}
					// The byte 188 ahead isn't a sync byte: this 0x47 was payload, keep scanning.
					Some(_) => *off += 1,
					// Can't confirm yet (candidate is near the buffer tail). Stay unsynced so
					// it's re-confirmed next call (with the trailing bytes) instead of trusted.
					None => break,
				}
			}
			// Unsynced means the buffer had no confirmable sync byte, or the candidate is
			// pending confirmation; either way there's nothing to route until more arrives.
			if !self.synced {
				return None;
			}
		}
		None
	}
}

/// Reads whole PATs off PID 0: reassembles its sections, drops any whose CRC fails, and
/// collects the rest until every section of a version is in.
#[derive(Clone, Default)]
pub struct PatReader {
	sections: SectionReassembler,
	table: psi::PatAssembler,
}

impl PatReader {
	/// Consume one packet on PID 0, counting each section dropped for a bad CRC into
	/// `crc_error`. Returns the whole PAT if this packet completed one.
	pub fn push(&mut self, pkt: &[u8; crate::PACKET_SIZE], crc_error: &mut u64) -> Option<psi::Pat> {
		let mut sections = Vec::new();
		self.sections.push(pkt, &mut sections);
		let mut pat = None;
		for section in sections {
			if section.first() != Some(&psi::PAT_TABLE_ID) {
				continue;
			}
			if !psi::crc_ok(&section) {
				*crc_error = crc_error.saturating_add(1);
				tracing::warn!(pid = Pid::PAT, "dropped a PSI section with a bad CRC");
				continue;
			}
			pat = self.table.section(&section).or(pat);
		}
		pat
	}
}

/// Whether every adaptation field fits inside the length its packet declares, and a PCR
/// it carries is one.
#[expect(
	clippy::arithmetic_side_effects,
	reason = "the fixed fields and two u8 length fields fit usize"
)]
pub fn adaptation_valid(pkt: &[u8; crate::PACKET_SIZE]) -> bool {
	if pkt[3] & 0x20 == 0 {
		return true;
	}
	// Without payload the adaptation field fills the packet; with payload it leaves a byte.
	let length = usize::from(pkt[4]);
	if (pkt[3] & 0x10 == 0 && length != 183) || (pkt[3] & 0x10 != 0 && length > 182) {
		return false;
	}
	let Some(field) = pkt.get(5..5 + usize::from(pkt[4])) else {
		return false;
	};
	let Some(&flags) = field.first() else {
		return true;
	};
	if flags & 0x10 != 0 && field.len() >= 7 && pcr(pkt).is_none() {
		return false;
	}
	let mut off =
		1 + usize::from(flags & 0x10 != 0) * 6 + usize::from(flags & 0x08 != 0) * 6 + usize::from(flags & 0x04 != 0);
	for flag in [0x02, 0x01] {
		if flags & flag != 0 {
			let Some(&len) = field.get(off) else {
				return false;
			};
			off += 1 + usize::from(len);
		}
	}
	off <= field.len()
}

/// Where a packet's payload is.
pub enum Payload<'a> {
	/// Adaptation field only, or reserved `adaptation_field_control`.
	None,
	/// The payload following any adaptation field.
	Bytes(&'a [u8]),
	/// The adaptation field claims to run past the packet.
	Malformed,
}

/// Locate the payload and distinguish absent data from a malformed adaptation field.
pub fn payload(pkt: &[u8; crate::PACKET_SIZE]) -> Payload<'_> {
	let afc = (pkt[3] >> 4) & 0x3;
	if afc & 0x1 == 0 {
		return Payload::None;
	}
	let off = if afc & 0x2 != 0 { 5 + pkt[4] as usize } else { 4 };
	match pkt.get(off..) {
		Some([]) => Payload::None,
		Some(payload) => Payload::Bytes(payload),
		None => Payload::Malformed,
	}
}

/// Byte-level reassembler for MPEG-TS private sections on one PID.
///
/// Private sections (SCTE-35 table_id 0xFC and others) are not PES. This handles
/// pointer_field alignment, sections split across packets (including a 3-byte
/// header split, where section_length is not yet known), continuity-counter
/// gaps, and adaptation-field discontinuities. Deliberately minimal: just enough to
/// recover whole sections verbatim.
#[derive(Clone, Default)]
pub struct SectionReassembler {
	/// Bytes of the section currently being reassembled. Its 3-byte header (and
	/// thus section_length) may not all be present yet, so completeness is
	/// re-checked as bytes arrive; empty means no section in progress.
	pub(crate) acc: Vec<u8>,
	/// Placement of the partial section's first byte, bracketed even while it assembles.
	pub span: Option<Span>,
	/// Shared with the PES path: a broken chain drops the partial either way.
	continuity: Continuity,
}

#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "payload is nonempty, pointer and section lengths are checked before slicing, and the cursor follows the buffered bytes"
)]
impl SectionReassembler {
	/// Consume one 188-byte TS packet, appending every completed section to `out`.
	pub fn push(&mut self, pkt: &[u8; 188], out: &mut Vec<Vec<u8>>) {
		let mut completed = Vec::new();
		self.push_at(pkt, None, &mut completed);
		out.extend(completed.into_iter().map(|(_, section)| section));
	}

	pub(crate) fn push_at(
		&mut self,
		pkt: &[u8; 188],
		source: Option<(u64, &Placement)>,
		out: &mut Vec<(Option<Span>, Vec<u8>)>,
	) {
		match self.continuity.observe(pkt) {
			Continuation::Duplicate => return,
			// A packet flagged corrupt takes its own payload down with the partial: this is
			// the one case where the packet itself must not be processed.
			Continuation::Corrupt => {
				self.acc.clear();
				return;
			}
			Continuation::Broken => self.acc.clear(),
			Continuation::Contiguous => {}
		}

		let pusi = pkt[1] & 0x40 != 0;
		let payload = match payload(pkt) {
			Payload::None => return,
			Payload::Bytes(payload) => payload,
			// A section can't be found in it, so like a counter gap it costs the partial.
			Payload::Malformed => {
				self.acc.clear();
				return;
			}
		};

		let end = source.map_or(crate::PACKET_SIZE as u64, |(at, _)| {
			at.saturating_add(crate::PACKET_SIZE as u64)
		});
		if pusi {
			// pointer_field: payload[1..1+ptr] is the tail of the section already in
			// progress; a fresh section starts at 1+ptr.
			let ptr = payload[0] as usize;
			if 1 + ptr > payload.len() {
				// pointer_field points past the payload: malformed packet. Drop the
				// partial and resync at the next PUSI rather than slicing out of bounds
				// or treating the bytes as a valid continuation.
				self.acc.clear();
				return;
			}
			if !self.acc.is_empty() {
				// Complete the section in progress with its tail. With nothing in
				// progress (stream just joined, or a reset dropped the partial) these
				// bytes are an orphaned fragment, so skip straight to the pointer_field.
				self.acc.extend_from_slice(&payload[1..1 + ptr]);
				self.drain(out, source, end - (payload.len() - 1 - ptr) as u64);
			}
			// The pointer_field is a hard section boundary: drop any leftover partial
			// and start the section it points to.
			self.acc.clear();
			self.acc.extend_from_slice(&payload[1 + ptr..]);
			self.span = source.and_then(|(_, placement)| placement.span(end - self.acc.len() as u64));
			self.drain(out, source, end);
		} else if !self.acc.is_empty() {
			// Continuation of the section in progress. A non-PUSI packet with nothing
			// in progress is unaligned (no pointer_field to resync on), so it is
			// ignored until the next PUSI. This keeps us desynced after a gap,
			// discontinuity, or corrupt pointer dropped the partial, rather than
			// resuming on stray bytes that merely look like a section.
			self.acc.extend_from_slice(payload);
			self.drain(out, source, end);
		}
	}

	/// Move every complete section out of `acc` into `out`, stopping at the first
	/// partial. The 3-byte header (which holds section_length) can itself be split
	/// across TS packets, so a short buffer waits for more bytes rather than being
	/// dropped. Every complete section is carried verbatim (SCTE-35 and any other
	/// private-section table on the PID); only 0xff stuffing is dropped.
	fn drain(&mut self, out: &mut Vec<(Option<Span>, Vec<u8>)>, source: Option<(u64, &Placement)>, end: u64) {
		loop {
			match self.acc.first() {
				None => return,
				// table_id 0xff is stuffing: the rest of the section area is padding.
				Some(&0xff) => {
					self.acc.clear();
					return;
				}
				_ => {}
			}
			if self.acc.len() < 3 {
				return;
			}
			let section_length = (((self.acc[1] & 0x0f) as usize) << 8) | self.acc[2] as usize;
			// section_length tops out at 4093 per spec (12-bit field, top 2 bits zero). A
			// larger value means we are misparsing garbage, so drop and resync at the next
			// pointer_field rather than buffering up to ~4 KB of junk.
			if section_length > 4093 {
				self.acc.clear();
				return;
			}
			let full = 3 + section_length;
			if self.acc.len() < full {
				return;
			}
			out.push((self.span.take(), self.acc.drain(..full).collect()));
			self.span = source.and_then(|(_, placement)| placement.span(end - self.acc.len() as u64));
		}
	}
}
/// Whether a packet's adaptation field sets `random_access_indicator`.
pub fn random_access_indicator(pkt: &[u8; crate::PACKET_SIZE]) -> bool {
	pkt[3] & 0x20 != 0 && pkt[4] > 0 && pkt[5] & 0x40 != 0
}
/// The packet sizes a sync byte can recur at: 188, BDAV's 192, and 204 with Reed-Solomon parity.
const PACKET_SIZES: [usize; 3] = [crate::PACKET_SIZE, 192, 204];

/// The sync bytes in a row, at one stride, that settle the packet size: payload rarely fakes that.
const SYNC_RUN: usize = 4;

/// The bytes from a candidate first sync byte to the last one a run of the widest stride needs.
const SYNC_WINDOW: usize = 204 * (SYNC_RUN - 1) + 1;

impl Framer {
	/// Probe for a sustained sync grid, discarding leading junk. Call until true before
	/// framing a byte-exact stream. At EOF two syncs suffice. Reject M2TS and RS parity.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "only offsets with a complete probe window or a counted tail are tested"
	)]
	pub fn probe(scratch: &mut Vec<u8>, eof: bool) -> Result<bool> {
		let syncs = |k: usize, size: usize, run: usize| (0..run).all(|i| scratch.get(k + i * size) == Some(&0x47));
		let checkable = (scratch.len() + 1).saturating_sub(SYNC_WINDOW);

		let mut found = (0..checkable).find_map(|k| {
			PACKET_SIZES
				.iter()
				.find(|&&size| syncs(k, size, SYNC_RUN))
				.map(|&size| (k, size))
		});
		if found.is_none() && eof {
			// Every sync byte at the stride that still fits in what is left.
			let fits = |k: usize, size: usize| (scratch.len() - k).div_ceil(size);
			found = (checkable..scratch.len())
				.filter(|&k| scratch.len() - k >= crate::PACKET_SIZE)
				.find_map(|k| {
					PACKET_SIZES
						.iter()
						.find(|&&size| fits(k, size) >= 2 && syncs(k, size, fits(k, size)))
						.map(|&size| (k, size))
				});
		}

		match found {
			Some((k, crate::PACKET_SIZE)) => {
				scratch.drain(..k);
				return Ok(true);
			}
			Some((_, size)) => return Err(Error::PacketSize(size)),
			// No grid starts at any offset tried: leading junk.
			None => {
				scratch.drain(..checkable);
			}
		}

		Ok(false)
	}
}

#[cfg(test)]
mod test;
