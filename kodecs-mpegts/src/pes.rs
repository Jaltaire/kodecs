//! Shared program budget and packetized elementary stream assembly.
use crate::error::{bail, ensure};
use crate::{Placement, Result, SectionReassembler, Span, psi::PesStart};
use std::sync::{
	Arc,
	atomic::{AtomicUsize, Ordering},
};

/// Maximum bytes held across PES, sections and video.
pub const STAGING_BYTES_MAX: usize = 16 * 1024 * 1024;
/// Maximum held whole packets, sections and video timestamp owners.
pub const STAGING_UNITS_MAX: usize = 4096;

/// The shared retention budget of one program. Pass clones of the same `Arc<Staging>`
/// to every PID. All outstanding assemblies and emitted units share its limits.
#[derive(Default)]
pub struct Staging {
	pub(crate) bytes: AtomicUsize,
	pub(crate) units: AtomicUsize,
}

/// Accounting follows ownership through flush, loss, remapping, and importer drop.
pub(crate) struct Retained {
	staging: Arc<Staging>,
	bytes: usize,
	units: usize,
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "each reservation is bounded by the shared limits, and resize grows before subtracting the excess"
)]
impl Retained {
	pub(crate) fn new(staging: Arc<Staging>) -> Self {
		Self {
			staging,
			bytes: 0,
			units: 0,
		}
	}

	pub(crate) fn grow(&mut self, bytes: usize, units: usize) -> Result<()> {
		let reserve = |used: &AtomicUsize, add: usize, max: usize| {
			if add == 0 {
				return true;
			}
			used.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
				used.checked_add(add).filter(|&sum| sum <= max)
			})
			.is_ok()
		};
		ensure!(
			reserve(&self.staging.bytes, bytes, STAGING_BYTES_MAX),
			"TS staging exceeds {STAGING_BYTES_MAX} bytes while waiting for a PES boundary or timestamp"
		);
		if !reserve(&self.staging.units, units, STAGING_UNITS_MAX) {
			self.staging.bytes.fetch_sub(bytes, Ordering::Relaxed);
			bail!("TS staging exceeds {STAGING_UNITS_MAX} buffered units while waiting for a boundary or timestamp");
		}
		self.bytes += bytes;
		self.units += units;
		Ok(())
	}

	pub(crate) fn resize(&mut self, bytes: usize, units: usize) -> Result<()> {
		self.grow(bytes.saturating_sub(self.bytes), units.saturating_sub(self.units))?;
		self.staging.bytes.fetch_sub(self.bytes - bytes, Ordering::Relaxed);
		self.staging.units.fetch_sub(self.units - units, Ordering::Relaxed);
		self.bytes = bytes;
		self.units = units;
		Ok(())
	}

	pub(crate) fn take(&mut self, bytes: usize, units: usize) -> Self {
		debug_assert!(self.bytes >= bytes && self.units >= units);
		self.bytes -= bytes;
		self.units -= units;
		Self {
			staging: self.staging.clone(),
			bytes,
			units,
		}
	}

	fn clear(&mut self) {
		self.staging.bytes.fetch_sub(self.bytes, Ordering::Relaxed);
		self.staging.units.fetch_sub(self.units, Ordering::Relaxed);
		self.bytes = 0;
		self.units = 0;
	}
}

impl Drop for Retained {
	fn drop(&mut self) {
		self.clear();
	}
}

impl Retained {
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "both reservations have already been counted under the same program limits"
	)]
	pub(crate) fn absorb(&mut self, mut other: Self) -> Result<()> {
		ensure!(
			Arc::ptr_eq(&self.staging, &other.staging),
			"cannot combine different program budgets"
		);
		self.bytes += std::mem::take(&mut other.bytes);
		self.units += std::mem::take(&mut other.units);
		Ok(())
	}
}

/// A partial PES header, including its first byte's placement.
pub struct Header {
	/// Position on the current program clock.
	pub span: Option<Span>,
	data: Vec<u8>,
	retained: Retained,
}
impl Header {
	/// Number of header bytes buffered so far.
	pub fn buffered(&self) -> usize {
		self.data.len()
	}
	/// Buffer a new start on one PID.
	pub fn new(staging: Arc<Staging>, span: Option<Span>) -> Self {
		Self {
			span,
			data: Vec::new(),
			retained: Retained::new(staging),
		}
	}
	/// Supply one TS payload. Stop on the first complete header and route its payload with [`Pes::start`].
	pub fn push(&mut self, bytes: &[u8]) -> Result<Option<PesStart<'_>>> {
		ensure!(
			bytes.len() <= 184 && (self.data.is_empty() || self.data.len() < PesStart::header_len(&self.data)?),
			"invalid PES header fragment"
		);
		self.data.extend_from_slice(bytes);
		if self.data.len() < PesStart::header_len(&self.data)? {
			if let Err(error) = self.retained.resize(self.data.len(), 0) {
				self.data.clear();
				self.retained.clear();
				return Err(error);
			}
			return Ok(None);
		}
		// The completed header is borrowed for immediate routing. Only partial headers
		// are staged between packets.
		self.retained.clear();
		PesStart::parse(&self.data).map(Some)
	}
}

/// The part of a PES to retain, including placement for verbatim packets.
#[derive(Clone, Copy)]
pub enum Carriage {
	/// Deliver only elementary data.
	Payload,
	/// Preserve the entire packet from its start code.
	Whole(Span),
}

/// A PES or a streamed fragment. Its reservation follows the data until dropped.
pub struct Pes {
	pub(crate) retained: Retained,
	pub(crate) data: Vec<u8>,
	data_len: Option<usize>,
	/// Unwrapped 90 kHz presentation time supplied at the start.
	pub pts: Option<u64>,
	/// Original decode time in the 33-bit field.
	pub dts: Option<u64>,
	/// Position of the start code for whole-PES carriage.
	pub span: Option<Span>,
	/// True for a fragment after the first of the same PES.
	pub continuation: bool,
}
#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "data is capped at the declared packet size and every split removes exactly the buffered prefix"
)]
impl Pes {
	/// Expected total bytes in this fragment, absent for unbounded video.
	pub fn data_len(&self) -> Option<usize> {
		self.data_len
	}
	/// Start a PES on the shared program budget, trimming any TS stuffing.
	pub fn start(staging: Arc<Staging>, pes: &PesStart<'_>, pts: Option<u64>, carriage: Carriage) -> Result<Self> {
		let (header, span) = match carriage {
			Carriage::Payload => (&[][..], None),
			Carriage::Whole(span) => (pes.header, Some(span)),
		};
		let mut unit = Self {
			retained: Retained::new(staging),
			data: Vec::new(),
			data_len: match pes.data_len {
				Some(n) => Some(
					n.checked_add(header.len())
						.ok_or_else(|| crate::Error::Malformed("PES length overflow".into()))?,
				),
				None => None,
			},
			pts,
			dts: pes.dts,
			span,
			continuation: false,
		};
		// A payload in progress is bounded by the PID namespace and the byte budget.
		// Charge units for packets held for placement and for timestamp owners in video.
		// A payload carrying the first PTS must still be able to release a full section queue.
		unit.retained.grow(header.len(), usize::from(span.is_some()))?;
		unit.data.extend_from_slice(header);
		unit.push(pes.data)?;
		Ok(unit)
	}
	/// Append the next payload, up to the declared packet length.
	pub fn push(&mut self, bytes: &[u8]) -> Result<()> {
		let len = self
			.data_len
			.map_or(bytes.len(), |len| len - self.data.len())
			.min(bytes.len());
		self.retained.grow(len, 0)?;
		self.data.extend_from_slice(&bytes[..len]);
		Ok(())
	}
	/// True once a bounded PES has all its bytes.
	pub fn complete(&self) -> bool {
		self.data_len == Some(self.data.len())
	}
	/// A new start or EOF would truncate this packet.
	pub fn truncated(&self) -> bool {
		self.data_len.is_some_and(|len| len > self.data.len())
	}
	/// Data accumulated since the last split.
	pub fn data(&self) -> &[u8] {
		&self.data
	}
	/// Release the completed bytes for immediate consumption.
	pub fn into_data(self) -> Vec<u8> {
		self.data
	}
	/// Stream available elementary data before the next start, keeping the remaining length.
	pub fn split(&mut self) -> Result<Self> {
		ensure!(self.span.is_none(), "whole PES cannot be split");

		let data = std::mem::take(&mut self.data);
		self.data_len = self.data_len.map(|len| len - data.len());
		let retained = self.retained.take(data.len(), 0);
		// A read ending exactly at the header has no elementary bytes to stamp.
		let continuation = self.continuation;
		let (pts, dts) = if data.is_empty() {
			(None, None)
		} else {
			self.continuation = true;
			(self.pts.take(), self.dts.take())
		};
		Ok(Self {
			retained,
			data,
			data_len: None,
			pts,
			dts,
			span: None,
			continuation,
		})
	}
}

/// A section held for clock interpolation.
pub struct Section {
	/// The first byte's position, absent before the first PCR.
	pub span: Option<Span>,
	data: Vec<u8>,
	_retained: Retained,
}
impl Section {
	/// Return the section for immediate use, releasing its reservation.
	pub fn into_data(self) -> Vec<u8> {
		self.data
	}
	/// The section including its header.
	pub fn data(&self) -> &[u8] {
		&self.data
	}
}

/// Reassembles an elementary PID's sections under the same program budget as PES and video.
pub struct Sections {
	reader: SectionReassembler,
	retained: Retained,
}
impl Sections {
	/// Start one section PID on this program.
	pub fn new(staging: Arc<Staging>) -> Self {
		Self {
			reader: SectionReassembler::default(),
			retained: Retained::new(staging),
		}
	}
	/// Pending section's placement, for bracketing a partial section.
	pub fn span(&mut self) -> Option<&mut Span> {
		self.reader.span.as_mut()
	}
	/// Consume a packet, transferring reservations into all the sections it completes.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "a single packet can complete at most one carried section and 184 new bytes"
	)]
	pub fn push(&mut self, pkt: &[u8; 188], at: u64, placement: &Placement) -> Result<Vec<Section>> {
		let mut out = Vec::new();
		self.reader.push_at(pkt, Some((at, placement)), &mut out);
		let partial = self.reader.acc.len();
		let bytes = out.iter().map(|(_, data)| data.len()).sum::<usize>() + partial;
		if let Err(error) = self.retained.resize(bytes, out.len() + usize::from(partial != 0)) {
			self.reader = SectionReassembler::default();
			self.retained.clear();
			return Err(error);
		}
		Ok(out
			.into_iter()
			.map(|(span, data)| Section {
				span,
				_retained: self.retained.take(data.len(), 1),
				data,
			})
			.collect())
	}
}

impl Staging {
	/// Bytes and units currently charged across all PIDs.
	pub fn usage(&self) -> (usize, usize) {
		(self.bytes.load(Ordering::Relaxed), self.units.load(Ordering::Relaxed))
	}
}

#[cfg(test)]
mod test;
