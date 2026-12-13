use std::collections::BTreeMap;
use std::sync::Arc;

use crate::bits::{BitReader, rbsp, rbsp_prefix};

use crate::{Error, Nalu, NaluType, Pps, Result, Slice, SliceHeader, Sps, Vps};

/// Parses a base-layer stream's parameter sets and slice headers, keeping the parameter sets
/// active for the slices after them.
///
/// NAL units of a layer above the base (`nuh_layer_id > 0`) are [`Error::Unsupported`]; a
/// decoder of the base layer discards them (Annex A).
#[derive(Clone, Debug)]
pub struct Parser {
	/// The most bytes a NAL unit may hold, header included.
	max_bytes: usize,
	active_vpses: BTreeMap<u8, Arc<Vps>>,
	active_spses: BTreeMap<u8, Arc<Sps>>,
	/// Each PPS with its RBSP through its last syntax element, to read again when its SPS
	/// changes. Extension data and trailing bytes are left out, so a PPS keeps a bounded size.
	active_ppses: BTreeMap<u8, (Arc<[u8]>, Arc<Pps>)>,
}

impl Parser {
	/// A parser with no parameter sets, refusing any NAL unit longer than `max_bytes` with
	/// [`Error::Budget`] before reading it.
	pub fn new(max_bytes: usize) -> Self {
		Self {
			max_bytes,
			active_vpses: BTreeMap::new(),
			active_spses: BTreeMap::new(),
			active_ppses: BTreeMap::new(),
		}
	}

	/// The budget [`Parser::new`] set, for splitting the units this parser reads.
	pub fn max_nal_bytes(&self) -> usize {
		self.max_bytes
	}

	/// Parses a VPS and makes it active. One that fails to parse replaces any VPS of its id
	/// with none, unless it is over the budget.
	pub fn parse_vps(&mut self, nalu: &Nalu) -> Result<&Arc<Vps>> {
		if nalu.header.type_ != NaluType::Vps {
			return Err(Error::NalType(nalu.header.type_));
		}
		self.admit(nalu)?;
		let vps = Vps::parse(nalu.as_ref(), self.max_bytes).inspect_err(|_| {
			// `vps_video_parameter_set_id` is the payload's first four bits.
			if let Some(byte) = nalu.payload().first() {
				self.active_vpses.remove(&(byte >> 4));
			}
		})?;
		let key = vps.video_parameter_set_id;
		self.active_vpses.insert(key, Arc::new(vps));
		Ok(&self.active_vpses[&key])
	}

	/// Parses an SPS and makes it active, which makes the PPSes parsed against an earlier SPS
	/// of its id read again when a slice next names them.
	///
	/// A base-layer SPS that fails to parse replaces any SPS of its id with none, so the PPSes
	/// and slices that name it fail too, if [`Sps::peek_id`] reads the id. A unit of another
	/// type or layer, over the budget, or one whose id `peek_id` cannot read, changes no SPS.
	pub fn parse_sps(&mut self, nalu: &Nalu) -> Result<&Arc<Sps>> {
		if nalu.header.type_ != NaluType::Sps {
			return Err(Error::NalType(nalu.header.type_));
		}
		self.admit(nalu)?;
		let sps = Sps::parse(nalu.as_ref(), self.max_bytes).inspect_err(|_| {
			if let Ok(id) = Sps::peek_id(nalu.payload()) {
				self.active_spses.remove(&id);
			}
		})?;
		let key = sps.seq_parameter_set_id;
		// An unchanged SPS keeps its `Arc`, which marks the PPSes parsed against it current.
		if self.active_spses.get(&key).is_none_or(|old| **old != sps) {
			self.active_spses.insert(key, Arc::new(sps));
		}
		Ok(&self.active_spses[&key])
	}

	/// Parses a PPS against the active SPS it names, and makes it active.
	///
	/// A base-layer PPS that fails to parse, including one whose SPS is missing, replaces any
	/// PPS of its id with none, if [`Pps::peek_id`] reads the id. A unit of another type or
	/// layer, over the budget, or one whose id `peek_id` cannot read, changes no PPS.
	pub fn parse_pps(&mut self, nalu: &Nalu) -> Result<&Arc<Pps>> {
		if nalu.header.type_ != NaluType::Pps {
			return Err(Error::NalType(nalu.header.type_));
		}
		self.admit(nalu)?;
		let payload = rbsp(nalu.payload(), self.max_bytes);
		let parsed = payload.as_deref().map_err(Clone::clone).and_then(|payload| {
			let (pps, r) = self.read_pps(payload)?;
			// The bytes holding every bit read, up to the extension data or trailing bits.
			let syntax = &payload[..payload.len() - r.num_bits_left() / 8];
			pps.finish(r)?;
			Ok((syntax, pps))
		});
		let (syntax, pps) = parsed.inspect_err(|_| {
			if let Ok(id) = Pps::peek_id(nalu.payload()) {
				self.active_ppses.remove(&id);
			}
		})?;
		let key = pps.pic_parameter_set_id;
		self.active_ppses.insert(key, (syntax.into(), Arc::new(pps)));
		Ok(&self.active_ppses[&key].1)
	}

	/// Reads a PPS RBSP through its last syntax element, returning the reader there.
	fn read_pps<'a>(&self, rbsp: &'a [u8]) -> Result<(Pps, BitReader<'a>)> {
		let mut r = BitReader::new(rbsp);
		// 7.4.3.3.1
		let pps_id = r.read_ue_max(63)?;
		let sps_id = r.read_ue_max(15)?;
		let sps = self.active_spses.get(&sps_id).ok_or(Error::MissingSps(sps_id))?;
		let pps = Pps::read(&mut r, pps_id, Arc::clone(sps))?;
		Ok((pps, r))
	}

	/// The PPS `pps_id` names, read again first if its SPS has changed since.
	fn current_pps(&mut self, pps_id: u8) -> Result<Arc<Pps>> {
		let (payload, pps) = self.active_ppses.get(&pps_id).ok_or(Error::MissingPps(pps_id))?;
		let sps_id = pps.seq_parameter_set_id;
		// A PPS outlives a missing SPS, so an SPS that returns makes it usable again.
		let sps = self.active_spses.get(&sps_id).ok_or(Error::MissingSps(sps_id))?;
		if Arc::ptr_eq(sps, &pps.sps) {
			return Ok(Arc::clone(pps));
		}

		// The trailing bits were checked when the PPS was first parsed, and are not kept.
		let payload = Arc::clone(payload);
		let (pps, _) = self.read_pps(&payload).inspect_err(|_| {
			self.active_ppses.remove(&pps_id);
		})?;
		let pps = Arc::new(pps);
		self.active_ppses.insert(pps_id, (payload, Arc::clone(&pps)));
		Ok(pps)
	}

	/// Parses a slice segment header against the active PPS it names.
	///
	/// A dependent slice segment's header holds only the fields it does not inherit; fill in
	/// the rest with [`Slice::replace_header`].
	pub fn parse_slice_header<'a>(&mut self, nalu: Nalu<'a>) -> Result<Slice<'a>> {
		if !nalu.header.type_.is_slice() {
			return Err(Error::NalType(nalu.header.type_));
		}
		self.admit(&nalu)?;

		// The header alone must be intact: the decoder judges damage in the slice data.
		let rbsp = rbsp_prefix(nalu.payload());
		let mut r = BitReader::new(&rbsp);
		// The PPS id, after `first_slice_segment_in_pic_flag` and `no_output_of_prior_pics_flag`.
		let mut peek = r.clone();
		peek.skip_bits(1 + usize::from(nalu.header.type_.is_irap()))?;
		let pps = self.current_pps(peek.read_ue_max(63)?)?;

		let header = SliceHeader::read(&nalu, &pps, &mut r)?;
		// 7.3.8.1: slice data follows the header, holding at least one coding tree unit.
		if !r.has_more_rbsp_data() {
			return Err(Error::Invalid("slice segment header without slice data"));
		}
		Ok(Slice { header, nalu })
	}

	/// The active VPS of id `vps_id`, if any.
	pub fn get_vps(&self, vps_id: u8) -> Option<&Arc<Vps>> {
		self.active_vpses.get(&vps_id)
	}

	/// The active SPS of id `sps_id`, if any.
	pub fn get_sps(&self, sps_id: u8) -> Option<&Arc<Sps>> {
		self.active_spses.get(&sps_id)
	}

	/// The active PPS of id `pps_id`, if any, as parsed against the SPS active then.
	pub fn get_pps(&self, pps_id: u8) -> Option<&Arc<Pps>> {
		self.active_ppses.get(&pps_id).map(|(_, pps)| pps)
	}
}

impl Parser {
	/// Refuses a NAL unit over the budget, and one of a layer above the base, which a parameter
	/// set id of the base layer's would otherwise collide with.
	fn admit(&self, nalu: &Nalu) -> Result<()> {
		if nalu.as_ref().len() > self.max_bytes {
			return Err(Error::Budget);
		}
		match nalu.header.nuh_layer_id {
			0 => Ok(()),
			_ => Err(Error::Unsupported("a layer above the base layer")),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::tests::MAX_BYTES;

	// poc-hevc.ts's parameter sets and its first TRAIL_R slice.
	const VPS: &str = "40010c01ffff01600000030090000003000003003c959009";
	const SPS: &str = "42010101600000030090000003000003001ea04208596565b932bc05a0200000030020000003033880";
	const PPS: &str = "4401c173d089";
	const SLICE: &str = "0201d02149e10c63b0a98ba1";

	fn hex(s: &str) -> Vec<u8> {
		(0..s.len())
			.step_by(2)
			.map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
			.collect()
	}

	/// A unit over the parser's budget is refused before it is read, replacing no set.
	#[test]
	fn an_oversized_unit_is_refused() {
		let sps = hex(SPS);
		let mut parser = Parser::new(sps.len() - 1);
		assert_eq!(parser.max_nal_bytes(), sps.len() - 1);
		let nalu = Nalu::new(&sps, MAX_BYTES).unwrap();
		assert_eq!(parser.parse_sps(&nalu).unwrap_err(), Error::Budget);
		let mut parser = active();
		parser.max_bytes = hex(PPS).len() - 1;
		assert_eq!(parser.parse_sps(&nalu).unwrap_err(), Error::Budget);
		let (pps, slice, vps) = (hex(PPS), hex(SLICE), hex(VPS));
		let pps = Nalu::new(&pps, MAX_BYTES).unwrap();
		assert_eq!(parser.parse_pps(&pps).unwrap_err(), Error::Budget);
		let slice = Nalu::new(&slice, MAX_BYTES).unwrap();
		assert_eq!(parser.parse_slice_header(slice).unwrap_err(), Error::Budget);
		let vps = Nalu::new(&vps, MAX_BYTES).unwrap();
		assert_eq!(parser.parse_vps(&vps).unwrap_err(), Error::Budget);
		assert!(parser.get_sps(0).is_some() && parser.get_pps(0).is_some());
	}

	fn active() -> Parser {
		let mut parser = Parser::new(MAX_BYTES);
		parser.parse_sps(&Nalu::new(&hex(SPS), MAX_BYTES).unwrap()).unwrap();
		parser.parse_pps(&Nalu::new(&hex(PPS), MAX_BYTES).unwrap()).unwrap();
		parser
	}

	/// `PPS` with `pps_extension_4bits` set and `bytes` of extension data before its stop bit.
	fn pps_with_extension_data(bytes: usize) -> Vec<u8> {
		let pps = hex(PPS);
		let mut bits: String = pps[2..].iter().map(|byte| format!("{byte:08b}")).collect();
		// The stop bit, after pps_extension_present_flag, which is 0.
		let stop = bits.rfind('1').unwrap();
		bits.truncate(stop - 1);
		// pps_extension_present_flag, the four extension flags, and pps_extension_4bits.
		bits += "100000001";
		bits += &"01010101".repeat(bytes);
		bits += "1";
		while !bits.len().is_multiple_of(8) {
			bits.push('0');
		}
		let mut nal = pps[..2].to_vec();
		nal.extend(
			(0..bits.len())
				.step_by(8)
				.map(|i| u8::from_str_radix(&bits[i..i + 8], 2).unwrap()),
		);
		nal
	}

	/// A PPS keeps only the bytes of its syntax, however much extension data it carries, and
	/// still reads again against a changed SPS.
	#[test]
	fn a_pps_keeps_only_its_syntax() {
		let mut parser = active();
		parser
			.parse_pps(&Nalu::new(&pps_with_extension_data(4096), MAX_BYTES).unwrap())
			.unwrap();
		assert!(parser.active_ppses[&0].0.len() <= hex(PPS).len());

		// The same SPS again, but a new `Arc`, so the slice reads the PPS again.
		parser.active_spses.clear();
		parser.parse_sps(&Nalu::new(&hex(SPS), MAX_BYTES).unwrap()).unwrap();
		parser
			.parse_slice_header(Nalu::new(&hex(SLICE), MAX_BYTES).unwrap())
			.unwrap();
	}

	/// A parameter set that fails to parse takes the one of its id out, so the sets and slices
	/// that name it fail too instead of parsing against what the stream replaced.
	#[test]
	fn a_failed_parameter_set_replaces_its_id() {
		let mut parser = active();
		let sps = hex(SPS);
		assert!(
			parser
				.parse_sps(&Nalu::new(&sps[..sps.len() - 4], MAX_BYTES).unwrap())
				.is_err()
		);
		assert!(parser.get_sps(0).is_none());
		assert!(
			parser
				.parse_slice_header(Nalu::new(&hex(SLICE), MAX_BYTES).unwrap())
				.is_err()
		);
		// The PPS waits for its SPS, and reads again once it returns.
		assert!(parser.get_pps(0).is_some());
		parser.parse_sps(&Nalu::new(&sps, MAX_BYTES).unwrap()).unwrap();
		parser
			.parse_slice_header(Nalu::new(&hex(SLICE), MAX_BYTES).unwrap())
			.unwrap();

		let mut parser = active();
		let mut pps = hex(PPS);
		*pps.last_mut().unwrap() = 0x80;
		assert!(parser.parse_pps(&Nalu::new(&pps, MAX_BYTES).unwrap()).is_err());
		assert!(parser.get_pps(0).is_none());
	}

	/// A unit of another type is refused before it can replace a parameter set of its id.
	#[test]
	fn a_unit_of_another_type_replaces_nothing() {
		let mut parser = active();
		parser.parse_vps(&Nalu::new(&hex(VPS), MAX_BYTES).unwrap()).unwrap();
		assert!(parser.parse_vps(&Nalu::new(&hex(SPS), MAX_BYTES).unwrap()).is_err());
		assert!(parser.get_vps(0).is_some());
		// The SPS's own payload under a PPS header, whose id an eviction would read.
		let mut sps = hex(SPS);
		sps[0] = 0x44;
		assert!(parser.parse_sps(&Nalu::new(&sps, MAX_BYTES).unwrap()).is_err());
		assert!(parser.get_sps(0).is_some());
	}

	/// A refused unit reports the id it dropped through `peek_id`, and one with no readable id
	/// or of another layer drops nothing.
	#[test]
	fn peek_id_names_the_set_a_refusal_drops() {
		let mut parser = active();
		let sps = hex(SPS);
		let refused = &sps[..sps.len() - 4];
		assert!(parser.parse_sps(&Nalu::new(refused, MAX_BYTES).unwrap()).is_err());
		assert_eq!(
			Sps::peek_id(Nalu::new(refused, MAX_BYTES).unwrap().payload()).unwrap(),
			0
		);
		assert!(parser.get_sps(0).is_none());

		let mut parser = active();
		let mut pps = hex(PPS);
		*pps.last_mut().unwrap() = 0x80;
		assert!(parser.parse_pps(&Nalu::new(&pps, MAX_BYTES).unwrap()).is_err());
		assert_eq!(Pps::peek_id(Nalu::new(&pps, MAX_BYTES).unwrap().payload()).unwrap(), 0);
		assert!(parser.get_pps(0).is_none());

		// Too short to read an id: an error, and every set stays.
		let mut parser = active();
		let short_sps = &sps[..3];
		assert!(Sps::peek_id(Nalu::new(short_sps, MAX_BYTES).unwrap().payload()).is_err());
		assert!(parser.parse_sps(&Nalu::new(short_sps, MAX_BYTES).unwrap()).is_err());
		let short_pps = &hex(PPS)[..2];
		assert!(Pps::peek_id(Nalu::new(short_pps, MAX_BYTES).unwrap().payload()).is_err());
		assert!(parser.parse_pps(&Nalu::new(short_pps, MAX_BYTES).unwrap()).is_err());
		assert!(parser.get_sps(0).is_some());
		assert!(parser.get_pps(0).is_some());

		// An enhancement layer is refused before any id is read, though `peek_id` still reads one.
		let mut sps = hex(SPS);
		sps[1] |= 0x08;
		assert!(Sps::peek_id(Nalu::new(&sps, MAX_BYTES).unwrap().payload()).is_ok());
		assert!(parser.parse_sps(&Nalu::new(&sps, MAX_BYTES).unwrap()).is_err());
		let mut pps = hex(PPS);
		pps[1] |= 0x08;
		assert!(Pps::peek_id(Nalu::new(&pps, MAX_BYTES).unwrap().payload()).is_ok());
		assert!(parser.parse_pps(&Nalu::new(&pps, MAX_BYTES).unwrap()).is_err());
		assert!(parser.get_sps(0).is_some());
		assert!(parser.get_pps(0).is_some());
	}
}
