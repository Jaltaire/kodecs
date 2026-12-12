//! A stream's parameter sets, and the NAL units that use them (7.3.1).

use std::sync::Arc;

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use super::bits::{BitReader, Error, unescape, unescape_prefix};
use super::nal::{Nalu, NaluHeader, NaluType, split_annex_b};
use super::pps::Pps;
use super::slice::SliceHeader;
use super::sps::Sps;

/// What a NAL unit held.
#[cfg_attr(verus_keep_ghost, verus_verify)]
// No proof clones a unit, so its `Clone` needs no spec.
#[cfg_attr(verus_keep_ghost, verifier::allow(autoderive_clone_without_spec))]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
	target_pointer_width = "64",
	expect(
		clippy::large_enum_variant,
		reason = "boxing the header would add an allocation per slice on 64-bit targets"
	)
)]
pub enum Unit {
	/// A sequence parameter set, now stored under its id.
	Sps(Arc<Sps>),
	/// A picture parameter set, now stored under its id.
	Pps(Arc<Pps>),
	/// A slice, with the parameter sets its header parsed against.
	Slice {
		/// The NAL unit's header, whose type tells data partition A from a whole slice.
		nal: NaluHeader,
		/// The slice header.
		header: SliceHeader,
		/// The SPS the slice's PPS names.
		sps: Arc<Sps>,
		/// The PPS the slice names.
		pps: Arc<Pps>,
	},
	/// Another NAL unit type, unparsed.
	Other(NaluType),
}

/// The parameter sets a stream has sent, by id.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct Parser {
	max_bytes: usize,
	initial_max_bytes: usize,
	/// 32 entries, by `seq_parameter_set_id`.
	sps: Vec<Option<Arc<Sps>>>,
	/// 256 entries, by `pic_parameter_set_id`.
	pps: Vec<Option<StoredPps>>,
}

/// A PPS as sent, to parse again when the SPS it names changes.
#[cfg_attr(verus_keep_ghost, verus_verify)]
struct StoredPps {
	rbsp: Vec<u8>,
	sps_id: u8,
	/// `None` while the SPS of `sps_id` can't read it, so a stream returning to the sequence it
	/// was sent for needn't send it again.
	parsed: Option<Arc<Pps>>,
}

#[cfg(verus_keep_ghost)]
verus! {
impl Parser {
	/// Every stored parameter set is well formed.
	pub closed spec fn wf(&self) -> bool {
		&&& self.max_bytes <= self.initial_max_bytes
		&&& self.sps.len() == 32
		&&& self.pps.len() == 256
		&&& forall|i: int| 0 <= i < 32 ==> (#[trigger] self.sps@[i] matches Some(s) ==> s.wf())
		&&& forall|i: int|
			0 <= i < 256 ==> (#[trigger] self.pps@[i] matches Some(e) ==> (e.parsed matches Some(p) ==> p.wf()))
	}
}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Parser {
	/// A parser that has seen no parameter sets.
	#[cfg_attr(verus_keep_ghost, verus_spec(p =>
		ensures
			p.wf(),
	))]
	pub fn new(max_bytes: usize) -> Parser {
		let mut sps: Vec<Option<Arc<Sps>>> = Vec::new();
		let mut pps: Vec<Option<StoredPps>> = Vec::new();
		let mut i: usize = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				i <= 256,
				pps.len() == i,
				sps.len() == if i < 32 { i } else { 32 },
				forall|j: int| 0 <= j < sps.len() ==> sps@[j] is None,
				forall|j: int| 0 <= j < pps.len() ==> pps@[j] is None,
			decreases 256 - i,
		))]
		while i < 256 {
			if i < 32 {
				sps.push(None);
			}
			pps.push(None);
			i += 1;
		}
		Parser {
			sps,
			pps,
			max_bytes,
			initial_max_bytes: max_bytes,
		}
	}

	/// Current raw NAL budget, including transport padding.
	pub fn max_nal_bytes(&self) -> usize {
		self.max_bytes
	}

	/// Frames and parses the next Annex B unit using the current stream budget, skipping empty
	/// units. A malformed header, which may have been a replacement parameter set, is an error
	/// like the unit's other errors, with the stream already past it; a unit over the framing
	/// budget empties it.
	#[cfg_attr(verus_keep_ghost, verus_spec(requires old(self).wf(), ensures final(self).wf(),))]
	pub fn next(&mut self, stream: &mut &[u8]) -> Result<Option<Unit>, Error> {
		#[cfg_attr(verus_keep_ghost, verus_spec(invariant self.wf(), decreases stream.len(),))]
		loop {
			let before = stream.len();
			let Some(raw) = split_annex_b(stream, self.max_bytes)? else {
				return Ok(None);
			};
			if raw.is_empty() {
				continue;
			}
			// The header's type bits are untrusted once it breaks the spec, so this evicts nothing.
			let nal = Nalu::new(raw, self.max_bytes)?;
			// The raw size counts leading zeros and trailing padding, not just the trimmed unit.
			return Ok(Some(self.parse_unit(nal, before - stream.len() - 3)?));
		}
	}

	/// Parses one NAL unit, without its start code, storing any parameter set it holds.
	#[cfg_attr(verus_keep_ghost, verus_spec(res =>
		requires
			old(self).wf(),
		ensures
			final(self).wf(),
	))]
	pub fn parse(&mut self, nal: &[u8]) -> Result<Unit, Error> {
		let unit = Nalu::new(nal, self.max_bytes)?;
		self.parse_unit(unit, nal.len())
	}

	#[cfg_attr(verus_keep_ghost, verus_spec(requires old(self).wf(), nal.payload.len() < old(self).max_bytes, ensures final(self).wf(),))]
	fn parse_unit(&mut self, nal: Nalu, raw_bytes: usize) -> Result<Unit, Error> {
		match nal.header.type_ {
			// A parameter set that fails to parse takes out the one of its id, so the units
			// naming it fail instead of using what the stream replaced.
			NaluType::Sps => match self.parse_sps(nal.payload) {
				Ok(sps) => Ok(Unit::Sps(sps)),
				Err(err) => {
					// seq_parameter_set_id follows profile_idc, the constraint flags, and level_idc.
					if let Ok(id) = peek_id(nal.payload, 24, 31) {
						self.sps[id as usize] = None;
						self.max_bytes = self.framing_budget();
					}
					Err(err)
				}
			},
			NaluType::Pps => match self.parse_pps(nal.payload, raw_bytes) {
				Ok(pps) => Ok(Unit::Pps(pps)),
				Err(err) => {
					if let Ok(id) = peek_id(nal.payload, 0, 255) {
						self.pps[id as usize] = None;
					}
					Err(err)
				}
			},
			// Data partitions B and C (Extended profile) and the MVC and SVC extensions, whose
			// headers start differently: refused before reading a PPS id they don't hold there.
			NaluType::SliceDpb | NaluType::SliceDpc | NaluType::SliceExt | NaluType::SliceDepth => {
				unescape(nal.payload, self.max_bytes)?;
				Err(Error::Unsupported)
			}
			// Partition A starts with the slice header.
			NaluType::Slice | NaluType::SliceIdr | NaluType::SliceDpa => {
				let rbsp = unescape(nal.payload, self.max_bytes)?;
				let pps_id = SliceHeader::pps_id(rbsp.as_slice())?;
				let pps = match &self.pps[pps_id as usize] {
					Some(StoredPps { parsed: Some(pps), .. }) => pps,
					_ => return Err(Error::Missing),
				};
				match &self.sps[pps.sps_id as usize] {
					Some(sps) if raw_bytes > sps.limits.max_nal_bytes => Err(Error::Budget),
					Some(sps) => Ok(Unit::Slice {
						nal: nal.header,
						header: SliceHeader::parse(rbsp.as_slice(), nal.header, sps, pps)?,
						sps: Arc::clone(sps),
						pps: Arc::clone(pps),
					}),
					None => Err(Error::Missing),
				}
			}
			other => {
				unescape(nal.payload, self.max_bytes)?;
				Ok(Unit::Other(other))
			}
		}
	}

	/// Parses and stores an SPS, parsing each PPS that names it again.
	#[cfg_attr(verus_keep_ghost, verus_spec(requires old(self).wf(), ensures final(self).wf(),))]
	fn parse_sps(&mut self, payload: &[u8]) -> Result<Arc<Sps>, Error> {
		let rbsp = unescape(payload, self.max_bytes)?;
		let sps = Sps::from_rbsp(rbsp.as_slice())?;
		let id = sps.id;
		self.reparse_pps(&sps);
		let sps = Arc::new(sps);
		self.sps[id as usize] = Some(Arc::clone(&sps));
		self.max_bytes = self.framing_budget();
		Ok(sps)
	}

	/// Parses and stores a PPS against the SPS it names, which must be stored already.
	///
	/// `BitReader::rbsp` refuses an RBSP ending in a zero byte and `Pps::parse` refuses syntax
	/// after its last element, so the RBSP kept holds only its syntax and stop bit.
	#[cfg_attr(verus_keep_ghost, verus_spec(requires old(self).wf(), ensures final(self).wf(),))]
	fn parse_pps(&mut self, payload: &[u8], raw_bytes: usize) -> Result<Arc<Pps>, Error> {
		let rbsp = unescape(payload, self.max_bytes)?;
		let (id, sps_id) = Pps::ids(rbsp.as_slice())?;
		let pps = match &self.sps[sps_id as usize] {
			Some(sps) if raw_bytes > sps.limits.max_nal_bytes => return Err(Error::Budget),
			Some(sps) => Arc::new(Pps::parse(rbsp.as_slice(), sps)?),
			None => return Err(Error::Missing),
		};
		self.pps[id as usize] = Some(StoredPps {
			rbsp,
			sps_id,
			parsed: Some(Arc::clone(&pps)),
		});
		Ok(pps)
	}
}

/// Reads the `ue(v)` id after `skip` bits of a parameter set's payload, as far as its damage
/// allows, to evict the set of that id when the rest fails to parse.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r matches Ok(id) ==> id <= max,))]
fn peek_id(payload: &[u8], skip: usize, max: u32) -> Result<u8, Error> {
	let (rbsp, _) = unescape_prefix(payload);
	let mut reader = BitReader::new(rbsp.as_slice())?;
	reader.skip_bits(skip)?;
	let id = reader.read_ue_max(max)?;
	if id > 255 {
		return Err(Error::Range);
	}
	Ok(id as u8)
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Parser {
	/// Before the unit identifies its SPS, any of the stored levels could apply.
	#[cfg_attr(verus_keep_ghost, verus_spec(r => requires self.wf(), ensures r <= self.initial_max_bytes,))]
	fn framing_budget(&self) -> usize {
		let mut largest: usize = 0;
		let mut i: usize = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(invariant self.wf(), i <= 32, decreases 32 - i,))]
		while i < 32 {
			if let Some(sps) = &self.sps[i] {
				largest = largest.max(sps.limits.max_nal_bytes);
			}
			i += 1;
		}
		// With no SPS left, no level bounds the stream yet.
		if largest == 0 {
			self.initial_max_bytes
		} else {
			self.initial_max_bytes.min(largest)
		}
	}

	/// Parses each PPS naming `sps` again against it, keeping the RBSP of those it can't read
	/// for the next SPS of its id.
	#[cfg_attr(verus_keep_ghost, verus_spec(
		requires
			old(self).wf(),
			sps.wf(),
		ensures
			final(self).wf(),
	))]
	fn reparse_pps(&mut self, sps: &Sps) {
		let mut i: usize = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				sps.wf(),
				i <= 256,
			decreases 256 - i,
		))]
		while i < 256 {
			let reparsed = match &self.pps[i] {
				Some(stored) if stored.sps_id == sps.id => {
					let parsed = match Pps::parse(stored.rbsp.as_slice(), sps) {
						Ok(pps) => Some(Arc::new(pps)),
						Err(_) => None,
					};
					Some(Some(StoredPps {
						rbsp: stored.rbsp.clone(),
						sps_id: sps.id,
						parsed,
					}))
				}
				_ => None,
			};
			if let Some(entry) = reparsed {
				self.pps[i] = entry;
			}
			i += 1;
		}
	}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Parser {
	/// The SPS stored under `id`.
	pub fn sps(&self, id: u8) -> Option<&Arc<Sps>> {
		self.sps.get(usize::from(id))?.as_ref()
	}

	/// The PPS stored under `id`, if the SPS it names can read it.
	pub fn pps(&self, id: u8) -> Option<&Arc<Pps>> {
		self.pps.get(usize::from(id))?.as_ref()?.parsed.as_ref()
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::syntax::{Level, NaluHeader, PpsBuilder, Profile, SliceHeaderBuilder, SliceType, SpsBuilder};

	const IDR: NaluHeader = NaluHeader {
		ref_idc: 3,
		type_: NaluType::SliceIdr,
	};

	fn sps() -> Sps {
		SpsBuilder::new(Profile::High, Level::L3)
			.resolution(64, 64)
			.build()
			.unwrap()
	}

	/// A PPS with the `more_rbsp_data()` tail, which a parser that lost its stop bit would skip.
	fn pps(sps: &Sps) -> Pps {
		PpsBuilder::new(sps).transform_8x8_mode(true).build().unwrap()
	}

	/// The NAL unit `write` appends, without its start code.
	fn nal(write: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
		let mut out = Vec::new();
		write(&mut out);
		out.split_off(4)
	}

	fn slice(sps: &Sps, pps: &Pps) -> Vec<u8> {
		let header = SliceHeaderBuilder::new(sps, pps, SliceType::I)
			.idr_pic_id(0)
			.build(IDR)
			.unwrap();
		nal(|out| {
			header.write(IDR, sps, pps, out).unwrap();
			// Slice data, which the parser requires after the header.
			out.push(0x80);
		})
	}

	/// The id of the parameter set a unit stored.
	fn stored(unit: Result<Unit, Error>) -> Option<u8> {
		match unit {
			Ok(Unit::Sps(sps)) => Some(sps.id),
			Ok(Unit::Pps(pps)) => Some(pps.id),
			_ => None,
		}
	}

	fn active() -> (Parser, Sps, Pps) {
		let (sps, mut parser) = (sps(), Parser::new(1 << 20));
		let pps = pps(&sps);
		assert_eq!(
			parser.parse(&nal(|out| sps.write(3, out).unwrap())),
			Ok(Unit::Sps(Arc::new(sps.clone())))
		);
		assert_eq!(
			parser.parse(&nal(|out| pps.write(3, out).unwrap())),
			Ok(Unit::Pps(Arc::new(pps.clone())))
		);
		(parser, sps, pps)
	}

	/// A PPS keeps only its syntax and stop bit, whatever follows them, and still reads its
	/// optional tail again against a changed SPS.
	#[test]
	fn a_pps_keeps_only_its_syntax() {
		let (mut parser, sps, pps) = active();
		let written = nal(|out| pps.write(3, out).unwrap());
		assert_eq!(parser.pps[0].as_ref().unwrap().rbsp, &written[1..]);

		// Escaped zero bytes after the stop bit, or a later stop bit, are refused rather than kept.
		for padding in [&[0, 0, 3][..], &[0, 0, 3, 0, 0, 3], &[0, 0, 3, 1]] {
			let mut padded = written.clone();
			padded.extend_from_slice(padding);
			assert!(parser.parse(&padded).is_err());
			assert!(parser.pps(0).is_none());
			assert_eq!(stored(parser.parse(&written)), Some(0));
		}

		let replaced = SpsBuilder::new(Profile::High, Level::L3_1)
			.resolution(64, 64)
			.build()
			.unwrap();
		assert_eq!(
			stored(parser.parse(&nal(|out| replaced.write(3, out).unwrap()))),
			Some(0)
		);
		assert_eq!(parser.pps(0).map(|p| &**p), Some(&pps));
		assert!(matches!(parser.parse(&slice(&sps, &pps)), Ok(Unit::Slice { .. })));
	}

	/// A parameter set that fails to parse takes the one of its id out, so the sets and slices
	/// that name it fail too instead of parsing against what the stream replaced.
	#[test]
	fn a_failed_parameter_set_replaces_its_id() {
		let (mut parser, sps, pps) = active();
		let budget = parser.max_nal_bytes();
		let written = nal(|out| sps.write(3, out).unwrap());
		assert!(parser.parse(&written[..6]).is_err());
		assert!(parser.sps(0).is_none());
		// With no SPS left, no level bounds the stream.
		assert_eq!(parser.max_nal_bytes(), 1 << 20);
		assert_eq!(parser.parse(&slice(&sps, &pps)), Err(Error::Missing));
		// The PPS waits for its SPS, and reads again once it returns.
		assert_eq!(parser.pps(0).map(|p| &**p), Some(&pps));
		assert_eq!(stored(parser.parse(&written)), Some(0));
		assert_eq!(parser.max_nal_bytes(), budget);
		assert!(matches!(parser.parse(&slice(&sps, &pps)), Ok(Unit::Slice { .. })));

		// A PPS that fails, whether damaged, escaped wrongly, or naming a missing SPS.
		let other = SpsBuilder::new(Profile::High, Level::L3)
			.id(5)
			.resolution(64, 64)
			.build()
			.unwrap();
		let orphan = nal(|out| super::tests::pps(&other).write(3, out).unwrap());
		let mut damaged = nal(|out| pps.write(3, out).unwrap());
		damaged.truncate(3);
		for bad in [damaged.clone(), [&damaged[..], &[0, 0, 2, 0x80]].concat(), orphan] {
			assert_eq!(stored(parser.parse(&nal(|out| pps.write(3, out).unwrap()))), Some(0));
			assert!(parser.parse(&bad).is_err());
			assert!(parser.pps(0).is_none());
			assert_eq!(parser.parse(&slice(&sps, &pps)), Err(Error::Missing));
		}
	}

	/// An SPS outside a decoder's scope still replaces the one of its id, so the budget follows
	/// the sequence the stream sent and each slice carries the SPS a decoder checks. Returning to
	/// the earlier sequence needs no PPS sent again.
	#[test]
	fn a_sequence_outside_the_decoder_scope_is_stored() {
		let small = SpsBuilder::new(Profile::Main, Level::L1)
			.resolution(64, 64)
			.build()
			.unwrap();
		let mut wide = SpsBuilder::new(Profile::High422P, Level::L4)
			.resolution(64, 64)
			.build()
			.unwrap();
		wide.chroma_format_idc = 2;
		let pps = PpsBuilder::new(&small).build().unwrap();
		let mut parser = Parser::new(1 << 24);
		for unit in [
			nal(|out| small.write(3, out).unwrap()),
			nal(|out| pps.write(3, out).unwrap()),
		] {
			assert_eq!(stored(parser.parse(&unit)), Some(0));
		}
		let sei = |len: usize| {
			let mut sei = vec![NaluType::Sei.value()];
			sei.resize(len, 0x80);
			sei
		};
		// Main profile's level 1 allows 26250-byte NAL units.
		assert_eq!(parser.parse(&sei(32 << 10)), Err(Error::Budget));

		let wide_sps = nal(|out| wide.write(3, out).unwrap());
		let Ok(Unit::Sps(stored_wide)) = parser.parse(&wide_sps) else {
			panic!("the 4:2:2 SPS parses");
		};
		assert_eq!(parser.sps(0), Some(&stored_wide));
		assert_eq!(parser.max_nal_bytes(), stored_wide.limits.max_nal_bytes);
		assert_eq!(parser.parse(&sei(32 << 10)), Ok(Unit::Other(NaluType::Sei)));
		match parser.parse(&slice(&wide, &pps)) {
			Ok(Unit::Slice { sps, pps: used, .. }) => {
				assert!(Arc::ptr_eq(&sps, &stored_wide));
				assert_eq!(*used, pps);
				assert_eq!(sps.check_decoder_scope(), Err(Error::Unsupported));
			}
			other => panic!("the slice parses: {other:?}"),
		}

		assert_eq!(stored(parser.parse(&nal(|out| small.write(3, out).unwrap()))), Some(0));
		assert_eq!(parser.parse(&sei(32 << 10)), Err(Error::Budget));
		match parser.parse(&slice(&small, &pps)) {
			Ok(Unit::Slice { sps, .. }) => {
				assert_eq!(*sps, small);
				assert_eq!(sps.check_decoder_scope(), Ok(()));
			}
			other => panic!("the slice parses: {other:?}"),
		}
	}

	/// A PPS the replacing SPS can't read is kept for the sequence it was sent for: its slices
	/// fail until that sequence returns, without the PPS sent again.
	#[test]
	fn a_pps_waits_for_an_sps_that_reads_it() {
		let (mut parser, sps, mut pps) = active();
		// Two 8x8 lists in 4:2:0, which 4:4:4 reads as six.
		pps.scaling = Some(crate::syntax::Matrix {
			lists_4x4: vec![16; 96],
			lists_8x8: vec![16; 128],
		});
		assert_eq!(stored(parser.parse(&nal(|out| pps.write(3, out).unwrap()))), Some(0));

		let mut full = SpsBuilder::new(Profile::High444P, Level::L3)
			.resolution(64, 64)
			.build()
			.unwrap();
		full.chroma_format_idc = 3;
		assert_eq!(stored(parser.parse(&nal(|out| full.write(3, out).unwrap()))), Some(0));
		assert!(parser.pps(0).is_none());
		assert_eq!(parser.parse(&slice(&sps, &pps)), Err(Error::Missing));

		assert_eq!(stored(parser.parse(&nal(|out| sps.write(3, out).unwrap()))), Some(0));
		assert_eq!(parser.pps(0).map(|p| &**p), Some(&pps));
		assert!(matches!(parser.parse(&slice(&sps, &pps)), Ok(Unit::Slice { .. })));
	}

	/// A unit of another type is refused before it can replace a parameter set of its id.
	#[test]
	fn a_unit_of_another_type_replaces_nothing() {
		let (mut parser, sps, pps) = active();
		let mut written = nal(|out| sps.write(3, out).unwrap());
		written.truncate(6);
		for type_ in [NaluType::SliceDpa, NaluType::SliceExt, NaluType::Sei] {
			written[0] = 0x60 | type_.value();
			let _ = parser.parse(&written);
			assert_eq!(parser.sps(0).map(|s| &**s), Some(&sps));
			assert_eq!(parser.pps(0).map(|p| &**p), Some(&pps));
		}
	}
}
