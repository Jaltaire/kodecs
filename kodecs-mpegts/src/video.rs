//! PES-independent access-unit ownership for the TS importer.
//!
//! This assembler owns PES stamps at the byte where an AU begins. The public
//! elementary splitters keep their caller-supplied complete-frame timestamp mode.

use std::collections::VecDeque;

use crate::error::Context;
use crate::pes::{Pes, Retained};
use bytes::{Buf, Bytes, BytesMut};
pub use timing::Clock;
pub use timing::Timestamp;

const START_CODE: Bytes = Bytes::from_static(&[0, 0, 0, 1]);

/// Return the leading start code size, or `None` if more bytes are needed.
#[expect(
	clippy::indexing_slicing,
	reason = "each candidate requires its full three or four bytes before access"
)]
fn after_start_code(b: &[u8]) -> Result<Option<usize>> {
	if b.len() < 3 {
		return Ok(None);
	}

	// NOTE: We have to check every byte, so the `find_start_code` optimization doesn't matter.
	if b[0] != 0 || b[1] != 0 {
		return Err(malformed!("missing Annex B start code"));
	}

	match b[2] {
		0 if b.len() < 4 => Ok(None),
		0 if b[3] != 1 => Err(malformed!("missing Annex B start code")),
		0 => Ok(Some(4)),
		1 => Ok(Some(3)),
		_ => Err(malformed!("invalid Annex B start code")),
	}
}

/// Return the byte offset and size of the first start code in the buffer.
//
// Both forms share the `0 0 1` suffix (3-byte is `0 0 1`, 4-byte is `0 0 0 1`), so a single
// SIMD-accelerated substring search for `0 0 1` finds the core. We then peek one byte back to
// decide whether a leading zero promotes it to a 4-byte code.
#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "the preceding byte is read only for a positive match offset"
)]
fn find_start_code(b: &[u8]) -> Option<(usize, usize)> {
	let core = memchr::memmem::find(b, &[0, 0, 1])?;
	if core > 0 && b[core - 1] == 0 {
		Some((core - 1, 4))
	} else {
		Some((core, 3))
	}
}

/// A NAL unit's `nuh_layer_id`, the six bits across both header bytes; `None` when it is shorter
/// than its header.
fn layer_id(nal: &[u8]) -> Option<u8> {
	match nal {
		[first, second, ..] => Some(((first & 0x01) << 5) | (second >> 3)),
		_ => None,
	}
}

/// True for a base-layer NAL unit (`nuh_layer_id` 0). An enhancement layer's SPS (MV-HEVC,
/// SHVC) has another layout (H.265 F.7.3.2.2.1), so only the base layer's configures a rendition.
fn is_base_layer(nal: &[u8]) -> bool {
	layer_id(nal) == Some(0)
}
/// The reorder delay `PTS - DTS` for one PES, in 90 kHz ticks. `None` unless
/// both stamps are present and the gap is a plausible reorder (a few seconds); a larger or
/// negative gap is a discontinuity or bad DTS, ignored so it can't inflate the jitter. Both
/// are raw 90 kHz, so the subtraction is done modulo the 33-bit field to stay correct across
/// the wrap.
fn reorder_delay(pts: Option<u64>, dts: Option<u64>) -> Option<u64> {
	const FIELD: u64 = 1 << 33;
	const MAX_REORDER_TICKS: u64 = 90_000 * 2; // 2 s; broadcast reorder is well under this.
	let (pts, dts) = (pts?, dts?);
	let delay = pts.wrapping_sub(dts) & (FIELD - 1);
	if delay == 0 || delay > MAX_REORDER_TICKS {
		return None;
	}
	Some(delay)
}

use crate::error::{Result, ensure, malformed};

#[derive(Clone, Copy)]
/// Codec whose Annex B byte stream is being assembled.
pub enum Codec {
	/// H.264 video.
	Avc,
	/// H.265 video.
	Hevc,
}

#[expect(
	clippy::indexing_slicing,
	reason = "the boundary parser has required a nonempty NAL header"
)]
impl Codec {
	/// Whether this NAL is an EOS or EOB, which ends its AU, and whether it ends the coded video
	/// sequence the picture clock times. In HEVC only the base layer's does: an enhancement
	/// layer's EOS (F.7.4.2.4.4) ends that layer alone.
	fn end(self, nal: &[u8]) -> (bool, bool) {
		match self {
			Self::Avc => {
				let end = matches!(nal[0] & 31, 10 | 11);
				(end, end)
			}
			Self::Hevc => {
				let end = matches!((nal[0] >> 1) & 63, 36 | 37);
				(end, end && is_base_layer(nal))
			}
		}
	}

	/// The H.264 data partition this NAL is, if any.
	fn partition(self, nal: &[u8]) -> Option<Partition> {
		match self {
			Self::Avc => match nal[0] & 31 {
				2 => Some(Partition::A),
				3 | 4 => Some(Partition::Rest),
				_ => None,
			},
			Self::Hevc => None,
		}
	}

	/// Whether this NAL begins a picture or its leading non-VCL data
	/// (H.264 7.4.1.2.3, H.265 7.4.2.4.4 and F.7.4.2.4.4), and whether it is a slice.
	fn boundary(self, nal: &[u8]) -> Result<(bool, bool)> {
		match self {
			Self::Avc => {
				let header = *nal.first().context("short video NAL")?;
				if header & 0x80 != 0 {
					return Err(malformed!("forbidden_zero_bit set"));
				}
				let kind = header & 31;
				// Data partitions B and C open with slice_id, not first_mb_in_slice, and always
				// follow the partition A that carries their slice header (7.4.1.2.4).
				if matches!(kind, 3 | 4) {
					return Ok((false, false));
				}
				let slice = matches!(kind, 1 | 2 | 5);
				let first = if slice {
					*nal.get(1).context("short video NAL")? & 0x80 != 0
				} else {
					matches!(kind, 6..=9 | 14..=18)
				};
				Ok((first, slice))
			}
			Self::Hevc => {
				let header = *nal.first().context("short video NAL")?;
				if header & 0x80 != 0 {
					return Err(malformed!("forbidden_zero_bit set"));
				}
				let kind = (header >> 1) & 63;
				let layer = layer_id(nal).context("short video NAL")?;
				ensure!(nal[1] & 7 != 0, "HEVC nuh_temporal_id_plus1 must be nonzero");
				// The slice types `h265::Split` frames: reserved VCL types open no picture.
				let slice = matches!(kind, 0..=9 | 16..=23);
				let first = if slice {
					*nal.get(2).context("short video NAL")? & 0x80 != 0
				} else {
					matches!(kind, 32..=35 | 39 | 41..=44 | 48..=55)
				};
				// A layered stream (MV-HEVC, SHVC) carries each enhancement picture, and the
				// non-VCL units before it, inside its base picture's access unit.
				Ok((first && layer == 0, slice))
			}
		}
	}
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Partition {
	/// Partition A, which carries the slice header.
	A,
	/// Partition B or C, which must follow its partition A (7.4.1.2.4).
	Rest,
}

struct Span {
	len: usize,
	pts: Option<Timestamp>,
	reorder: Option<u64>,
}

/// A complete access unit retaining its share of the program budget.
pub struct Unit {
	/// Annex B NAL units in decoding order.
	pub data: Bytes,
	/// Explicit presentation timestamp, when available.
	pub pts: Option<Timestamp>,
	/// Signalled reorder delay in 90 kHz ticks.
	pub reorder: Option<u64>,
	/// Whether the unit ends the coded sequence.
	pub end_sequence: bool,
	// Charges remain live while the caller parses and publishes this AU.
	_retained: Retained,
}

mod timing;

/// Incremental Annex B access-unit assembler for one elementary stream.
pub struct Assembly {
	/// Timing state for the next emitted unit.
	pub clock: timing::Clock,
	codec: Codec,
	tail: BytesMut,
	searched: usize,
	spans: VecDeque<Span>,
	current: BytesMut,
	stamp: Option<(Option<Timestamp>, Option<u64>)>,
	has_slice: bool,
	/// The open AU holds an H.264 data partition A, which a partition B or C must follow.
	has_partition_a: bool,
	ending: bool,
	retained: Option<Retained>,
	/// No start code has been seen since a join or a break. ISO 13818-1 doesn't align PES to
	/// NALs, so the first PES after either can open mid-NAL; its bytes before the first start
	/// code belong to a NAL that began in a PES this stream never got.
	acquiring: bool,
}

#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "PES spans partition the staged tail, with start codes checked before consuming the covered bytes"
)]
impl Assembly {
	/// Begin a new elementary stream.
	pub fn new(codec: Codec) -> Self {
		Self {
			clock: timing::Clock::default(),
			codec,
			tail: BytesMut::new(),
			searched: 0,
			spans: VecDeque::new(),
			current: BytesMut::new(),
			stamp: None,
			has_slice: false,
			has_partition_a: false,
			ending: false,
			retained: None,
			acquiring: true,
		}
	}

	/// Transfer a PES or PES fragment and its reservation into this assembler.
	pub fn push(&mut self, pending: Pes) -> Result<()> {
		let pts = pending.pts.map(Timestamp::Ticks);
		let reorder = reorder_delay(pending.pts, pending.dts);
		if pending.data.is_empty() {
			return Ok(());
		}
		if let Some(retained) = &mut self.retained {
			retained.absorb(pending.retained)?;
		} else {
			self.retained = Some(pending.retained);
		}
		if pending.continuation
			&& let Some(span) = self.spans.back_mut()
		{
			// Read boundaries within one PES add no timestamp owner or retained unit.
			span.len += pending.data.len();
		} else {
			self.spans.push_back(Span {
				len: pending.data.len(),
				pts,
				reorder,
			});
		}
		self.tail.extend_from_slice(&pending.data);
		self.account()
	}

	fn account(&mut self) -> Result<()> {
		if let Some(retained) = &mut self.retained {
			retained.resize(
				self.tail.len() + self.current.len(),
				self.spans.len() + usize::from(self.stamp.is_some()),
			)?;
		}
		Ok(())
	}

	/// Return one AU at a time so later parameter sets cannot precede its validation.
	pub fn next(&mut self, eof: bool) -> Result<Option<Unit>> {
		loop {
			if self.tail.is_empty() {
				return if eof { self.emit() } else { Ok(None) };
			}
			if self.acquiring {
				match find_start_code(&self.tail) {
					Some((at, _)) => {
						self.discard(at)?;
						self.acquiring = false;
					}
					None => {
						// Keep only what could begin a start code the next PES completes.
						let keep = if eof { 0 } else { 3 };
						self.discard(self.tail.len().saturating_sub(keep))?;
						return Ok(None);
					}
				}
			}
			let start = after_start_code(&self.tail)?;
			let Some(start) = start else {
				if eof {
					return Err(malformed!("missing Annex B start code"));
				}
				return Ok(None);
			};
			// A new picture's header closes the preceding AU even while its final
			// NAL is still arriving. Never treat a PES boundary as this evidence.
			if self.has_slice {
				let header = match self.codec {
					Codec::Avc => 2,
					Codec::Hevc => 3,
				};
				if self.tail.len() < start + header {
					// Until the boundary is decided, this prefix may own the next AU's
					// stamp, so it must not be scanned into the spent spans below.
					if !eof {
						return Ok(None);
					}
				} else if self.codec.boundary(&self.tail[start..])?.0 {
					return self.emit();
				}
			}
			if !self.has_slice && matches!(self.codec, Codec::Hevc) {
				// A join can land on a continuation slice. Reacquire before
				// consuming the PES stamp needed by the next intact picture.
				if self.tail.len() < start + 3 && !eof {
					return Ok(None);
				}
				if self.codec.boundary(&self.tail[start..])? == (false, true) {
					self.discard(start)?;
					self.acquiring = true;
					self.searched = 0;
					continue;
				}
			}
			if self.stamp.is_none() {
				// The optional zero_byte may be a trailing zero from the preceding
				// PES. Ownership follows the required three-byte start_code_prefix.
				let mut skip = start - 3;
				let span = self
					.spans
					.iter_mut()
					.find(|span| {
						if skip < span.len {
							true
						} else {
							skip -= span.len;
							false
						}
					})
					.ok_or_else(|| malformed!("unassigned Annex B start code"))?;
				self.stamp = Some((span.pts.take(), span.reorder.take()));
			}
			self.account()?;
			let from = self.searched.max(start);
			let end = match find_start_code(&self.tail[from..]) {
				Some((offset, _)) => from + offset,
				None if eof => self.tail.len(),
				None => {
					// A hostile stream can split one large NAL across tiny PES.
					// Scan each byte once, retaining just the possible split prefix.
					self.searched = self.tail.len().saturating_sub(3).max(start);
					// Only the possible split prefix can start another AU. Earlier
					// PES stamps are spent; retain byte coverage without one entry
					// per fragment of an arbitrarily large NAL.
					let mut scanned = 0;
					while self
						.spans
						.front()
						.is_some_and(|span| scanned + span.len <= self.searched)
					{
						scanned += self
							.spans
							.pop_front()
							.ok_or_else(|| malformed!("missing PES span"))?
							.len;
					}
					if scanned > 0 {
						self.spans.push_front(Span {
							len: scanned,
							pts: None,
							reorder: None,
						});
					}
					self.account()?;
					return Ok(None);
				}
			};
			self.tail.advance(start);
			let nal = self.tail.copy_to_bytes(end - start);
			let consumed = end;
			self.searched = 0;
			// Validates the NAL header, which the classifiers below read.
			let (_, slice) = self.codec.boundary(&nal)?;
			match self.codec.partition(&nal) {
				Some(Partition::A) => self.has_partition_a = true,
				// One whose partition A was lost belongs to no picture this AU holds.
				Some(Partition::Rest) if !self.has_partition_a => {
					self.spend(consumed)?;
					if self.current.is_empty() {
						// Its stamp opened no AU.
						self.stamp = None;
					}
					self.account()?;
					continue;
				}
				_ => {}
			}
			self.has_slice |= slice;
			let (end, sequence) = self.codec.end(&nal);
			self.ending = sequence;
			self.current.extend_from_slice(&START_CODE);
			self.current.extend_from_slice(&nal);
			self.spend(consumed)?;
			self.account()?;
			if end {
				if self.has_slice {
					return self.emit();
				}
				// An end with no picture, such as a higher layer's EOS trailing the AU its base
				// EOS already closed, joins no later AU.
				self.current.clear();
				self.stamp = None;
				if std::mem::take(&mut self.ending) {
					self.clock.reset();
				}
				self.account()?;
			}
		}
	}

	/// Release the ownership of `len` bytes taken from the front of the tail.
	fn spend(&mut self, mut len: usize) -> Result<()> {
		while len > 0 {
			let span = self.spans.front_mut().ok_or_else(|| malformed!("missing PES span"))?;
			let take = len.min(span.len);
			span.len -= take;
			len -= take;
			if span.len == 0 {
				self.spans.pop_front();
			}
		}
		Ok(())
	}

	/// Drop `len` bytes from the front of the tail, with their timestamps and charges.
	fn discard(&mut self, len: usize) -> Result<()> {
		self.tail.advance(len);
		self.spend(len)?;
		self.account()
	}

	fn emit(&mut self) -> Result<Option<Unit>> {
		if !self.has_slice {
			return Ok(None);
		}
		let (pts, reorder) = self.stamp.take().ok_or_else(|| malformed!("missing picture start"))?;
		let data = std::mem::take(&mut self.current).freeze();
		self.has_slice = false;
		self.has_partition_a = false;
		let retained = self
			.retained
			.as_mut()
			.ok_or_else(|| malformed!("missing picture reservation"))?
			.take(data.len(), 1);
		Ok(Some(Unit {
			data,
			pts,
			reorder,
			end_sequence: std::mem::take(&mut self.ending),
			_retained: retained,
		}))
	}

	/// Release everything buffered at end of input.
	pub fn finish(&mut self) {
		*self = Self::new(self.codec);
	}

	/// Discard incomplete pictures and restart timing after a discontinuity.
	pub fn reset(&mut self) {
		self.clock.reset();
		self.tail = BytesMut::new();
		self.searched = 0;
		self.spans.clear();
		self.current = BytesMut::new();
		self.stamp = None;
		self.has_slice = false;
		self.has_partition_a = false;
		self.ending = false;
		self.retained = None;
		self.acquiring = true;
	}
}

/// One proportional AVC clock must be declared explicitly by the TS descriptor;
/// an SPS fixed frame rate alone says nothing about numeric POC distance.
#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "descriptor lengths are checked before accessing each fixed field"
)]
pub fn temporal_poc(descriptors: &[crate::Descriptor]) -> Result<bool> {
	let mut proportional = false;
	for descriptor in descriptors.iter().filter(|d| d.tag == 0x2a) {
		let data = &descriptor.data;
		let first = *data
			.first()
			.ok_or_else(|| malformed!("truncated AVC timing descriptor"))?;
		let len = if first & 1 == 0 {
			2
		} else {
			let clock = *data
				.get(1)
				.ok_or_else(|| malformed!("truncated AVC timing descriptor"))?;
			if clock & 0x80 != 0 { 7 } else { 15 }
		};
		ensure!(data.len() == len, "invalid AVC timing descriptor length");
		proportional |= data[len - 1] & 0xc0 == 0xc0;
	}
	Ok(proportional)
}

#[cfg(test)]
mod test;
